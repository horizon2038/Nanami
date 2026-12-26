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
        let (presented, released) = if writes.is_empty() {
            request(self.port, SCANOUT, [self.id, 0, 0, 0], 2)?
        } else {
            self.submit(SCANOUT, writes)?
        };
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
