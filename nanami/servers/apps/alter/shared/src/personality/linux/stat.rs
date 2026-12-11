//! Linux metadata encoding, shared by pathname, descriptor and statx replies.
use super::{Word, LINUX_STATX_SIZE};

const STATX_TYPE: u32 = 0x001;
const STATX_MODE: u32 = 0x002;
const STATX_NLINK: u32 = 0x004;
const STATX_INO: u32 = 0x100;
const STATX_SIZE: u32 = 0x200;

pub(super) fn unpack_inode_metadata(value: Word, fallback_mode: Word) -> (Word, Word, Word) {
    let mode = (value >> 32) & u16::MAX as Word;
    if mode != 0 {
        return (value & u32::MAX as Word, mode, value >> 48);
    }
    (value, fallback_mode, 1)
}

pub(super) unsafe fn write_statx_buffer(
    base: Word,
    inode: Word,
    size: Word,
    mode: Word,
    links_count: Word,
) {
    unsafe {
        core::ptr::write_bytes(base as *mut u8, 0, LINUX_STATX_SIZE);
        // The reply carries synthesized ownership and block counts. Only
        // advertise fields derived from the supplied inode metadata.
        core::ptr::write_unaligned(
            base as *mut u32,
            STATX_TYPE | STATX_MODE | STATX_NLINK | STATX_INO | STATX_SIZE,
        );
        core::ptr::write_unaligned((base + 4) as *mut u32, 4096);
        core::ptr::write_unaligned((base + 16) as *mut u32, links_count as u32);
        core::ptr::write_unaligned((base + 28) as *mut u16, mode as u16);
        core::ptr::write_unaligned((base + 32) as *mut u64, inode as u64);
        core::ptr::write_unaligned((base + 40) as *mut u64, size as u64);
        core::ptr::write_unaligned(
            (base + 48) as *mut u64,
            size.saturating_add(511) as u64 / 512,
        );
    }
}
