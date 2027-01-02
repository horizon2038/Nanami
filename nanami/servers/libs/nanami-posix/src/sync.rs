use super::*;

pub(crate) fn sync_range(
    runtime: &mut Runtime,
    fd: Word,
    offset: Word,
    len: Word,
    flags: Word,
) -> (Word, Word, Word) {
    let Some(file) = runtime
        .session
        .fds
        .get(fd)
        .filter(|fd| fd.active)
        .and_then(|fd| runtime.open_files.get(fd.open_file))
        .filter(|file| file.active)
    else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    if file.kind != FdKind::Regular {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    match nanami_client::vfs::vfs_sync_range(runtime.vfs_port, file.vfs_handle, offset, len, flags)
    {
        Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        Err(error) => (map_request_error_to_status(error), 0, 0),
    }
}

pub(super) fn sync_handle(runtime: &Runtime, fd: Word) -> Result<Word, Word> {
    let file = runtime
        .session
        .fds
        .get(fd)
        .filter(|fd| fd.active)
        .and_then(|fd| runtime.open_files.get(fd.open_file))
        .filter(|file| file.active)
        .ok_or(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?;
    if !matches!(file.kind, FdKind::Regular | FdKind::Directory) {
        return Err(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
    }
    Ok(file.vfs_handle)
}

pub(crate) fn sync(runtime: &mut Runtime, fd: Option<Word>) -> (Word, Word, Word) {
    let result = match fd {
        None => nanami_client::vfs::vfs_sync(runtime.vfs_port),
        Some(fd) => match sync_handle(runtime, fd) {
            Ok(handle) => nanami_client::vfs::vfs_fsync(runtime.vfs_port, handle),
            Err(status) => return (status, 0, 0),
        },
    };
    match result {
        Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        Err(error) => (map_request_error_to_status(error), 0, 0),
    }
}
