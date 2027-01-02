use super::*;

pub(crate) fn sync_range(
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
    nanami_client::vfs::vfs_sync_range(runtime.vfs_port, file.vfs_handle, offset, len, flags)
}

pub(super) fn sync_handle(runtime: &Runtime, fd: Word) -> Result<Word, RequestError> {
    let file = &runtime.open_files[fd::description(runtime, fd)?];
    if !matches!(file.kind, FdKind::Regular | FdKind::Directory) {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        ));
    }
    Ok(file.vfs_handle)
}

pub(crate) fn sync(runtime: &Runtime, fd: Option<Word>) -> Result<(), RequestError> {
    match fd {
        None => nanami_client::vfs::vfs_sync(runtime.vfs_port),
        Some(fd) => {
            let handle = sync_handle(runtime, fd)?;
            nanami_client::vfs::vfs_fsync(runtime.vfs_port, handle)
        }
    }
}
