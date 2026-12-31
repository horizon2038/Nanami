//! Private Intel implementation of the same multi-blob supervisor protocol
//! used by virtio-gpu. Stream resources and GPU allocations never alias.
use super::*;
use crate::softpin::{BufferPool, GpuBuffer};
use alloc::collections::BTreeMap;
use nanami_gpu::venus::{render as api, RENDER_CONTEXTS};

// Slots 64..80 belong to the graphics resource waiters. These aliases
// are for notifications to authenticated render supervisors only.
const EVENT_SLOTS: Word = 80;

// Render resources use device-wide monotonic names. The protocol
// endpoint authenticates both supervisor slots before attachment.
#[derive(Default)]
pub(super) struct Registry {
    next: u32,
    entries: BTreeMap<u32, crate::mesa::Grant>,
    listeners: [bool; RENDER_CONTEXTS],
}


#[derive(Default)]
struct Resource {
    blob: u64,
    local: Word,
    bytes: Word,
    loan: Loan,
    stream: Option<Rc<GpuBuffer>>,
    attached: bool,
    pin: Option<Mapping>,
    released: Rc<Release>,
}

impl Resource {
    fn revoke(&mut self) -> Result<(), RequestError> {
        self.loan.revoke()?;
        if self.pin.is_some() || self.stream.is_some() {
            loan::confirm(self.pin.as_ref(), self.local, self.bytes)?;
        }
        Ok(())
    }

    fn released(&self) -> bool {
        self.blob == 0 || self.local == 0 || self.released.get() == Some((self.local, self.bytes))
    }
}

#[derive(Default)]
pub(super) struct Context {
    id: u32,
    renderer: *mut c_void,
    producer: linked::Session,
    resources: BTreeMap<u32, Resource>,
    listener: Option<usize>,
    pending: u32,
    notified: bool,
}

impl Context {
    pub(super) fn notify(&mut self) {
        if let Some(index) = self.listener.filter(|_| !self.notified) {
            let port = rt::ipc::process_slot_descriptor(EVENT_SLOTS + index);
            self.notified = rt::ipc::notification_notify(port).is_ok();
        }
    }
}

pub(super) struct Device<'a, E> {
    pub vm: &'a mut Resident<E>,
    pub driver: linked::Driver<'a>,
    pub streams: &'a Rc<BufferPool>,
    pub grants: &'a mut Registry,
}

// Only synchronous submissions use this private cookie. Deferred
// completions stay in the renderer until the supervisor polls them.
extern "C" fn retire(id: u32, ring: u32, cookie: u64) {
    let ack = unsafe { &*(cookie as *const Cell<Option<(u32, u32)>>) };
    ack.set(Some((id, ring)));
}

enum Completion {
    None,
    Immediate(u32),
    Deferred(u32),
}

impl<E: Engine> Device<'_, E> {
    fn send(
        &mut self,
        c: &mut Context,
        words: &[u32],
        completion: Completion,
    ) -> Result<u32, RequestError> {
        let renderer = c.renderer;
        if matches!(completion, Completion::Deferred(_)) && c.pending == u32::MAX {
            return Err(RequestError::Unsupported);
        }
        let wake = c.listener.filter(|_| !c.notified);
        let (bit, ready) = c.producer.call(self.vm, self.driver, || unsafe {
            if !words.is_empty()
                && !(self.driver.ops.nn_vkr_submit)(renderer, words.as_ptr(), core::mem::size_of_val(words))
            {
                return Err(RequestError::Protocol);
            }
            let bit = match completion {
                Completion::None => 0,
                Completion::Immediate(ring) => {
                    let ack = Cell::new(None::<(u32, u32)>);
                    if !(self.driver.ops.nn_vkr_fence)(renderer, ring, ptr::from_ref(&ack) as u64)
                        || ack.get() != Some((c.id, ring))
                    {
                        return Err(RequestError::Protocol);
                    }
                    0
                }
                Completion::Deferred(ring) => {
                    let bit = (self.driver.ops.nn_vkr_defer)(renderer, ring);
                    if !bit.is_power_of_two() || c.pending & bit != 0 {
                        return Err(RequestError::Protocol);
                    }
                    bit
                }
            };
            // A host signal in an ordinary SUBMIT may release older
            // work. Peek in the same producer invocation, without
            // dropping its ticket or creating a second IPC round trip.
            let ready = wake.is_some() && (c.pending | bit) != 0
                && (self.driver.ops.nn_vkr_poll)(renderer, false, false) != 0;
            Ok((bit, ready))
        })??;
        c.pending |= bit;
        if ready {
            c.notify();
        }
        Ok(bit)
    }
}

impl<E: Engine> nanami_gpu::render::Driver for Device<'_, E> {
    type Context = Context;
    const SHARED_BLOBS: bool = true;
    const DRAIN_UNPOSTED: bool = true;
    const CLIENT_USAGE: bool = E::CLIENT_USAGE;

    fn usage(&self, c: &Context) -> Option<nanami_uapi::gpu::renderer::ClientUsage> {
        c.producer.usage(self.vm)
    }

    fn blob_events(&self) -> bool { true }

    fn watch_blob(&mut self, c: &mut Context, owner: Word) -> Option<Word> {
        self.watch(c, owner).ok()
    }

    fn notify_blob(&mut self, c: &mut Context) {
        // A previous fence hint may already be consumed. The blob needs
        // its own wakeup and must not suppress a later fence notification.
        if let Some(index) = c.listener {
            let port = rt::ipc::process_slot_descriptor(EVENT_SLOTS + index);
            let _ = rt::ipc::notification_notify(port);
        }
    }

    fn context_fences(&self) -> bool { true }
    fn fence_events(&self) -> bool { true }

    fn watch(&mut self, c: &mut Context, owner: Word) -> Result<Word, RequestError> {
        if let Some(index) = c.listener {
            return Ok(api::FIRST_EVENT << index);
        }
        let index = self.grants.listeners.iter().position(|&busy| !busy)
            .ok_or(RequestError::Unsupported)?;
        let badge = api::FIRST_EVENT << index;
        rt::request_notification_port_copy(owner, rt::PROCESS_SLOT_NOTIFICATION, EVENT_SLOTS + index, badge)?;
        self.grants.listeners[index] = true;
        c.listener = Some(index);
        Ok(badge)
    }

    fn defer(&mut self, c: &mut Context, words: &[u32], ring: u32) -> Result<u32, RequestError> {
        self.send(c, words, Completion::Deferred(ring))
    }

    fn poll(&mut self, c: &mut Context, closing: bool) -> Result<(u32, u32), RequestError> {
        if self.vm.lost() {
            return Err(RequestError::Transport);
        }
        if c.producer.aborted() {
            // Acknowledged reset. Fail, never signal, every outstanding
            // bit so close can release this session and its imports.
            c.notified = false;
            return Ok((0, core::mem::take(&mut c.pending)));
        }
        let renderer = c.renderer;
        let result = c.producer.call(self.vm, self.driver, || unsafe {
            (self.driver.ops.nn_vkr_poll)(renderer, true, closing)
        })?;
        let (ok, failed) = (result as u32, (result >> 32) as u32);
        c.pending &= !(ok | failed);
        c.notified = false;
        Ok((ok, failed))
    }

    fn attachment(&mut self, c: &mut Context, id: u32, attach: bool) -> Result<(), RequestError> {
        let grant = self.grants.entries.get(&id).ok_or(RequestError::InvalidArgument)?;
        c.producer.access(self.vm, |vm| {
            if attach {
                vm.authorize(id, grant)
            } else {
                vm.revoke(id);
                Ok(())
            }
        })
    }

    fn create(&mut self, c: &mut Context, id: u32) -> Result<(), RequestError> {
        c.id = id;
        c.renderer = unsafe { (self.driver.ops.nn_vkr_create)(id, retire) };
        if c.renderer.is_null() {
            return Err(RequestError::Unsupported);
        }
        Ok(())
    }

    fn blob<'a>(
        &mut self,
        c: &'a mut Context,
        peer: Word,
        blob: u64,
        bytes: Word,
        flags: Word,
    ) -> Result<(u32, Pages<'a>), RequestError> {
        use nanami_gpu::venus::render::{MAPPABLE, SHAREABLE};
        if self.vm.lost() || c.producer.aborted() {
            return Err(RequestError::Transport);
        }
        let share = flags & SHAREABLE != 0;
        if api::blob_pages(blob, bytes, flags).is_none() || (share && blob == 0) {
            return Err(RequestError::Unsupported);
        }
        self.grants.next = self.grants.next.checked_add(1).ok_or(RequestError::Unsupported)?;
        let id = self.grants.next;
        let r = c.resources.entry(id).or_default();
        r.bytes = bytes;
        r.blob = blob;
        let renderer = c.renderer;
        if blob == 0 {
            let stream = self.streams.allocate(bytes)?;
            stream.share(self.streams)?;
            r.local = stream.shared_address(self.streams)? as Word;
            r.stream = Some(stream);
            r.attached = unsafe { (self.driver.ops.nn_vkr_attach)(renderer, id, r.local as *mut u8, bytes) };
            if !r.attached {
                return Err(RequestError::Protocol);
            }
        } else if flags & MAPPABLE == 0 {
            // Only SHAREABLE can reach here. Keep the producer's complete
            // BO alive independently of VkDeviceMemory, with no CPU loan.
            let mut types = 0;
            let handle = unsafe { (self.driver.ops.nn_vkr_export_bo)(renderer, blob, bytes, &mut types) };
            let grant = c.producer.access(self.vm, |vm| {
                let grant = vm.export_device(handle, bytes, types)?;
                vm.authorize(id, &grant)?;
                Ok(grant)
            })?;
            self.grants.entries.insert(id, grant);
            return Ok((id, Pages::DeviceOnly));
        } else {
            let cookie = Rc::as_ptr(&r.released).cast_mut().cast();
            c.producer.call(self.vm, self.driver, || unsafe {
                r.local = (self.driver.ops.nn_vkr_map)(renderer, blob, bytes, unmapped, cookie) as Word;
            })?;
            if r.local == 0 {
                return Err(RequestError::InvalidArgument);
            }
            r.pin = Some(c.producer.pin(self.vm, r.local, bytes)?);
            if share {
                let types = unsafe { (self.driver.ops.nn_vkr_share_types)(renderer, blob) };
                let grant = c.producer.access(self.vm, |vm| {
                    let grant = vm.export(r.local, bytes, types)?;
                    vm.authorize(id, &grant)?;
                    Ok(grant)
                })?;
                self.grants.entries.insert(id, grant);
            }
        }
        loan::confirm(r.pin.as_ref(), r.local, bytes)?;
        let pages = r.loan.lend_buffer(peer, r.local, bytes, r.pin.as_ref(), true)?;
        Ok((id, pages))
    }

    fn submit(
        &mut self,
        c: &mut Context,
        words: &[u32],
        fence: Option<u32>,
    ) -> Result<(), RequestError> {
        if self.vm.lost() {
            return Err(RequestError::Transport);
        }
        self.send(c, words, fence.map_or(Completion::None, Completion::Immediate)).map(drop)
    }

    fn unref(&mut self, c: &mut Context, id: u32) -> Result<(), RequestError> {
        let r = c
            .resources
            .get_mut(&id)
            .ok_or(RequestError::InvalidArgument)?;
        r.revoke()?;
        let renderer = c.renderer;
        if r.attached {
            if !unsafe { (self.driver.ops.nn_vkr_detach)(renderer, id) } {
                return Err(RequestError::Protocol);
            }
            r.attached = false;
        } else if r.blob != 0 && !r.released() {
            if !c.producer.cleanup(self.vm, self.driver, || unsafe {
                (self.driver.ops.nn_vkr_unmap)(renderer, r.blob)
            })? || !r.released()
            {
                return Err(RequestError::Transport);
            }
        }
        if self.grants.entries.contains_key(&id) {
            c.producer.access(self.vm, |vm| { vm.revoke(id); Ok(()) })?;
            self.grants.entries.remove(&id);
        }
        c.resources.remove(&id);
        Ok(())
    }

    fn close(&mut self, c: &mut Context) -> Result<(), RequestError> {
        for r in c.resources.values_mut() {
            r.revoke()?;
        }
        c.producer.access(self.vm, |vm| {
            for &id in c.resources.keys() {
                if self.grants.entries.remove(&id).is_some() {
                    vm.revoke(id);
                }
            }
            Ok(())
        })?;
        // On client death destroy rings and decoder state before dropping
        // the last reference to stream memory or any release cookie.
        if !c.renderer.is_null() {
            let renderer = &mut c.renderer;
            c.producer.cleanup(self.vm, self.driver, || unsafe {
                (self.driver.ops.nn_vkr_destroy)(core::mem::replace(renderer, ptr::null_mut()));
            })?;
        }
        if !c.producer.idle() || c.resources.values().any(|r| !r.released()) {
            return Err(RequestError::Transport);
        }
        c.resources.clear();
        if let Some(index) = c.listener.take() {
            self.grants.listeners[index] = false;
        }
        Ok(())
    }
}
