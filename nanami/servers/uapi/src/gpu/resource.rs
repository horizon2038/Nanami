//! Graphics resource control. Names are valid only with the issuing session
//! and authenticated IPC sender. No physical addresses cross this interface.
use super::{MAX_BUFFER_BYTES, MAX_DIMENSION};
pub use crate::gfx::display::transaction::{ARGB8888, LINEAR, XBGR8888, XRGB8888};
use crate::Word;

pub const VERSION: Word = 1;
pub const GET_PROTOCOL_INFO: Word = 0x6020;
pub const OPEN_SESSION: Word = 0x6021;
pub const CLOSE_SESSION: Word = 0x6022;
pub const CREATE_RESOURCE: Word = 0x6023;
pub const RELEASE_RESOURCE: Word = 0x6024;
pub const EXPORT_RESOURCE: Word = 0x6025;
pub const IMPORT_RESOURCE: Word = 0x6026;
pub const MAP_RESOURCE: Word = 0x6027;
pub const UNMAP_RESOURCE: Word = 0x6028;
pub const CREATE_IMAGE: Word = 0x6029;
pub const QUERY_RESOURCE: Word = 0x602a;
pub const CREATE_SYNC: Word = 0x602b;
pub const WAIT_SYNC: Word = 0x602c;
pub const SIGNAL_SYNC: Word = 0x602d;
pub const QUERY_SYNC: Word = 0x602e;
pub const CANCEL_WAIT: Word = 0x602f;

pub const CREATE_CHANNEL: Word = 0x6030;
pub const ACCEPT_CHANNEL: Word = 0x6031;
pub const CREATE_PACKED_IMAGE: Word = 0x6032;
pub const IMPORT_FROM: Word = 0x6033;
pub const CREATE_MAPPED_IMAGE: Word = 0x6034;

pub const SYSTEM_RAM: Word = 1;
pub const LINEAR_IMAGE: Word = 2;
pub const TIMELINE: Word = 4;
pub const SHARED_CHANNEL: Word = 8;
pub const PACKED_IMAGE: Word = 16;
pub const MAPPED_IMAGE: Word = 32;
pub const FEATURES: Word = SYSTEM_RAM | LINEAR_IMAGE | TIMELINE | SHARED_CHANNEL | PACKED_IMAGE | MAPPED_IMAGE;
pub const SYNC_NOTIFICATION: Word = 1;

pub const READ: Word = 1;
pub const WRITE: Word = 1 << 1;
pub const MAP: Word = 1 << 2;
pub const SHARE: Word = 1 << 3;
pub const WAIT: Word = 1 << 7;
pub const SIGNAL: Word = 1 << 8;
pub const CPU_MAPPING: Word = READ | WRITE | MAP;
pub const BUFFER_RIGHTS: Word = CPU_MAPPING | SHARE;
pub const IMAGE_RIGHTS: Word = READ | WRITE | SHARE;
pub const SYNC_RIGHTS: Word = WAIT | SIGNAL | SHARE;

pub fn allocation_size(bytes: Word) -> Option<Word> {
    if !(1..=MAX_BUFFER_BYTES).contains(&bytes) {
        return None;
    }
    Some((bytes + 4095) & !4095)
}

/// One linear plane. The buffer handle travels separately. The wire encoding
/// carries a byte offset, byte pitch and a DRM FourCC. Modifier is implicit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageDescriptor {
    pub width: u16,
    pub height: u16,
    pub stride: u32,
    pub offset: u32,
    pub format: u32,
    pub modifier: u64,
}

impl ImageDescriptor {
    pub fn fits(self, bytes: Word) -> bool {
        let row = self.width as Word * 4;
        let stride = self.stride as Word;
        let height = self.height as Word;
        self.modifier == LINEAR
            && matches!(self.format, XRGB8888 | ARGB8888 | XBGR8888)
            && (1..=MAX_DIMENSION).contains(&(self.width as Word))
            && (1..=MAX_DIMENSION).contains(&height)
            && stride >= row
            && stride & 3 == 0
            && self.offset & 3 == 0
            && stride
                .checked_mul(height - 1)
                .and_then(|n| n.checked_add(self.offset as Word))
                .and_then(|n| n.checked_add(row))
                .is_some_and(|end| end <= bytes)
    }

    /// Alpha maps complete writable allocations. A mapped image has no
    /// prefix, row padding or additional pages outside its packed pixels.
    pub fn packed_bytes(self) -> Option<Word> {
        if self.offset != 0 || self.stride != self.width as u32 * 4 {
            return None;
        }
        let bytes = allocation_size((self.stride as Word).checked_mul(self.height as Word)?)?;
        self.fits(bytes).then_some(bytes)
    }

    /// A dedicated allocation may include explicitly shared row padding.
    /// No prefix or extra pages belonging to another view are permitted.
    pub fn mapped_bytes(self) -> Option<Word> {
        if self.offset != 0 {
            return None;
        }
        let bytes = allocation_size((self.stride as Word).checked_mul(self.height as Word)?)?;
        self.fits(bytes).then_some(bytes)
    }

    pub fn words(self) -> Option<(Word, Word)> {
        self.fits(MAX_BUFFER_BYTES).then_some((
            self.width as Word | (self.height as Word) << 16 | (self.stride as Word) << 32,
            self.offset as Word | (self.format as Word) << 32,
        ))
    }

    pub fn decode(a: Word, b: Word, bytes: Word) -> Option<Self> {
        let image = Self {
            width: a as u16,
            height: (a >> 16) as u16,
            stride: (a >> 32) as u32,
            offset: b as u32,
            format: (b >> 32) as u32,
            modifier: LINEAR,
        };
        image.fits(bytes).then_some(image)
    }
}
