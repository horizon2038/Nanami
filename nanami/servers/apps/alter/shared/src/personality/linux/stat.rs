//! Linux metadata encoding, shared by pathname, descriptor and statx replies.
use super::{Word, LINUX_STATX_SIZE};
use nanami_uapi::vfs::StatAttributes;

const STATX_TYPE: u32 = 0x001;
const STATX_MODE: u32 = 0x002;
const STATX_NLINK: u32 = 0x004;
const STATX_UID: u32 = 0x008;
const STATX_GID: u32 = 0x010;
const STATX_ATIME: u32 = 0x020;
const STATX_MTIME: u32 = 0x040;
const STATX_CTIME: u32 = 0x080;
const STATX_BLOCKS: u32 = 0x400;
const STATX_INO: u32 = 0x100;
const STATX_SIZE: u32 = 0x200;

pub(super) fn unpack_inode_metadata(value: Word, fallback_mode: Word) -> (Word, Word, Word) {
    let mode = (value >> 32) & u16::MAX as Word;
    if mode != 0 {
        return (value & u32::MAX as Word, mode, value >> 48);
    }
    (value, fallback_mode, 1)
}

/// Query the final inode only. A successful access query grants no authority
/// for a later open, and the owner class takes precedence over group/other.
pub(super) fn allows_access(
    bits: Word, requested: Word, uid: Word, owner: Word, in_group: bool,
) -> bool {
    if uid == 0 {
        // A regular file still needs at least one execute bit.
        return requested & 1 == 0 || bits & 0o170000 != 0o100000 || bits & 0o111 != 0;
    }
    let shift = if uid == owner { 6 } else if in_group { 3 } else { 0 };
    ((bits >> shift) & requested) == requested
}

pub(super) unsafe fn write_statx_buffer(
    base: Word,
    inode: Word,
    size: Word,
    mode: Word,
    links_count: Word,
    attributes: Option<StatAttributes>,
) {
    unsafe {
        core::ptr::write_bytes(base as *mut u8, 0, LINUX_STATX_SIZE);
        // Personality-owned nodes do not supply disk ownership or timestamps.
        let mut mask = STATX_TYPE | STATX_MODE | STATX_NLINK | STATX_INO | STATX_SIZE;
        if attributes.is_some() {
            mask |= STATX_UID | STATX_GID | STATX_ATIME | STATX_MTIME | STATX_CTIME | STATX_BLOCKS;
        }
        core::ptr::write_unaligned(base as *mut u32, mask);
        core::ptr::write_unaligned((base + 4) as *mut u32, 4096);
        core::ptr::write_unaligned((base + 16) as *mut u32, links_count as u32);
        core::ptr::write_unaligned((base + 28) as *mut u16, mode as u16);
        core::ptr::write_unaligned((base + 32) as *mut u64, inode as u64);
        core::ptr::write_unaligned((base + 40) as *mut u64, size as u64);
        if let Some(a) = attributes {
            core::ptr::write_unaligned((base + 4) as *mut u32, a.block_size);
            core::ptr::write_unaligned((base + 20) as *mut u32, a.uid);
            core::ptr::write_unaligned((base + 24) as *mut u32, a.gid);
            core::ptr::write_unaligned((base + 48) as *mut u64, u64::from(a.blocks));
            // ext2 records second resolution. Leave nanoseconds and btime zero.
            core::ptr::write_unaligned((base + 64) as *mut i64, i64::from(a.atime));
            core::ptr::write_unaligned((base + 96) as *mut i64, i64::from(a.ctime));
            core::ptr::write_unaligned((base + 112) as *mut i64, i64::from(a.mtime));
        } else {
            core::ptr::write_unaligned((base + 48) as *mut u64, size.saturating_add(511) as u64 / 512);
        }
    }
}

/// Complete the architecture's zero-initialized struct stat. Both supported
/// ABIs place st_blocks and timespecs alike, but ownership starts earlier on Arm.
pub(super) unsafe fn write_stat_attributes(base: Word, uid_offset: usize, a: StatAttributes) {
    unsafe {
        core::ptr::write_unaligned((base + uid_offset) as *mut u32, a.uid);
        core::ptr::write_unaligned((base + uid_offset + 4) as *mut u32, a.gid);
        core::ptr::write_unaligned((base + 56) as *mut u32, a.block_size);
        core::ptr::write_unaligned((base + 64) as *mut u64, u64::from(a.blocks));
        core::ptr::write_unaligned((base + 72) as *mut i64, i64::from(a.atime));
        core::ptr::write_unaligned((base + 88) as *mut i64, i64::from(a.mtime));
        core::ptr::write_unaligned((base + 104) as *mut i64, i64::from(a.ctime));
    }
}
