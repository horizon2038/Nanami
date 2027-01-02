use super::*;

pub(crate) fn statfs(runtime: &mut Runtime, fd: Word) -> (Word, Word, Word) {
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
    let bytes = core::mem::size_of::<nanami_client::vfs::FilesystemStats>();
    if runtime.session.shm_size < bytes || runtime.vfs_shm_size < bytes {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    if matches!(file.kind, FdKind::DevNull | FdKind::DevZero) {
        let stats = nanami_client::vfs::FilesystemStats {
            kind: 0x01021994,
            block_size: 4096,
            name_max: 255,
            ..nanami_client::vfs::FilesystemStats::default()
        };
        unsafe {
            core::ptr::write_unaligned(
                runtime.session.shm_local as *mut nanami_client::vfs::FilesystemStats,
                stats,
            );
        }
        return (nanami_runtime::OS_RESPONSE_OK, 0, 0);
    }
    if !matches!(file.kind, FdKind::Regular | FdKind::Directory) {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }
    match nanami_runtime::call_service_port(
        runtime.vfs_port,
        nanami_client::vfs::VFS_REQUEST_FSTATFS,
        file.vfs_handle,
        0,
        0,
        0,
        2,
    ) {
        Ok((status, _, _)) if status == nanami_runtime::OS_RESPONSE_OK => {
            unsafe {
                core::ptr::copy_nonoverlapping(
                    runtime.vfs_shm as *const u8,
                    runtime.session.shm_local as *mut u8,
                    bytes,
                );
            }
            (status, 0, 0)
        }
        Ok(reply) => reply,
        Err(error) => (map_request_error_to_status(error), 0, 0),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Page {
    Read,
    Unmap,
    Scratch,
    Write,
}

pub(crate) fn map_page(
    runtime: &mut Runtime,
    fd: Word,
    offset: Word,
    size: Word,
    mode: Page,
) -> (Word, Word, Word) {
    let Some(file) = runtime
        .session
        .fds
        .get(fd)
        .filter(|fd| fd.active)
        .and_then(|fd| runtime.open_files.get(fd.open_file))
        .filter(|file| file.active && file.kind == FdKind::Regular)
    else {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    };
    let code = match mode {
        Page::Read => nanami_client::vfs::VFS_REQUEST_MAP_READ_PAGE,
        Page::Unmap => nanami_client::vfs::VFS_REQUEST_UNMAP_READ_PAGE,
        Page::Scratch | Page::Write => {
            if file.vfs_cursor || file.status_flags & POSIX_O_WRITABLE == 0 {
                return (nanami_runtime::OS_RESPONSE_PERMISSION_DENIED, 0, 0);
            }
            if mode == Page::Write {
                nanami_client::vfs::VFS_REQUEST_MAP_WRITE_PAGE
            } else {
                nanami_client::vfs::VFS_REQUEST_MAP_SCRATCH_PAGE
            }
        }
    };
    // Map only for the native process that owns this library instance.
    match nanami_runtime::call_service_port(
        runtime.vfs_port,
        code,
        file.vfs_handle,
        offset,
        runtime.session.owner_pid,
        if mode == Page::Write { size } else { 0 },
        if mode == Page::Write { 5 } else { 4 },
    ) {
        Ok(reply) => reply,
        Err(error) => (map_request_error_to_status(error), 0, 0),
    }
}
