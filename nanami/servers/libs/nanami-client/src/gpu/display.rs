//! Display transactions using the capability already selected for Honoka.
use super::{request, Layout, Rect, RequestError, Surface, Word};
pub use nanami_uapi::gfx::display::transaction::*;

/// Request a mode-sized surface with scanout-capable backing. This is
/// independent of support for accelerating drawing or copying.
pub fn create_scanout(port: Word, layout: Layout, accelerated: Word) -> Result<Surface, RequestError> {
    super::allocate(port, layout, accelerated, CREATE_SCANOUT)
}

pub fn info(port: Word) -> Result<DisplayInfo, RequestError> {
    let (a, b) = request(port, GET_DISPLAY_INFO, [VERSION, 0, 0, 0], 2)?;
    DisplayInfo::decode(a, b).ok_or(RequestError::Protocol)
}

/// The display owns this plane independently of the primary. The image
/// stays fixed while visible. Only coordinates cross IPC on pointer motion.
pub struct Cursor(Surface);

impl Cursor {
    pub fn show(
        port: Word,
        x: u32,
        y: u32,
        pixel: impl FnMut(Word, Word) -> u32,
    ) -> Result<Self, RequestError> {
        Self::show_with_hotspot(port, x, y, [0, 0], pixel)
    }

    pub fn show_with_hotspot(
        port: Word,
        x: u32,
        y: u32,
        hotspot: [Word; 2],
        pixel: impl FnMut(Word, Word) -> u32,
    ) -> Result<Self, RequestError> {
        if hotspot.iter().any(|&v| v >= CURSOR_SIDE) {
            return Err(RequestError::InvalidArgument);
        }
        let layout = Layout::new(CURSOR_SIDE, CURSOR_SIDE, CURSOR_SIDE * 4)
            .ok_or(RequestError::InvalidArgument)?;
        let cursor = Self(super::allocate(port, layout, 0, CREATE_CURSOR)?);
        cursor.upload(TEST_CURSOR, x, y, hotspot, pixel)
    }

    /// A CURSOR_REUSE provider acknowledges the end of device reads
    /// before the first store. On error retire the cursor as for show.
    pub fn replace(
        self,
        x: u32,
        y: u32,
        hotspot: [Word; 2],
        pixel: impl FnMut(Word, Word) -> u32,
    ) -> Result<Self, RequestError> {
        if hotspot.iter().any(|&v| v >= CURSOR_SIDE) {
            self.hide()?;
            return Err(RequestError::InvalidArgument);
        }
        self.upload(PREPARE_CURSOR_UPDATE, x, y, hotspot, pixel)
    }

    fn upload(
        self,
        prepare: Word,
        x: u32,
        y: u32,
        hotspot: [Word; 2],
        mut pixel: impl FnMut(Word, Word) -> u32,
    ) -> Result<Self, RequestError> {
        let hot = hotspot[0] | (hotspot[1] << 32);
        let result = self.position(prepare, x, y, hot).and_then(|()| {
            core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
            for row in 0..CURSOR_SIDE {
                for col in 0..CURSOR_SIDE {
                    // SAFETY: all 64 rows belong to this cursor. The plane
                    // is either new or confirmed idle by the display.
                    unsafe {
                        (self.0.address as *mut u32)
                            .add(row * CURSOR_SIDE + col)
                            .write(pixel(col, row));
                    }
                }
            }
            core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
            self.position(SET_CURSOR, x, y, hot)
        });
        if let Err(error) = result {
            self.hide()?;
            return Err(error);
        }
        Ok(self)
    }

    fn position(&self, code: Word, x: u32, y: u32, hot: Word) -> Result<(), RequestError> {
        let pos = x as Word | ((y as Word) << 32);
        let words = if hot == 0 { 3 } else { 4 };
        if request(self.0.port, code, [self.0.id, pos, hot, 0], words)? != (0, 0) {
            return Err(RequestError::Protocol);
        }
        Ok(())
    }

    pub fn move_to(&self, x: u32, y: u32) -> Result<(), RequestError> {
        self.position(MOVE_CURSOR, x, y, 0)
    }

    pub fn hide(self) -> Result<(), RequestError> {
        super::destroy(&self.0)
    }
}

/// Counter of the active display pipe, unrelated to commit serials.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VBlankEvent {
    pub sequence: u32,
}

pub fn vblank(port: Word) -> Result<VBlankEvent, RequestError> {
    let (sequence, reserved) = request(port, WAIT_VBLANK, [VERSION, 0, 0, 0], 2)?;
    if sequence > u32::MAX as Word || reserved != 0 {
        return Err(RequestError::Protocol);
    }
    Ok(VBlankEvent {
        sequence: sequence as u32,
    })
}

/// Complete immediately if a frame elapsed since the caller's sample.
/// Otherwise park outside the display service. The caller supplies the
/// sleeping primitive and a limit so a stopped pipe cannot stall it.
/// Samples must be on the same pipe and less than 2^31 frames apart.
pub fn wait_vblank(
    port: Word,
    after: VBlankEvent,
    mut sleeps: usize,
    mut park: impl FnMut() -> Result<(), RequestError>,
) -> Result<Option<VBlankEvent>, RequestError> {
    loop {
        let current = vblank(port)?;
        match current.sequence.wrapping_sub(after.sequence) {
            0 if sleeps == 0 => return Ok(None),
            0 => {
                sleeps -= 1;
                park()?;
            }
            1..=0x7fff_ffff => return Ok(Some(current)),
            _ => return Err(RequestError::Protocol),
        }
    }
}

pub fn mode(port: Word, index: u32) -> Result<Option<Mode>, RequestError> {
    let (a, b) = request(port, ENUMERATE_MODES, [index as Word, 0, 0, 0], 2)?;
    if (a, b) == (0, 0) {
        return Ok(None);
    }
    Mode::decode(a, b).map(Some).ok_or(RequestError::Protocol)
}

pub fn format(port: Word, index: u32) -> Result<Option<(u32, u64)>, RequestError> {
    let (a, b) = request(port, GET_SUPPORTED_FORMATS, [index as Word, 0, 0, 0], 2)?;
    if (a, b) == (0, 0) {
        return Ok(None);
    }
    if a == 0 || a > u32::MAX as Word {
        return Err(RequestError::Protocol);
    }
    Ok(Some((a as u32, b as u64)))
}

pub struct Image {
    port: Word,
    id: Word,
    layout: Layout,
    max_damage: usize,
    pub kind: u8,
    pub features: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresentResult {
    pub presented: u64,
    pub released: u64,
}

/// One queued flip. The delay is a scheduling hint. The previous image
/// stays immutable until the provider confirms its release point.
#[must_use = "wait for the latch before reusing either image"]
pub struct QueuedScanout {
    port: Word,
    image: Word,
    point: Word,
    delay_us: Word,
    poll_budget_us: Option<Word>,
}

#[must_use]
pub enum ScanoutPoll {
    Pending(QueuedScanout),
    Presented(PresentResult),
}

impl QueuedScanout {
    pub fn delay_us(&self) -> Word {
        self.delay_us
    }

    pub fn delay_ms(&self) -> Word {
        self.delay_us.div_ceil(1000)
    }

    /// Sample once on a pollable display. Older providers complete the
    /// blocking request as before. Never replay a lost acknowledgement.
    pub fn poll(mut self) -> Result<ScanoutPoll, RequestError> {
        let Some(budget) = self.poll_budget_us else {
            return self.wait().map(ScanoutPoll::Presented);
        };
        let result = request(self.port, POLL_SCANOUT, [self.image, self.point, 0, 0], 3)?;
        if result.0 == 0 {
            if result.1 == 0 || result.1 > budget {
                return Err(RequestError::Protocol);
            }
            self.delay_us = result.1;
            self.poll_budget_us = Some(budget - result.1);
            return Ok(ScanoutPoll::Pending(self));
        }
        self.confirm(result).map(ScanoutPoll::Presented)
    }

    pub fn wait(self) -> Result<PresentResult, RequestError> {
        let result = request(self.port, WAIT_SCANOUT, [self.image, self.point, 0, 0], 3)?;
        self.confirm(result)
    }

    fn confirm(self, result: (Word, Word)) -> Result<PresentResult, RequestError> {
        if result.0 != self.point {
            return Err(RequestError::Protocol);
        }
        Image::direct_result(result)
    }
}

impl Image {
    pub fn import(surface: &Surface) -> Result<Self, RequestError> {
        let port = surface.port;
        let info = info(port)?;
        let mode = mode(port, 0)?.ok_or(RequestError::Unsupported)?;
        let layout = surface.layout;
        if mode.width as Word != layout.width
            || mode.height as Word != layout.height
            || mode.stride_bytes as Word != layout.stride
            || format(port, 0)? != Some((XRGB8888, LINEAR))
        {
            return Err(RequestError::Unsupported);
        }
        let (id, reserved) = request(
            port,
            IMPORT_IMAGE,
            [surface.id, XRGB8888 as Word, LINEAR as Word, 0],
            5,
        )?;
        if id == 0 || reserved != 0 {
            return Err(RequestError::Protocol);
        }
        Ok(Self {
            port,
            id,
            layout,
            max_damage: info.max_damage as usize,
            kind: info.kind,
            features: info.features,
        })
    }

    pub fn max_damage(&self) -> usize {
        self.max_damage
    }

    fn submit(&self, code: Word, damage: &[Rect]) -> Result<(Word, Word), RequestError> {
        if damage.is_empty() || damage.len() > self.max_damage {
            return Err(RequestError::InvalidArgument);
        }
        let mut args = [self.id, 0, 0, 0];
        for (field, rect) in args[1..].iter_mut().zip(damage) {
            *field = rect
                .packed(self.layout)
                .ok_or(RequestError::InvalidArgument)?;
        }
        request(self.port, code, args, 5)
    }

    pub fn test_commit(&self, damage: &[Rect]) -> Result<(), RequestError> {
        if self.submit(TEST_COMMIT, damage)? != (0, 0) {
            return Err(RequestError::Protocol);
        }
        Ok(())
    }

    pub fn commit(&self, damage: &[Rect]) -> Result<PresentResult, RequestError> {
        let (presented, released) = self.submit(COMMIT, damage)?;
        if presented == 0 || released != presented {
            return Err(RequestError::Protocol);
        }
        Ok(PresentResult {
            presented: presented as u64,
            released: released as u64,
        })
    }

    /// Check support and lease without changing the displayed image.
    pub fn test_scanout(&self) -> Result<(), RequestError> {
        if request(self.port, TEST_SCANOUT, [self.id, 0, 0, 0], 2)? != (0, 0) {
            return Err(RequestError::Protocol);
        }
        Ok(())
    }

    /// Validate the requested primary plane and timing without programming
    /// the link. The driver rechecks both at commit.
    pub fn test_modeset(&self, mode: Mode) -> Result<(), RequestError> {
        let (size, timing) = mode.words();
        if request(self.port, TEST_MODESET, [self.id, size, timing, VERSION], 5)? != (0, 0) {
            return Err(RequestError::Protocol);
        }
        Ok(())
    }

    /// The requesting display owner accepts a blank interval. A missing
    /// acknowledgement pins both images, as for a direct page flip.
    pub fn modeset_scanout(&self, mode: Mode) -> Result<PresentResult, RequestError> {
        let (size, timing) = mode.words();
        let reply = request(self.port, MODESET_SCANOUT, [self.id, size, timing, VERSION], 5)?;
        Self::direct_result(reply)
    }

    /// Present the entire image without copying. The caller must keep
    /// every CPU alias immutable until a subsequent result releases this
    /// point, or release() succeeds. Zero means no previous direct reader.
    /// On transport loss, keep both images pinned and stop writing.
    pub fn scanout(&self) -> Result<PresentResult, RequestError> {
        self.scanout_writes(&[])
    }

    /// The nonempty list must cover every CPU write to this allocation
    /// since its previous latch, including repairs from other buffers.
    /// With no hint, the provider synchronizes the entire image.
    pub fn scanout_writes(&self, writes: &[Rect]) -> Result<PresentResult, RequestError> {
        Self::direct_result(self.submit_scanout(SCANOUT, writes)?)
    }

    /// Queue once and return control to the caller's event loop. On error
    /// leave both images pinned, even if the provider did not reply.
    pub fn queue_scanout(&self, writes: &[Rect]) -> Result<QueuedScanout, RequestError> {
        if self.features & QUEUED_SCANOUT == 0 {
            return Err(RequestError::Unsupported);
        }
        // Select once. Never retry a possibly posted flip using the old opcode.
        let precise = self.features & QUEUED_SCANOUT_US != 0;
        let code = if precise { QUEUE_SCANOUT_US } else { QUEUE_SCANOUT };
        let (point, delay) = self.submit_scanout(code, writes)?;
        let delay_us = if precise { delay } else { delay.saturating_mul(1000) };
        if point == 0 || delay_us > MAX_SCANOUT_WAIT_US {
            return Err(RequestError::Protocol);
        }
        let poll_budget_us = (self.features & POLLABLE_SCANOUT != 0)
            .then_some(MAX_SCANOUT_WAIT_US - delay_us);
        Ok(QueuedScanout { port: self.port, image: self.id, point, delay_us, poll_budget_us })
    }

    /// Synchronous convenience for clients that park outside the provider.
    /// Even a failed or interrupted park still requires the latch reply.
    pub fn scanout_with_wait(
        &self, writes: &[Rect], park: impl FnOnce(Word),
    ) -> Result<PresentResult, RequestError> {
        if self.features & QUEUED_SCANOUT == 0 {
            return self.scanout_writes(writes);
        }
        let queued = self.queue_scanout(writes)?;
        if queued.delay_ms() != 0 {
            park(queued.delay_ms());
        }
        queued.wait()
    }

    fn submit_scanout(&self, code: Word, writes: &[Rect]) -> Result<(Word, Word), RequestError> {
        if writes.is_empty() {
            request(self.port, code, [self.id, 0, 0, 0], 2)
        } else {
            self.submit(code, writes)
        }
    }

    fn direct_result((presented, released): (Word, Word)) -> Result<PresentResult, RequestError> {
        if presented == 0 || released >= presented {
            return Err(RequestError::Protocol);
        }
        Ok(PresentResult {
            presented: presented as u64,
            released: released as u64,
        })
    }

    pub fn release(self) -> Result<(), RequestError> {
        request(self.port, RELEASE_IMAGE, [self.id, 0, 0, 0], 2)?;
        Ok(())
    }
}
