//! Optional Venus capset on the modern VirtIO control queue.
use crate::{
    pci::Pci,
    queue::{Queue, PAGE},
    wire::*,
};
use nanami_runtime::RequestError;

const CAPSET_INFO: u32 = 0x108;
const CAPSET: u32 = 0x109;
const VENUS: u32 = 4;

fn packet<const N: usize>(kind: u32, context: u32) -> [u8; N] {
    let mut bytes = [0; N];
    put32(&mut bytes, 0, kind);
    put32(&mut bytes, 16, context);
    bytes
}

pub fn discover(queue: &mut Queue<Pci>) -> Result<&[u8], RequestError> {
    if !queue.venus || queue.transport.capsets > 64 {
        return Err(RequestError::Unsupported);
    }
    for index in 0..queue.transport.capsets {
        let mut request = packet::<32>(CAPSET_INFO, 0);
        put32(&mut request, 24, index);
        let info = queue.execute_packet(&request, 0x1102, 40, false)?;
        if read32(info, 24) != VENUS {
            continue;
        }
        let bytes = read32(info, 32) as usize;
        if !(20..=PAGE - HEADER_BYTES).contains(&bytes) || bytes % 4 != 0 {
            return Err(RequestError::Unsupported);
        }
        let mut request = packet::<32>(CAPSET, 0);
        put32(&mut request, 24, VENUS);
        put32(&mut request, 28, read32(info, 28));
        let reply = queue.execute_packet(&request, 0x1103, HEADER_BYTES + bytes, false)?;
        return Ok(&reply[HEADER_BYTES..]);
    }
    Err(RequestError::Unsupported)
}

use alloc::vec::Vec;
use nanami_client::uapi::alter::venus as codec;
use nanami_gpu::endpoint::{Driver, Pages, Role, Server, Stream, STAGING, STREAM};
use nanami_runtime::{self as rt, Word};

const STRIDE: usize = STREAM + STAGING;
const CTX_CREATE: u32 = 0x200;
const CTX_DESTROY: u32 = 0x201;
const ATTACH_RESOURCE: u32 = 0x202;
const DETACH_RESOURCE: u32 = 0x203;
const SUBMIT_3D: u32 = 0x207;
const CREATE_BLOB: u32 = 0x10c;
const MAP_BLOB: u32 = 0x208;
const UNMAP_BLOB: u32 = 0x209;

fn send(queue: &mut Queue<Pci>, bytes: &[u8]) -> Result<(), RequestError> {
    // Only descriptor consumption. Vulkan completion comes from the
    // published Venus ring head and decoded Vulkan fence reply.
    queue
        .execute_packet(bytes, OK, HEADER_BYTES, false)
        .map(|_| ())
}

fn resource(queue: &mut Queue<Pci>, op: u32, ctx: u32, id: u32) -> Result<(), RequestError> {
    let mut request = packet::<32>(op, ctx);
    put32(&mut request, 24, id);
    send(queue, &request)
}

#[path = "venus/aperture.rs"]
mod aperture;
#[path = "venus/blob.rs"]
mod blob;
#[path = "venus/loan.rs"]
mod loan;
#[path = "venus/render.rs"]
mod render;
use aperture::{Aperture, Placement, Window};
use blob::Blob;
use loan::{Loan, LoanPolicy};

#[derive(Default)]
pub struct Session {
    loans: LoanPolicy,
    windows: [Window; 2],
    id: u32,
    offset: Word,
    stream: Blob,
    staging: Blob,
    consumer: Loan,
}

type Display = crate::gpu::Display<Pci>;

pub struct Renderer {
    native: Server<Session>,
    render: nanami_gpu::render::Server<render::Context>,
    aperture: Aperture,
}

impl Renderer {
    pub fn new(queue: &mut Queue<Pci>) -> Self {
        let capacity = queue.transport.aperture.map_or(0, |(_, size)| size);
        let caps = discover(queue).unwrap_or_default();
        let server = Server::new(caps, capacity / STRIDE);
        if server.count() > 0 {
            rt::println!(
                "[virtio-gpu] Venus capset bytes={} slots={}",
                caps.len(),
                server.count()
            );
        }
        let first = server.count() * STRIDE;
        let render = nanami_gpu::render::Server::new(caps);
        // The renderer and its VirtIO transport must both support
        // multiple timelines. The capset is supplied by the renderer
        // alone, even on hosts lacking context-aware fence dispatch.
        const MULTIPLE_TIMELINES: usize = 24 + codec::EXTENSION_BYTES;
        queue.context_fences = server.count() != 0
            && option_env!("NANAMI_VIRTIO_CONTEXT_FENCES") == Some("1")
            && caps.len() >= MULTIPLE_TIMELINES + 4
            && read32(caps, MULTIPLE_TIMELINES) == 1
            && queue.supports_timelines();
        if queue.context_fences {
            rt::println!("[virtio-gpu] context timelines enabled");
        }
        Self {
            native: server,
            render,
            aperture: Aperture::new(first, capacity),
        }
    }

    pub fn enable_ring_notifications(&mut self) {
        self.render.enable_ring_notifications();
    }

    pub fn dispatch_notifications(&mut self, display: &mut Display) {
        self.render.dispatch_notifications(&mut render::Device {
            display,
            aperture: &mut self.aperture,
            // Dispatch can only submit a ring notification. No UNREF.
            revoked: &mut |_| unreachable!(),
        });
    }

    pub fn request(
        &mut self,
        display: &mut Display,
        owner: Word,
        args: [Word; 4],
        revoked: &mut dyn FnMut(Word),
    ) -> Result<(Word, Word), RequestError> {
        display.queue.ensure_healthy()?;
        if owner != 0 && args == [nanami_gpu::venus::STATUS, 0, 0, 0] {
            use nanami_client::gpu::renderer::{State, Status};
            return Ok(Status {
                state: if self.native.count() == 0 { State::Disabled } else { State::Forwarded },
                ..Status::DISPLAY_ONLY
            }.encode());
        }
        if nanami_gpu::venus::render::accepts(args[0]) {
            return self.render.request(
                &mut render::Device {
                    display,
                    aperture: &mut self.aperture,
                    revoked,
                },
                owner,
                args,
            );
        }
        self.native.request(display, owner, args)
    }
}

impl Driver for Display {
    type Context = Session;

    fn open(
        &mut self,
        c: &mut Session,
        slot: usize,
        id: u32,
        owner: Word,
    ) -> Result<Stream, RequestError> {
        c.loans = LoanPolicy::native()?;
        let resource = self.resource_id()?;
        let mut request = packet::<96>(CTX_CREATE, id);
        put32(&mut request, 24, 6);
        put32(&mut request, 28, VENUS);
        request[32..38].copy_from_slice(b"nanami");
        send(&mut self.queue, &request)?;
        c.id = id;
        c.offset = slot * STRIDE;
        c.stream.create(
            &mut self.queue,
            id,
            resource,
            0,
            blob::Region {
                offset: c.offset,
                span: STREAM,
                flags: 1,
            },
            STREAM,
            &mut c.windows[0],
        )?;
        c.stream.loan.lend(owner, &c.windows[0], STREAM, c.loans)?;
        Ok(Stream {
            resource,
            ring: c.stream.loan.pages[0],
            reply: c.stream.loan.pages[1],
        })
    }

    fn submit(&mut self, c: &mut Session, words: &[u32]) -> Result<(), RequestError> {
        let bytes = core::mem::size_of_val(words);
        let mut request = packet::<{ 32 + codec::MAX_CONTROL }>(SUBMIT_3D, c.id);
        put32(&mut request, 24, bytes as u32);
        for (i, &word) in words.iter().enumerate() {
            put32(&mut request, 32 + i * 4, word);
        }
        send(&mut self.queue, &request[..32 + bytes])
    }

    fn export(&mut self, c: &mut Session, blob: u64, bytes: Word) -> Result<(), RequestError> {
        let resource = self.resource_id()?;
        c.staging.create(
            &mut self.queue,
            c.id,
            resource,
            blob,
            blob::Region {
                offset: c.offset + STREAM,
                span: STAGING,
                flags: 1,
            },
            bytes,
            &mut c.windows[1],
        )
    }

    fn lend<'a>(
        &mut self,
        c: &'a mut Session,
        role: Role,
        peer: Word,
        bytes: Word,
    ) -> Result<Pages<'a>, RequestError> {
        let loan = match role {
            Role::Owner => &mut c.staging.loan,
            Role::Consumer => &mut c.consumer,
        };
        loan.lend(peer, &c.windows[1], bytes, c.loans)?;
        Ok(Pages::Scatter(&loan.pages))
    }

    fn revoke(&mut self, c: &mut Session, role: Role) -> Result<(), RequestError> {
        match role {
            Role::Owner => {
                c.staging.loan.revoke(&c.windows[1])?;
                c.stream.loan.revoke(&c.windows[0])
            }
            Role::Consumer => c.consumer.revoke(&c.windows[1]),
        }
    }

    fn close(&mut self, c: &mut Session) -> Result<(), RequestError> {
        c.staging.release(&mut self.queue, c.id, &c.windows[1])?;
        c.stream.release(&mut self.queue, c.id, &c.windows[0])?;
        if c.id != 0 {
            send(&mut self.queue, &packet::<24>(CTX_DESTROY, c.id))?;
            c.id = 0;
        }
        Ok(())
    }
}
