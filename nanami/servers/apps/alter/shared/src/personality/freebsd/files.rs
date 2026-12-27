//! FreeBSD 12+ amd64 file metadata and virtual directory records.
//! Legacy FreeBSD 11 numbers are handled separately in the dispatcher.
use super::{linux, LinuxSyscallContext, Runtime, Word};
use crate::state::LinuxFileKind;

pub(super) const FSTAT: Word = 551;
pub(super) const FSTATAT: Word = 552;
pub(super) const GETDIRENTRIES: Word = 554;

const AT_SYMLINK_NOFOLLOW: Word = 0x0200;
const AT_EMPTY_PATH: Word = 0x4000;
const NAME_OFFSET: usize = 24;

pub(super) fn device(major: Word, minor: Word) -> u64 {
    let (major, minor) = (major as u64, minor as u64);
    ((major & 0xffffff00) << 32)
        | ((major & 0xff) << 8)
        | ((minor & 0xff00) << 24)
        | (minor & 0xffff00ff)
}

pub(super) fn stat(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Result<Word, i32> {
    let [fd, second, third, flags, ..] = context.args;
    let (path, address, flags) = if context.number == FSTAT {
        (None, second, AT_EMPTY_PATH)
    } else {
        (Some(second), third, flags as u32 as Word)
    };
    if flags & !(AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW) != 0 {
        return Err(22);
    }
    let stat = linux::metadata::describe(
        runtime,
        pid,
        fd,
        path,
        flags & AT_EMPTY_PATH != 0,
        flags & AT_SYMLINK_NOFOLLOW == 0,
    )?;
    let mut data = [0u8; 224];
    data[8..16].copy_from_slice(&stat.inode.to_le_bytes());
    data[16..24].copy_from_slice(&stat.links.to_le_bytes());
    data[24..26].copy_from_slice(&(stat.mode as u16).to_le_bytes());
    data[40..48].copy_from_slice(&device(stat.major, stat.minor).to_le_bytes());
    data[112..120].copy_from_slice(&stat.size.to_le_bytes());
    let (mut blocks, mut block_size) = (stat.size.div_ceil(512) as u64, 4096u32);
    if let Some(a) = stat.attributes {
        data[28..32].copy_from_slice(&a.uid.to_le_bytes());
        data[32..36].copy_from_slice(&a.gid.to_le_bytes());
        for (offset, time) in [(48, a.atime), (64, a.mtime), (80, a.ctime)] {
            data[offset..offset + 8].copy_from_slice(&i64::from(time).to_le_bytes());
        }
        blocks = u64::from(a.blocks);
        block_size = a.block_size;
    }
    data[120..128].copy_from_slice(&blocks.to_le_bytes());
    data[128..132].copy_from_slice(&block_size.to_le_bytes());
    linux::write_guest_bytes(runtime, pid, address, &data)?;
    Ok(0)
}

pub(super) fn entries(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Result<Word, i32> {
    let [fd, address, count, base, ..] = context.args;
    let file = runtime.linux_file(pid, fd).ok_or(9)?;
    if file.kind != LinuxFileKind::VirtualDirectory || file.is_root_directory() {
        return Err(if file.kind == LinuxFileKind::Posix {
            95
        } else {
            20
        });
    }
    if address == 0 {
        return Err(14);
    }
    if base != 0 {
        linux::write_guest_bytes(runtime, pid, base, &file.offset.to_le_bytes())?;
    }
    linux::virtual_files::virtual_entries(
        runtime,
        pid,
        fd,
        address,
        count,
        NAME_OFFSET,
        |scratch, inode, next, kind, name| {
            let len = (NAME_OFFSET + name.len() + 1).next_multiple_of(8);
            // The shared iterator reserves this complete record in the
            // supervisor's scratch mapping before invoking the encoder.
            let data = unsafe { core::slice::from_raw_parts_mut(scratch as *mut u8, len) };
            data[0..8].copy_from_slice(&inode.to_le_bytes());
            data[8..16].copy_from_slice(&next.to_le_bytes());
            data[16..18].copy_from_slice(&(len as u16).to_le_bytes());
            data[18] = kind as u8;
            data[19] = 0;
            data[20..22].copy_from_slice(&(name.len() as u16).to_le_bytes());
            data[22..24].fill(0);
            data[NAME_OFFSET..NAME_OFFSET + name.len()].copy_from_slice(name);
            data[NAME_OFFSET + name.len()..].fill(0);
        },
    )
}
