use super::*;

pub(super) fn sys_fallocate(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    mode: Word,
    offset: Word,
    length: Word,
) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if (offset as isize) < 0 || (length as isize) <= 0 {
        return Err(EINVAL);
    }
    let end = offset
        .checked_add(length)
        .filter(|end| *end <= isize::MAX as Word)
        .ok_or(EFBIG)?;
    let keep_size = nanami_client::vfs::VFS_ALLOCATE_KEEP_SIZE;
    if mode & !keep_size != 0 {
        return Err(EOPNOTSUPP);
    }
    if file.kind == LinuxFileKind::MemoryFile {
        return super::memfd::allocate(runtime, file, offset, end, mode & keep_size != 0);
    }
    if file.kind != LinuxFileKind::Posix {
        return Err(ENODEV);
    }
    if file.resource & LINUX_O_ACCMODE == LINUX_O_RDONLY {
        return Err(EBADF);
    }
    posix::posix_fallocate(runtime.posix_port, file.posix_fd, offset, length, mode)
        .map_err(map_request_error)?;
    Ok(0)
}

pub(super) fn sys_ftruncate(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    length: Word,
) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if file.kind == LinuxFileKind::MemoryFile {
        return super::memfd::truncate(runtime, file, length);
    }
    if (length as isize) < 0
        || file.kind != LinuxFileKind::Posix
        || file.resource & LINUX_O_ACCMODE == LINUX_O_RDONLY
    {
        return Err(EINVAL);
    }
    posix::posix_ftruncate(runtime.posix_port, file.posix_fd, length).map_err(map_request_error)?;
    Ok(0)
}
