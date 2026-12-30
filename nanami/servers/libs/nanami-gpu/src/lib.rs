#![no_std]
//! Validated provider-side GPU protocol, shared by hardware and software backends.
use core::sync::atomic::{fence, Ordering};
use nanami_runtime::{RequestError, Word};
pub use nanami_uapi::gfx::display::transaction;
pub use nanami_uapi::gpu::*;
#[path = "endpoint.rs"]
pub mod endpoint;
pub mod render;
#[path = "display.rs"]
mod display;
pub use display::Display;
#[path = "resources.rs"]
mod resources;
const MAX_BUFFERS: usize = 16;
const MAX_TOTAL_BYTES: Word = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct Allocation {
    pub local: Word,
    pub peer: Word,
    pub gpu: Word,
}
#[derive(Clone, Copy, Debug)]
pub struct Buffer {
    pub owner: Word,
    pub id: Word,
    pub layout: Layout,
    pub allocation: Allocation,
}

pub trait Backend {
    fn owner_alive(&mut self, owner: Word) -> Result<bool, RequestError>;
    fn display(&self) -> Result<Display, RequestError> {
        Err(RequestError::Unsupported)
    }
    /// Active timing only. EDID preferences do not establish a live rate.
    fn refresh_millihz(&self) -> u32 {
        0
    }
    /// Mode zero is the active layout. Only advertise transitions that
    /// can be committed together with a complete primary scanout.
    fn alternate_mode(&self, _ordinal: Word) -> Option<transaction::Mode> {
        None
    }
    fn test_modeset(&self, _source: Buffer, _mode: transaction::Mode) -> Result<(), RequestError> {
        Err(RequestError::Unsupported)
    }
    fn modeset_scanout(&mut self, _source: Buffer, _mode: transaction::Mode) -> Result<(), RequestError> {
        Err(RequestError::Unsupported)
    }
    /// Sample a free-running physical pipe. Never synthesize a tick
    /// from a completed transaction or a timer.
    fn vblank_counter(&self) -> Result<u32, RequestError> {
        Err(RequestError::Unsupported)
    }
    fn allocate_cursor(&mut self, _owner: Word, _layout: Layout) -> Result<Allocation, RequestError> {
        Err(RequestError::Unsupported)
    }
    fn update_cursor(
        &mut self,
        _buffer: Buffer,
        _x: Word,
        _y: Word,
        _hotspot: [Word; 2],
        _upload: bool,
    ) -> Result<(), RequestError> {
        Err(RequestError::Unsupported)
    }
    fn hide_cursor(&mut self, _buffer: Buffer) -> Result<(), RequestError> {
        Err(RequestError::Unsupported)
    }
    fn supported(&self) -> Word {
        CAP_ALL
    }
    fn accelerated(&self) -> Word {
        0
    }
    fn allocate(&mut self, owner: Word, layout: Layout) -> Result<Allocation, RequestError> {
        let (local, peer) = nanami_runtime::request_shared_memory(owner, layout.bytes)?;
        Ok(Allocation {
            local,
            peer,
            gpu: 0,
        })
    }
    fn release(&mut self, buffer: Buffer) -> Result<(), RequestError> {
        nanami_runtime::request_mapping_release(buffer.allocation.local, buffer.layout.bytes)
    }
    fn fill(&mut self, destination: Buffer, rect: Rect, color: u32) -> Result<(), RequestError> {
        cpu_fill(destination, rect, color);
        Ok(())
    }
    fn copy(
        &mut self,
        source: Buffer,
        destination: Buffer,
        from: Rect,
        x: Word,
        y: Word,
    ) -> Result<(), RequestError> {
        cpu_copy(source, destination, from, x, y);
        Ok(())
    }
    // Only advertise DIRECT_SCANOUT when these operations can prove
    // retirement. Ambiguous latches must pin all possible readers.
    fn allocate_scanout(
        &mut self,
        _owner: Word,
        _layout: Layout,
    ) -> Result<Allocation, RequestError> {
        Err(RequestError::Unsupported)
    }
    fn test_scanout(&self, _source: Buffer) -> Result<(), RequestError> {
        Err(RequestError::Unsupported)
    }
    fn scanout(&mut self, _source: Buffer, _writes: &[Rect]) -> Result<(), RequestError> {
        Err(RequestError::Unsupported)
    }
    /// Legacy clients consume whole milliseconds and must not wake early.
    fn queue_scanout(&mut self, source: Buffer, writes: &[Rect]) -> Result<Word, RequestError> {
        self.queue_scanout_us(source, writes).map(|us| us.div_ceil(1000))
    }
    fn queue_scanout_us(&mut self, _source: Buffer, _writes: &[Rect]) -> Result<Word, RequestError> {
        Err(RequestError::Unsupported)
    }
    /// Return None only after the latch. A positive microsecond delay
    /// leaves the reservation intact, including for a later blocking wait.
    fn poll_scanout(&mut self, _source: Buffer) -> Result<Option<Word>, RequestError> {
        Err(RequestError::Unsupported)
    }
    fn wait_scanout(&mut self, _source: Buffer) -> Result<(), RequestError> {
        Err(RequestError::Unsupported)
    }
    fn detach_scanout(&mut self, _source: Buffer) -> Result<(), RequestError> {
        Err(RequestError::Unsupported)
    }
    fn present(&mut self, source: Buffer, damage: Rect) -> Result<(), RequestError>;
    fn present_batch(&mut self, _source: Buffer, _damage: &[Rect]) -> Result<(), RequestError> {
        Err(RequestError::Unsupported)
    }
}

pub fn cpu_fill(destination: Buffer, rect: Rect, color: u32) {
    fence(Ordering::Acquire);
    for y in rect.y..rect.y + rect.height {
        let address = destination.allocation.local + y * destination.layout.stride + rect.x * 4;
        unsafe {
            core::slice::from_raw_parts_mut(address as *mut u32, rect.width).fill(color);
        }
    }
    fence(Ordering::Release);
}
pub fn cpu_copy(source: Buffer, destination: Buffer, from: Rect, x: Word, y: Word) {
    fence(Ordering::Acquire);
    for row in 0..from.height {
        let source_address =
            source.allocation.local + (from.y + row) * source.layout.stride + from.x * 4;
        let target_address =
            destination.allocation.local + (y + row) * destination.layout.stride + x * 4;
        unsafe {
            core::ptr::copy_nonoverlapping(
                source_address as *const u8,
                target_address as *mut u8,
                from.width * 4,
            );
        }
    }
    fence(Ordering::Release);
}

#[derive(Clone, Copy)]
struct Slot {
    buffer: Buffer,
    image: Option<Word>,
    cursor: bool,
    closed: bool,
}

pub struct Service {
    resources: resources::Resources,
    buffers: [Option<Slot>; MAX_BUFFERS],
    presented: Word,
    // Allocation id and presentation point on the primary plane.
    front: Option<(Word, Word)>,
    // Slot and reserved point. Its image name stays pinned until wait or
    // explicit retirement of either of the two possible display readers.
    queued: Option<(usize, Word)>,
    // Keep the plane pinned through a failed activation or hide.
    cursor: Option<display::CursorLease>,
    next_id: Word,
    bytes: Word,
}
impl Default for Service {
    fn default() -> Self {
        Self {
            resources: resources::Resources::default(),
            buffers: [None; MAX_BUFFERS],
            next_id: 1,
            presented: 0,
            front: None,
            queued: None,
            cursor: None,
            bytes: 0,
        }
    }
}
impl Service {
    fn buffer(&self, owner: Word, id: Word) -> Result<Buffer, RequestError> {
        let index = self.buffer_index(owner, id)?;
        Ok(self.buffers[index].unwrap().buffer)
    }

    fn buffer_index(&self, owner: Word, id: Word) -> Result<usize, RequestError> {
        let index = self.slot_index(owner, id)?;
        if self.buffers[index].unwrap().cursor {
            return Err(RequestError::InvalidArgument);
        }
        Ok(index)
    }

    fn slot_index(&self, owner: Word, id: Word) -> Result<usize, RequestError> {
        let index = self
            .buffers
            .iter()
            .position(|entry| entry.is_some_and(|slot| !slot.closed && slot.buffer.id == id))
            .ok_or(RequestError::InvalidArgument)?;
        if self.buffers[index].unwrap().buffer.owner != owner {
            return Err(RequestError::Status(
                nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
            ));
        }
        Ok(index)
    }

    fn retire(&mut self, index: usize, backend: &mut impl Backend) -> Result<(), RequestError> {
        self.detach_front(index, backend)?;
        let buffer = self.buffers[index].unwrap().buffer;
        if self.cursor.is_some_and(|cursor| cursor.id == buffer.id) {
            backend.hide_cursor(buffer)?;
            self.cursor = None;
        }
        // Invalidate both names first. Uncertain backing stays charged.
        let buffer = self.buffers[index].take().unwrap().buffer;
        backend.release(buffer)?;
        self.bytes -= buffer.layout.bytes;
        Ok(())
    }

    pub fn handles(code: Word) -> bool {
        (GET_INFO..=PRESENT_BATCH).contains(&code)
            || code == venus::REQUEST
            || (resource::GET_PROTOCOL_INFO..=resource::CREATE_MAPPED_IMAGE).contains(&code)
            || (transaction::GET_DISPLAY_INFO..=transaction::POLL_SCANOUT).contains(&code)
    }
    pub fn request(
        &mut self,
        owner: Word,
        code: Word,
        args: [Word; 4],
        backend: &mut impl Backend,
    ) -> Result<(Word, Word), RequestError> {
        if owner == 0 {
            return Err(RequestError::InvalidArgument);
        }
        if (self.front.is_some() || self.queued.is_some())
            && matches!(
                code,
                PRESENT | PRESENT_BATCH | transaction::COMMIT | transaction::TEST_COMMIT
            )
        {
            return Err(RequestError::Unsupported);
        }
        match code {
            // Render-capable providers dispatch Venus before this common
            // display path. A 2D provider still answers discovery queries.
            venus::REQUEST if args == [venus::STATUS, 0, 0, 0] => {
                Ok(renderer::Status::DISPLAY_ONLY.encode())
            }
            venus::REQUEST => Err(RequestError::Unsupported),
            resource::GET_PROTOCOL_INFO..=resource::CREATE_MAPPED_IMAGE => {
                self.resources.request(owner, code, args, backend)
            }
            transaction::GET_DISPLAY_INFO..=transaction::SCANOUT
            | transaction::TEST_CURSOR..=transaction::POLL_SCANOUT => {
                self.display_request(owner, code, args, backend)
            }
            GET_INFO => {
                if args != [0; 4] {
                    return Err(RequestError::InvalidArgument);
                }
                Ok(Info {
                    supported: backend.supported() & CAP_ALL,
                    accelerated: backend.accelerated() & backend.supported() & CAP_ALL,
                }
                .words())
            }
            CREATE | transaction::CREATE_SCANOUT | transaction::CREATE_CURSOR => {
                let cursor = code == transaction::CREATE_CURSOR;
                let format = if cursor { transaction::ARGB8888 as Word } else { FORMAT_XRGB8888 };
                if args[2] != format || args[3] != 0 {
                    return Err(RequestError::Unsupported);
                }
                let layout = Layout::new(args[0] & 0xffff_ffff, args[0] >> 32, args[1])
                    .ok_or(RequestError::InvalidArgument)?;
                if cursor {
                    let display = backend.display()?;
                    display.check_cursor(owner)?;
                    let side = transaction::CURSOR_SIDE;
                    if args[1] != side * 4 || layout.width != side || layout.height != side {
                        return Err(RequestError::InvalidArgument);
                    }
                } else if code == transaction::CREATE_SCANOUT {
                    let display = backend.display()?;
                    if display.info.features & transaction::DIRECT_SCANOUT == 0 {
                        return Err(RequestError::Unsupported);
                    }
                    if display.owner != 0 && display.owner != owner {
                        return Err(RequestError::Status(
                            nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
                        ));
                    }
                    if layout != display.layout {
                        return Err(RequestError::InvalidArgument);
                    }
                }
                if self.buffers.iter().all(Option::is_some)
                    || layout.bytes > MAX_TOTAL_BYTES - self.bytes
                {
                    // Only allocation pressure queries Alpha, never drawing.
                    // Failed liveness/cleanup checks retain backing and quota.
                    for index in 0..MAX_BUFFERS {
                        if let Some(slot) = self.buffers[index] {
                            if matches!(backend.owner_alive(slot.buffer.owner), Ok(false)) {
                                let _ = self.retire(index, backend);
                            }
                        }
                    }
                }
                let index = self
                    .buffers
                    .iter()
                    .position(Option::is_none)
                    .ok_or(RequestError::Unsupported)?;
                if layout.bytes > MAX_TOTAL_BYTES - self.bytes || self.next_id == Word::MAX {
                    return Err(RequestError::Unsupported);
                }
                let allocation = if cursor {
                    backend.allocate_cursor(owner, layout)?
                } else if code == transaction::CREATE_SCANOUT {
                    backend.allocate_scanout(owner, layout)?
                } else {
                    backend.allocate(owner, layout)?
                };
                let id = self.next_id;
                self.next_id += 1;
                self.buffers[index] = Some(Slot {
                    buffer: Buffer {
                        owner,
                        id,
                        layout,
                        allocation,
                    },
                    image: None,
                    cursor,
                    closed: false,
                });
                self.bytes += layout.bytes;
                Ok((id, allocation.peer))
            }
            DESTROY => {
                if args[1..] != [0; 3] {
                    return Err(RequestError::InvalidArgument);
                }
                let index = self.slot_index(owner, args[0])?;
                let slot = self.buffers[index].as_mut().unwrap();
                if slot.image.is_some() {
                    slot.closed = true;
                } else {
                    self.retire(index, backend)?;
                }
                Ok((0, 0))
            }
            FILL | PRESENT => {
                let capability = if code == FILL { CAP_FILL } else { CAP_PRESENT };
                if backend.supported() & capability == 0 {
                    return Err(RequestError::Unsupported);
                }
                let buffer = self.buffer(owner, args[0])?;
                let rect = Rect::decode(buffer.layout, args[1], args[2])
                    .ok_or(RequestError::InvalidArgument)?;
                if code == FILL {
                    self.check_writable(buffer)?;
                    if args[3] > u32::MAX as Word {
                        return Err(RequestError::InvalidArgument);
                    }
                    backend.fill(buffer, rect, args[3] as u32)?;
                } else {
                    if args[3] != 0 {
                        return Err(RequestError::InvalidArgument);
                    }
                    backend.present(buffer, rect)?;
                }
                Ok((0, 0))
            }
            PRESENT_BATCH => {
                if backend.supported() & CAP_PRESENT == 0 {
                    return Err(RequestError::Unsupported);
                }
                let buffer = self.buffer(owner, args[0])?;
                let count = args[1..]
                    .iter()
                    .rposition(|word| *word != 0)
                    .ok_or(RequestError::InvalidArgument)?
                    + 1;
                let mut rects = [Rect::default(); MAX_PRESENT_BATCH];
                for (rect, &word) in rects[..count].iter_mut().zip(&args[1..]) {
                    *rect = Rect::decode_packed(buffer.layout, word)
                        .ok_or(RequestError::InvalidArgument)?;
                }
                backend.present_batch(buffer, &rects[..count])?;
                Ok((0, 0))
            }
            COPY => {
                if backend.supported() & CAP_COPY == 0 {
                    return Err(RequestError::Unsupported);
                }
                let source = self.buffer(owner, args[0])?;
                let destination = self.buffer(owner, args[1])?;
                self.check_writable(destination)?;
                let coordinates = args[2];
                let from = Rect {
                    x: coordinates & 0xffff,
                    y: (coordinates >> 16) & 0xffff,
                    width: args[3] & 0xffff_ffff,
                    height: args[3] >> 32,
                };
                let x = (coordinates >> 32) & 0xffff;
                let y = coordinates >> 48;
                let to = Rect {
                    x,
                    y,
                    width: from.width,
                    height: from.height,
                };
                if !from.inside(source.layout)
                    || !to.inside(destination.layout)
                    || (source.id == destination.id && from.overlaps(to))
                {
                    return Err(RequestError::InvalidArgument);
                }
                backend.copy(source, destination, from, x, y)?;
                Ok((0, 0))
            }
            _ => Err(RequestError::Unsupported),
        }
    }
}
