//! The transport owns BAR offsets, global resource IDs and cache classes.
//! Supervisors receive only their virtual addresses. Unmap, detach, unref
//! and guest release all precede reuse of a window by another context.
use super::*;
use alloc::collections::BTreeMap;

struct Resource {
    blob: Blob,
    slot: Option<aperture::Reservation>,
}

#[derive(Default)]
pub(super) struct Context {
    id: u32,
    loans: LoanPolicy,
    resources: BTreeMap<u32, Resource>,
    packet: Vec<u8>,
}

impl Context {
    fn encode(&mut self, words: &[u32]) {
        let bytes = core::mem::size_of_val(words);
        self.packet.resize(32 + bytes, 0);
        put32(&mut self.packet, 0, SUBMIT_3D);
        put32(&mut self.packet, 16, self.id);
        put32(&mut self.packet, 24, bytes as u32);
        for (i, &word) in words.iter().enumerate() {
            put32(&mut self.packet, 32 + i * 4, word);
        }
    }
}

pub(super) struct Device<'a> {
    pub display: &'a mut Display,
    pub aperture: &'a mut Aperture,
    pub revoked: &'a mut dyn FnMut(Word),
}

impl nanami_gpu::render::Driver for Device<'_> {
    type Context = Context;
    const SHARED_BLOBS: bool = true;
    fn context_fences(&self) -> bool {
        self.display.queue.context_fences
    }

    fn fence_events(&self) -> bool {
        self.display.queue.fence_events()
    }

    fn watch(&mut self, c: &mut Context, peer: Word) -> Result<Word, RequestError> {
        self.display.queue.watch(c.id, peer)
    }

    fn attachment(&mut self, c: &mut Context, id: u32, attach: bool) -> Result<(), RequestError> {
        // One global VirtIO resource and at most one BAR mapping. The render
        // endpoint pins the original until the final DETACH is acknowledged.
        let command = if attach { ATTACH_RESOURCE } else { DETACH_RESOURCE };
        resource(&mut self.display.queue, command, c.id, id)
    }

    fn create(&mut self, c: &mut Context, id: u32) -> Result<(), RequestError> {
        c.loans = LoanPolicy::supervised()?;
        let mut command = packet::<96>(CTX_CREATE, id);
        put32(&mut command, 24, 5);
        put32(&mut command, 28, VENUS);
        command[32..37].copy_from_slice(b"alter");
        send(&mut self.display.queue, &command)?;
        c.id = id;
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
        let id = self.display.resource_id()?;
        // Device-only allocations stay in the renderer. Do not reserve BAR
        // space, issue MAP_BLOB or lend pages for a PRIME-only resource.
        let slot = if flags & nanami_gpu::venus::render::MAPPABLE != 0 {
            Some(self.aperture.allocate(blob != 0, bytes)?)
        } else {
            None
        };
        let r = c.resources.entry(id).or_insert(Resource { blob: Blob::default(), slot });
        let queue = &mut self.display.queue;
        r.blob.attach(queue, c.id, id, blob, flags as u32, bytes)?;
        let Some(slot) = &mut r.slot else {
            return Ok((id, Pages::DeviceOnly));
        };
        self.aperture.place(slot, |slot| {
            r.blob.place(queue, slot.offset, slot.span, bytes, &mut slot.window)
        }).inspect_err(|error| {
            rt::println!(
                "[virtio-gpu] blob placement failed resource={} bytes={} flags={} error={}",
                id, bytes, flags, error
            );
        })?;
        r.blob.loan.lend(peer, &slot.window, bytes, c.loans)?;
        Ok((id, Pages::Scatter(&r.blob.loan.pages)))
    }

    fn submit(
        &mut self,
        c: &mut Context,
        words: &[u32],
        fence: Option<u32>,
    ) -> Result<(), RequestError> {
        c.encode(words);
        self.display.queue.execute_render(&c.packet, fence)
    }

    fn defer(&mut self, c: &mut Context, words: &[u32], ring: u32) -> Result<u32, RequestError> {
        c.encode(words);
        self.display.queue.defer(&c.packet, ring)
    }

    fn poll(&mut self, c: &mut Context, _closing: bool) -> Result<(u32, u32), RequestError> {
        self.display.queue.poll(c.id)
    }

    fn unref(&mut self, c: &mut Context, id: u32) -> Result<(), RequestError> {
        self.release(c, id, None)
    }

    fn unref_events(&self) -> bool { true }

    fn blob_events(&self) -> bool { true }

    fn watch_blob(&mut self, c: &mut Context, owner: Word) -> Option<Word> {
        self.display.queue.listen(c.id, owner).ok()
    }

    fn notify_blob(&mut self, c: &mut Context) {
        self.display.queue.notify_release(c.id);
    }

    fn unref_notify(&mut self, c: &mut Context, id: u32, peer: Word) -> Result<(), RequestError> {
        self.release(c, id, Some(peer))
    }

    fn close(&mut self, c: &mut Context) -> Result<(), RequestError> {
        while let Some((&id, _)) = c.resources.first_key_value() {
            self.unref(c, id)?;
        }
        if c.id != 0 {
            send(&mut self.display.queue, &packet::<24>(CTX_DESTROY, c.id))?;
            self.display.queue.unwatch(c.id);
            c.id = 0;
        }
        Ok(())
    }
}

impl Device<'_> {
    fn release(&mut self, c: &mut Context, id: u32, peer: Option<Word>) -> Result<(), RequestError> {
        let r = c
            .resources
            .get_mut(&id)
            .ok_or(RequestError::InvalidArgument)?;
        if let Some(slot) = &r.slot {
            let queue = &mut self.display.queue;
            let mut notified = false;
            let released = r.blob.release_with(queue, c.id, &slot.window, |q| {
                // No other call can reach the device until this one
                // returns. If subscription fails, reply synchronously.
                if let Some(badge) = peer.and_then(|owner| q.listen(c.id, owner).ok()) {
                    (self.revoked)(badge);
                    notified = true;
                }
            });
            if notified {
                queue.notify_release(c.id);
            }
            released?;
        } else {
            r.blob.detach(&mut self.display.queue, c.id)?;
        }
        let r = c.resources.remove(&id).ok_or(RequestError::Protocol)?;
        if let Some(slot) = r.slot {
            self.aperture.recycle(slot);
        }
        Ok(())
    }
}
