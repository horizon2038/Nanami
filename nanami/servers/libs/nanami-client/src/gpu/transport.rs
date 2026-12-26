//! One producer and one consumer per stream. One release per batch.
//! Control IPC exchanges handles and the descriptor during setup. The
//! payload is an opaque stream of dwords, including across a wrap.
use super::{channel::*, session::Mapping, RequestError};
use core::sync::atomic::{AtomicU32, Ordering};

pub struct Channel<'a> {
    pub send: Sender<'a>,
    pub receive: Receiver<'a>,
}

struct Ring<'a> {
    head: &'a AtomicU32,
    tail: &'a AtomicU32,
    status: &'a AtomicU32,
    data: &'a [AtomicU32],
}

pub struct Sender<'a> {
    ring: Ring<'a>,
    tail: u32,
}

pub struct Receiver<'a> {
    ring: Ring<'a>,
    head: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Submission {
    Full,
    Published { notify: bool },
}

impl<'a> Ring<'a> {
    fn new(words: &'a [AtomicU32]) -> Self {
        Self {
            head: &words[HEAD / 4],
            tail: &words[TAIL / 4],
            status: &words[STATUS / 4],
            data: &words[DATA / 4..],
        }
    }

    fn used(&self, head: u32, tail: u32) -> Result<usize, RequestError> {
        let bytes = tail.wrapping_sub(head) as usize;
        if (head | tail) & 3 != 0
            || bytes / 4 > self.data.len()
            || self.status.load(Ordering::Acquire) & FATAL != 0
        {
            return Err(RequestError::Protocol);
        }
        Ok(bytes / 4)
    }

    fn at(&self, position: u32) -> impl Iterator<Item = &AtomicU32> {
        let start = position as usize / 4 & (self.data.len() - 1);
        self.data[start..].iter().chain(&self.data[..start])
    }
}

impl<'a> Channel<'a> {
    /// Attach once to a fresh, zeroed allocation, before either side
    /// consumes data. The two peers use opposite directions.
    pub fn attach(
        words: &'a [AtomicU32],
        resource: u64,
        descriptor: Descriptor,
        server: bool,
    ) -> Result<Self, RequestError> {
        let layout = descriptor
            .layout(resource)
            .ok_or(RequestError::InvalidArgument)?;
        if core::mem::size_of_val(words) != layout.bytes {
            return Err(RequestError::InvalidArgument);
        }
        let stream = |region: SharedRegion| {
            let range = region
                .range(resource, layout.bytes)
                .ok_or(RequestError::Protocol)?;
            Ok::<_, RequestError>(Ring::new(&words[range.start / 4..range.end / 4]))
        };
        let command = stream(layout.command)?;
        let reply = stream(layout.reply)?;
        let (tx, rx) = if server {
            (reply, command)
        } else {
            (command, reply)
        };
        Ok(Self {
            send: Sender { ring: tx, tail: 0 },
            receive: Receiver { ring: rx, head: 0 },
        })
    }

    /// # Safety
    /// The mapping must stay live and be used exclusively as atomic channel
    /// storage until both peers have detached. Keep the session open.
    pub unsafe fn from_mapping(
        mapping: &'a Mapping,
        resource: u64,
        descriptor: Descriptor,
        server: bool,
    ) -> Result<Self, RequestError> {
        if mapping.address() == 0 {
            return Err(RequestError::InvalidArgument);
        }
        let words = unsafe {
            core::slice::from_raw_parts(mapping.address() as *const AtomicU32, mapping.bytes() / 4)
        };
        Self::attach(words, resource, descriptor, server)
    }

    /// Publish loss in both directions. The caller must wake the peer.
    pub fn abort(&self) {
        self.send.ring.status.fetch_or(FATAL, Ordering::SeqCst);
        self.receive.ring.status.fetch_or(FATAL, Ordering::SeqCst);
    }
}

impl<'a> Sender<'a> {
    /// Attach once to a fresh, single-producer Mesa Venus ring. The
    /// renderer writes responses into its independent reply region.
    pub fn attach(words: &'a [AtomicU32]) -> Result<Self, RequestError> {
        let bytes = core::mem::size_of_val(words)
            .checked_sub(DATA)
            .ok_or(RequestError::InvalidArgument)?;
        if bytes < 64 || !bytes.is_power_of_two() || bytes > u32::MAX as usize {
            return Err(RequestError::InvalidArgument);
        }
        let ring = Ring::new(words);
        if ring.head.load(Ordering::Acquire) != 0 || ring.tail.load(Ordering::Acquire) != 0 {
            return Err(RequestError::Protocol);
        }
        ring.used(0, 0)?;
        Ok(Self { ring, tail: 0 })
    }

    pub fn sequence(&self) -> u32 {
        self.tail
    }

    pub fn retired(&self) -> Result<bool, RequestError> {
        let head = self.ring.head.load(Ordering::Acquire);
        Ok(self.ring.used(head, self.tail)? == 0)
    }

    pub fn submit(&mut self, words: &[u32]) -> Result<Submission, RequestError> {
        let ring = &self.ring;
        if words.is_empty() || words.len() > ring.data.len() {
            return Err(RequestError::InvalidArgument);
        }
        let used = ring.used(ring.head.load(Ordering::Acquire), self.tail)?;
        if words.len() > ring.data.len() - used {
            return Ok(Submission::Full);
        }
        for (dest, word) in ring.at(self.tail).zip(words) {
            dest.store(*word, Ordering::Relaxed);
        }
        self.tail = self.tail.wrapping_add(core::mem::size_of_val(words) as u32);
        // Pair with arm()'s store/load. Either the consumer sees our new
        // tail or we observe IDLE and must send a notification.
        ring.tail.store(self.tail, Ordering::SeqCst);
        let status = ring.status.load(Ordering::SeqCst);
        if status & FATAL != 0 {
            return Err(RequestError::Protocol);
        }
        Ok(Submission::Published {
            notify: status & IDLE != 0,
        })
    }
}

impl Receiver<'_> {
    /// Set the idle bit before rechecking the tail. Sleep only on true.
    /// A notification may be stale, so always recheck after waking.
    pub fn arm(&self) -> Result<bool, RequestError> {
        let ring = &self.ring;
        ring.status.fetch_or(IDLE, Ordering::SeqCst);
        let empty = ring.used(self.head, ring.tail.load(Ordering::SeqCst))? == 0;
        if !empty {
            ring.status.fetch_and(!IDLE, Ordering::Release);
        }
        Ok(empty)
    }

    /// Copy at most one ring of data into a private snapshot before
    /// returning space to the peer. Decode only from that snapshot.
    pub fn read(&mut self, output: &mut [u32]) -> Result<usize, RequestError> {
        let ring = &self.ring;
        if output.is_empty() {
            return Err(RequestError::InvalidArgument);
        }
        if ring.status.load(Ordering::Relaxed) & IDLE != 0 {
            ring.status.fetch_and(!IDLE, Ordering::Release);
        }
        let count = ring
            .used(self.head, ring.tail.load(Ordering::Acquire))?
            .min(output.len());
        if count != 0 {
            for (dest, word) in output[..count].iter_mut().zip(ring.at(self.head)) {
                *dest = word.load(Ordering::Relaxed);
            }
            self.head = self.head.wrapping_add((count * 4) as u32);
            ring.head.store(self.head, Ordering::Release);
        }
        Ok(count)
    }
}
