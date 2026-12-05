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
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if file.kind == LinuxFileKind::VirtualDirectory && file.resource == VirtualNode::Root.id() {
        // Alter overlays virtual entries on the guest root directory. Its real
        // directory entries still live on ext2 and must be synchronized too.
        posix::posix_sync(runtime.posix_port).map_err(map_request_error)?;
        return Ok(0);
    }
    if file.kind != LinuxFileKind::Posix {
        return Err(EINVAL);
    }
    // fdatasync currently uses the stronger fsync operation. ext2 flushes its
    // shared metadata as well, so syncfs on a real filesystem fd uses this path.
    posix::posix_fsync(runtime.posix_port, file.posix_fd).map_err(map_request_error)?;
    Ok(0)
}

pub(super) fn sys_sync(runtime: &mut Runtime) -> Result<Word, i32> {
    // Linux sync(2) has no error return. ext2 retains any writeback error for
    // subsequent fsync/fdatasync/syncfs calls, which do report it.
    let _ = posix::posix_sync(runtime.posix_port);
    Ok(0)
}
