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
    vfs::vfs_fstatfs(runtime.vfs_port, file.vfs_handle)?;
    Ok(unsafe { core::ptr::read_unaligned(runtime.vfs_shm as *const vfs::FilesystemStats) })
}

pub(crate) fn map_page(
    runtime: &Runtime,
    fd: Word,
    offset: Word,
    mode: vfs::FilePage,
) -> Result<Word, RequestError> {
    let file = &runtime.open_files[fd::description(runtime, fd)?];
    if file.kind != FdKind::Regular {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR,
        ));
    }
    if matches!(mode, vfs::FilePage::Scratch | vfs::FilePage::Write { .. })
        && (file.vfs_cursor || file.status_flags & POSIX_O_WRITABLE == 0)
    {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
        ));
    }
    vfs::vfs_file_page(runtime.vfs_port, file.vfs_handle, offset, mode)
}
