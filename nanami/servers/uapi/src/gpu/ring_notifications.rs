//! Optional FIFO for the reply-free Venus command vkNotifyRingMESA.
//! The producer and consumer each keep their own cursor outside shared memory.
//! Only a ring identifier and a tail hint cross this page. Validation and
//! command execution stay in the provider's ordinary control stream.
use super::venus::render::{CONTROL_BYTES, PAGE};
use crate::RequestError;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

pub const CAPACITY: u32 = 4;
pub const BYTES: usize = CONTROL_BYTES + PAGE;

// VK_COMMAND_TYPE_vkNotifyRingMESA_EXT in vn_protocol_driver_defines.h.
// The pinned Venus codec writes type, command flags, ring (u64), sequence,
// and notify flags. Unknown encodings must stay on the synchronous path.
const NOTIFY: u32 = 190;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Post {
    /// Keep the command and submit it over the ordinary synchronous path.
    Inline,
    /// The tail advanced. Signal the provider.
    Wake,
    /// An unclaimed wake for this same ring covers the new tail.
    Pending,
}

#[repr(C)]
struct Entry {
    id: AtomicU64,
    // Zero means claimed. A sequence can wrap to zero.
    ticket: AtomicU64,
}

const READY: u64 = 1 << 32;

#[repr(C)]
pub struct Queue {
    tail: AtomicU32,
    head: AtomicU32,
    failed: AtomicU32,
    entries: [Entry; CAPACITY as usize],
}

const _: () = assert!(CAPACITY.is_power_of_two() && core::mem::size_of::<Queue>() <= PAGE);

impl Queue {
    /// # Safety
    /// The caller holds an aligned shared control allocation of BYTES bytes
    /// opened with OPEN_QUEUED, alive for the lifetime of the reference.
    pub unsafe fn at<'a>(control: usize) -> &'a Self {
        unsafe { &*((control + CONTROL_BYTES) as *const Self) }
    }

    /// Initialize a newly opened queue before returning it to its owner.
    pub fn initialize(&self) {
        self.tail.store(0, Ordering::Relaxed);
        self.head.store(0, Ordering::Relaxed);
        self.failed.store(0, Ordering::Release);
    }

    fn entry(&self, index: u32) -> &Entry {
        &self.entries[(index % CAPACITY) as usize]
    }

    /// Single producer. The command is just a hint to read the shared ring
    /// tail. Only consecutive hints for the same ring may share a wake.
    pub fn post(&self, tail: &mut u32, command: &[u8]) -> Result<Post, RequestError> {
        if self.failed.load(Ordering::Acquire) != 0 {
            return Err(RequestError::Transport);
        }
        if command.len() != 24 {
            return Ok(Post::Inline);
        }
        let word = |i: usize| u32::from_le_bytes(command[i * 4..i * 4 + 4].try_into().unwrap());
        if word(0) != NOTIFY || word(1) != 0 || word(5) != 0 {
            return Ok(Post::Inline);
        }
        let used = tail.wrapping_sub(self.head.load(Ordering::Acquire));
        if used > CAPACITY {
            return Err(RequestError::Protocol);
        }
        let id = u64::from(word(2)) | (u64::from(word(3)) << 32);
        let ticket = READY | u64::from(word(4));
        if used != 0 {
            let last = self.entry(tail.wrapping_sub(1));
            let old = last.ticket.load(Ordering::Relaxed);
            // Release to the consumer's swap. If it already claimed the
            // hint, its tail snapshot might miss this publication.
            if old != 0
                && last.id.load(Ordering::Relaxed) == id
                && last
                    .ticket
                    .compare_exchange(old, ticket, Ordering::Release, Ordering::Relaxed)
                    .is_ok()
            {
                return Ok(Post::Pending);
            }
        }
        if used == CAPACITY {
            return Ok(Post::Inline);
        }
        let entry = self.entry(*tail);
        entry.id.store(id, Ordering::Relaxed);
        entry.ticket.store(ticket, Ordering::Relaxed);
        *tail = tail.wrapping_add(1);
        self.tail.store(*tail, Ordering::Release);
        Ok(Post::Wake)
    }

    /// Single consumer. Limit each dispatch to one snapshot, even if the
    /// sender keeps publishing. Acknowledge only consumed entries. Never
    /// retry an ambiguous device submission or trust a shared array index.
    pub fn drain(
        &self,
        head: &mut u32,
        mut submit: impl FnMut(&[u32]) -> Result<(), RequestError>,
    ) -> Result<(), RequestError> {
        if self.failed.load(Ordering::Acquire) != 0 {
            return Err(RequestError::Transport);
        }
        let count = self.tail.load(Ordering::Acquire).wrapping_sub(*head);
        if count > CAPACITY {
            self.fail();
            return Err(RequestError::Protocol);
        }
        for _ in 0..count {
            let entry = self.entry(*head);
            let ticket = entry.ticket.swap(0, Ordering::Acquire);
            if ticket >> 32 != 1 {
                self.fail();
                return Err(RequestError::Protocol);
            }
            let id = entry.id.load(Ordering::Relaxed);
            let words = [NOTIFY, 0, id as u32, (id >> 32) as u32, ticket as u32, 0];
            submit(&words).inspect_err(|_| self.fail())?;
            *head = head.wrapping_add(1);
            self.head.store(*head, Ordering::Release);
        }
        Ok(())
    }

    pub fn fail(&self) {
        self.failed.store(1, Ordering::Release);
    }
}
