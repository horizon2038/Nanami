//! Single-plane presentation on the selected display endpoint. No render API
//! is implied. Wire fields are packed in 64-bit service message registers.
use crate::Word;

pub const VERSION: Word = 1;
pub const GET_DISPLAY_INFO: Word = 0x5010;
pub const ENUMERATE_MODES: Word = 0x5011;
pub const GET_SUPPORTED_FORMATS: Word = 0x5012;
pub const IMPORT_IMAGE: Word = 0x5013;
pub const RELEASE_IMAGE: Word = 0x5014;
pub const TEST_COMMIT: Word = 0x5015;
pub const COMMIT: Word = 0x5016;
/// One hardware sample per request. [VERSION, 0, 0, 0] returns
/// [wrapping 32-bit pipe sequence, 0]. Waiters park on the client.
pub const WAIT_VBLANK: Word = 0x5017;
// Opt in explicitly. COMMIT always releases its source before reply.
// SCANOUT pins the new complete image and retires the previous point.
pub const TEST_SCANOUT: Word = 0x5018;
pub const SCANOUT: Word = 0x5019;
pub const CREATE_SCANOUT: Word = 0x501a;

pub const FRAMEBUFFER: u8 = 1;
pub const NATIVE: u8 = 2;
pub const VIRTUAL: u8 = 3;
pub const PAGE_FLIP: u64 = 1 << 1;
pub const VBLANK: u64 = 1 << 3;
pub const DIRECT_SCANOUT: u64 = 1 << 4;
pub const DAMAGE_TRACKING: u64 = 1 << 6;
pub const MAX_DAMAGE: usize = 3;

pub const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
pub const ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
pub const XBGR8888: u32 = u32::from_le_bytes(*b"XB24");
pub const LINEAR: u64 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayInfo {
    pub kind: u8,
    pub max_damage: u8,
    pub features: u64,
}

impl DisplayInfo {
    pub fn words(self) -> (Word, Word) {
        (
            VERSION | ((self.kind as Word) << 16) | ((self.max_damage as Word) << 24),
            self.features as Word,
        )
    }

    pub fn decode(header: Word, features: Word) -> Option<Self> {
        let kind = (header >> 16) as u8;
        let max_damage = (header >> 24) as u8;
        if header & 0xffff != VERSION
            || header >> 32 != 0
            || !matches!(kind, FRAMEBUFFER | NATIVE | VIRTUAL)
            || !(1..=MAX_DAMAGE).contains(&(max_damage as usize))
        {
            return None;
        }
        Some(Self {
            kind,
            max_damage,
            features: features as u64,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    /// Zero means that the active timing is unknown.
    pub refresh_millihz: u32,
    pub stride_bytes: u32,
}

impl Mode {
    pub fn words(self) -> (Word, Word) {
        (
            self.width as Word | ((self.height as Word) << 32),
            self.stride_bytes as Word | ((self.refresh_millihz as Word) << 32),
        )
    }

    pub fn decode(size: Word, timing: Word) -> Option<Self> {
        let mode = Self {
            width: size as u32,
            height: (size >> 32) as u32,
            stride_bytes: timing as u32,
            refresh_millihz: (timing >> 32) as u32,
        };
        if mode.width == 0 || mode.height == 0 || mode.width.checked_mul(4)? > mode.stride_bytes {
            return None;
        }
        Some(mode)
    }
}
