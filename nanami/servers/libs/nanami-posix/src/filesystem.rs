use super::constants::*;
use core::ptr;
use nanami_runtime::Word;

use super::{
    fd::alloc_open_file_and_fd,
    io::map_request_error_to_status,
    path::{
        pack_stat, resolve_client_path, special_device_kind, vfs_kind_to_posix, write_vfs_path,
    },
    state::*,
};

pub(crate) fn getcwd(runtime: &mut Runtime, out_offset: Word, max_len: Word) -> (Word, Word, Word) {
    let session = &runtime.session;
    if out_offset.saturating_add(session.cwd_len) > session.shm_size as usize
        || session.cwd_len > max_len
    {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    unsafe {
        ptr::copy_nonoverlapping(
            session.cwd.as_ptr(),
            (session.shm_local as usize + out_offset) as *mut u8,
            session.cwd_len,
        );
    }
    (nanami_runtime::OS_RESPONSE_OK, session.cwd_len as Word, 0)
}

pub(crate) fn chdir(
    runtime: &mut Runtime,
    path_offset: Word,
    path_len: Word,
) -> (Word, Word, Word) {
    let Some((path, len)) = resolve_client_path(runtime, path_offset, path_len) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    write_vfs_path(runtime, VFS_PATH_OFFSET, &path[..len]);
    match nanami_client::vfs::vfs_stat(runtime.vfs_port, VFS_PATH_OFFSET as Word, len as Word) {
        Ok((_, _, kind)) if kind == nanami_client::vfs::VFS_FILE_TYPE_DIRECTORY => {
            runtime.session.cwd[..len].copy_from_slice(&path[..len]);
            runtime.session.cwd_len = len;
            (nanami_runtime::OS_RESPONSE_OK, 0, 0)
        }
        Ok(_) => (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0),
        Err(e) => (map_request_error_to_status(e), 0, 0),
    }
}

pub(crate) fn open(
    runtime: &mut Runtime,
    path_offset: Word,
    path_len: Word,
    flags: Word,
    mode: Word,
) -> (Word, Word, Word) {
    let Some((path, len)) = resolve_client_path(runtime, path_offset, path_len) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let kind = special_device_kind(&path[..len]);
    if kind != FdKind::Empty {
        if (flags & POSIX_O_DIRECTORY) != 0 {
            return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
        }
        return alloc_open_file_and_fd(runtime, kind, 0, flags);
    }
    write_vfs_path(runtime, VFS_PATH_OFFSET, &path[..len]);
    let mut vfs_flags = 0;
    if flags & POSIX_O_WRITABLE != 0 {
        vfs_flags |= nanami_client::vfs::VFS_OPEN_WRITABLE;
    }
    if (flags & POSIX_O_CREAT) != 0 {
        vfs_flags |= nanami_client::vfs::VFS_OPEN_CREATE;
    }
    if (flags & POSIX_O_TRUNC) != 0 {
        vfs_flags |= nanami_client::vfs::VFS_OPEN_TRUNCATE;
    }
    if (flags & POSIX_O_DIRECTORY) != 0 {
        vfs_flags |= nanami_client::vfs::VFS_OPEN_DIRECTORY;
    }
    match nanami_client::vfs::vfs_open_compound_mode(
        runtime.vfs_port,
        VFS_PATH_OFFSET as Word,
        len as Word,
        vfs_flags,
        mode,
    ) {
        Ok((vfs_handle, _, _, kind)) => {
            if kind == nanami_client::vfs::VFS_FILE_TYPE_SOCKET {
                let _ = nanami_client::vfs::vfs_close(runtime.vfs_port, vfs_handle);
                return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
            }
            let fd_kind = if kind == nanami_client::vfs::VFS_FILE_TYPE_DIRECTORY {
                FdKind::Directory
            } else {
                FdKind::Regular
            };
            alloc_open_file_and_fd(runtime, fd_kind, vfs_handle, flags)
        }
        Err(e) => (map_request_error_to_status(e), 0, 0),
    }
}

pub(crate) fn create_socket_node(
    runtime: &mut Runtime,
    path_offset: Word,
    path_len: Word,
    mode: Word,
) -> (Word, Word, Word) {
    let Some((path, len)) = resolve_client_path(runtime, path_offset, path_len) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    if special_device_kind(&path[..len]) != FdKind::Empty {
        return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    }
    write_vfs_path(runtime, VFS_PATH_OFFSET, &path[..len]);
    match nanami_client::vfs::vfs_create_node_mode(
        runtime.vfs_port,
        VFS_PATH_OFFSET,
        len,
        nanami_client::vfs::VFS_FILE_TYPE_SOCKET,
        mode,
    ) {
        Ok(inode) => {
            let result = nanami_client::vfs::vfs_open(runtime.vfs_port, VFS_PATH_OFFSET, len);
            let result = match result {
                Ok(handle) => alloc_open_file_and_fd(runtime, FdKind::Regular, handle, 0),
                Err(error) => (map_request_error_to_status(error), 0, 0),
            };
            if result.0 == nanami_runtime::OS_RESPONSE_OK {
                (result.0, inode, result.1)
            } else {
                let _ = nanami_client::vfs::vfs_remove(runtime.vfs_port, VFS_PATH_OFFSET, len);
                result
            }
        }
        Err(error) => (map_request_error_to_status(error), 0, 0),
    }
}

pub(crate) fn stat(
    runtime: &mut Runtime,
    path_offset: Word,
    path_len: Word,
    flags: Word,
) -> (Word, Word, Word) {
    let Some((path, len)) = resolve_client_path(runtime, path_offset, path_len) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let dev_kind = special_device_kind(&path[..len]);
    if dev_kind == FdKind::DevNull {
        return (
            nanami_runtime::OS_RESPONSE_OK,
            0,
            pack_stat(
                0,
                POSIX_FILE_TYPE_CHAR_DEVICE,
                POSIX_DEV_NULL_MAJOR,
                POSIX_DEV_NULL_MINOR,
            ),
        );
    }
    if dev_kind == FdKind::DevZero {
        return (
            nanami_runtime::OS_RESPONSE_OK,
            0,
            pack_stat(
                0,
                POSIX_FILE_TYPE_CHAR_DEVICE,
                POSIX_DEV_ZERO_MAJOR,
                POSIX_DEV_ZERO_MINOR,
            ),
        );
    }
    write_vfs_path(runtime, VFS_PATH_OFFSET, &path[..len]);
    match nanami_client::vfs::vfs_stat_flags(
        runtime.vfs_port,
        VFS_PATH_OFFSET as Word,
        len as Word,
        flags,
    ) {
        Ok((inode, size, kind)) => (
            nanami_runtime::OS_RESPONSE_OK,
            inode,
            pack_stat(size, vfs_kind_to_posix(kind), 0, 0),
        ),
        Err(e) => (map_request_error_to_status(e), 0, 0),
    }
}

pub(crate) fn mkdir(
    runtime: &mut Runtime,
    path_offset: Word,
    path_len: Word,
    mode: Word,
) -> (Word, Word, Word) {
    let Some((path, len)) = resolve_client_path(runtime, path_offset, path_len) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    write_vfs_path(runtime, VFS_PATH_OFFSET, &path[..len]);
    match nanami_client::vfs::vfs_mkdir_mode(
        runtime.vfs_port,
        VFS_PATH_OFFSET as Word,
        len as Word,
        mode,
    ) {
        Ok(_) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        Err(e) => (map_request_error_to_status(e), 0, 0),
    }
}

pub(crate) fn unlink(
    runtime: &mut Runtime,
    path_offset: Word,
    path_len: Word,
) -> (Word, Word, Word) {
    let Some((path, len)) = resolve_client_path(runtime, path_offset, path_len) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    write_vfs_path(runtime, VFS_PATH_OFFSET, &path[..len]);
    match nanami_client::vfs::vfs_stat(runtime.vfs_port, VFS_PATH_OFFSET as Word, len as Word) {
        Ok((_, _, kind)) if kind == nanami_client::vfs::VFS_FILE_TYPE_DIRECTORY => {
            return (nanami_client::vfs::VFS_RESPONSE_IS_DIRECTORY, 0, 0);
        }
        Ok(_) => {}
        Err(e) => return (map_request_error_to_status(e), 0, 0),
    }
    match nanami_client::vfs::vfs_remove(runtime.vfs_port, VFS_PATH_OFFSET as Word, len as Word) {
        Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        Err(e) => (map_request_error_to_status(e), 0, 0),
    }
}

pub(crate) fn link(
    runtime: &mut Runtime,
    src_offset: Word,
    src_len: Word,
    dst_offset: Word,
    dst_len: Word,
) -> (Word, Word, Word) {
    let Some((old_path, old_len)) = resolve_client_path(runtime, src_offset, src_len) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let Some((new_path, new_len)) = resolve_client_path(runtime, dst_offset, dst_len) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    write_vfs_path(runtime, VFS_PATH_OFFSET, &old_path[..old_len]);
    write_vfs_path(runtime, VFS_PATH2_OFFSET, &new_path[..new_len]);
    match nanami_client::vfs::vfs_link(
        runtime.vfs_port,
        VFS_PATH_OFFSET as Word,
        old_len as Word,
        VFS_PATH2_OFFSET as Word,
        new_len as Word,
    ) {
        Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        Err(e) => (map_request_error_to_status(e), 0, 0),
    }
}

pub(crate) fn rmdir(
    runtime: &mut Runtime,
    path_offset: Word,
    path_len: Word,
) -> (Word, Word, Word) {
    let Some((path, len)) = resolve_client_path(runtime, path_offset, path_len) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    write_vfs_path(runtime, VFS_PATH_OFFSET, &path[..len]);
    match nanami_client::vfs::vfs_stat(runtime.vfs_port, VFS_PATH_OFFSET as Word, len as Word) {
        Ok((_, _, kind)) if kind == nanami_client::vfs::VFS_FILE_TYPE_DIRECTORY => {}
        Ok(_) => return (nanami_client::vfs::VFS_RESPONSE_NOT_DIRECTORY, 0, 0),
        Err(e) => return (map_request_error_to_status(e), 0, 0),
    }
    match nanami_client::vfs::vfs_remove(runtime.vfs_port, VFS_PATH_OFFSET as Word, len as Word) {
        Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        Err(e) => (map_request_error_to_status(e), 0, 0),
    }
}

pub(crate) fn rename(
    runtime: &mut Runtime,
    src_offset: Word,
    src_len: Word,
    dst_offset: Word,
    dst_len: Word,
) -> (Word, Word, Word) {
    let Some((old_path, old_len)) = resolve_client_path(runtime, src_offset, src_len) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let Some((new_path, new_len)) = resolve_client_path(runtime, dst_offset, dst_len) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    write_vfs_path(runtime, VFS_PATH_OFFSET, &old_path[..old_len]);
    write_vfs_path(runtime, VFS_PATH2_OFFSET, &new_path[..new_len]);
    match nanami_client::vfs::vfs_rename(
        runtime.vfs_port,
        VFS_PATH_OFFSET as Word,
        old_len as Word,
        VFS_PATH2_OFFSET as Word,
        new_len as Word,
    ) {
        Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        Err(e) => (map_request_error_to_status(e), 0, 0),
    }
}

pub(crate) fn fstat(runtime: &mut Runtime, fd: Word, flags: Word) -> (Word, Word, Word) {
    if !runtime
        .session
        .fds
        .get(fd)
        .is_some_and(|entry| entry.active)
    {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }
    let open_index = runtime.session.fds[fd].open_file;
    if open_index >= runtime.open_files.len() || !runtime.open_files[open_index].active {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }
    let entry = runtime.open_files[open_index];
    match entry.kind {
        FdKind::DevNull => (
            nanami_runtime::OS_RESPONSE_OK,
            0,
            pack_stat(
                0,
                POSIX_FILE_TYPE_CHAR_DEVICE,
                POSIX_DEV_NULL_MAJOR,
                POSIX_DEV_NULL_MINOR,
            ),
        ),
        FdKind::DevZero => (
            nanami_runtime::OS_RESPONSE_OK,
            0,
            pack_stat(
                0,
                POSIX_FILE_TYPE_CHAR_DEVICE,
                POSIX_DEV_ZERO_MAJOR,
                POSIX_DEV_ZERO_MINOR,
            ),
        ),
        FdKind::Regular | FdKind::Directory | FdKind::Inherited => {
            let extended = flags & POSIX_STAT_INCLUDE_ATTRIBUTES != 0;
            let bytes = core::mem::size_of::<nanami_client::vfs::StatAttributes>();
            if extended {
                if runtime.session.shm_size < bytes || runtime.vfs_shm_size < bytes {
                    return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
                }
                // An older VFS may ignore the flag. Never forward a stale reply.
                unsafe { ptr::write_bytes(runtime.vfs_shm as *mut u8, 0, bytes) };
            }
            let query = if entry.kind == FdKind::Inherited {
                nanami_client::vfs::vfs_fstat_granted
            } else {
                nanami_client::vfs::vfs_fstat_flags
            };
            match query(runtime.vfs_port, entry.vfs_handle, flags) {
                Ok((inode, size, kind)) => {
                    if extended {
                        unsafe {
                            ptr::copy_nonoverlapping(
                                runtime.vfs_shm as *const u8,
                                runtime.session.shm_local as *mut u8,
                                bytes,
                            );
                        }
                    }
                    (
                        nanami_runtime::OS_RESPONSE_OK,
                        inode,
                        pack_stat(size, vfs_kind_to_posix(kind), 0, 0),
                    )
                }
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        FdKind::Empty => (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0),
    }
}
