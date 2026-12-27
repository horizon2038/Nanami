//! Per-session wgpu worker, protocol v1. All fields are little-endian.
//! Only the native launcher and its isolated Vulkan worker map these pages.
//! No guest address, native pointer or Vulkan handle is sent on the wire.
use super::{venus, Word};

pub const WORKER_ABI: u32 = 4;
pub const VERSION: u32 = 1;
pub const ATTACH: Word = (venus::VERSION << 32) | 5;
pub const DISPATCH: Word = (venus::VERSION << 32) | 6;
pub const WORKER_DISPATCH: u32 = 6;

/// Request and reply each have one page. The supervisor delivers only
/// the length and sequence number after the producer publishes its data.
pub const REGISTER: u32 = 0x4010_4e70;
/// Register the worker and acquire a separate Venus render provider for
/// its Vulkan adapter in one call. Payload is the full five-u32 record.
pub const REGISTER_GPU: u32 = 0x4014_4e77;
pub const RECEIVE: u32 = 0x8030_4e71;
pub const COMPLETE: u32 = 0x4010_4e72;
pub const WORKER_EXPORT: u32 = 2;
pub const WORKER_CLOSE: u32 = 5;
pub const OUTPUT: u64 = 1;

// INFO returns device type, vendor, device, driver and adapter name.
// CREATE accepts width, height, compute flag and UTF-8 WGSL.
// DRAW accepts vertex and instance counts, clear RGBA (f32) and
// optional workgroup counts. Zero groups disables the compute pass.
pub const INFO: u32 = 1;
pub const CREATE: u32 = 2;
pub const DRAW: u32 = 3;
/// Optional profiling build. Returns seven little-endian u64s, frame
/// count followed by cumulative CPU wall time in nanoseconds for encoding,
/// submission, mapping and polling, callback, unmapping and completion.
pub const PROFILE: u32 = 4;
pub const PROFILE_WORDS: usize = 7;
pub const SOFTWARE: u32 = 1;
pub const DISCRETE: u32 = 2;
pub const INTEGRATED: u32 = 3;
pub const OTHER: u32 = 4;
pub const INFO_TEXT_BYTES: usize = 256;
pub const MAX_OUTPUT: usize = venus::PAGE * venus::MAX_EXPORT_PAGES;
pub const MAX_SOURCE: usize = venus::PAGE - 16;
pub const DRAW_BYTES: usize = 40;

pub fn layout(width: u32, height: u32) -> Option<(usize, usize)> {
    // WebGPU copies from a texture into a storage buffer require rows
    // padded to a multiple of COPY_BYTES_PER_ROW_ALIGNMENT.
    let stride = (width as usize)
        .checked_mul(4)?
        .checked_next_multiple_of(256)?;
    let bytes = stride.checked_mul(height as usize)?;
    if bytes == 0 || bytes > MAX_OUTPUT {
        return None;
    }
    Some((stride, bytes))
}
