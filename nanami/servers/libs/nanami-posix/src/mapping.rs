use super::*;

pub(crate) fn statfs(runtime: &Runtime, fd: Word) -> Result<vfs::FilesystemStats, RequestError> {
    let file = &runtime.open_files[fd::description(runtime, fd)?];
    if matches!(file.kind, FdKind::DevNull | FdKind::DevZero) {
        return Ok(vfs::FilesystemStats {
            kind: 0x01021994,
            block_size: 4096,
            name_max: 255,
            ..vfs::FilesystemStats::default()
        });
    }
    if !matches!(file.kind, FdKind::Regular | FdKind::Directory) {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR,
        ));
    }
    if runtime.vfs_shm_size < core::mem::size_of::<vfs::FilesystemStats>() {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        ));
    }
    let (status, _, _) = nanami_runtime::call_service_port(
        runtime.vfs_port,
        vfs::VFS_REQUEST_FSTATFS,
        file.vfs_handle,
        0,
        0,
        0,
        2,
    )?;
    if status != nanami_runtime::OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(unsafe { core::ptr::read_unaligned(runtime.vfs_shm as *const vfs::FilesystemStats) })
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
) -> Result<Word, RequestError> {
    let file = &runtime.open_files[fd::description(runtime, fd)?];
    if file.kind != FdKind::Regular {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR,
        ));
    }
    let code = match mode {
        Page::Read => nanami_client::vfs::VFS_REQUEST_MAP_READ_PAGE,
        Page::Unmap => nanami_client::vfs::VFS_REQUEST_UNMAP_READ_PAGE,
        Page::Scratch | Page::Write => {
            if file.vfs_cursor || file.status_flags & POSIX_O_WRITABLE == 0 {
                return Err(RequestError::Status(
                    nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
                ));
            }
            if mode == Page::Write {
                nanami_client::vfs::VFS_REQUEST_MAP_WRITE_PAGE
            } else {
                nanami_client::vfs::VFS_REQUEST_MAP_SCRATCH_PAGE
            }
        }
    };
    // Map only for the native process that owns this library instance.
    let (status, address, _) = nanami_runtime::call_service_port(
        runtime.vfs_port,
        code,
        file.vfs_handle,
        offset,
        runtime.session.owner_pid,
        if mode == Page::Write { size } else { 0 },
        if mode == Page::Write { 5 } else { 4 },
    )?;
    if status != nanami_runtime::OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    if mode != Page::Unmap && (address == 0 || address & (POSIX_PAGE_SIZE - 1) != 0) {
        return Err(RequestError::Protocol);
    }
    Ok(address)
}
