//! Intel's private, resident Venus endpoint. The public client only sees
//! Venus handles and its own VAs. No BAR or softpin request crosses IPC.
use crate::{
    exec::{Engine, Mapping},
    linked,
    mesa::Resident,
};
use alloc::rc::Rc;
use core::{cell::Cell, ffi::c_void, ptr};
use nanami_gpu::endpoint::{Driver, Pages, Role, Server, Stream, SLOTS, STREAM};
use nanami_runtime::{self as rt, RequestError, Word};
#[path = "renderer/render.rs"]
mod render;


#[derive(Default)]
struct Loan {
    peer: Word,
    remote: Word,
    supervised: bool,
}

impl Loan {
    fn request(&self, local: Word, bytes: Word, revoke: Word) -> Result<Word, RequestError> {
        if self.supervised {
            rt::request_render_dma_lease(self.peer, local, bytes, revoke)
        } else {
            rt::request_dma_lease(self.peer, local, bytes, revoke)
        }
    }
    fn lend(&mut self, peer: Word, local: Word, bytes: Word) -> Result<Word, RequestError> {
        if self.peer != 0 {
            return Err(RequestError::Protocol);
        }
        self.peer = peer;
        self.remote = self.request(local, bytes, 0)?;
        Ok(self.remote)
    }

    fn revoke(&mut self, local: Word, bytes: Word) -> Result<(), RequestError> {
        if self.peer != 0 {
            if self.remote == 0 {
                // A missing acknowledgement can leave an unknown peer VA.
                rt::confirm_dma_exclusive(local, bytes)?;
            } else if let Err(error) = self.request(local, bytes, self.remote) {
                // A peer can already have dropped the alias and reused the VA.
                // Only a positive uniqueness check allows us to forget it.
                rt::confirm_dma_exclusive(local, bytes).map_err(|_| error)?;
            }
            *self = Self::default();
        }
        Ok(())
    }
}

type Release = Cell<Option<(Word, Word)>>;

struct Export {
    local: Word,
    bytes: Word,
    unmapped: Rc<Release>,
    pin: Option<Mapping>,
    owner: Loan,
    consumer: Loan,
}

unsafe extern "C" fn unmapped(cookie: *mut c_void, data: *mut u8, bytes: usize) {
    // The synchronous renderer calls back on the same thread. The cell
    // has a stable address until destroy returns, independent of mutable
    // references to the slot or a consumer still holding the BO.
    let released = unsafe { &*cookie.cast::<Release>() };
    released.set(Some((data as Word, bytes)));
}

#[derive(Default)]
pub struct Context {
    producer: linked::Session,
    renderer: *mut c_void,
    local: Word,
    stream: Loan,
    export: Option<Export>,
}

pub struct Device<'a, E> {
    pub vm: &'a mut Resident<E>,
    pub driver: linked::Driver<'a>,
}

pub struct Service {
    native: Server<Context>,
    render: nanami_gpu::render::Server<render::Context>,
    grants: render::Registry,
    streams: Rc<crate::softpin::BufferPool>,
}

impl Service {
    pub fn count(&self) -> usize {
        self.native.count()
    }
    pub fn idle(&self) -> bool {
        self.native.idle() && self.render.idle()
    }

    pub(super) fn enable_ring_notifications(&mut self) {
        self.render.enable_ring_notifications();
    }

    pub(super) fn dispatch_notifications<E: Engine>(&mut self, device: &mut Device<'_, E>) {
        let lost = device.vm.lost();
        self.render.dispatch_notifications(&mut render::Device {
            vm: device.vm,
            driver: device.driver,
            streams: &self.streams,
            grants: &mut self.grants,
        });
        if !lost && device.vm.lost() {
            self.wake_pending();
        }
    }

    pub(super) fn wake_pending(&mut self) {
        self.render.wake_pending(render::Context::notify);
    }

    pub fn request<E: Engine>(
        &mut self,
        device: &mut Device<'_, E>,
        owner: Word,
        args: [Word; 4],
    ) -> Result<(Word, Word), RequestError> {
        use nanami_gpu::venus::{self, render as api};

        // Diagnostics stay available through the outer status handler.
        // Permit revocation on a lost queue, never another import, open
        // or submit. POLL fails without consuming ambiguous completions.
        let lost = device.vm.lost();
        if lost && !matches!(args[0], venus::RELEASE | venus::CLOSE | api::UNREF | api::CLOSE) {
            return Err(RequestError::Transport);
        }
        let reply = if api::accepts(args[0]) {
            self.render.request(
                &mut render::Device {
                    vm: device.vm,
                    driver: device.driver,
                    streams: &self.streams,
                    grants: &mut self.grants,
                },
                owner,
                args,
            )
        } else {
            self.native.request(device, owner, args)
        };
        if !lost && device.vm.lost() {
            // The notifying request and every waiter see the same fault,
            // even if the Venus decoder produced a normal reply.
            self.wake_pending();
            return Err(RequestError::Transport);
        }
        reply
    }
}

pub fn server(driver: linked::Driver<'_>) -> Result<Service, RequestError> {
    let mut caps = [0u32; 64];
    let bytes = core::mem::size_of_val(&caps);
    // SAFETY: the linked function copies only when the destination fits.
    let len = unsafe { (driver.ops.nn_vkr_caps)(caps.as_mut_ptr().cast(), bytes) };
    if len > bytes {
        return Err(RequestError::Unsupported);
    }
    let caps = unsafe { core::slice::from_raw_parts(caps.as_ptr().cast(), len) };
    let server = Server::new(caps, SLOTS);
    if server.count() == 0 {
        return Err(RequestError::Unsupported);
    }
    Ok(Service {
        native: server,
        render: nanami_gpu::render::Server::new(caps),
        grants: render::Registry::default(),
        streams: crate::softpin::BufferPool::new(nanami_gpu::venus::render::MAX_BLOB),
    })
}

// This endpoint uses Vulkan fence replies. No out-of-band timeline
// requests are submitted on the direct codec route.
extern "C" fn unexpected_fence(_: u32, _: u32, _: u64) {
    crate::retain_scanout()
}

impl<E: Engine> Driver for Device<'_, E> {
    type Context = Context;

    fn usage(&self, c: &Context) -> Option<nanami_uapi::gpu::renderer::ClientUsage> {
        c.producer.usage(self.vm)
    }

    fn open(
        &mut self,
        c: &mut Context,
        _: usize,
        id: u32,
        owner: Word,
    ) -> Result<Stream, RequestError> {
        if c.local == 0 {
            c.local = rt::request_dma(STREAM)?.1;
        }
        rt::confirm_dma_exclusive(c.local, STREAM)?;
        // SAFETY: a fixed private slot, exclusively owned before publication.
        unsafe {
            ptr::write_bytes(c.local as *mut u8, 0, STREAM);
        }
        c.renderer = unsafe { (self.driver.ops.nn_vkr_create)(id, unexpected_fence) };
        if c.renderer.is_null()
            || !unsafe { (self.driver.ops.nn_vkr_attach)(c.renderer, id, c.local as *mut u8, STREAM) }
        {
            return Err(RequestError::Unsupported);
        }
        let ring = c.stream.lend(owner, c.local, STREAM)?;
        Ok(Stream {
            resource: id,
            ring,
            reply: ring + STREAM / 2,
        })
    }

    fn submit(&mut self, c: &mut Context, words: &[u32]) -> Result<(), RequestError> {
        let renderer = c.renderer;
        let ok = c.producer.call(self.vm, self.driver, || unsafe {
            (self.driver.ops.nn_vkr_submit)(renderer, words.as_ptr(), core::mem::size_of_val(words))
        })?;
        if !ok {
            return Err(RequestError::Protocol);
        }
        Ok(())
    }

    fn export(&mut self, c: &mut Context, blob: u64, bytes: Word) -> Result<(), RequestError> {
        if c.export.is_some() {
            return Err(RequestError::InvalidArgument);
        }
        let export = c.export.insert(Export {
            local: 0,
            bytes,
            unmapped: Rc::default(),
            pin: None,
            owner: Loan::default(),
            consumer: Loan::default(),
        });
        let cookie = Rc::as_ptr(&export.unmapped).cast_mut().cast();
        let renderer = c.renderer;
        export.local = c.producer.call(self.vm, self.driver, || unsafe {
            (self.driver.ops.nn_vkr_map)(renderer, blob, bytes, unmapped, cookie)
        })? as Word;
        if export.local == 0 {
            return Err(RequestError::InvalidArgument);
        }
        export.pin = Some(c.producer.pin(self.vm, export.local, bytes)?);
        rt::confirm_dma_exclusive(export.local, bytes)
    }

    fn lend<'a>(
        &mut self,
        c: &'a mut Context,
        role: Role,
        peer: Word,
        bytes: Word,
    ) -> Result<Pages<'a>, RequestError> {
        let e = c
            .export
            .as_mut()
            .filter(|e| e.bytes == bytes && e.pin.is_some() && e.unmapped.get().is_none())
            .ok_or(RequestError::InvalidArgument)?;
        let loan = match role {
            Role::Owner => &mut e.owner,
            Role::Consumer => &mut e.consumer,
        };
        loan.lend(peer, e.local, bytes).map(Pages::Linear)
    }

    fn revoke(&mut self, c: &mut Context, role: Role) -> Result<(), RequestError> {
        if let Some(e) = c.export.as_mut() {
            let loan = match role {
                Role::Owner => &mut e.owner,
                Role::Consumer => &mut e.consumer,
            };
            loan.revoke(e.local, e.bytes)?;
        }
        if role == Role::Owner {
            c.stream.revoke(c.local, STREAM)?;
        }
        Ok(())
    }

    fn close(&mut self, c: &mut Context) -> Result<(), RequestError> {
        if let Some(e) = &c.export {
            if e.pin.is_some() {
                rt::confirm_dma_exclusive(e.local, e.bytes)?;
            }
        }
        if !c.renderer.is_null() {
            // Clear the pointer inside the callback only. A failed entry
            // remains owned and a failed return must never double-destroy.
            let renderer = &mut c.renderer;
            c.producer.cleanup(self.vm, self.driver, || unsafe {
                (self.driver.ops.nn_vkr_destroy)(core::mem::replace(renderer, ptr::null_mut()));
            })?;
        }
        if !c.producer.idle()
            || c.export
                .as_ref()
                .is_some_and(|e| e.local != 0 && e.unmapped.get() != Some((e.local, e.bytes)))
        {
            return Err(RequestError::Transport);
        }
        c.export = None;
        // This slot retains its DMA stream, but never the previous
        // producer identity or saved command-streamer state.
        c.producer = linked::Session::default();
        Ok(())
    }
}
