use super::{
    bounded_len, move_shm_bytes, posix, read_c_string, reject_virtual_fs_mutation,
    write_target_memory, Runtime, Word, EFAULT, EINVAL,
    ENOSYS, ERANGE, ESRCH, LINUX_AT_REMOVEDIR, LINUX_AT_SYMLINK_FOLLOW,
    LINUX_SECOND_PATH_OFFSET, LINUX_S_IFBLK, LINUX_S_IFCHR, LINUX_S_IFIFO, LINUX_S_IFMT,
    LINUX_S_IFREG, LINUX_S_IFSOCK,
};

// The only supported chroot target is the calling task's own proc
// fdinfo directory. It cannot contain subdirectories or symlink entries.
// Retain its identity across task exit and CLONE_FS leader changes.
pub(super) fn sys_chroot(runtime: &mut Runtime, pid: Word, ptr: Word) -> Result<Word, i32> {
    let task = runtime.managed_process(pid).ok_or(ESRCH)?;
    if !task.rootfs.ns_caps.can_chroot() { return Err(super::EPERM); }
    let group = task.fs_group;
    if task.rootfs.proc_root != 0 { return Err(super::EOPNOTSUPP); }
    let len = read_c_string(runtime, pid, ptr)?;
    let len = super::resolve_current_shm_path(runtime, pid, len)?;
    let path = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, len) };
    let resource = super::procfs::lookup(runtime, pid, path).ok_or(super::EOPNOTSUPP)?;
    if super::procfs::node(resource) != Some(super::VirtualNode::ProcFdInfo) {
        return Err(super::EOPNOTSUPP);
    }
    super::procfs::validate(runtime, pid, resource)?;
    let owner = resource >> 32;
    if owner != runtime.thread_group(pid) { return Err(super::EPERM); }
    for member in &mut runtime.managed {
        if member.pid != 0 && member.fs_group == group {
            member.rootfs.proc_root = owner;
        }
    }
    Ok(0)
}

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
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_scratch, len)?;
    let options = nanami_client::vfs::PathCreate {
        mode: creation_mode(runtime, pid, mode)? as u16,
        ..Default::default()
    };
    super::namespace::create_current(runtime, pid, len, options, true)
}

pub(super) fn sys_mknod(
    runtime: &mut Runtime,
    pid: Word,
    path_ptr: Word,
    mode: Word,
    dev: Word,
) -> Result<Word, i32> {
    sys_mknodat(runtime, pid, super::LINUX_AT_FDCWD, path_ptr, mode, dev)
}

pub(super) fn sys_mknodat(
    runtime: &mut Runtime,
    pid: Word,
    dirfd: Word,
    path_ptr: Word,
    mode: Word,
    _dev: Word,
) -> Result<Word, i32> {
    let raw_len = read_c_string(runtime, pid, path_ptr)?;
    let len = super::resolve_at(runtime, pid, dirfd, raw_len, false)?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_scratch, len)?;
    match mode & LINUX_S_IFMT {
        0 | LINUX_S_IFREG => {}
        LINUX_S_IFCHR | LINUX_S_IFBLK | LINUX_S_IFIFO | LINUX_S_IFSOCK => return Err(ENOSYS),
        _ => return Err(EINVAL),
    }
    // Keep the existence check and insertion together at the rooted provider.
    // mknod never opens or truncates a pre-existing entry, including a symlink.
    let options = nanami_client::vfs::PathCreate {
        mode: creation_mode(runtime, pid, mode)? as u16,
        ..Default::default()
    };
    let fd = super::namespace::create_current(runtime, pid, len, options, false)?;
    let _ = posix::posix_close(&runtime.posix, fd);
    Ok(0)
}

pub(super) fn sys_unlink(runtime: &mut Runtime, pid: Word, path_ptr: Word) -> Result<Word, i32> {
    sys_unlinkat(runtime, pid, super::LINUX_AT_FDCWD, path_ptr, 0)
}

pub(super) fn sys_link(
    runtime: &mut Runtime,
    pid: Word,
    old_path_ptr: Word,
    new_path_ptr: Word,
) -> Result<Word, i32> {
    sys_linkat(runtime, pid, super::LINUX_AT_FDCWD, old_path_ptr,
        super::LINUX_AT_FDCWD, new_path_ptr, 0)
}

pub(super) fn sys_unlinkat(
    runtime: &mut Runtime,
    pid: Word,
    dirfd: Word,
    path_ptr: Word,
    flags: Word,
) -> Result<Word, i32> {
    if flags & !LINUX_AT_REMOVEDIR != 0 { return Err(EINVAL); }
    let raw_len = read_c_string(runtime, pid, path_ptr)?;
    super::namespace::remove_at(runtime, pid, dirfd, raw_len, flags != 0)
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
    use super::namespace::{link_path, LinkPath, PairMutation};
    let follow = flags & LINUX_AT_SYMLINK_FOLLOW != 0;
    let old = link_path(runtime, pid, old_dirfd, old_path_ptr, LinkPath::Source { follow })?;
    move_shm_bytes(runtime, 0, LINUX_SECOND_PATH_OFFSET, old);
    let new = link_path(runtime, pid, new_dirfd, new_path_ptr, LinkPath::Destination)?;
    super::namespace::mutate_pair(runtime, pid, LINUX_SECOND_PATH_OFFSET, old, new,
        PairMutation::Link { follow })
}

pub(super) fn sys_rmdir(runtime: &mut Runtime, pid: Word, path_ptr: Word) -> Result<Word, i32> {
    sys_unlinkat(runtime, pid, super::LINUX_AT_FDCWD, path_ptr, LINUX_AT_REMOVEDIR)
}

pub(super) fn sys_rename(
    runtime: &mut Runtime,
    pid: Word,
    old_path_ptr: Word,
    new_path_ptr: Word,
) -> Result<Word, i32> {
    sys_renameat(runtime, pid, super::LINUX_AT_FDCWD, old_path_ptr,
        super::LINUX_AT_FDCWD, new_path_ptr, 0)
}

pub(super) fn sys_renameat(
    runtime: &mut Runtime,
    pid: Word,
    old_dirfd: Word,
    old_path_ptr: Word,
    new_dirfd: Word,
    new_path_ptr: Word,
    flags: u32,
) -> Result<Word, i32> {
    const RENAME_NOREPLACE: u32 = 1;
    if flags & !RENAME_NOREPLACE != 0 { return Err(EINVAL); }
    let old = super::namespace::rename_path(runtime, pid, old_dirfd, old_path_ptr, None)?;
    move_shm_bytes(runtime, 0, LINUX_SECOND_PATH_OFFSET, old.bytes);
    let new = super::namespace::rename_path(runtime, pid, new_dirfd, new_path_ptr, Some(old.file_type))?;
    super::namespace::mutate_pair(runtime, pid, LINUX_SECOND_PATH_OFFSET, old.bytes, new.bytes,
        super::namespace::PairMutation::Rename { no_replace: flags != 0 })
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
    let path = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, path_len) };
    if super::graphics_session::render_node(runtime, pid, path) == Some(super::VirtualNode::SysDrmSubsystem) {
        if len == 0 { return Err(EINVAL); }
        let target = b"/sys/bus/platform";
        let size = len.min(target.len());
        super::copyout_owned(runtime, pid, user_buffer, &target[..size])?;
        return Ok(size);
    }
    if let Some(fd) = super::procfs::self_fd(path) {
        if len == 0 { return Err(EINVAL); }
        let file = runtime.linux_file(pid, fd).ok_or(super::ENOENT)?;
        let name = match file.kind {
            super::LinuxFileKind::Terminal => Some(&b"/dev/tty"[..]),
            super::LinuxFileKind::PtyMaster => Some(&b"/dev/pts/ptmx"[..]),
            super::LinuxFileKind::PtySlave => {
                let pair = runtime.ptys.get(file.resource).map_err(|_| super::ENOENT)?;
                let mut path = [0; 24];
                path[..9].copy_from_slice(b"/dev/pts/");
                let count = super::append_decimal_to_array(&mut path, 9, pair.number as Word).min(len);
                super::copyout_owned(runtime, pid, user_buffer, &path[..count])?;
                return Ok(count);
            }
            _ => None,
        };
        if let Some(name) = name {
            let count = name.len().min(len);
            super::copyout_owned(runtime, pid, user_buffer, &name[..count])?;
            return Ok(count);
        }
        if !file.has_posix_backend() { return Err(super::ENOENT); }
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
            core::ptr::copy_nonoverlapping(name.as_ptr(), runtime.posix_scratch as *mut u8, size);
        }
        write_target_memory(runtime, pid, user_buffer, size)?;
        return Ok(size);
    }
    let proc_entry = super::procfs::lookup(runtime, pid, path);
    if let Some(resource) = proc_entry.filter(|&id| {
        super::procfs::node(id).is_some_and(super::VirtualNode::is_namespace)
    }) {
        if len == 0 { return Err(EINVAL); }
        let inode = super::procfs::namespace_inode(runtime, pid, resource)?;
        let mut name = [0u8; 32];
        let size = super::procfs::namespace_link(inode, &mut name)?.min(len);
        super::guest_memory::copyout_owned(runtime, pid, user_buffer, &name[..size])?;
        return Ok(size);
    }
    if let Some((prefix, name)) = super::procfs::executable_link(runtime, pid, path) {
        if len == 0 {
            return Err(EINVAL);
        }
        let bytes = len.min(prefix.len() + name.len());
        let first = prefix.len().min(bytes);
        unsafe {
            let output = runtime.posix_scratch as *mut u8;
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
            runtime.posix_scratch as *mut u8,
            process.cwd_len,
        );
        ::core::ptr::write((runtime.posix_scratch + bytes) as *mut u8, 0);
    }
    let total = bytes + 1;
    write_target_memory(runtime, pid, user_buffer, total)?;
    Ok(total)
}
