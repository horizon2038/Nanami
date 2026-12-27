//! Shared Venus service. The device owns all resource and page identities.
//! A failed teardown keeps its slot until every revocation is acknowledged.
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use nanami_runtime::{self as rt, RequestError, Word};
use nanami_uapi::{alter::venus as codec, gpu::venus as api};

const PAGE: usize = codec::PAGE;
pub const SLOTS: usize = api::NATIVE_CONTEXTS;
pub const STREAM: usize = 2 * PAGE;
pub const STAGING: usize = codec::MAX_EXPORT_PAGES * PAGE;

pub struct Stream {
    pub resource: u32,
    pub ring: Word,
    pub reply: Word,
}

pub enum Pages<'a> {
    /// The resource can be attached to a GPU context but has no CPU loan.
    DeviceOnly,
    Linear(Word),
    Scatter(&'a [Word]),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Owner,
    Consumer,
}

/// One set of resources per slot. Operations must retain partial progress
/// on error so that revoke and close can be retried without recreating caps.
pub trait Driver {
    type Context: Default;
    fn usage(&self, _: &Self::Context) -> Option<nanami_uapi::gpu::renderer::ClientUsage> {
        None
    }
    fn open(
        &mut self,
        c: &mut Self::Context,
        slot: usize,
        id: u32,
        owner: Word,
    ) -> Result<Stream, RequestError>;
    fn submit(&mut self, c: &mut Self::Context, command: &[u32]) -> Result<(), RequestError>;
    fn export(&mut self, c: &mut Self::Context, blob: u64, bytes: Word)
        -> Result<(), RequestError>;
    fn lend<'a>(
        &mut self,
        c: &'a mut Self::Context,
        role: Role,
        peer: Word,
        bytes: Word,
    ) -> Result<Pages<'a>, RequestError>;
    fn revoke(&mut self, c: &mut Self::Context, role: Role) -> Result<(), RequestError>;
    fn close(&mut self, c: &mut Self::Context) -> Result<(), RequestError>;
}

fn store(page: Word, offset: usize, value: Word) {
    // Only the trusted provider's local mapping can be used as a pointer.
    unsafe { &*((page + offset) as *const AtomicU64) }.store(value as u64, Ordering::Release);
}

fn valid(va: Word) -> bool {
    va != 0 && va % PAGE == 0 && va.checked_add(PAGE).is_some()
}

pub(super) fn publish(
    dst: Word,
    capacity: Word,
    bytes: Word,
    pages: Pages<'_>,
) -> Result<(), RequestError> {
    let n = bytes / PAGE;
    if n == 0 || bytes % PAGE != 0 || n > capacity / 8 {
        return Err(RequestError::Protocol);
    }
    for i in 0..n {
        let address = match pages {
            Pages::Linear(base) => base.checked_add(i * PAGE),
            Pages::Scatter(array) if array.len() == n => array.get(i).copied(),
            _ => None,
        }
        .filter(|&a| valid(a))
        .ok_or(RequestError::Protocol)?;
        store(dst, i * 8, address);
    }
    Ok(())
}

#[derive(Default)]
struct Session {
    id: u32,
    owner: Word,
    control: Word,
    bytes: Word,
    grant: Word,
    consumer: Word,
    revoking: bool,
    closing: bool,
}

#[derive(Default)]
struct Slot<C> {
    context: C,
    session: Session,
}

impl<C: Default> Slot<C> {
    fn close(&mut self, driver: &mut impl Driver<Context = C>) -> Result<(), RequestError> {
        let s = &mut self.session;
        s.closing = true;
        s.grant = 0;
        driver.revoke(&mut self.context, Role::Owner)?;
        // Keep the backing pinned if the publisher dies mid-frame.
        if s.revoking {
            driver.revoke(&mut self.context, Role::Consumer)?;
            s.revoking = false;
            s.consumer = 0;
        } else if s.consumer != 0 {
            return Ok(());
        }
        driver.close(&mut self.context)?;
        if s.control != 0 {
            rt::request_mapping_release(s.control, PAGE)?;
        }
        *s = Session::default();
        Ok(())
    }

    fn release(&mut self, driver: &mut impl Driver<Context = C>) -> Result<(), RequestError> {
        // On failed import the peer never acquired a directory and will
        // never send RELEASE. Admission can retry just this revocation
        // without disturbing a live consumer of a published directory.
        self.session.revoking = true;
        driver.revoke(&mut self.context, Role::Consumer)?;
        self.session.revoking = false;
        self.session.consumer = 0;
        if self.session.closing {
            self.close(driver)?;
        }
        Ok(())
    }

    fn import(
        &mut self,
        driver: &mut impl Driver<Context = C>,
        peer: Word,
        bytes: Word,
    ) -> Result<(Word, Word), RequestError> {
        let s = &mut self.session;
        if s.grant != peer || s.closing || s.consumer != 0 || bytes != s.bytes || bytes == 0 {
            return Err(RequestError::InvalidArgument);
        }
        s.grant = 0;
        s.consumer = peer;
        let result = (|| {
            let pages = driver.lend(&mut self.context, Role::Consumer, peer, bytes)?;
            // The producer must not choose the addresses the importer reads.
            let (local, remote) = rt::request_shared_memory(peer, PAGE)?;
            let published = publish(local, PAGE, bytes, pages);
            rt::request_mapping_release(local, PAGE)?;
            published?;
            Ok((remote, bytes / PAGE))
        })();
        if result.is_err() && self.release(driver).is_err() {
            self.session.closing = true;
        }
        result
    }
}

#[derive(Default)]
pub struct Server<C> {
    slots: [Slot<C>; SLOTS],
    next: u32,
    extensions: [u32; codec::EXTENSION_WORDS],
    count: usize,
}

/// The direct codec requires blob zero, no guest VRAM, and permission
/// to issue vkWaitForFences. Reject incompatible single-threaded hosts.
pub fn compatible(caps: &[u8]) -> bool {
    const ALLOW_WAIT: usize = 20 + codec::EXTENSION_BYTES;
    const GUEST_VRAM: usize = ALLOW_WAIT + 8;
    let read = |i| u32::from_le_bytes(caps[i..i + 4].try_into().unwrap());
    caps.len() >= ALLOW_WAIT + 4
        && caps.len() % 4 == 0
        && read(0) == 1
        && read(4) >> 22 == 1
        && read(8) >= 1
        && read(12) >= 2
        && read(16) == 1
        && read(ALLOW_WAIT) == 1
        && (caps.len() < GUEST_VRAM + 4 || read(GUEST_VRAM) == 0)
}

impl<C: Default> Server<C> {
    pub fn new(caps: &[u8], count: usize) -> Self {
        let mut server = Self::default();
        if compatible(caps) {
            server.count = count.min(SLOTS);
            if caps[20] & 1 != 0 {
                for (dst, word) in server.extensions.iter_mut().zip(caps[20..].chunks_exact(4)) {
                    *dst = u32::from_le_bytes(word.try_into().unwrap());
                }
            }
        }
        server
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn idle(&self) -> bool {
        self.slots.iter().all(|slot| slot.session.owner == 0)
    }

    fn open(
        &mut self,
        driver: &mut impl Driver<Context = C>,
        owner: Word,
    ) -> Result<(Word, Word), RequestError> {
        // Check liveness only on admission, never on the command path.
        for slot in &mut self.slots[..self.count] {
            if slot.session.owner == 0 {
                continue;
            }
            if slot.session.revoking
                || (slot.session.consumer != 0
                    && matches!(rt::request_process_alive(slot.session.consumer), Ok(false)))
            {
                let _ = slot.release(driver);
            }
            if slot.session.owner != 0
                && (slot.session.closing
                    || matches!(rt::request_process_alive(slot.session.owner), Ok(false)))
            {
                let _ = slot.close(driver);
            }
        }
        let (index, slot) = self.slots[..self.count]
            .iter_mut()
            .enumerate()
            .find(|(_, slot)| slot.session.owner == 0)
            .ok_or(RequestError::Unsupported)?;
        self.next = self
            .next
            .checked_add(1)
            .filter(|&id| id < super::render::FIRST_CONTEXT)
            .ok_or(RequestError::Unsupported)?;
        slot.session.owner = owner;
        slot.session.id = self.next;
        let result = (|| {
            let stream = driver.open(&mut slot.context, index, self.next, owner)?;
            if stream.resource == 0
                || !valid(stream.ring)
                || !valid(stream.reply)
                || stream.ring == stream.reply
            {
                return Err(RequestError::Protocol);
            }
            let (local, remote) = rt::request_shared_memory(owner, PAGE)?;
            slot.session.control = local;
            store(local, api::RING, stream.ring);
            store(local, api::REPLY, stream.reply);
            store(local, api::RESOURCE, stream.resource as Word);
            for (i, &word) in self.extensions.iter().enumerate() {
                let dst = (local + api::CONTROL + i * 4) as *const AtomicU32;
                unsafe { &*dst }.store(word, Ordering::Release);
            }
            Ok((self.next as Word, remote))
        })();
        if result.is_err() {
            let _ = slot.close(driver);
        }
        result
    }

    pub fn request(
        &mut self,
        driver: &mut impl Driver<Context = C>,
        peer: Word,
        [op, handle, value, bytes]: [Word; 4],
    ) -> Result<(Word, Word), RequestError> {
        if peer == 0 || self.count == 0 {
            return Err(RequestError::Unsupported);
        }
        if matches!(op, api::QUERY | api::OPEN) {
            if [handle, value, bytes] != [0; 3] {
                return Err(RequestError::InvalidArgument);
            }
            return if op == api::QUERY {
                Ok((api::VERSION, codec::MAX_CONTROL))
            } else {
                self.open(driver, peer)
            };
        }
        let slot = self.slots[..self.count]
            .iter_mut()
            .find(|slot| handle != 0 && slot.session.id as Word == handle)
            .ok_or(RequestError::InvalidArgument)?;
        let s = &mut slot.session;
        if op == api::IMPORT && s.owner == value {
            return slot.import(driver, peer, bytes);
        }
        if op == api::RELEASE && peer == s.consumer && value == 0 && bytes == 0 {
            slot.release(driver)?;
            return Ok((0, 0));
        }
        if peer != s.owner {
            return Err(RequestError::Status(rt::OS_RESPONSE_PERMISSION_DENIED));
        }
        if op == api::CLOSE && value == 0 && bytes == 0 {
            slot.close(driver)?;
            return Ok((0, 0));
        }
        if s.closing {
            return Err(RequestError::Transport);
        }
        match op {
            api::USAGE if value == 0 && bytes == 0 => {
                return driver.usage(&slot.context).map(|stats| stats.encode())
                    .ok_or(RequestError::Unsupported);
            }
            api::SUBMIT
                if value == 0 && bytes > 0 && bytes <= codec::MAX_CONTROL && bytes % 4 == 0 =>
            {
                let mut command = [0u32; codec::MAX_CONTROL / 4];
                let words = &mut command[..bytes / 4];
                for (i, word) in words.iter_mut().enumerate() {
                    let src = (s.control + api::CONTROL + 4 * i) as *const AtomicU32;
                    *word = unsafe { &*src }.load(Ordering::Acquire);
                }
                driver.submit(&mut slot.context, words)?;
            }
            api::EXPORT
                if value != 0
                    && s.bytes == 0
                    && bytes > 0
                    && bytes <= STAGING
                    && bytes % PAGE == 0 =>
            {
                s.closing = true;
                driver.export(&mut slot.context, value as u64, bytes)?;
                let pages = driver.lend(&mut slot.context, Role::Owner, peer, bytes)?;
                publish(s.control + api::CONTROL, PAGE - api::CONTROL, bytes, pages)?;
                s.bytes = bytes;
                s.closing = false;
            }
            api::GRANT
                if value != peer
                    && value != 0
                    && s.grant == 0
                    && s.consumer == 0
                    && bytes != 0
                    && bytes == s.bytes =>
            {
                s.grant = value
            }
            _ => return Err(RequestError::InvalidArgument),
        }
        Ok((0, 0))
    }
}
