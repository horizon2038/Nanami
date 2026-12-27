use super::{
    bounded_len, current_virtual_node, is_linux_virtual_path, map_create_request_error,
    map_link_request_error, map_request_error, map_remove_request_error, move_shm_bytes,
    posix, read_c_string, reject_virtual_fs_mutation, translate_guest_path_at,
    translate_guest_path_for_vfs, write_target_memory, Runtime, Word, EFAULT, EINVAL,
    ENOSYS, ERANGE, ESRCH, LINUX_AT_REMOVEDIR, LINUX_AT_SYMLINK_FOLLOW,
    LINUX_SECOND_PATH_OFFSET, LINUX_S_IFBLK, LINUX_S_IFCHR, LINUX_S_IFMT,
};

pub(super) fn sys_chdir(runtime: &mut Runtime, pid: Word, path_ptr: Word) -> Result<Word, i32> {
    let bytes = read_c_string(runtime, pid, path_ptr)?;
    super::path_checks::chdir(runtime, pid, bytes)
}

pub(super) fn creation_mode(runtime: &Runtime, pid: Word, mode: Word) -> Result<Word, i32> {
    let mask = runtime.managed_process(pid).ok_or(ESRCH)?.umask;
    Ok(posix::POSIX_MODE_PRESENT | (mode & 0o7777 & !mask))
}

pub(super) fn sys_mkdir(
    runtime: &mut Runtime,
    pid: Word,
    path_ptr: Word,
    mode: Word,
) -> Result<Word, i32> {
    sys_mkdirat(runtime, pid, super::LINUX_AT_FDCWD, path_ptr, mode)
}

pub(super) fn sys_mkdirat(
    runtime: &mut Runtime,
    pid: Word,
    dirfd: Word,
    path_ptr: Word,
    mode: Word,
) -> Result<Word, i32> {
    let raw_len = read_c_string(runtime, pid, path_ptr)?;
    let len = super::namespace::resolve_for_mkdir(runtime, pid, dirfd, raw_len)?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_shm, len)?;
    let vfs_len = translate_guest_path_for_vfs(runtime, pid, len)?;
    posix::posix_mkdir_mode(
        runtime.posix_port,
        0,
        vfs_len,
        creation_mode(runtime, pid, mode)?,
    )
    .map(|_| 0)
    .map_err(map_create_request_error)
}

pub(super) fn sys_mknod(
    runtime: &mut Runtime,
    pid: Word,
    path_ptr: Word,
    mode: Word,
    dev: Word,
) -> Result<Word, i32> {
    let len = super::resolve_nofollow(runtime, pid, path_ptr)?;
    mknod_current_path(runtime, pid, len, mode, dev)
}

pub(super) fn sys_mknodat(
    runtime: &mut Runtime,
    pid: Word,
    dirfd: Word,
    path_ptr: Word,
    mode: Word,
    dev: Word,
) -> Result<Word, i32> {
    let raw_len = read_c_string(runtime, pid, path_ptr)?;
    let len = super::resolve_at(runtime, pid, dirfd, raw_len, false)?;
    mknod_current_path(runtime, pid, len, mode, dev)
}

pub(super) fn mknod_current_path(
    runtime: &mut Runtime,
    pid: Word,
    len: Word,
    mode: Word,
    _dev: Word,
) -> Result<Word, i32> {
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_shm, len)?;
    let file_type = mode & LINUX_S_IFMT;
    if file_type == LINUX_S_IFCHR || file_type == LINUX_S_IFBLK {
        return Err(ENOSYS);
    }
    let vfs_len = translate_guest_path_for_vfs(runtime, pid, len)?;
    let fd = posix::posix_open_mode(
        runtime.posix_port,
        0,
        vfs_len,
        posix::POSIX_O_CREAT | posix::POSIX_O_TRUNC,
        creation_mode(runtime, pid, mode)?,
    )
    .map_err(map_create_request_error)?;
    let _ = posix::posix_close(runtime.posix_port, fd);
    Ok(0)
}

pub(super) fn sys_unlink(runtime: &mut Runtime, pid: Word, path_ptr: Word) -> Result<Word, i32> {
    let len = super::resolve_nofollow(runtime, pid, path_ptr)?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_shm, len)?;
    let vfs_len = translate_guest_path_for_vfs(runtime, pid, len)?;
    posix::posix_unlink(runtime.posix_port, 0, vfs_len).map(|()| 0).map_err(map_remove_request_error)
}

pub(super) fn sys_link(
    runtime: &mut Runtime,
    pid: Word,
    old_path_ptr: Word,
    new_path_ptr: Word,
) -> Result<Word, i32> {
    let old_len = super::resolve_nofollow(runtime, pid, old_path_ptr)?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_shm, old_len)?;
    move_shm_bytes(runtime, 0, LINUX_SECOND_PATH_OFFSET, old_len);
    let old_vfs_len = translate_guest_path_at(runtime, pid, LINUX_SECOND_PATH_OFFSET, old_len)?;
    let new_len = super::resolve_nofollow(runtime, pid, new_path_ptr)?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_shm, new_len)?;
    let new_vfs_len = translate_guest_path_for_vfs(runtime, pid, new_len)?;
    posix::posix_link(
        runtime.posix_port,
        LINUX_SECOND_PATH_OFFSET,
        old_vfs_len,
        0,
        new_vfs_len,
    )
    .map(|_| 0)
    .map_err(map_link_request_error)
}

pub(super) fn sys_unlinkat(
    runtime: &mut Runtime,
    pid: Word,
    dirfd: Word,
    path_ptr: Word,
    flags: Word,
) -> Result<Word, i32> {
    let raw_len = read_c_string(runtime, pid, path_ptr)?;
    if flags & !LINUX_AT_REMOVEDIR != 0 {
        return Err(EINVAL);
    }
    let len = super::resolve_at(runtime, pid, dirfd, raw_len, false)?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_shm, len)?;
    let vfs_len = translate_guest_path_for_vfs(runtime, pid, len)?;
    if (flags & LINUX_AT_REMOVEDIR) != 0 {
        return posix::posix_rmdir(runtime.posix_port, 0, vfs_len).map(|()| 0).map_err(map_remove_request_error);
    }
    posix::posix_unlink(runtime.posix_port, 0, vfs_len).map(|()| 0).map_err(map_remove_request_error)
}

pub(super) fn sys_linkat(
    runtime: &mut Runtime,
    pid: Word,
    old_dirfd: Word,
    old_path_ptr: Word,
    new_dirfd: Word,
    new_path_ptr: Word,
    flags: Word,
) -> Result<Word, i32> {
    if flags & !LINUX_AT_SYMLINK_FOLLOW != 0 {
        return Err(EINVAL);
    }
    let old_raw_len = read_c_string(runtime, pid, old_path_ptr)?;
    let old_len = super::resolve_at(
        runtime,
        pid,
        old_dirfd,
        old_raw_len,
        flags & LINUX_AT_SYMLINK_FOLLOW != 0,
    )?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_shm, old_len)?;
    move_shm_bytes(runtime, 0, LINUX_SECOND_PATH_OFFSET, old_len);
    let old_vfs_len = translate_guest_path_at(runtime, pid, LINUX_SECOND_PATH_OFFSET, old_len)?;

    let new_raw_len = read_c_string(runtime, pid, new_path_ptr)?;
    let new_len = super::resolve_at(runtime, pid, new_dirfd, new_raw_len, false)?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_shm, new_len)?;
    let new_vfs_len = translate_guest_path_for_vfs(runtime, pid, new_len)?;
    posix::posix_link(
        runtime.posix_port,
        LINUX_SECOND_PATH_OFFSET,
        old_vfs_len,
        0,
        new_vfs_len,
    )
    .map(|_| 0)
    .map_err(map_link_request_error)
}

pub(super) fn sys_rmdir(runtime: &mut Runtime, pid: Word, path_ptr: Word) -> Result<Word, i32> {
    let len = super::resolve_nofollow(runtime, pid, path_ptr)?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_shm, len)?;
    let vfs_len = translate_guest_path_for_vfs(runtime, pid, len)?;
    posix::posix_rmdir(runtime.posix_port, 0, vfs_len).map(|()| 0).map_err(map_remove_request_error)
}

pub(super) fn sys_rename(
    runtime: &mut Runtime,
    pid: Word,
    old_path_ptr: Word,
    new_path_ptr: Word,
) -> Result<Word, i32> {
    let old_len = super::resolve_nofollow(runtime, pid, old_path_ptr)?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_shm, old_len)?;
    move_shm_bytes(runtime, 0, LINUX_SECOND_PATH_OFFSET, old_len);
    let old_vfs_len = translate_guest_path_at(runtime, pid, LINUX_SECOND_PATH_OFFSET, old_len)?;
    let new_len = super::resolve_nofollow(runtime, pid, new_path_ptr)?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_shm, new_len)?;
    let new_vfs_len = translate_guest_path_for_vfs(runtime, pid, new_len)?;
    posix::posix_rename(
        runtime.posix_port,
        LINUX_SECOND_PATH_OFFSET,
        old_vfs_len,
        0,
        new_vfs_len,
    )
    .map(|_| 0)
    .map_err(map_remove_request_error)
}

pub(super) fn sys_renameat(
    runtime: &mut Runtime,
    pid: Word,
    old_dirfd: Word,
    old_path_ptr: Word,
    new_dirfd: Word,
    new_path_ptr: Word,
) -> Result<Word, i32> {
    let old_raw_len = read_c_string(runtime, pid, old_path_ptr)?;
    let old_len = super::resolve_at(runtime, pid, old_dirfd, old_raw_len, false)?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_shm, old_len)?;
    move_shm_bytes(runtime, 0, LINUX_SECOND_PATH_OFFSET, old_len);
    let old_vfs_len = translate_guest_path_at(runtime, pid, LINUX_SECOND_PATH_OFFSET, old_len)?;
    let new_raw_len = read_c_string(runtime, pid, new_path_ptr)?;
    let new_len = super::resolve_at(runtime, pid, new_dirfd, new_raw_len, false)?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_shm, new_len)?;
    let new_vfs_len = translate_guest_path_for_vfs(runtime, pid, new_len)?;
    posix::posix_rename(
        runtime.posix_port,
        LINUX_SECOND_PATH_OFFSET,
        old_vfs_len,
        0,
        new_vfs_len,
    )
    .map(|_| 0)
    .map_err(map_remove_request_error)
}

pub(super) fn readlink_from_current_path(
    runtime: &mut Runtime,
    pid: Word,
    path_len: Word,
    user_buffer: Word,
    len: Word,
) -> Result<Word, i32> {
    if user_buffer == 0 && len != 0 {
        return Err(EFAULT);
    }
    let path = unsafe { core::slice::from_raw_parts(runtime.posix_shm as *const u8, path_len) };
    if super::graphics_session::render_node(runtime, pid, path) == Some(super::VirtualNode::SysDrmSubsystem) {
        if len == 0 { return Err(EINVAL); }
        let target = b"/sys/bus/platform";
        let size = len.min(target.len());
        super::copyout_owned(runtime, pid, user_buffer, &target[..size])?;
        return Ok(size);
    }
    if let Some(fd) = super::procfs::self_fd(path) {
        if len == 0 { return Err(EINVAL); }
        let file = runtime.linux_file(pid, fd).filter(|file| file.has_posix_backend())
            .ok_or(super::ENOENT)?;
        let (size, _) = super::namespace::request_path(
            runtime, pid, nanami_client::vfs::VFS_PATH_HANDLE_NAME,
            file.posix_fd, b".", &[], 0, len.min(4096),
        )?;
        write_target_memory(runtime, pid, user_buffer, size)?;
        return Ok(size);
    }
    if path == b"/proc/self" {
        if len == 0 {
            return Err(EINVAL);
        }
        let mut name = [0u8; 20];
        let size = super::append_decimal_to_array(&mut name, 0, runtime.thread_group(pid)).min(len);
        unsafe {
            core::ptr::copy_nonoverlapping(name.as_ptr(), runtime.posix_shm as *mut u8, size);
        }
        write_target_memory(runtime, pid, user_buffer, size)?;
        return Ok(size);
    }
    if let Some((prefix, name)) = super::procfs::executable_link(runtime, pid, path) {
        if len == 0 {
            return Err(EINVAL);
        }
        let bytes = len.min(prefix.len() + name.len());
        let first = prefix.len().min(bytes);
        unsafe {
            let output = runtime.posix_shm as *mut u8;
            core::ptr::copy_nonoverlapping(prefix.as_ptr(), output, first);
            core::ptr::copy_nonoverlapping(name.as_ptr(), output.add(first), bytes - first);
        }
        write_target_memory(runtime, pid, user_buffer, bytes)?;
        return Ok(bytes);
    }
    if len == 0 {
        return Err(EINVAL);
    }
    let bytes = super::namespace::readlink_current_path(runtime, pid, path_len, len.min(4096))?;
    write_target_memory(runtime, pid, user_buffer, bytes)?;
    Ok(bytes)
}

pub(super) fn sys_utime_path(
    runtime: &mut Runtime,
    pid: Word,
    path_ptr: Word,
) -> Result<Word, i32> {
    sys_utime_at(runtime, pid, super::LINUX_AT_FDCWD, path_ptr, 0)
}

pub(super) fn sys_utime_at(
    runtime: &mut Runtime,
    pid: Word,
    dirfd: Word,
    path_ptr: Word,
    flags: Word,
) -> Result<Word, i32> {
    if flags & !0x100 != 0 {
        return Err(EINVAL);
    }
    if path_ptr == 0 {
        return Ok(0);
    }
    let bytes = read_c_string(runtime, pid, path_ptr)?;
    super::path_checks::check_times(runtime, pid, dirfd, bytes, flags & 0x100 == 0)
}

pub(super) fn sys_getcwd(
    runtime: &mut Runtime,
    pid: Word,
    user_buffer: Word,
    len: Word,
) -> Result<Word, i32> {
    if user_buffer == 0 || len == 0 {
        return Err(EINVAL);
    }
    let max_len = bounded_len(runtime, len)?;
    let Some(process) = runtime.managed_process(pid) else {
        return Err(ESRCH);
    };
    let bytes = process.cwd_len as Word;
    if bytes + 1 > max_len {
        return Err(ERANGE);
    }
    unsafe {
        ::core::ptr::copy_nonoverlapping(
            process.cwd.as_ptr(),
            runtime.posix_shm as *mut u8,
            process.cwd_len,
        );
        ::core::ptr::write((runtime.posix_shm + bytes) as *mut u8, 0);
    }
    let total = bytes + 1;
    write_target_memory(runtime, pid, user_buffer, total)?;
    Ok(total)
}
