use super::*;

pub(crate) fn fallocate(
    runtime: &Runtime,
    fd: Word,
    offset: Word,
    len: Word,
    flags: Word,
) -> Result<(), RequestError> {
    let file = &runtime.open_files[fd::description(runtime, fd)?];
    if file.kind != FdKind::Regular {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        ));
    }
    if file.vfs_cursor || file.status_flags & POSIX_O_WRITABLE == 0 {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
        ));
    }
    nanami_client::vfs::vfs_fallocate(runtime.vfs_port, file.vfs_handle, offset, len, flags)?;
    if file.status_flags & POSIX_O_SYNC != 0 {
        nanami_client::vfs::vfs_fsync(runtime.vfs_port, file.vfs_handle)?;
    }
    Ok(())
}

pub(crate) fn ftruncate(runtime: &Runtime, fd: Word, size: Word) -> Result<(), RequestError> {
    let file = &runtime.open_files[fd::description(runtime, fd)?];
    if file.kind != FdKind::Regular {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        ));
    }
    if file.vfs_cursor {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION,
        ));
    }
    // Truncation does not change the open-file-description offset (including dup).
    nanami_client::vfs::vfs_ftruncate(runtime.vfs_port, file.vfs_handle, size)?;
    if file.status_flags & POSIX_O_SYNC != 0 {
        nanami_client::vfs::vfs_fsync(runtime.vfs_port, file.vfs_handle)?;
    }
    Ok(())
}
