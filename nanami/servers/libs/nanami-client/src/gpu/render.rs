//! A supervisor's control transport. Cloned blob leases
//! retain the context even when a DRM description closes before munmap.
extern crate alloc;
use super::{
    request,
    ring_notifications as rings,
    venus::{self, render as api},
    RequestError, Word,
};
use alloc::{rc::Rc, vec::Vec};
use core::{cell::{Cell, RefCell}, sync::atomic::{AtomicU32, AtomicU64, Ordering}};

fn valid(address: Word, bytes: Word) -> bool {
    address != 0 && address % api::PAGE == 0 && address.checked_add(bytes).is_some()
}

fn call(port: Word, args: [Word; 4]) -> Result<(Word, Word), RequestError> {
    request(port, venus::REQUEST, args, 5)
}

/// Optional capability discovery. A legacy service exposes no sharing.
pub fn features(port: Word) -> Word {
    match call(port, [api::FEATURES, 0, 0, 0]) {
        Ok((bits, 0)) => bits & (api::SHARED_BLOBS | api::CONTEXT_FENCES | api::FENCE_EVENTS
            | api::DRAIN_UNPOSTED | api::CLIENT_USAGE | api::UNREF_EVENTS
            | api::RING_NOTIFICATIONS | api::BLOB_EVENTS),
        _ => 0,
    }
}

/// # Safety
/// The port must be the trusted GPU provider. Only this client can use
/// the returned temporary page for the duration of the call.
pub unsafe fn caps(port: Word) -> Result<Vec<u8>, RequestError> {
    let (va, bytes) = call(port, [api::CAPS, 0, 0, 0])?;
    if !valid(va, api::PAGE) {
        return Err(RequestError::Protocol);
    }
    let mut data = Vec::new();
    if bytes > 0 && bytes <= api::PAGE && bytes % 4 == 0 {
        data.reserve_exact(bytes);
        for i in 0..bytes / 4 {
            let src = unsafe { &*(va as *const AtomicU32).add(i) };
            data.extend_from_slice(&src.load(Ordering::Acquire).to_le_bytes());
        }
    }
    nanami_runtime::request_mapping_release(va, api::PAGE)?;
    if data.is_empty() {
        return Err(RequestError::Protocol);
    }
    Ok(data)
}

pub struct Context {
    port: Word,
    id: Word,
    control: Word,
    release: Option<Rc<Cell<Word>>>,
    ring_tail: Option<Cell<u32>>,
    pending: RefCell<Option<PendingBlob>>,
}

struct PendingBlob {
    expected: Word,
    pages: Vec<Word>,
    shareable: bool,
}

pub struct Blob {
    context: Rc<Context>,
    id: u32,
    shareable: bool,
    mappable: bool,
}

impl Blob {
    pub fn mappable(&self) -> bool {
        self.mappable
    }
    pub fn resource(&self) -> u32 {
        self.id
    }
    pub fn origin(&self) -> Option<Word> {
        self.shareable.then_some(self.context.id)
    }
}

impl Context {
    /// Bind the existing provider resource. The supervisor keeps the
    /// original lease alive until this attachment has been released.
    /// A re-import on the exporting context needs no second UNREF.
    pub fn attach(self: &Rc<Self>, origin: Word, id: u32) -> Result<Option<Blob>, RequestError> {
        if origin == 0 || id == 0 {
            return Err(RequestError::InvalidArgument);
        }
        if origin == self.id {
            return Ok(None);
        }
        call(self.port, [api::ATTACH, self.id, origin, id as Word])?;
        // Attachments use the original lease. They never grant new pages.
        Ok(Some(Blob { context: self.clone(), id, shareable: false, mappable: false }))
    }
    /// # Safety
    /// A trusted GPU service owns the other end of the port. Reserve the
    /// slot and leave the mapping untouched up to the last blob release.
    pub unsafe fn open(port: Word) -> Result<Rc<Self>, RequestError> {
        unsafe { Self::open_with_release(port, None) }
    }

    /// With UNREF_EVENTS, all contexts on one service can share the
    /// outstanding notification bit. The service accepts one call at a
    /// time, so a new reply supersedes any earlier hint.
    ///
    /// # Safety
    /// As for open. Supply a cell only after negotiating UNREF_EVENTS.
    pub unsafe fn open_with_release(port: Word, release: Option<Rc<Cell<Word>>>) -> Result<Rc<Self>, RequestError> {
        unsafe { Self::open_supervised(port, release, false) }
    }

    /// # Safety
    /// As for open_with_release. Request a queue only after negotiating
    /// RING_NOTIFICATIONS and obtaining the provider's wake capability.
    pub unsafe fn open_supervised(
        port: Word,
        release: Option<Rc<Cell<Word>>>,
        queued: bool,
    ) -> Result<Rc<Self>, RequestError> {
        let op = if queued { api::OPEN_QUEUED } else { api::OPEN };
        let (id, control) = call(port, [op, 0, 0, 0])?;
        let bytes = if queued { rings::BYTES } else { api::CONTROL_BYTES };
        if id == 0 || !valid(control, bytes) {
            if id != 0 {
                let _ = call(port, [api::CLOSE, id, 0, 0]);
            }
            return Err(RequestError::Protocol);
        }
        Ok(Rc::new(Self {
            port, id, control, release, ring_tail: queued.then(Cell::default),
            pending: RefCell::new(None),
        }))
    }

    fn control_bytes(&self) -> usize {
        if self.ring_tail.is_some() { rings::BYTES } else { api::CONTROL_BYTES }
    }

    /// Submit a reply-free command without any fence or resource references.
    /// Full queues, other commands and legacy contexts use ordinary SUBMIT.
    pub fn submit_unfenced(
        &self, command: &[u8], wake: impl FnOnce() -> Result<(), RequestError>,
    ) -> Result<(), RequestError> {
        if self.pending.borrow().is_some() {
            return Err(RequestError::InvalidArgument);
        }
        if let Some(cursor) = self.ring_tail.as_ref() {
            let mut tail = cursor.get();
            // SAFETY: OPEN_QUEUED returned a checked, dedicated mapping
            // held by this context until the last reference is dropped.
            let queue = unsafe { rings::Queue::at(self.control) };
            match queue.post(&mut tail, command)? {
                rings::Post::Inline => {}
                rings::Post::Pending => return Ok(()),
                rings::Post::Wake => {
                    cursor.set(tail);
                    if wake().is_err() {
                        // The provider may already have seen the new tail.
                        // Synchronize without posting the same entry twice.
                        call(self.port, [api::FLUSH_QUEUED, self.id, 0, 0])?;
                    }
                    return Ok(());
                }
            }
        }
        self.submit(command, None)
    }

    pub fn submit(&self, command: &[u8], ring: Option<u32>) -> Result<(), RequestError> {
        self.send(api::SUBMIT, command, ring).map(|_| ())
    }

    /// Keep this context and all referenced resources alive until poll
    /// returns this bit in either set.
    pub fn defer(&self, command: &[u8], ring: u32) -> Result<u32, RequestError> {
        let (bit, reserved) = self.send(api::DEFER, command, Some(ring))?;
        if reserved != 0 || !bit.is_power_of_two() || bit > u32::MAX as Word {
            return Err(RequestError::Protocol);
        }
        Ok(bit as u32)
    }

    pub fn usage(&self) -> Result<super::renderer::ClientUsage, RequestError> {
        let (counts, ns) = call(self.port, [api::USAGE, self.id, 0, 0])?;
        super::renderer::ClientUsage::decode(counts, ns).ok_or(RequestError::Protocol)
    }

    pub fn watch(&self) -> Result<Word, RequestError> {
        let (badge, reserved) = call(self.port, [api::WATCH, self.id, 0, 0])?;
        if reserved != 0 || !badge.is_power_of_two() || badge & !api::EVENT_MASK != 0 {
            return Err(RequestError::Protocol);
        }
        Ok(badge)
    }

    pub fn poll(&self) -> Result<(u32, u32), RequestError> {
        self.completions(api::POLL)
    }

    /// Terminal poll after the last submitting description has closed.
    /// Continue to hold the context and its leases for all outstanding bits.
    pub fn drain(&self) -> Result<(u32, u32), RequestError> {
        self.completions(api::DRAIN)
    }

    fn completions(&self, op: Word) -> Result<(u32, u32), RequestError> {
        let (ok, error) = call(self.port, [op, self.id, 0, 0])?;
        if ok & error != 0 || (ok | error) > u32::MAX as Word {
            return Err(RequestError::Protocol);
        }
        Ok((ok as u32, error as u32))
    }

    fn send(&self, op: Word, command: &[u8], ring: Option<u32>) -> Result<(Word, Word), RequestError> {
        if self.pending.borrow().is_some()
            || command.len() > api::MAX_COMMAND
            || command.len() % 4 != 0
            || (command.is_empty() && ring.is_none())
            || ring.is_some_and(|i| i as Word >= api::MAX_RINGS)
        {
            return Err(RequestError::InvalidArgument);
        }
        for (i, bytes) in command.chunks_exact(4).enumerate() {
            let dst = unsafe { &*(self.control as *const AtomicU32).add(i) };
            dst.store(
                u32::from_le_bytes(bytes.try_into().unwrap()),
                Ordering::Release,
            );
        }
        call(
            self.port,
            [
                op,
                self.id,
                ring.map_or(0, |i| i as Word + 1),
                command.len(),
            ],
        )
    }

    /// # Safety
    /// Do not release the Blob while any local or supervised user still
    /// accesses the returned VAs. Never supply them to ordinary RAM release.
    pub unsafe fn blob(
        self: &Rc<Self>,
        blob: u64,
        bytes: Word,
        flags: u32,
    ) -> Result<(Blob, Vec<Word>), RequestError> {
        let request = self.reserve_blob(blob, bytes, flags)?;
        let reply = call(self.port, [api::BLOB, self.id, blob as Word, bytes | flags as Word])?;
        self.read_blob(request, reply)
    }

    fn reserve_blob(&self, blob: u64, bytes: Word, flags: u32) -> Result<PendingBlob, RequestError> {
        if self.pending.borrow().is_some() {
            return Err(RequestError::InvalidArgument);
        }
        let expected = api::blob_pages(blob, bytes, flags as Word)
            .ok_or(RequestError::InvalidArgument)?;
        let mut pages = Vec::new();
        pages.try_reserve_exact(expected).map_err(|_| RequestError::Unsupported)?;
        let shareable = blob != 0 && flags as Word & api::SHAREABLE != 0;
        Ok(PendingBlob { expected, pages, shareable })
    }

    /// Reserve the directory until take_blob. Only None permits synchronous
    /// fallback. On Some, kick RING_EVENT and take the reply even if the kick
    /// fails. Never resubmit after an ambiguous transport failure.
    pub fn queue_blob(
        &self, blob: u64, bytes: Word, flags: u32,
    ) -> Result<Option<Word>, RequestError> {
        let request = self.reserve_blob(blob, bytes, flags)?;
        if self.ring_tail.is_none() || request.expected == 0 {
            return Ok(None);
        }
        *self.pending.borrow_mut() = Some(request);
        let reply = call(self.port, [api::QUEUE_BLOB, self.id, blob as Word, bytes | flags as Word])?;
        match reply {
            (0, 0) => {
                self.pending.borrow_mut().take();
                Ok(None)
            }
            (badge, 0) if badge.is_power_of_two() && badge & api::EVENT_MASK != 0 => Ok(Some(badge)),
            _ => Err(RequestError::Protocol),
        }
    }

    /// Collect the allocation, waiting at the provider if necessary. A
    /// notification alone never authorizes a read of the control directory.
    ///
    /// # Safety
    /// The returned grant has the same lifetime requirements as `blob`.
    pub unsafe fn take_blob(self: &Rc<Self>) -> Result<(Blob, Vec<Word>), RequestError> {
        let mut pending = self.pending.borrow_mut();
        if pending.is_none() { return Err(RequestError::InvalidArgument); }
        let reply = call(self.port, [api::TAKE_BLOB, self.id, 0, 0])?;
        self.read_blob(pending.take().unwrap(), reply)
    }

    fn read_blob(
        self: &Rc<Self>, request: PendingBlob, (resource, count): (Word, Word),
    ) -> Result<(Blob, Vec<Word>), RequestError> {
        let PendingBlob { expected, mut pages, shareable } = request;
        let id = u32::try_from(resource).map_err(|_| RequestError::Protocol)?;
        if id == 0 {
            return Err(RequestError::Protocol);
        }
        let lease = Blob {
            context: self.clone(),
            id,
            shareable,
            mappable: expected != 0,
        };
        if count != expected {
            return Err(RequestError::Protocol);
        }
        for i in 0..count {
            let src = unsafe { &*(self.control as *const AtomicU64).add(i) };
            let address = src.load(Ordering::Acquire) as Word;
            if !valid(address, api::PAGE)
                || (self.control..self.control + self.control_bytes()).contains(&address)
            {
                return Err(RequestError::Protocol);
            }
            pages.push(address);
        }
        Ok((lease, pages))
    }
}

impl Drop for Blob {
    fn drop(&mut self) {
        // A failed UNREF remains on the service's ledger for CLOSE.
        let c = &self.context;
        let events = c.release.as_ref().filter(|_| self.mappable);
        let flags = if events.is_some() { api::NOTIFY_UNREF } else { 0 };
        let result = call(c.port, [api::UNREF, c.id, self.id as Word, flags]);
        if let (Some(signal), Ok((badge, 0))) = (events, result) {
            if badge == 0 || (badge.is_power_of_two() && badge & api::EVENT_MASK != 0) {
                signal.set(badge);
            }
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        let _ = call(self.port, [api::CLOSE, self.id, 0, 0]);
        let _ = nanami_runtime::request_mapping_release(self.control, self.control_bytes());
    }
}
