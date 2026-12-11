use super::*;

pub(super) fn sync_file_range(runtime: &Runtime, pid: Word, args: [Word; 6]) -> Result<Word, i32> {
    let [fd, offset, bytes, flags, _, _] = args;
    if flags & !nanami_client::vfs::SYNC_RANGE_FLAGS != 0 || (offset as isize) < 0
        || (bytes as isize) < 0 || offset.checked_add(bytes).is_none_or(|end| end > isize::MAX as Word)
    {
        return Err(EINVAL);
    }
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    match file.kind {
        LinuxFileKind::MemoryFile => Ok(0), // RAM files have no disk writeback.
        LinuxFileKind::Posix => {
            posix::posix_sync_range(runtime.posix_port, file.posix_fd, offset, bytes, flags)
                .map_err(map_request_error)?;
            Ok(0)
        }
        _ => Err(EINVAL),
    }
}

pub(super) fn sys_fsync(runtime: &mut Runtime, pid: Word, fd: Word) -> Result<Word, i32> {
    sync_fd(runtime, pid, fd, false)
}

pub(super) fn sys_syncfs(runtime: &Runtime, pid: Word, fd: Word) -> Result<Word, i32> {
    sync_fd(runtime, pid, fd, true)
}

fn sync_fd(runtime: &Runtime, pid: Word, fd: Word, sync_mount: bool) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    let overlay_root = file.kind == LinuxFileKind::VirtualDirectory
        && file.resource == VirtualNode::Root.id();
    if file.kind != LinuxFileKind::Posix && !overlay_root {
        return Err(EINVAL);
    }
    // The guest root overlay and POSIX files share the ext2 mount.
    // fdatasync uses the stronger per-file fsync operation.
    if sync_mount || overlay_root {
        posix::posix_sync(runtime.posix_port)
    } else {
        posix::posix_fsync(runtime.posix_port, file.posix_fd)
    }.map_err(map_request_error)?;
    Ok(0)
}

pub(super) fn sys_sync(runtime: &mut Runtime) -> Result<Word, i32> {
    // Linux sync(2) has no error return. ext2 retains any writeback error for
    // subsequent fsync/fdatasync/syncfs calls, which do report it.
    let _ = posix::posix_sync(runtime.posix_port);
    Ok(0)
}
