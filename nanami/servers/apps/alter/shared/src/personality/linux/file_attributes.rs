//! Persistent permission changes, using the same rooted namespace as open/stat.
use super::*;
use crate::posix::{posix_fchmod, posix_fchown, posix_fsetattr_as};
use nanami_client::vfs::{
    PathCredentials, VFS_PATH_CHMOD, VFS_PATH_CHOWN, VFS_PATH_DIRECTORY_ROOT, VFS_PATH_FOLLOW_FINAL,
};

pub(super) const AT_SYMLINK_NOFOLLOW: Word = 0x100;
const MODE_BITS: Word = 0o7777;

pub(super) enum Update {
    Mode(Word),
    Owner { uid: Word, gid: Word },
}

impl Update {
    fn wire(&self) -> (Word, Word) {
        match *self {
            Self::Mode(mode) => (VFS_PATH_CHMOD, mode & MODE_BITS),
            Self::Owner { uid, gid } => (VFS_PATH_CHOWN, uid as u32 as Word | (gid << 32)),
        }
    }
}

fn slave(runtime: &mut Runtime, pid: Word, id: Word, update: Update) -> Result<Word, i32> {
    let caller = runtime.managed_process(pid).ok_or(ESRCH)?.rootfs.credentials;
    let pair = runtime.ptys.get_mut(id).map_err(|_| ENOENT)?;
    if caller.uid != 0 && caller.uid != pair.owner.uid { return Err(EPERM); }
    match update {
        Update::Mode(mode) => pair.mode = (mode & 0o777) as u16,
        Update::Owner { uid, gid } => {
            let uid = uid as u32;
            let gid = gid as u32;
            if caller.uid != 0 && ((uid != u32::MAX && uid != caller.uid)
                || (gid != u32::MAX && gid != pair.owner.gid && gid != caller.gid))
            {
                return Err(EPERM);
            }
            if uid != u32::MAX { pair.owner.uid = uid; }
            if gid != u32::MAX { pair.owner.gid = gid; }
        }
    }
    Ok(0)
}

pub(super) fn descriptor(runtime: &mut Runtime, pid: Word, fd: Word, update: Update) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if file.kind == LinuxFileKind::PtySlave {
        return slave(runtime, pid, file.resource, update);
    }
    let fs = &runtime.managed_process(pid).ok_or(ESRCH)?.rootfs;
    if fs.readonly {
        return Err(EROFS);
    }
    if !file.has_posix_backend() {
        return Err(EOPNOTSUPP);
    }
    let (operation, value) = update.wire();
    if fs.credentials != PathCredentials::default() {
        posix_fsetattr_as(&runtime.posix, file.posix_fd, operation, value, fs.credentials)
            .map_err(namespace::path_error)?;
        return Ok(0);
    }
    let send = match update {
        Update::Mode(_) => posix_fchmod,
        Update::Owner { .. } => posix_fchown,
    };
    send(&runtime.posix, file.posix_fd, value).map_err(namespace::path_error)?;
    Ok(0)
}

pub(super) fn at(
    runtime: &mut Runtime,
    pid: Word,
    directory: Word,
    path_ptr: Word,
    update: Update,
    flags: Word,
) -> Result<Word, i32> {
    if flags & !(AT_SYMLINK_NOFOLLOW | LINUX_AT_EMPTY_PATH) != 0 {
        return Err(EINVAL);
    }
    let mut bytes = read_c_string(runtime, pid, path_ptr)?;
    if bytes == 0 && flags & LINUX_AT_EMPTY_PATH != 0 {
        if !is_at_fdcwd(directory) {
            return descriptor(runtime, pid, directory, update);
        }
        unsafe { *(runtime.posix_scratch as *mut u8) = b'.' };
        bytes = 1;
    }
    let follow = flags & AT_SYMLINK_NOFOLLOW == 0;
    let bytes = resolve_at(runtime, pid, directory, bytes, follow)?;
    let name = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, bytes) };
    if pty::number(name).is_some() {
        let id = pty::path_id(runtime, pid, name)?;
        return slave(runtime, pid, id, update);
    }
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_scratch, bytes)?;
    let mut path = [0u8; LINUX_CWD_MAX];
    let bytes = bytes as usize;
    if bytes >= path.len() {
        return Err(ENAMETOOLONG);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(runtime.posix_scratch as *const u8, path.as_mut_ptr(), bytes);
    }
    let (operation, value) = update.wire();
    namespace::request_path(
        runtime,
        pid,
        operation,
        VFS_PATH_DIRECTORY_ROOT,
        &path[..bytes],
        &value.to_le_bytes(),
        if follow { VFS_PATH_FOLLOW_FINAL } else { 0 },
        0,
    )?;
    Ok(0)
}
