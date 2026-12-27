//! Native WebGPU subset. A private worker owns wgpu and its Vulkan device.
//! The native program chooses WGSL and records draw and dispatch arguments.
use super::{wire, with_graphics_worker, Connection, Launcher, RequestError, Surface, Word};
use core::sync::atomic::{AtomicU32, Ordering};
use nanami_client::uapi::alter::webgpu as api;

pub struct AdapterInfo {
    pub kind: u32,
    pub vendor: u32,
    pub device: u32,
    pub driver: [u8; api::INFO_TEXT_BYTES],
    pub name: [u8; api::INFO_TEXT_BYTES],
}

pub struct Draw {
    pub clear: [f32; 4],
    pub vertices: u32,
    pub instances: u32,
    pub workgroups: Option<[u32; 3]>,
}

pub struct Client<'a, 'b> {
    connection: &'a mut Connection<'b>,
    command: &'a [AtomicU32],
    width: Word,
    height: Word,
    stride: Word,
    compute: bool,
    ready: bool,
}

impl Client<'_, '_> {
    fn dispatch(&mut self, args: &[u32], source: &str) -> Result<(), RequestError> {
        let bytes = core::mem::size_of_val(args) + source.len();
        if bytes > wire::PAGE {
            return Err(RequestError::InvalidArgument);
        }
        for (slot, value) in self.command.iter().zip(args) {
            slot.store(*value, Ordering::Relaxed);
        }
        for (slot, chunk) in self.command[args.len()..]
            .iter()
            .zip(source.as_bytes().chunks(4))
        {
            let mut word = [0; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            slot.store(u32::from_le_bytes(word), Ordering::Relaxed);
        }
        self.connection.submit(api::DISPATCH, bytes)
    }

    pub fn adapter(&mut self) -> Result<AdapterInfo, RequestError> {
        self.dispatch(&[api::INFO], "")?;
        let get = |i: usize| self.connection.reply[i].load(Ordering::Relaxed);
        let text = |offset: usize| {
            let mut result = [0; api::INFO_TEXT_BYTES];
            for (i, chunk) in result.chunks_exact_mut(4).enumerate() {
                chunk.copy_from_slice(&get(offset + i).to_le_bytes());
            }
            result
        };
        Ok(AdapterInfo {
            kind: get(0),
            vendor: get(1),
            device: get(2),
            driver: text(3),
            name: text(3 + api::INFO_TEXT_BYTES / 4),
        })
    }

    /// One BGRA8 target per worker. Supply one vertex and one fragment
    /// entry point. An optional compute entry uses group 0 binding 0
    /// for a read-write array of words with the padded row stride.
    pub fn create_target(
        &mut self,
        width: u32,
        height: u32,
        source: &str,
        compute: bool,
    ) -> Result<(), RequestError> {
        let (stride, bytes) = api::layout(width, height).ok_or(RequestError::InvalidArgument)?;
        if self.width != 0 || source.is_empty() || source.len() > api::MAX_SOURCE {
            return Err(RequestError::InvalidArgument);
        }
        self.dispatch(&[api::CREATE, width, height, compute as u32], source)?;
        self.connection
            .export(api::OUTPUT, bytes.next_multiple_of(wire::PAGE))?;
        self.width = width as Word;
        self.height = height as Word;
        self.stride = stride;
        self.compute = compute;
        Ok(())
    }

    pub fn draw(&mut self, draw: Draw) -> Result<(), RequestError> {
        if self.width == 0
            || draw
                .workgroups
                .is_some_and(|g| !self.compute || g.contains(&0))
        {
            return Err(RequestError::InvalidArgument);
        }
        let [r, g, b, a] = draw.clear.map(f32::to_bits);
        let [x, y, z] = draw.workgroups.unwrap_or_default();
        self.ready = false;
        self.dispatch(
            &[
                api::DRAW,
                draw.vertices,
                draw.instances,
                r,
                g,
                b,
                a,
                x,
                y,
                z,
            ],
            "",
        )?;
        self.ready = true;
        Ok(())
    }

    /// Query a profiling worker after a series of draws. The counters
    /// are untrusted diagnostics and never authorize resource access.
    pub fn profile(&mut self) -> Result<[u64; api::PROFILE_WORDS], RequestError> {
        self.dispatch(&[api::PROFILE], "")?;
        let get = |i: usize| u64::from(self.connection.reply[i].load(Ordering::Relaxed));
        Ok(core::array::from_fn(|i| get(i * 2) | (get(i * 2 + 1) << 32)))
    }

    /// Access pixels only after wgpu has delivered the map callback.
    pub fn pixel(&self, x: Word, y: Word) -> Option<u32> {
        if !self.ready || x >= self.width || y >= self.height {
            return None;
        }
        let offset = y * self.stride + x * 4;
        let address = self.connection.pages[offset / wire::PAGE] + offset % wire::PAGE;
        Some(unsafe { &*(address as *const AtomicU32) }.load(Ordering::Relaxed))
    }

    pub fn present(&mut self) -> Result<(), RequestError> {
        if !self.ready {
            return Err(RequestError::Protocol);
        }
        let surface = &mut self.connection.surface;
        if surface.is_none() {
            **surface = Some(Surface::open(self.width, self.height, b"Nanami WebGPU")?);
        }
        surface
            .as_mut()
            .ok_or(RequestError::Protocol)?
            .present_strided(&self.connection.pages, self.width, self.height, self.stride)
    }
}

/// Drive a single freshly launched wgpu worker and wait for its exit.
///
/// # Safety
/// The launcher must own an exclusive, valid control mapping on the given
/// Alter port. Reserve notification slot 31 and Honoka slot 27 throughout.
pub unsafe fn with_worker(
    launcher: &Launcher,
    pid: Word,
    timer: Word,
    timeout_ms: Word,
    invoke: impl FnOnce(&mut Client<'_, '_>) -> Result<(), RequestError>,
) -> Result<Option<Surface>, RequestError> {
    with_graphics_worker(
        launcher,
        pid,
        timer,
        timeout_ms,
        api::ATTACH,
        |connection, page| {
            let command = core::slice::from_raw_parts(page as *const AtomicU32, wire::PAGE / 4);
            invoke(&mut Client {
                connection,
                command,
                width: 0,
                height: 0,
                stride: 0,
                compute: false,
                ready: false,
            })
        },
    )
}
