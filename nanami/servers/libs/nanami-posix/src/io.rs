use super::constants::*;
use core::ptr;
use nanami_runtime::{RequestError, Word};

use super::state::*;

#[derive(Clone, Copy)]
pub(crate) enum ReadAt {
    Cursor,
    Offset(Word),
    Version(Word),
}

pub(crate) fn read(
    runtime: &mut Runtime,
    fd: Word,
    out_offset: Word,
    len: Word,
    position: ReadAt,
    direct: bool,
) -> (Word, Word, Word) {
    // Only unallocated standard descriptors are legacy console placeholders.
    // dup/dup2 may bind 0..2 to ordinary open-file descriptions.
    match fd {
        0..=2
            if runtime
                .session
                .fds
                .get(fd)
                .is_some_and(|entry| entry.active) => {}
        0 => {
            return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
        }
        1 | 2 => {
            return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
        }
        _ => {}
    }

    if !runtime
        .session
        .fds
        .get(fd)
        .is_some_and(|entry| entry.active)
    {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }
    let output_size = if direct {
        if runtime.session.direct_vfs_delegate == 0 {
            return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
        }
        runtime.session.direct_io_size
    } else {
        runtime.session.shm_size
    };
    if out_offset.saturating_add(len) > output_size as usize {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    let open_index = runtime.session.fds[fd].open_file;
    if open_index >= runtime.open_files.len() || !runtime.open_files[open_index].active {
        return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0);
    }
    let entry = &runtime.open_files[open_index];
    if let ReadAt::Version(version) = position {
        if !direct || out_offset != 0 || len == 0 || version >> 32 == 0 {
            return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
        }
        if entry.kind != FdKind::Regular {
            return (nanami_runtime::OS_RESPONSE_OK, 0, 0);
        }
        return match nanami_client::vfs::vfs_read_versioned(
            runtime.vfs_port,
            entry.vfs_handle,
            version,
            len as Word,
            runtime.session.direct_vfs_delegate,
        ) {
            Ok((bytes, identity)) => (nanami_runtime::OS_RESPONSE_OK, bytes, identity),
            Err(error) => (map_request_error_to_status(error), 0, 0),
        };
    }
    let positioned = matches!(position, ReadAt::Offset(_));
    if !positioned && entry.cursor_busy {
        return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    }
    let file_offset = if let ReadAt::Offset(offset) = position {
        offset
    } else if entry.vfs_cursor {
        0 // The only authoritative sequential position is at VFS.
    } else {
        entry.offset
    };
    match entry.kind {
        FdKind::DevNull => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
        FdKind::DevZero => {
            if direct {
                return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
            }
            unsafe {
                ptr::write_bytes(
                    (runtime.session.shm_local as usize + out_offset) as *mut u8,
                    0,
                    len,
                );
            }
            (nanami_runtime::OS_RESPONSE_OK, len as Word, 0)
        }
        FdKind::Regular | FdKind::Inherited => {
            if direct && entry.kind == FdKind::Inherited {
                return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
            }
            let chunk = if direct {
                len
            } else {
                len.min(runtime.vfs_shm_size.saturating_sub(VFS_IO_OFFSET as Word) as usize)
            };
            if chunk == 0 {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            }
            let read = if entry.kind == FdKind::Inherited {
                if positioned {
                    nanami_client::vfs::vfs_pread_granted(
                        runtime.vfs_port,
                        entry.vfs_handle,
                        file_offset,
                        chunk,
                        VFS_IO_OFFSET,
                    )
                } else {
                    nanami_client::vfs::vfs_read_cursor_granted(
                        runtime.vfs_port,
                        entry.vfs_handle,
                        chunk,
                        VFS_IO_OFFSET,
                    )
                }
            } else if entry.vfs_cursor && !positioned {
                nanami_client::vfs::vfs_read_cursor(
                    runtime.vfs_port,
                    entry.vfs_handle,
                    chunk,
                    if direct {
                        runtime.session.direct_vfs_delegate
                    } else {
                        0
                    },
                    if direct { out_offset } else { VFS_IO_OFFSET },
                )
            } else if !positioned
                && runtime.vfs_features & nanami_client::vfs::VFS_FEATURE_READ_STREAM != 0
            {
                nanami_client::vfs::vfs_read_stream(
                    runtime.vfs_port,
                    entry.vfs_handle,
                    file_offset,
                    chunk,
                    if direct {
                        runtime.session.direct_vfs_delegate
                    } else {
                        0
                    },
                    if direct { out_offset } else { VFS_IO_OFFSET },
                )
            } else if direct {
                nanami_client::vfs::vfs_read_delegated(
                    runtime.vfs_port,
                    entry.vfs_handle,
                    file_offset,
                    chunk as Word,
                    runtime.session.direct_vfs_delegate,
                    out_offset as Word,
                )
            } else {
                nanami_client::vfs::vfs_read(
                    runtime.vfs_port,
                    entry.vfs_handle,
                    file_offset,
                    chunk as Word,
                    VFS_IO_OFFSET as Word,
                )
            };
            match read {
                Ok(bytes) if bytes > chunk => return (nanami_runtime::OS_RESPONSE_FATAL, 0, 0),
                Ok(bytes) => {
                    if !direct {
                        unsafe {
                            ptr::copy_nonoverlapping(
                                (runtime.vfs_shm as usize + VFS_IO_OFFSET) as *const u8,
                                (runtime.session.shm_local as usize + out_offset) as *mut u8,
                                bytes as usize,
                            );
                        }
                    }
                    if !positioned && !entry.vfs_cursor {
                        runtime.open_files[open_index].offset = file_offset.saturating_add(bytes);
                    }
                    (nanami_runtime::OS_RESPONSE_OK, bytes, 0)
                }
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        _ => (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0),
    }
}

pub(crate) fn write(
    runtime: &mut Runtime,
    fd: Word,
    input_offset: Word,
    len: Word,
    position: Option<Word>,
    direct: bool,
) -> (Word, Word, Word) {
    let session = &runtime.session;
    let input_size = if direct {
        if session.direct_vfs_delegate == 0 {
            return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
        }
        session.direct_io_size
    } else {
        session.shm_size
    };
    // Check before constructing stdout/stderr slices as well as file transfers.
    if input_offset
        .checked_add(len)
        .filter(|end| *end <= input_size)
        .is_none()
    {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }

    match fd {
        0..=2
            if runtime
                .session
                .fds
                .get(fd)
                .is_some_and(|entry| entry.active) => {}
        0 => {
            return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
        }
        1 | 2 => {
            if direct {
                return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
            }
            let input = unsafe {
                core::slice::from_raw_parts(
                    (runtime.session.shm_local as usize + input_offset) as *const u8,
                    len,
                )
            };
            let Ok(s) = core::str::from_utf8(input) else {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            };
            nanami_runtime::print!("Guest stdout/err: {}", s);
            return (nanami_runtime::OS_RESPONSE_OK, len as Word, 0);
        }
        _ => {}
    }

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
    let entry = &runtime.open_files[open_index];
    if entry.vfs_cursor {
        // This new open operation creates a readonly description. Legacy
        // descriptors retain their existing write behavior.
        return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    }
    let positioned = position.is_some();
    if !positioned && entry.cursor_busy {
        return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    }
    match entry.kind {
        FdKind::DevNull => (nanami_runtime::OS_RESPONSE_OK, len as Word, 0),
        FdKind::Regular => {
            let chunk = if direct {
                len
            } else {
                len.min(runtime.vfs_shm_size.saturating_sub(VFS_IO_OFFSET as Word) as usize)
            };
            if chunk == 0 {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            }
            let source = if direct {
                input_offset
            } else {
                unsafe {
                    ptr::copy_nonoverlapping(
                        (runtime.session.shm_local + input_offset) as *const u8,
                        (runtime.vfs_shm + VFS_IO_OFFSET) as *mut u8,
                        chunk,
                    );
                }
                VFS_IO_OFFSET
            };
            let port = runtime.vfs_port;
            let handle = entry.vfs_handle;
            let delegate = direct.then_some(runtime.session.direct_vfs_delegate);
            let append = entry.status_flags & POSIX_O_APPEND != 0;
            let write =
                if append && runtime.vfs_features & nanami_client::vfs::VFS_FEATURE_APPEND != 0 {
                    // Linux also applies O_APPEND to pwrite, but only write
                    // advances the shared file description's offset.
                    nanami_client::vfs::vfs_append(port, handle, chunk, source, delegate)
                } else {
                    let offset = if append {
                        // Compatibility with providers predating APPEND.
                        // This route must be selected before sending a write.
                        match nanami_client::vfs::vfs_fstat(port, handle) {
                            Ok((_, size, _)) => size,
                            Err(error) => return (map_request_error_to_status(error), 0, 0),
                        }
                    } else if let Some(offset) = position {
                        offset
                    } else {
                        entry.offset
                    };
                    match delegate {
                        Some(id) => nanami_client::vfs::vfs_write_delegated(
                            port, handle, offset, chunk, id, source,
                        ),
                        None => nanami_client::vfs::vfs_write(port, handle, offset, chunk, source),
                    }
                    .map(|bytes| (bytes, offset.saturating_add(bytes)))
                };
            match write {
                Ok((bytes, _)) if bytes > chunk => {
                    return (nanami_runtime::OS_RESPONSE_FATAL, 0, 0)
                }
                Ok((bytes, end)) => {
                    if entry.status_flags & POSIX_O_SYNC != 0 {
                        if let Err(error) =
                            nanami_client::vfs::vfs_fsync(runtime.vfs_port, entry.vfs_handle)
                        {
                            return (map_request_error_to_status(error), 0, 0);
                        }
                    }
                    if !positioned {
                        runtime.open_files[open_index].offset = end;
                    }
                    (nanami_runtime::OS_RESPONSE_OK, bytes, 0)
                }
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        _ => (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0),
    }
}

pub(crate) fn read_dir(
    runtime: &mut Runtime,
    fd: Word,
    max_entries: Word,
    out_offset: Word,
    bias: Word,
) -> (Word, Word, Word) {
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
    if entry.kind != FdKind::Directory {
        return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    }
    let Some(start_index) = entry.offset.checked_sub(bias) else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    if out_offset > runtime.session.shm_size as usize {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    let record_bytes = nanami_client::vfs::VFS_DIRECTORY_ENTRY_RECORD_BYTES;
    let client_capacity =
        runtime.session.shm_size.saturating_sub(out_offset as Word) as usize / record_bytes;
    let vfs_capacity =
        runtime.vfs_shm_size.saturating_sub(VFS_IO_OFFSET as Word) as usize / record_bytes;
    let capped_entries = (max_entries as usize)
        .min(client_capacity)
        .min(vfs_capacity) as Word;
    let bytes = (capped_entries as usize).saturating_mul(record_bytes);
    if out_offset.saturating_add(bytes) > runtime.session.shm_size as usize {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    if capped_entries == 0 {
        return (nanami_runtime::OS_RESPONSE_OK, 0, start_index);
    }
    match nanami_client::vfs::vfs_read_dir(
        runtime.vfs_port,
        entry.vfs_handle,
        start_index,
        capped_entries,
        VFS_IO_OFFSET as Word,
    ) {
        Ok((entries, next_index)) => {
            if entries > capped_entries || next_index < entries {
                return (nanami_runtime::OS_RESPONSE_FATAL, 0, 0);
            }
            let Some(next_offset) = next_index.checked_add(bias) else {
                return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
            };
            let copy_bytes = (entries as usize).saturating_mul(record_bytes);
            unsafe {
                ptr::copy_nonoverlapping(
                    (runtime.vfs_shm as usize + VFS_IO_OFFSET) as *const u8,
                    (runtime.session.shm_local as usize + out_offset) as *mut u8,
                    copy_bytes,
                );
            }
            runtime.open_files[open_index].offset = next_offset;
            (nanami_runtime::OS_RESPONSE_OK, entries, next_index)
        }
        Err(e) => (map_request_error_to_status(e), 0, 0),
    }
}

pub(crate) fn seek(
    runtime: &mut Runtime,
    fd: Word,
    offset: Word,
    whence: Word,
) -> (Word, Word, Word) {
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
    if entry.cursor_busy {
        return (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    }
    if entry.vfs_cursor {
        let seek = match entry.kind {
            FdKind::Regular => nanami_client::vfs::vfs_seek_cursor,
            FdKind::Inherited => nanami_client::vfs::vfs_seek_cursor_granted,
            _ => return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
        };
        return match seek(runtime.vfs_port, entry.vfs_handle, offset, whence) {
            Ok(position) => (nanami_runtime::OS_RESPONSE_OK, position, 0),
            Err(error) => (map_request_error_to_status(error), 0, 0),
        };
    }
    let base = match whence {
        POSIX_SEEK_SET => 0,
        POSIX_SEEK_CUR => entry.offset,
        POSIX_SEEK_END => match entry.kind {
            FdKind::Regular | FdKind::Directory => {
                match nanami_client::vfs::vfs_fstat(runtime.vfs_port, entry.vfs_handle) {
                    Ok((_, size, _)) => size,
                    Err(e) => return (map_request_error_to_status(e), 0, 0),
                }
            }
            FdKind::DevNull | FdKind::DevZero => 0,
            FdKind::Empty | FdKind::Inherited => {
                return (nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR, 0, 0)
            }
        },
        _ => return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
    };
    let Some(new_offset) = base
        .checked_add_signed(offset as isize)
        .filter(|&next| next <= isize::MAX as Word)
    else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    runtime.open_files[open_index].offset = new_offset;
    (nanami_runtime::OS_RESPONSE_OK, new_offset, 0)
}

pub(crate) fn map_request_error_to_status(error: RequestError) -> Word {
    match error {
        RequestError::InvalidArgument => nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        RequestError::Status(status) => status,
        RequestError::Unsupported => nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION,
        RequestError::Transport | RequestError::Protocol => nanami_runtime::OS_RESPONSE_FATAL,
    }
}
