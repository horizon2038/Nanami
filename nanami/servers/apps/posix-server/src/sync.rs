use super::*;

pub(crate) fn handle_sync_range(runtime: &mut Runtime, request: ServiceRequest) -> (Word, Word, Word) {
    let Some(session) = find_session(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let Some(file) = runtime.sessions[session].fds.get(request.arg0)
        .filter(|fd| fd.active).and_then(|fd| runtime.open_files.get(fd.open_file))
        .filter(|file| file.active)
    else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    if file.kind != FdKind::Regular {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    match nanami_client::vfs::vfs_sync_range(runtime.vfs_port, file.vfs_handle,
        request.arg1, request.arg2, request.arg3)
    {
        Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        Err(error) => (map_request_error_to_status(error), 0, 0),
    }
}

pub(super) fn sync_handle(runtime: &Runtime, session: usize, fd: Word) -> Result<Word, Word> {
    let file = runtime.sessions[session].fds.get(fd)
        .filter(|fd| fd.active)
        .and_then(|fd| runtime.open_files.get(fd.open_file))
        .filter(|file| file.active)
        .ok_or(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?;
    if !matches!(file.kind, FdKind::Regular | FdKind::Directory) {
        return Err(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
    }
    Ok(file.vfs_handle)
}

pub(crate) fn handle_sync(runtime: &mut Runtime, request: ServiceRequest) -> (Word, Word, Word) {
    let Some(session) = find_session(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let result = if request.code == POSIX_REQUEST_SYNC {
        nanami_client::vfs::vfs_sync(runtime.vfs_port)
    } else {
        match sync_handle(runtime, session, request.arg0) {
            Ok(handle) => nanami_client::vfs::vfs_fsync(runtime.vfs_port, handle),
            Err(status) => return (status, 0, 0),
        }
    };
    match result {
        Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        Err(error) => (map_request_error_to_status(error), 0, 0),
    }
}
