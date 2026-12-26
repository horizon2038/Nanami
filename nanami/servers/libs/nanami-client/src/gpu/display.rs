//! Display transactions using the capability already selected for Honoka.
use super::{request, Layout, Rect, RequestError, Surface, Word};
pub use nanami_uapi::gfx::display::transaction::*;

pub fn info(port: Word) -> Result<DisplayInfo, RequestError> {
    let (a, b) = request(port, GET_DISPLAY_INFO, [VERSION, 0, 0, 0], 2)?;
    DisplayInfo::decode(a, b).ok_or(RequestError::Protocol)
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

    pub fn release(self) -> Result<(), RequestError> {
        request(self.port, RELEASE_IMAGE, [self.id, 0, 0, 0], 2)?;
        Ok(())
    }
}
