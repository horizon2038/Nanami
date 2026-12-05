use super::{
    align_up_word, arch, ensure_graphics_session, graphics_enabled, graphics_session, is_at_fdcwd,
    is_linux_virtual_path, map_path_request_error, map_request_error, posix, read_c_string,
    translate_guest_path_for_vfs, virtual_fs, write_target_memory, write_u16, write_u32, write_u64,
    LinuxFile, LinuxFileKind, Runtime, VirtualNode, Word, EBADF, EFAULT, EINVAL, ENOENT,
    EOPNOTSUPP, ESRCH, LINUX_AT_EMPTY_PATH, LINUX_STATX_BASIC_STATS, LINUX_STATX_SIZE,
    LINUX_S_IFIFO, LINUX_S_IFSOCK, POSIX_FILE_TYPE_PIPE, POSIX_FILE_TYPE_SOCKET, STAT_SIZE,
};

pub(super) fn sys_stat(
    runtime: &mut Runtime,
    pid: Word,
    path_ptr: Word,
    stat_ptr: Word,
) -> Result<Word, i32> {
    let bytes = read_c_string(runtime, pid, path_ptr)?;
    let stat = super::namespace::stat_at(runtime, pid, super::LINUX_AT_FDCWD, bytes, true)?;
    write_linux_stat(runtime, pid, stat_ptr, stat)?;
    Ok(0)
}

pub(super) fn sys_lstat(
    runtime: &mut Runtime,
    pid: Word,
    path_ptr: Word,
    stat_ptr: Word,
) -> Result<Word, i32> {
    let bytes = read_c_string(runtime, pid, path_ptr)?;
    let stat = super::namespace::stat_at(runtime, pid, super::LINUX_AT_FDCWD, bytes, false)?;
    write_linux_stat(runtime, pid, stat_ptr, stat)?;
    Ok(0)
}

pub(super) fn sys_newfstatat(
    runtime: &mut Runtime,
    pid: Word,
    dirfd: Word,
    path_ptr: Word,
    stat_ptr: Word,
    flags: Word,
) -> Result<Word, i32> {
    // AT_SYMLINK_NOFOLLOW and AT_NO_AUTOMOUNT are accepted by Linux stat.
    if flags & !(LINUX_AT_EMPTY_PATH | 0x100 | 0x800) != 0 {
        return Err(EINVAL);
    }
    let raw_len = read_c_string(runtime, pid, path_ptr)?;
    if raw_len == 0 {
        if flags & LINUX_AT_EMPTY_PATH == 0 {
            return Err(ENOENT);
        }
        if !is_at_fdcwd(dirfd) {
            return sys_fstat(runtime, pid, dirfd, stat_ptr);
        }
        // An empty path with AT_FDCWD designates the current directory.
        unsafe {
            *(runtime.posix_shm as *mut u8) = b'.';
        }
    }
    let stat = super::namespace::stat_at(runtime, pid, dirfd, raw_len.max(1), flags & 0x100 == 0)?;
    write_linux_stat(runtime, pid, stat_ptr, stat)?;
    Ok(0)
}

pub(super) fn sys_chown(runtime: &mut Runtime, pid: Word, path_ptr: Word) -> Result<Word, i32> {
    let bytes = read_c_string(runtime, pid, path_ptr)?;
    let _ = super::namespace::stat_at(runtime, pid, super::LINUX_AT_FDCWD, bytes, true)?;
    Ok(0)
}

pub(super) fn sys_fchown(runtime: &Runtime, pid: Word, fd: Word) -> Result<Word, i32> {
    runtime.linux_file(pid, fd).ok_or(EBADF)?;
    Ok(0)
}

pub(super) fn sys_fchownat(
    runtime: &mut Runtime,
    pid: Word,
    dirfd: Word,
    path_ptr: Word,
    flags: Word,
) -> Result<Word, i32> {
    let raw_len = read_c_string(runtime, pid, path_ptr)?;
    if raw_len == 0 && (flags & LINUX_AT_EMPTY_PATH) != 0 {
        return sys_fchown(runtime, pid, dirfd);
    }
    let _ = super::namespace::stat_at(runtime, pid, dirfd, raw_len, flags & 0x100 == 0)?;
    Ok(0)
}

pub(super) fn sys_statx(
    runtime: &mut Runtime,
    pid: Word,
    dirfd: Word,
    path_ptr: Word,
    flags: Word,
    statx_ptr: Word,
) -> Result<Word, i32> {
    if statx_ptr == 0 {
        return Err(EFAULT);
    }
    let raw_len = read_c_string(runtime, pid, path_ptr)?;
    if raw_len == 0 && (flags & LINUX_AT_EMPTY_PATH) != 0 {
        let file = runtime.linux_file(pid, dirfd).ok_or(EBADF)?;
        let stat = match file.kind {
            _ if file.is_root_directory() => posix::posix_fstat_flags(
                runtime.posix_port,
                file.posix_fd,
                posix::POSIX_STAT_INCLUDE_MODE,
            )
            .map_err(map_request_error)?,
            LinuxFileKind::Terminal => (0, 0, posix::POSIX_FILE_TYPE_CHAR_DEVICE, 5, 0),
            LinuxFileKind::PtyMaster | LinuxFileKind::PtySlave => super::pty::stat(
                runtime,
                file.resource,
                file.kind == LinuxFileKind::PtyMaster,
            )?,
            LinuxFileKind::PipeRead | LinuxFileKind::PipeWrite => {
                (0, 0, POSIX_FILE_TYPE_PIPE, 0, 0)
            }
            LinuxFileKind::Posix => posix::posix_fstat_flags(
                runtime.posix_port,
                file.posix_fd,
                posix::POSIX_STAT_INCLUDE_MODE,
            )
            .map_err(map_request_error)?,
            LinuxFileKind::MemoryFile => (
                file.resource,
                super::memfd::size(runtime, file)?,
                posix::POSIX_FILE_TYPE_REGULAR,
                0,
                0,
            ),
            LinuxFileKind::SocketUdp
            | LinuxFileKind::SocketTcp
            | LinuxFileKind::SocketTcpListener
            | LinuxFileKind::SocketIcmp
            | LinuxFileKind::SocketNetlink
            | LinuxFileKind::SocketUnix => (0, 0, POSIX_FILE_TYPE_SOCKET, 0, 0),
            LinuxFileKind::VirtualDirectory
            | LinuxFileKind::VirtualFile
            | LinuxFileKind::EvdevKeyboard
            | LinuxFileKind::EvdevMouse
            | LinuxFileKind::Drm
            | LinuxFileKind::Framebuffer => virtual_node_stat(runtime, pid, file)?,
            LinuxFileKind::Empty => return Err(EBADF),
            LinuxFileKind::EventFd
            | LinuxFileKind::Inotify
            | LinuxFileKind::PidFd
            | LinuxFileKind::TimerFd
            | LinuxFileKind::SignalFd
            | LinuxFileKind::Epoll => return Err(EOPNOTSUPP),
            LinuxFileKind::IoUring => return Err(EOPNOTSUPP),
        };
        write_linux_statx(runtime, pid, statx_ptr, stat)?;
        return Ok(0);
    }
    let stat = super::namespace::stat_at(runtime, pid, dirfd, raw_len, flags & 0x100 == 0)?;
    write_linux_statx(runtime, pid, statx_ptr, stat)?;
    Ok(0)
}

pub(super) fn stat_resolved_path(
    runtime: &mut Runtime,
    pid: Word,
    resolved: super::namespace::ResolvedPath,
) -> Result<(Word, Word, Word, Word, Word), i32> {
    if let Some(metadata) = resolved.metadata {
        if let Some(stat) = super::namespace::decode_metadata(metadata)? {
            return Ok(stat);
        }
        // A missing final inode still has its canonical pathname. Preserve
        // the resolver/hosts fallback without another filesystem request.
        let path =
            unsafe { core::slice::from_raw_parts(runtime.posix_shm as *const u8, resolved.bytes) };
        if let Some(node) = virtual_fs::fallback_file(path) {
            return virtual_node_stat_from_node(runtime, pid, node);
        }
        return Err(ENOENT);
    }
    // Personality-owned /dev, /proc and /sys never request disk metadata.
    stat_current_path(runtime, pid, resolved.bytes)
}

pub(super) fn stat_current_path(
    runtime: &mut Runtime,
    pid: Word,
    len: Word,
) -> Result<(Word, Word, Word, Word, Word), i32> {
    let path =
        unsafe { ::core::slice::from_raw_parts(runtime.posix_shm as *const u8, len as usize) };
    if super::pty::number(path).is_some() {
        let id = super::pty::path_id(runtime, pid, path)?;
        return super::pty::stat(runtime, id, false);
    }
    if let Some(resource) = super::procfs::lookup(runtime, pid, path) {
        return super::procfs::stat(runtime, pid, resource);
    }
    if let Some(node) = virtual_fs::lookup(path, graphics_enabled(runtime, pid)) {
        if node != VirtualNode::Root {
            return virtual_node_stat_from_node(runtime, pid, node);
        }
    }
    if is_linux_virtual_path(runtime.posix_shm, len) {
        return Err(ENOENT);
    }
    let fallback = virtual_fs::fallback_file(path);
    let vfs_len = translate_guest_path_for_vfs(runtime, pid, len)?;
    match (
        posix::posix_stat_flags(
            runtime.posix_port,
            0,
            vfs_len,
            posix::POSIX_STAT_INCLUDE_MODE,
        ),
        fallback,
    ) {
        (
            Err(nanami_runtime::RequestError::Status(
                nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR,
            )),
            Some(node),
        ) => virtual_node_stat_from_node(runtime, pid, node),
        (result, _) => result.map_err(map_path_request_error),
    }
}

pub(super) fn sys_fstat(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    stat_ptr: Word,
) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if super::pty::is_pty(file) {
        let stat = super::pty::stat(
            runtime,
            file.resource,
            file.kind == LinuxFileKind::PtyMaster,
        )?;
        write_linux_stat(runtime, pid, stat_ptr, stat)?;
        return Ok(0);
    }
    if file.kind == LinuxFileKind::MemoryFile {
        let stat = (
            file.resource,
            super::memfd::size(runtime, file)?,
            posix::POSIX_FILE_TYPE_REGULAR,
            0,
            0,
        );
        write_linux_stat(runtime, pid, stat_ptr, stat)?;
        return Ok(0);
    }
    if file.kind == LinuxFileKind::SocketUnix {
        write_linux_stat(
            runtime,
            pid,
            stat_ptr,
            (file.resource, 0, POSIX_FILE_TYPE_SOCKET, 0, 0),
        )?;
        return Ok(0);
    }
    if file.kind == LinuxFileKind::Terminal {
        write_linux_stat(
            runtime,
            pid,
            stat_ptr,
            (0, 0, posix::POSIX_FILE_TYPE_CHAR_DEVICE, 5, 0),
        )?;
        return Ok(0);
    }
    if file.kind == LinuxFileKind::PipeRead || file.kind == LinuxFileKind::PipeWrite {
        write_linux_pipe_stat(runtime, pid, stat_ptr)?;
        return Ok(0);
    }
    if !file.is_root_directory()
        && matches!(
            file.kind,
            LinuxFileKind::VirtualDirectory
                | LinuxFileKind::VirtualFile
                | LinuxFileKind::EvdevKeyboard
                | LinuxFileKind::EvdevMouse
                | LinuxFileKind::Drm
                | LinuxFileKind::Framebuffer
        )
    {
        let stat = virtual_node_stat(runtime, pid, file)?;
        write_linux_stat(runtime, pid, stat_ptr, stat)?;
        return Ok(0);
    }
    if !file.has_posix_backend() {
        return Err(EBADF);
    }
    let stat = runtime.with_file_reader(file, |runtime| runtime.file_reader.fstat(
        runtime.posix_port, file.posix_fd, posix::POSIX_STAT_INCLUDE_MODE,
    ))
    .map_err(map_request_error)?;
    write_linux_stat(runtime, pid, stat_ptr, stat)?;
    Ok(0)
}

pub(super) fn virtual_node_stat(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
) -> Result<(Word, Word, Word, Word, Word), i32> {
    if matches!(
        file.kind,
        LinuxFileKind::VirtualDirectory | LinuxFileKind::VirtualFile
    ) && file.resource >> 32 != 0
    {
        return super::procfs::stat(runtime, pid, file.resource);
    }
    let node = if file.kind == LinuxFileKind::Drm {
        VirtualNode::DevDrm
    } else if file.kind == LinuxFileKind::Framebuffer {
        VirtualNode::DevFramebuffer
    } else {
        VirtualNode::from_id(file.resource & 0xffff_ffff).ok_or(EBADF)?
    };
    virtual_node_stat_from_node(runtime, pid, node)
}

pub(super) fn virtual_node_stat_from_node(
    runtime: &mut Runtime,
    pid: Word,
    node: VirtualNode,
) -> Result<(Word, Word, Word, Word, Word), i32> {
    let (size, major, minor) = match node {
        VirtualNode::DevNull => (0, 1, 3),
        VirtualNode::DevZero => (0, 1, 5),
        VirtualNode::DevTty => (0, 5, 0),
        VirtualNode::DevConsole => (0, 4, 1),
        VirtualNode::DevPs2Mouse => (0, 13, 63),
        VirtualNode::DevPtmx => (0, 5, 2),
        VirtualNode::DevKeyboard => (0, 13, 64),
        VirtualNode::DevMouse => (0, 13, 65),
        VirtualNode::DevDrm => (0, 226, 0),
        VirtualNode::DevFramebuffer => {
            let session = ensure_graphics_session(runtime, pid)?;
            (graphics_session(runtime, session)?.framebuffer_bytes, 29, 0)
        }
        VirtualNode::ProcSelfExe => runtime
            .managed_process(pid)
            .map(|process| (process.image_name_len as Word, 0, 0))
            .ok_or(ESRCH)?,
        VirtualNode::ResolvConf => (
            super::resolver::read_resolv_conf(runtime, &mut [0; 64])?,
            0,
            0,
        ),
        _ => (
            virtual_fs::static_file(node)
                .map(|bytes| bytes.len() as Word)
                .unwrap_or(0),
            0,
            0,
        ),
    };
    Ok((
        node.id(),
        size,
        if node.is_directory() {
            posix::POSIX_FILE_TYPE_DIRECTORY
        } else if node.is_regular_file() {
            posix::POSIX_FILE_TYPE_REGULAR
        } else {
            posix::POSIX_FILE_TYPE_CHAR_DEVICE
        },
        major,
        minor,
    ))
}

pub(super) fn write_linux_pipe_stat(
    runtime: &mut Runtime,
    pid: Word,
    user_ptr: Word,
) -> Result<(), i32> {
    if user_ptr == 0 {
        return Err(EFAULT);
    }
    unsafe {
        arch::write_stat_buffer(runtime.posix_shm, 0, 4096, LINUX_S_IFIFO | 0o600, 0);
    }
    write_target_memory(runtime, pid, user_ptr, STAT_SIZE as Word)
}

pub(super) fn write_linux_stat(
    runtime: &mut Runtime,
    pid: Word,
    user_ptr: Word,
    stat: (Word, Word, Word, Word, Word),
) -> Result<(), i32> {
    if user_ptr == 0 {
        return Err(EFAULT);
    }
    let (inode, size, kind, major, minor) = stat;
    let (inode, mode) = unpack_inode_mode(inode, kind);
    let rdev = ((major & 0xfff) << 8) | (minor & 0xff);
    unsafe {
        arch::write_stat_buffer(runtime.posix_shm, inode, size, mode, rdev);
    }
    write_target_memory(runtime, pid, user_ptr, STAT_SIZE as Word)
}

pub(super) fn write_linux_statx(
    runtime: &mut Runtime,
    pid: Word,
    user_ptr: Word,
    stat: (Word, Word, Word, Word, Word),
) -> Result<(), i32> {
    let (inode, size, kind, _major, _minor) = stat;
    let (inode, mode) = unpack_inode_mode(inode, kind);
    unsafe {
        ::core::ptr::write_bytes(runtime.posix_shm as *mut u8, 0, LINUX_STATX_SIZE);
        write_u32(runtime.posix_shm, LINUX_STATX_BASIC_STATS);
        write_u32(runtime.posix_shm + 4, 4096);
        write_u32(runtime.posix_shm + 16, 1);
        write_u32(runtime.posix_shm + 20, 0);
        write_u32(runtime.posix_shm + 24, 0);
        write_u16(runtime.posix_shm + 28, mode as u16);
        write_u64(runtime.posix_shm + 32, inode);
        write_u64(runtime.posix_shm + 40, size);
        write_u64(runtime.posix_shm + 48, align_up_word(size, 512) / 512);
        write_u64(runtime.posix_shm + 56, LINUX_STATX_BASIC_STATS as Word);
    }
    write_target_memory(runtime, pid, user_ptr, LINUX_STATX_SIZE as Word)
}

// Extended replies pack an ext2 mode alongside its 32-bit inode number.
fn unpack_inode_mode(inode: Word, kind: Word) -> (Word, Word) {
    let mode = inode >> 32;
    if mode != 0 {
        return (inode & 0xffff_ffff, mode);
    }
    (inode, linux_mode_for_kind(kind))
}

pub(super) fn linux_mode_for_kind(kind: Word) -> Word {
    match kind {
        posix::POSIX_FILE_TYPE_DIRECTORY => 0o040000 | 0o755,
        posix::POSIX_FILE_TYPE_CHAR_DEVICE => 0o020000 | 0o666,
        posix::POSIX_FILE_TYPE_BLOCK_DEVICE => 0o060000 | 0o666,
        POSIX_FILE_TYPE_PIPE => LINUX_S_IFIFO | 0o600,
        POSIX_FILE_TYPE_SOCKET => LINUX_S_IFSOCK | 0o600,
        posix::POSIX_FILE_TYPE_SYMLINK => 0o120000 | 0o777,
        _ => 0o100000 | 0o644,
    }
}
