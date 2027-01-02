use super::{
    constants::*,
    fd,
    path::{resolve_client_path, special_device_kind, vfs_kind_to_posix, write_vfs_path},
    state::*,
};
use core::ptr;
use nanami_client::vfs;
use nanami_runtime::{RequestError, Word};

const INVALID: RequestError = RequestError::Status(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
const ILLEGAL: RequestError = RequestError::Status(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION);

pub(crate) fn getcwd(
    runtime: &Runtime,
    out_offset: Word,
    max_len: Word,
) -> Result<Word, RequestError> {
    let session = &runtime.session;
    if out_offset.saturating_add(session.cwd_len) > session.shm_size || session.cwd_len > max_len {
        return Err(INVALID);
    }
    unsafe {
        ptr::copy_nonoverlapping(
            session.cwd.as_ptr(),
            (session.shm_local + out_offset) as *mut u8,
            session.cwd_len,
        );
    }
    Ok(session.cwd_len)
}

pub(crate) fn chdir(runtime: &mut Runtime, offset: Word, bytes: Word) -> Result<(), RequestError> {
    let (path, len) = resolve_client_path(runtime, offset, bytes).ok_or(INVALID)?;
    write_vfs_path(runtime, VFS_PATH_OFFSET, &path[..len]);
    let (_, _, kind) = vfs::vfs_stat(runtime.vfs_port, VFS_PATH_OFFSET, len)?;
    if kind != vfs::VFS_FILE_TYPE_DIRECTORY {
        return Err(ILLEGAL);
    }
    runtime.session.cwd[..len].copy_from_slice(&path[..len]);
    runtime.session.cwd_len = len;
    Ok(())
}

pub(crate) fn open(
    runtime: &mut Runtime,
    path_offset: Word,
    path_len: Word,
    flags: Word,
    mode: Word,
) -> Result<Word, RequestError> {
    let (path, len) = resolve_client_path(runtime, path_offset, path_len).ok_or(INVALID)?;
    let kind = special_device_kind(&path[..len]);
    if kind != FdKind::Empty {
        if flags & POSIX_O_DIRECTORY != 0 {
            return Err(ILLEGAL);
        }
        return fd::alloc_open_file_and_fd(runtime, kind, 0, flags);
    }
    write_vfs_path(runtime, VFS_PATH_OFFSET, &path[..len]);
    let mut vfs_flags = 0;
    if flags & POSIX_O_WRITABLE != 0 {
        vfs_flags |= vfs::VFS_OPEN_WRITABLE;
    }
    if flags & POSIX_O_CREAT != 0 {
        vfs_flags |= vfs::VFS_OPEN_CREATE;
    }
    if flags & POSIX_O_TRUNC != 0 {
        vfs_flags |= vfs::VFS_OPEN_TRUNCATE;
    }
    if flags & POSIX_O_DIRECTORY != 0 {
        vfs_flags |= vfs::VFS_OPEN_DIRECTORY;
    }
    let (handle, _, _, kind) =
        vfs::vfs_open_compound_mode(runtime.vfs_port, VFS_PATH_OFFSET, len, vfs_flags, mode)?;
    let kind = match kind {
        vfs::VFS_FILE_TYPE_SOCKET => {
            let _ = vfs::vfs_close(runtime.vfs_port, handle);
            return Err(ILLEGAL);
        }
        vfs::VFS_FILE_TYPE_DIRECTORY => FdKind::Directory,
        _ => FdKind::Regular,
    };
    fd::alloc_open_file_and_fd(runtime, kind, handle, flags)
}

pub(crate) fn create_socket_node(
    runtime: &mut Runtime,
    path_offset: Word,
    path_len: Word,
    mode: Word,
) -> Result<(Word, Word), RequestError> {
    let (path, len) = resolve_client_path(runtime, path_offset, path_len).ok_or(INVALID)?;
    if special_device_kind(&path[..len]) != FdKind::Empty {
        return Err(ILLEGAL);
    }
    write_vfs_path(runtime, VFS_PATH_OFFSET, &path[..len]);
    let inode = vfs::vfs_create_node_mode(
        runtime.vfs_port,
        VFS_PATH_OFFSET,
        len,
        vfs::VFS_FILE_TYPE_SOCKET,
        mode,
    )?;
    let result = vfs::vfs_open(runtime.vfs_port, VFS_PATH_OFFSET, len)
        .and_then(|handle| fd::alloc_open_file_and_fd(runtime, FdKind::Regular, handle, 0));
    if result.is_err() {
        let _ = vfs::vfs_remove(runtime.vfs_port, VFS_PATH_OFFSET, len);
    }
    result.map(|fd| (inode, fd))
}

fn device_stat(kind: FdKind) -> Option<Stat> {
    let (major, minor) = match kind {
        FdKind::DevNull => (POSIX_DEV_NULL_MAJOR, POSIX_DEV_NULL_MINOR),
        FdKind::DevZero => (POSIX_DEV_ZERO_MAJOR, POSIX_DEV_ZERO_MINOR),
        _ => return None,
    };
    Some((0, 0, POSIX_FILE_TYPE_CHAR_DEVICE, major, minor))
}

fn file_stat((inode, size, kind): (Word, Word, Word)) -> Stat {
    (inode, size, vfs_kind_to_posix(kind), 0, 0)
}

pub(crate) fn stat(
    runtime: &mut Runtime,
    path_offset: Word,
    path_len: Word,
    flags: Word,
) -> Result<Stat, RequestError> {
    let (path, len) = resolve_client_path(runtime, path_offset, path_len).ok_or(INVALID)?;
    if let Some(stat) = device_stat(special_device_kind(&path[..len])) {
        return Ok(stat);
    }
    write_vfs_path(runtime, VFS_PATH_OFFSET, &path[..len]);
    vfs::vfs_stat_flags(runtime.vfs_port, VFS_PATH_OFFSET, len, flags).map(file_stat)
}

pub(crate) fn mkdir(
    runtime: &mut Runtime,
    offset: Word,
    bytes: Word,
    mode: Word,
) -> Result<(), RequestError> {
    let (path, len) = resolve_client_path(runtime, offset, bytes).ok_or(INVALID)?;
    write_vfs_path(runtime, VFS_PATH_OFFSET, &path[..len]);
    vfs::vfs_mkdir_mode(runtime.vfs_port, VFS_PATH_OFFSET, len, mode).map(drop)
}

pub(crate) fn remove(
    runtime: &mut Runtime,
    offset: Word,
    bytes: Word,
    directory: bool,
) -> Result<(), RequestError> {
    let (path, len) = resolve_client_path(runtime, offset, bytes).ok_or(INVALID)?;
    write_vfs_path(runtime, VFS_PATH_OFFSET, &path[..len]);
    let (_, _, kind) = vfs::vfs_stat(runtime.vfs_port, VFS_PATH_OFFSET, len)?;
    if (kind == vfs::VFS_FILE_TYPE_DIRECTORY) != directory {
        return Err(RequestError::Status(if directory {
            vfs::VFS_RESPONSE_NOT_DIRECTORY
        } else {
            vfs::VFS_RESPONSE_IS_DIRECTORY
        }));
    }
    vfs::vfs_remove(runtime.vfs_port, VFS_PATH_OFFSET, len)
}

pub(crate) fn two_paths(
    runtime: &mut Runtime,
    src_offset: Word,
    src_len: Word,
    dst_offset: Word,
    dst_len: Word,
    operation: fn(Word, Word, Word, Word, Word) -> Result<(), RequestError>,
) -> Result<(), RequestError> {
    let (old_path, old_len) = resolve_client_path(runtime, src_offset, src_len).ok_or(INVALID)?;
    let (new_path, new_len) = resolve_client_path(runtime, dst_offset, dst_len).ok_or(INVALID)?;
    write_vfs_path(runtime, VFS_PATH_OFFSET, &old_path[..old_len]);
    write_vfs_path(runtime, VFS_PATH2_OFFSET, &new_path[..new_len]);
    operation(
        runtime.vfs_port,
        VFS_PATH_OFFSET,
        old_len,
        VFS_PATH2_OFFSET,
        new_len,
    )
}

pub(crate) fn fstat(runtime: &Runtime, fd: Word, flags: Word) -> Result<Stat, RequestError> {
    let extended = flags & POSIX_STAT_INCLUDE_ATTRIBUTES != 0;
    if extended && runtime.session.shm_size < core::mem::size_of::<vfs::StatAttributes>() {
        return Err(INVALID);
    }
    let (stat, attributes) = fstat_with_attributes(runtime, fd, flags)?;
    if extended {
        unsafe { ptr::write_unaligned(runtime.session.shm_local as *mut vfs::StatAttributes, attributes); }
    }
    Ok(stat)
}

pub(crate) fn fstat_with_attributes(
    runtime: &Runtime, fd: Word, flags: Word,
) -> Result<(Stat, vfs::StatAttributes), RequestError> {
    let index = fd::description(runtime, fd)?;
    let entry = &runtime.open_files[index];
    if let Some(stat) = device_stat(entry.kind) {
        return Ok((stat, vfs::StatAttributes::default()));
    }
    let query = match entry.kind {
        FdKind::Inherited => vfs::vfs_fstat_granted,
        FdKind::Regular | FdKind::Directory => vfs::vfs_fstat_flags,
        _ => return Err(RequestError::Status(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)),
    };
    // An inherited grant can be revoked independently. Content versions and
    // execution checks must always consult the live file at the provider.
    let attributes = POSIX_STAT_INCLUDE_MODE | POSIX_STAT_INCLUDE_LINKS | POSIX_STAT_INCLUDE_ATTRIBUTES;
    let revision = if entry.kind != FdKind::Inherited && flags & !attributes == 0 {
        runtime.metadata.revision()
    } else { 0 };
    if let Some(value) = runtime.metadata.get(revision, index, flags) {
        return Ok(value);
    }
    let extended = flags & POSIX_STAT_INCLUDE_ATTRIBUTES != 0;
    let address = runtime.vfs_shm as *mut vfs::StatAttributes;
    let mut attrs = vfs::StatAttributes::default();
    if extended {
        if runtime.vfs_shm_size < core::mem::size_of::<vfs::StatAttributes>() { return Err(INVALID); }
        // An older VFS may ignore the flag. Never forward stale attributes.
        unsafe { ptr::write_unaligned(address, attrs); }
    }
    let stat = file_stat(query(runtime.vfs_port, entry.vfs_handle, flags)?);
    if extended {
        attrs = unsafe { ptr::read_unaligned(address) };
        if attrs != vfs::StatAttributes::default()
            && (attrs.inode == 0 || attrs.inode != stat.0 as u32 || !attrs.block_size.is_power_of_two())
        {
            return Err(RequestError::Protocol);
        }
    }
    runtime.metadata.put(revision, index, flags, (stat, attrs));
    Ok((stat, attrs))
}
