use crate::{hardware::Scanout, Shared};
use nanami_gpu::{Allocation, Backend, Buffer, Layout, Rect};
use nanami_runtime::{RequestError, Word};
use nanami_gpu::transaction::Mode;
pub struct Adapter<'a> {
    pub display: &'a mut Scanout,
    pub shared: &'a mut Shared,
}
impl Backend for Adapter<'_> {
    fn display(&self) -> Result<nanami_gpu::Display, RequestError> {
        use nanami_gpu::transaction::*;
        self.display.ensure_healthy()?;
        let mode = self.display.mode;
        let layout = Layout::new(mode.width, mode.height, mode.stride)
            .filter(|layout| layout.stride == mode.stride)
            .ok_or(RequestError::Unsupported)?;
        Ok(nanami_gpu::Display {
            info: DisplayInfo {
                kind: NATIVE,
                max_damage: MAX_DAMAGE as u8,
                features: DAMAGE_TRACKING
                    | PAGE_FLIP
                    | VBLANK
                    | if self.display.modeset_available() { MODESET | ATOMIC_COMMIT } else { 0 }
                    | if self.display.cursor_available() {
                        HARDWARE_CURSOR | CURSOR_HOTSPOT | CURSOR_REUSE
                    } else { 0 }
                    | if self.display.queued_available() { QUEUED_SCANOUT | QUEUED_SCANOUT_US | POLLABLE_SCANOUT } else { 0 }
                    | if self.display.direct_available() {
                        DIRECT_SCANOUT
                    } else {
                        0
                    },
            },
            layout,
            owner: self.shared.owner,
        })
    }
    fn vblank_counter(&self) -> Result<u32, RequestError> {
        self.display.vblank_counter()
    }
    fn refresh_millihz(&self) -> u32 {
        self.display.mode.refresh_millihz
    }
    fn alternate_mode(&self, ordinal: Word) -> Option<Mode> {
        self.display.alternate_mode(ordinal)
    }
    fn test_modeset(&self, source: Buffer, mode: Mode) -> Result<(), RequestError> {
        if self.shared.owner != source.owner || self.shared.owner == 0 {
            return Err(RequestError::Status(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED));
        }
        self.display.test_modeset(source, mode)
    }
    fn modeset_scanout(&mut self, source: Buffer, mode: Mode) -> Result<(), RequestError> {
        self.test_modeset(source, mode)?;
        self.display.modeset_scanout(source, mode)
    }
    fn owner_alive(&mut self, owner: Word) -> Result<bool, RequestError> {
        nanami_runtime::request_process_alive(owner)
    }
    fn accelerated(&self) -> Word {
        self.display.accelerated()
    }
    fn allocate(&mut self, owner: Word, layout: Layout) -> Result<Allocation, RequestError> {
        self.display.allocate_surface(owner, layout)
    }
    fn allocate_cursor(&mut self, owner: Word, layout: Layout) -> Result<Allocation, RequestError> {
        if !self.display.cursor_available() {
            return Err(RequestError::Unsupported);
        }
        self.display.allocate_scanout(owner, layout)
    }
    fn update_cursor(
        &mut self, buffer: Buffer, x: Word, y: Word, hotspot: [Word; 2], upload: bool,
    ) -> Result<(), RequestError> {
        self.display.update_cursor(buffer, x, y, hotspot, upload)
    }
    fn hide_cursor(&mut self, buffer: Buffer) -> Result<(), RequestError> {
        self.display.hide_cursor(buffer)
    }
    fn release(&mut self, buffer: Buffer) -> Result<(), RequestError> {
        self.display.release_surface(buffer)
    }
    fn fill(&mut self, destination: Buffer, rect: Rect, color: u32) -> Result<(), RequestError> {
        self.display.fill_surface(destination, rect, color)
    }
    fn copy(
        &mut self,
        source: Buffer,
        destination: Buffer,
        from: Rect,
        x: Word,
        y: Word,
    ) -> Result<(), RequestError> {
        self.display.copy_surface(source, destination, from, x, y)
    }
    fn allocate_scanout(
        &mut self,
        owner: Word,
        layout: Layout,
    ) -> Result<Allocation, RequestError> {
        self.display.allocate_scanout(owner, layout)
    }
    fn test_scanout(&self, source: Buffer) -> Result<(), RequestError> {
        self.display.check_scanout(source)
    }
    fn scanout(&mut self, source: Buffer, writes: &[Rect]) -> Result<(), RequestError> {
        if self.shared.owner != 0 && self.shared.owner != source.owner {
            return Err(RequestError::Status(
                nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
            ));
        }
        self.display.scanout(source, writes)?;
        self.shared.owner = source.owner;
        Ok(())
    }
    fn queue_scanout_us(&mut self, source: Buffer, writes: &[Rect]) -> Result<Word, RequestError> {
        if self.shared.owner != 0 && self.shared.owner != source.owner {
            return Err(RequestError::Status(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED));
        }
        let delay = self.display.queue_scanout_us(source, writes)?;
        self.shared.owner = source.owner;
        Ok(delay)
    }
    fn poll_scanout(&mut self, source: Buffer) -> Result<Option<Word>, RequestError> {
        if self.shared.owner != source.owner || self.shared.owner == 0 {
            return Err(RequestError::Status(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED));
        }
        self.display.poll_scanout(source)
    }
    fn wait_scanout(&mut self, source: Buffer) -> Result<(), RequestError> {
        if self.shared.owner != source.owner || self.shared.owner == 0 {
            return Err(RequestError::Status(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED));
        }
        self.display.wait_scanout(source)
    }
    fn detach_scanout(&mut self, source: Buffer) -> Result<(), RequestError> {
        self.display.detach_scanout(source)
    }
    fn present(&mut self, source: Buffer, rect: Rect) -> Result<(), RequestError> {
        self.present_batch(source, core::slice::from_ref(&rect))
    }
    fn present_batch(&mut self, source: Buffer, rects: &[Rect]) -> Result<(), RequestError> {
        if self.shared.owner != 0 && self.shared.owner != source.owner {
            return Err(RequestError::Status(
                nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
            ));
        }
        self.shared.owner = source.owner;
        self.display.present_surface(source, rects)
    }
}
