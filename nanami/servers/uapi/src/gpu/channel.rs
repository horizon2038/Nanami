//! Byte ranges within one shared graphics allocation. Each stream follows
//! Mesa's vn_ring_get_layout with no extra area. No native pointers or Rust
//! object representations appear in the command or reply data.
use super::resource::allocation_size;

pub const VERSION: u32 = 1;
pub const HEAD: usize = 0;
pub const TAIL: usize = 64;
pub const STATUS: usize = 128;
pub const DATA: usize = 192;
pub const IDLE: u32 = 1;
pub const FATAL: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedRegion {
    pub resource: u64,
    pub offset: u64,
    pub length: u64,
}

impl SharedRegion {
    pub fn range(self, handle: u64, size: usize) -> Option<core::ops::Range<usize>> {
        let end = self.offset.checked_add(self.length)?;
        (self.resource == handle && handle != 0 && self.length != 0 && end <= size as u64)
            .then_some(self.offset as usize..end as usize)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Descriptor {
    pub version: u32,
    pub command_bytes: u32,
    pub reply_bytes: u32,
    pub reserved: u32,
}

impl Descriptor {
    /// Capacities are powers of two. Reserve bits 16..31 for future flags.
    pub fn encode(self) -> Option<usize> {
        self.layout(1)?;
        Some(
            (self.version as usize) << 32
                | (self.reply_bytes.trailing_zeros() as usize) << 8
                | self.command_bytes.trailing_zeros() as usize,
        )
    }

    pub fn decode(word: usize) -> Option<Self> {
        let descriptor = Self {
            version: (word >> 32) as u32,
            command_bytes: 1u32.checked_shl((word & 255) as u32)?,
            reply_bytes: 1u32.checked_shl(((word >> 8) & 255) as u32)?,
            reserved: 0,
        };
        (descriptor.encode()? == word).then_some(descriptor)
    }

    pub fn layout(self, resource: u64) -> Option<Layout> {
        if self.version != VERSION || self.reserved != 0 || resource == 0 {
            return None;
        }
        for bytes in [self.command_bytes, self.reply_bytes] {
            if bytes < 64 || !bytes.is_power_of_two() {
                return None;
            }
        }
        let command = SharedRegion {
            resource,
            offset: 0,
            length: DATA as u64 + u64::from(self.command_bytes),
        };
        let reply = SharedRegion {
            resource,
            offset: command.length,
            length: DATA as u64 + u64::from(self.reply_bytes),
        };
        let bytes = allocation_size(usize::try_from(reply.offset + reply.length).ok()?)?;
        Some(Layout {
            command,
            reply,
            bytes,
        })
    }
}

pub struct Layout {
    pub command: SharedRegion,
    pub reply: SharedRegion,
    pub bytes: usize,
}
