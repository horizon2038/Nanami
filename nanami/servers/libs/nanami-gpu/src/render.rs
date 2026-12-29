//! Multi-resource Venus contexts. Native codec clients and DRM supervisors
//! share discovery and physical devices. A supervisor owns only its own
//! control page and the render grants explicitly returned by this endpoint.
extern crate alloc;
use super::endpoint::{compatible, Pages};
use alloc::{collections::BTreeMap, vec::Vec};
use api::{CONTROL_BYTES, PAGE};
use core::sync::atomic::{AtomicU32, Ordering};
use nanami_runtime::{self as rt, RequestError, Word};
use nanami_uapi::gpu::{ring_notifications as rings, venus::render as api};

const MAX_CONTEXTS: usize = nanami_uapi::gpu::venus::RENDER_CONTEXTS;
const MAX_RESIDENT: usize = 2 * api::MAX_BLOB;
pub const FIRST_CONTEXT: u32 = 1 << 31;

/// The backend installs resources in its private table *before* any
/// fallible loans. Close must retain unacknowledged releases for retry.
pub trait Driver {
    type Context: Default;
    /// Attach an existing provider resource to another command context.
    /// Only providers with device-wide resource IDs can offer this.
    const SHARED_BLOBS: bool = false;
    /// The driver distinguishes work queued in software from posted DMA.
    const DRAIN_UNPOSTED: bool = false;
    const CLIENT_USAGE: bool = false;
    fn unref_events(&self) -> bool { false }
    fn blob_events(&self) -> bool { false }
    /// A control completion can share the context's fence event bit.
    /// It does not require a device timeline or consume any fence.
    fn watch_blob(&mut self, _: &mut Self::Context, _: Word) -> Option<Word> { None }
    fn notify_blob(&mut self, _: &mut Self::Context) {}
    fn usage(&self, _: &Self::Context) -> Option<nanami_uapi::gpu::renderer::ClientUsage> {
        None
    }
    fn context_fences(&self) -> bool { false }
    fn fence_events(&self) -> bool { false }
    fn watch(&mut self, _: &mut Self::Context, _: Word) -> Result<Word, RequestError> {
        Err(RequestError::Unsupported)
    }
    fn defer(&mut self, _: &mut Self::Context, _: &[u32], _: u32) -> Result<u32, RequestError> {
        Err(RequestError::Unsupported)
    }
    /// During drain or close no more submissions are accepted. The driver may fail
    /// software waits that never reached hardware. Posted DMA still
    /// requires confirmed retirement before any bit can be reclaimed.
    fn poll(&mut self, _: &mut Self::Context, _closing: bool) -> Result<(u32, u32), RequestError> {
        Err(RequestError::Unsupported)
    }
    fn attachment(&mut self, _: &mut Self::Context, _: u32, _: bool) -> Result<(), RequestError> {
        Err(RequestError::Unsupported)
    }
    fn create(&mut self, c: &mut Self::Context, id: u32) -> Result<(), RequestError>;
    fn blob<'a>(
        &mut self,
        c: &'a mut Self::Context,
        peer: Word,
        blob: u64,
        bytes: Word,
        flags: Word,
    ) -> Result<(u32, Pages<'a>), RequestError>;
    fn submit(
        &mut self,
        c: &mut Self::Context,
        words: &[u32],
        fence: Option<u32>,
    ) -> Result<(), RequestError>;
    fn unref(&mut self, c: &mut Self::Context, id: u32) -> Result<(), RequestError>;
    /// Only a validated owner without live imports may get an early
    /// reply. Any later failure must leave the context sealed for cleanup.
    fn unref_notify(&mut self, c: &mut Self::Context, id: u32, _peer: Word) -> Result<(), RequestError> {
        self.unref(c, id)
    }
    fn close(&mut self, c: &mut Self::Context) -> Result<(), RequestError>;
}

struct Resource {
    bytes: Word,
    shareable: bool,
    imports: usize,
}

#[derive(Clone, Copy)]
struct BlobRequest {
    id: u64,
    bytes: Word,
    flags: Word,
    pages: Word,
}

struct QueuedBlob {
    request: BlobRequest,
    result: Option<Result<u32, RequestError>>,
}

#[derive(Default)]
struct Slot<C> {
    driver: C,
    owner: Word,
    control: Word,
    ring_head: Option<u32>,
    blob: Option<QueuedBlob>,
    resident: Word,
    resources: BTreeMap<u32, Resource>,
    // Each attachment pins an original resource. No imports of imports.
    attachments: BTreeMap<u32, u32>,
    pending: u32,
    // A completed producer can still own mappings and exported buffers.
    // Only CLOSE transfers responsibility for those to the reaper.
    draining: bool,
    closing: bool,
    failed: bool,
}

impl<C> Slot<C> {
    fn control_bytes(&self) -> usize {
        if self.ring_head.is_some() { rings::BYTES } else { CONTROL_BYTES }
    }

    fn create_blob(
        &mut self, driver: &mut impl Driver<Context = C>, request: BlobRequest,
    ) -> Result<u32, RequestError> {
        self.failed = true;
        let BlobRequest { id, bytes, flags, pages: count } = request;
        let (resource, pages) = driver.blob(&mut self.driver, self.owner, id, bytes, flags)?;
        if resource == 0
            || self.resources.contains_key(&resource)
            || self.attachments.contains_key(&resource)
        {
            return Err(RequestError::Protocol);
        }
        if count == 0 {
            if !matches!(pages, Pages::DeviceOnly) {
                return Err(RequestError::Protocol);
            }
        } else {
            super::endpoint::publish(self.control, CONTROL_BYTES, bytes, pages)?;
        }
        self.failed = false;
        Ok(resource)
    }

    // Only publish an ID when the owner takes the reply. Until then the
    // driver alone owns the loan, even on a bad directory or client exit.
    fn publish_blob(&mut self, request: BlobRequest, resource: u32) -> (Word, Word) {
        self.resources.insert(resource, Resource {
            bytes: request.bytes,
            shareable: request.id != 0 && request.flags & api::SHAREABLE != 0,
            imports: 0,
        });
        self.resident += request.bytes;
        (resource as Word, request.pages)
    }

    fn dispatch_notifications(&mut self, driver: &mut impl Driver<Context = C>) {
        if self.control == 0 || self.closing {
            return;
        }
        // QUEUE_BLOB drained earlier ring kicks before accepting the
        // request. Service it once, before any later kick on this slot.
        if let Some(job) = &self.blob {
            if job.result.is_none() {
                let request = job.request;
                let result = self.create_blob(driver, request);
                self.blob = Some(QueuedBlob { request, result: Some(result) });
                driver.notify_blob(&mut self.driver);
            }
        }
        let Some(head) = self.ring_head.as_mut() else { return; };
        // SAFETY: only OPEN_QUEUED creates a cursor. The provider retains
        // the entire allocation until close has finished using the device.
        let queue = unsafe { rings::Queue::at(self.control) };
        if self.failed || self.draining {
            queue.fail();
            return;
        }
        if queue.drain(head, |words| driver.submit(&mut self.driver, words, None)).is_err() {
            self.failed = true;
        }
    }

    fn poll(&mut self, driver: &mut impl Driver<Context = C>) -> Result<(Word, Word), RequestError> {
        if self.pending == 0 {
            return Ok((0, 0));
        }
        let (ok, error) = driver.poll(&mut self.driver, self.draining || self.closing)?;
        if ok & error != 0 || (ok | error) & !self.pending != 0 {
            self.failed = true;
            return Err(RequestError::Protocol);
        }
        self.pending &= !(ok | error);
        self.failed |= error != 0;
        Ok((ok as Word, error as Word))
    }

    fn can_add(&self, bytes: Word) -> bool {
        self.resident + bytes <= MAX_RESIDENT
            && self.resources.len() + self.attachments.len() < api::MAX_RESOURCES
    }

    fn contains(&self, resource: u32) -> bool {
        self.resources.contains_key(&resource) || self.attachments.contains_key(&resource)
    }
}

pub struct Server<C> {
    slots: BTreeMap<u32, Slot<C>>,
    ring_notifications: bool,
    next: u32,
    caps: Vec<u8>,
    // Only one call at a time can borrow a given hardware queue. The
    // snapshot is reused and never handed to the untrusted peer.
    words: Vec<u32>,
}

impl<C: Default> Server<C> {
    pub fn new(caps: &[u8]) -> Self {
        Self {
            slots: BTreeMap::new(),
            ring_notifications: false,
            next: FIRST_CONTEXT,
            caps: if caps.len() <= PAGE && compatible(caps) {
                caps.to_vec()
            } else {
                Vec::new()
            },
            words: Vec::new(),
        }
    }

    pub fn idle(&self) -> bool {
        self.slots.is_empty()
    }

    /// Opt in only from a service loop that handles RING_EVENT on its
    /// native notification port for the lifetime of the provider.
    pub fn enable_ring_notifications(&mut self) {
        self.ring_notifications = true;
    }

    /// One bounded snapshot per context. No notification carries authority,
    /// an address, a ring command or evidence of completion.
    pub fn dispatch_notifications(&mut self, driver: &mut impl Driver<Context = C>) {
        for slot in self.slots.values_mut() {
            slot.dispatch_notifications(driver);
        }
    }

    /// A provider-wide failure may come from another supervisor or a
    /// native client. Prompt one poll per blocked context. This is only
    /// a wakeup, never evidence that DMA or any ticket has retired.
    pub fn wake_pending(&mut self, mut wake: impl FnMut(&mut C)) {
        for slot in self.slots.values_mut() {
            if slot.pending != 0 {
                wake(&mut slot.driver);
            }
        }
    }

    fn attach<D: Driver<Context = C>>(
        &mut self, driver: &mut D, peer: Word, dst: u32, src: Word, resource: Word,
    ) -> Result<(), RequestError> {
        if !D::SHARED_BLOBS {
            return Err(RequestError::Unsupported);
        }
        let src = u32::try_from(src).map_err(|_| RequestError::InvalidArgument)?;
        let resource = u32::try_from(resource).map_err(|_| RequestError::InvalidArgument)?;
        let target = &self.slots[&dst];
        let room = MAX_RESIDENT - target.resident;
        if !target.can_add(0) || target.contains(resource) {
            return Err(RequestError::InvalidArgument);
        }
        let origin = self.slots.get_mut(&src).ok_or(RequestError::InvalidArgument)?;
        if origin.owner != peer || origin.failed || origin.closing || src == dst {
            return Err(RequestError::Status(rt::OS_RESPONSE_PERMISSION_DENIED));
        }
        let grant = origin.resources.get_mut(&resource).ok_or(RequestError::InvalidArgument)?;
        if !grant.shareable || grant.bytes > room {
            return Err(RequestError::InvalidArgument);
        }
        // Record both ends before sending. Even an ambiguous transport
        // error pins the grant until teardown confirms a detach.
        grant.imports += 1;
        let bytes = grant.bytes;
        let target = self.slots.get_mut(&dst).unwrap();
        target.attachments.insert(resource, src);
        target.resident += bytes;
        target.failed = true;
        driver.attachment(&mut target.driver, resource, true)?;
        target.failed = false;
        Ok(())
    }

    fn detach(
        &mut self, driver: &mut impl Driver<Context = C>, dst: u32, resource: u32,
    ) -> Result<(), RequestError> {
        let target = self.slots.get_mut(&dst).unwrap();
        let src = target.attachments[&resource];
        driver.attachment(&mut target.driver, resource, false)
            .inspect_err(|_| target.failed = true)?;
        // A live import prevents both source UNREF and source CLOSE.
        let grant = self.slots.get_mut(&src).unwrap().resources.get_mut(&resource).unwrap();
        grant.imports -= 1;
        let bytes = grant.bytes;
        let target = self.slots.get_mut(&dst).unwrap();
        target.attachments.remove(&resource);
        target.resident -= bytes;
        Ok(())
    }

    fn close(
        &mut self,
        driver: &mut impl Driver<Context = C>,
        id: u32,
    ) -> Result<(), RequestError> {
        let slot = self
            .slots
            .get_mut(&id)
            .ok_or(RequestError::InvalidArgument)?;
        slot.closing = true;
        // A dead supervisor cannot acknowledge its pending fences. Keep
        // its context and grants until the hardware has retired the work.
        slot.poll(driver)?;
        if slot.pending != 0 {
            return Err(RequestError::Transport);
        }
        // Drain outbound references first, including cyclic imports
        // between two contexts of a terminated supervisor.
        while let Some(&resource) = self.slots[&id].attachments.keys().next() {
            self.detach(driver, id, resource)?;
        }
        let slot = self.slots.get_mut(&id).unwrap();
        if slot.resources.values().any(|grant| grant.imports != 0) {
            return Err(RequestError::Transport);
        }
        driver.close(&mut slot.driver)?;
        if slot.control != 0 {
            rt::request_mapping_release(slot.control, slot.control_bytes())?;
        }
        self.slots.remove(&id);
        Ok(())
    }

    fn open(
        &mut self,
        driver: &mut impl Driver<Context = C>,
        peer: Word,
        queued: bool,
    ) -> Result<(Word, Word), RequestError> {
        // No process-manager traffic on command submission or buffer use.
        let mut stale = [0; MAX_CONTEXTS];
        let mut n = 0;
        for (&id, slot) in &self.slots {
            if slot.closing
                || (slot.owner != peer
                    && matches!(rt::request_process_alive(slot.owner), Ok(false)))
            {
                stale[n] = id;
                n += 1;
            }
        }
        for &id in &stale[..n] {
            let _ = self.close(driver, id);
        }
        if self.slots.len() >= MAX_CONTEXTS {
            return Err(RequestError::Unsupported);
        }
        let id = self.next;
        self.next = id.checked_add(1).ok_or(RequestError::Unsupported)?;
        let slot = self.slots.entry(id).or_default();
        slot.owner = peer;
        let result = (|| {
            driver.create(&mut slot.driver, id)?;
            slot.ring_head = queued.then_some(0);
            let (local, remote) = rt::request_shared_memory(peer, slot.control_bytes())?;
            slot.control = local;
            if queued {
                // SAFETY: this is a fresh rings::BYTES allocation.
                unsafe { rings::Queue::at(local) }.initialize();
            }
            Ok((id as Word, remote))
        })();
        if result.is_err() {
            let _ = self.close(driver, id);
        }
        result
    }

    pub fn request<D: Driver<Context = C>>(
        &mut self,
        driver: &mut D,
        peer: Word,
        [op, handle, value, size]: [Word; 4],
    ) -> Result<(Word, Word), RequestError> {
        if peer == 0 || self.caps.is_empty() {
            return Err(RequestError::Unsupported);
        }
        if matches!(op, api::OPEN | api::OPEN_QUEUED | api::CAPS | api::FEATURES) {
            if [handle, value, size] != [0; 3] {
                return Err(RequestError::InvalidArgument);
            }
            if matches!(op, api::OPEN | api::OPEN_QUEUED) {
                let queued = op == api::OPEN_QUEUED;
                if queued && !self.ring_notifications {
                    return Err(RequestError::Unsupported);
                }
                return self.open(driver, peer, queued);
            }
            if op == api::FEATURES {
                let mut bits = if D::SHARED_BLOBS { api::SHARED_BLOBS } else { 0 };
                if D::CLIENT_USAGE { bits |= api::CLIENT_USAGE; }
                if driver.unref_events() { bits |= api::UNREF_EVENTS; }
                if self.ring_notifications {
                    bits |= api::RING_NOTIFICATIONS;
                    if driver.blob_events() { bits |= api::BLOB_EVENTS; }
                }
                if driver.context_fences() {
                    bits |= api::CONTEXT_FENCES;
                    if driver.fence_events() { bits |= api::FENCE_EVENTS; }
                    if D::DRAIN_UNPOSTED { bits |= api::DRAIN_UNPOSTED; }
                }
                return Ok((bits, 0));
            }
            let (local, remote) = rt::request_shared_memory(peer, PAGE)?;
            for (i, bytes) in self.caps.chunks_exact(4).enumerate() {
                let word = u32::from_le_bytes(bytes.try_into().unwrap());
                let addr = (local + i * 4) as *const AtomicU32;
                unsafe { &*addr }.store(word, Ordering::Release);
            }
            rt::request_mapping_release(local, PAGE)?;
            return Ok((remote, self.caps.len()));
        }
        let id = u32::try_from(handle).map_err(|_| RequestError::InvalidArgument)?;
        let slot = self
            .slots
            .get_mut(&id)
            .ok_or(RequestError::InvalidArgument)?;
        if slot.owner != peer {
            return Err(RequestError::Status(rt::OS_RESPONSE_PERMISSION_DENIED));
        }
        // The synchronous request can overtake the wake. Process older
        // notifications before any command using or releasing this slot.
        slot.dispatch_notifications(driver);
        if op == api::CLOSE && value == 0 && size == 0 {
            self.close(driver, id)?;
            return Ok((0, 0));
        }
        if op == api::POLL && value == 0 && size == 0 {
            return slot.poll(driver);
        }
        if op == api::DRAIN && value == 0 && size == 0 {
            if !D::DRAIN_UNPOSTED || !driver.context_fences() {
                return Err(RequestError::Unsupported);
            }
            slot.draining = true;
            return slot.poll(driver);
        }
        if op == api::TAKE_BLOB && value == 0 && size == 0 && !slot.closing {
            let job = slot.blob.take().ok_or(RequestError::InvalidArgument)?;
            let resource = job.result.ok_or(RequestError::Protocol)??;
            if slot.failed || slot.draining { return Err(RequestError::Transport); }
            return Ok(slot.publish_blob(job.request, resource));
        }
        // Reserve the control directory and capacity until the owner
        // collects the result. Older grants can still be released.
        if slot.blob.is_some() && op != api::UNREF {
            return Err(RequestError::InvalidArgument);
        }
        if slot.closing || ((slot.failed || slot.draining) && op != api::UNREF) {
            return Err(RequestError::Transport);
        }
        match op {
            api::FLUSH_QUEUED if slot.ring_head.is_some() && value == 0 && size == 0 => {}
            api::USAGE if value == 0 && size == 0 && D::CLIENT_USAGE => {
                return driver.usage(&slot.driver).map(|stats| stats.encode())
                    .ok_or(RequestError::Unsupported);
            }
            api::WATCH if driver.context_fences() && driver.fence_events() &&
                slot.pending == 0 && value == 0 && size == 0 => {
                return driver.watch(&mut slot.driver, peer).map(|badge| (badge, 0));
            }
            api::ATTACH => self.attach(driver, peer, id, value, size)?,
            api::BLOB | api::QUEUE_BLOB => {
                let flags = size & (PAGE - 1);
                let bytes = size - flags;
                let pages = api::blob_pages(value as u64, bytes, flags)
                    .ok_or(RequestError::InvalidArgument)?;
                if !slot.can_add(bytes) {
                    return Err(RequestError::InvalidArgument);
                }
                let request = BlobRequest { id: value as u64, bytes, flags, pages };
                if op == api::QUEUE_BLOB {
                    if pages == 0 || slot.ring_head.is_none() || !driver.blob_events() {
                        return Err(RequestError::InvalidArgument);
                    }
                    let Some(badge) = driver.watch_blob(&mut slot.driver, peer) else {
                        return Ok((0, 0));
                    };
                    if !badge.is_power_of_two() || badge & api::EVENT_MASK == 0 {
                        return Err(RequestError::Protocol);
                    }
                    slot.blob = Some(QueuedBlob { request, result: None });
                    return Ok((badge, 0));
                }
                let resource = slot.create_blob(driver, request)?;
                return Ok(slot.publish_blob(request, resource));
            }
            api::SUBMIT | api::DEFER
                if value <= api::MAX_RINGS
                    && (op != api::DEFER || value > 1 && driver.context_fences())
                    && size <= api::MAX_COMMAND
                    && size % 4 == 0
                    && (value != 0 || size != 0) =>
            {
                self.words.resize(size / 4, 0);
                for (i, word) in self.words.iter_mut().enumerate() {
                    let src = (slot.control + 4 * i) as *const AtomicU32;
                    *word = unsafe { &*src }.load(Ordering::Acquire);
                }
                let ring = value.checked_sub(1).map(|v| v as u32);
                slot.failed = true;
                if op == api::DEFER {
                    let bit = driver.defer(&mut slot.driver, &self.words, ring.unwrap())?;
                    if !bit.is_power_of_two() || slot.pending & bit != 0 {
                        return Err(RequestError::Protocol);
                    }
                    slot.pending |= bit;
                    slot.failed = false;
                    return Ok((bit as Word, 0));
                }
                driver.submit(&mut slot.driver, &self.words, ring)?;
                slot.failed = false;
            }
            api::UNREF if size == 0 || (size == api::NOTIFY_UNREF && driver.unref_events()) => {
                let resource = u32::try_from(value).map_err(|_| RequestError::InvalidArgument)?;
                if slot.attachments.contains_key(&resource) {
                    self.detach(driver, id, resource)?;
                    return Ok((0, 0));
                }
                let grant = slot
                    .resources
                    .get(&resource)
                    .ok_or(RequestError::InvalidArgument)?;
                if grant.imports != 0 {
                    return Err(RequestError::Transport);
                }
                // Revocation can fail after retiring only part of the
                // resource. Keep cleanup possible, never resume execution.
                let released = if size == api::NOTIFY_UNREF {
                    driver.unref_notify(&mut slot.driver, resource, peer)
                } else {
                    driver.unref(&mut slot.driver, resource)
                };
                released.inspect_err(|_| slot.failed = true)?;
                slot.resident -= grant.bytes;
                slot.resources.remove(&resource);
            }
            _ => return Err(RequestError::InvalidArgument),
        }
        Ok((0, 0))
    }
}
