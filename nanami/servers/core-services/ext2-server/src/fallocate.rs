use super::*;

pub(super) fn handle(request: ServiceRequest, runtime: &mut Ext2Runtime) -> (Word, Word, Word) {
    let Some(file) = runtime
        .handles
        .get(request.arg0)
        .copied()
        .filter(|file| file.active && file.owner_pid == request.identifier)
    else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    if file.mode & EXT2_S_IFMT != EXT2_S_IFREG {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    if file.cursor.is_some() {
        return (nanami_runtime::OS_RESPONSE_PERMISSION_DENIED, 0, 0);
    }
    let result = read_inode(runtime, file.inode).and_then(|mut inode| {
        truncate::allocate_inode(
            runtime,
            file.inode,
            &mut inode,
            request.arg1,
            request.arg2,
            request.arg3,
        )
    });
    match result {
        Ok(()) => {
            super::watch::file_event(runtime, request.arg0, nanami_client::vfs::watch::MODIFY);
            (nanami_runtime::OS_RESPONSE_OK, 0, 0)
        }
        Err(error) => (map_request_error_to_status(error), 0, 0),
    }
}
