use nanami_client::vfs::StatAttributes;
use super::{
    arch, ensure_graphics_session, graphics_enabled, graphics_session, is_at_fdcwd,
    is_linux_virtual_path, map_path_request_error, map_request_error, posix, read_c_string,
    translate_guest_path_for_vfs, virtual_fs, copyout_owned,
    LinuxFile, LinuxFileKind, Runtime, VirtualNode, Word, EBADF, EFAULT, EINVAL, ENOENT,
    EOPNOTSUPP, ESRCH, LINUX_AT_EMPTY_PATH, LINUX_STATX_SIZE,
    LINUX_S_IFIFO, LINUX_S_IFSOCK, POSIX_FILE_TYPE_PIPE, POSIX_FILE_TYPE_SOCKET, STAT_SIZE,
};

/// No current provider stores extended attributes. Validate inputs and
/// resolve the actual file so callers can distinguish bad requests, missing
/// files and an unsupported filesystem. Do not touch get/list output buffers.
pub(super) fn xattr(runtime: &mut Runtime, pid: Word, call: super::LinuxSyscallContext)
    -> Result<Word, i32>
{
    use super::{
        SYS_SETXATTR, SYS_LSETXATTR, SYS_FSETXATTR, SYS_GETXATTR, SYS_FGETXATTR,
        SYS_LISTXATTR, SYS_LLISTXATTR, SYS_FLISTXATTR, SYS_REMOVEXATTR, SYS_FREMOVEXATTR,
    };
    let [target, name, value, size, flags, _] = call.args;
    let op = call.number;
    let set = matches!(op, SYS_SETXATTR | SYS_LSETXATTR | SYS_FSETXATTR);
    if set && flags as u32 & !3 != 0 { // XATTR_CREATE | XATTR_REPLACE
        return Err(EINVAL);
    }
    if !matches!(op, SYS_LISTXATTR | SYS_LLISTXATTR | SYS_FLISTXATTR) {
        match super::path_string::read_bounded(runtime, pid, name, 256) {
            Ok(0) | Err(super::ENAMETOOLONG) => return Err(super::ERANGE),
            Err(error) => return Err(error),
            Ok(_) => {}
        }
    }
    if set && size != 0 {
        if size > 65536 { return Err(super::E2BIG); }
        if size > runtime.posix_scratch_size { return Err(EFAULT); }
        super::read_target_memory(runtime, pid, value, size)?;
    }
    if matches!(op, SYS_FSETXATTR | SYS_FGETXATTR | SYS_FLISTXATTR | SYS_FREMOVEXATTR) {
        runtime.linux_file(pid, target as u32 as Word).ok_or(EBADF)?;
    } else {
        let bytes = read_c_string(runtime, pid, target)?;
        if bytes == 0 { return Err(ENOENT); }
        let follow = matches!(op, SYS_SETXATTR | SYS_GETXATTR | SYS_LISTXATTR | SYS_REMOVEXATTR);
        super::namespace::stat_at(runtime, pid, super::LINUX_AT_FDCWD, bytes, follow)?;
    }
    Err(EOPNOTSUPP)
}

pub(super) fn sys_stat(
    runtime: &mut Runtime,
    pid: Word,
    path_ptr: Word,
    stat_ptr: Word,
) -> Result<Word, i32> {
    let bytes = read_c_string(runtime, pid, path_ptr)?;
    let (stat, attributes) = super::namespace::stat_with_attributes(runtime, pid, super::LINUX_AT_FDCWD, bytes, true)?;
    write_linux_stat(runtime, pid, stat_ptr, stat, attributes)?;
    Ok(0)
}

pub(super) fn sys_lstat(
    runtime: &mut Runtime,
    pid: Word,
    path_ptr: Word,
    stat_ptr: Word,
) -> Result<Word, i32> {
    let bytes = read_c_string(runtime, pid, path_ptr)?;
    let (stat, attributes) = super::namespace::stat_with_attributes(runtime, pid, super::LINUX_AT_FDCWD, bytes, false)?;
    write_linux_stat(runtime, pid, stat_ptr, stat, attributes)?;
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
            *(runtime.posix_scratch as *mut u8) = b'.';
        }
    }
    let (stat, attributes) = super::namespace::stat_with_attributes(runtime, pid, dirfd, raw_len.max(1), flags & 0x100 == 0)?;
    write_linux_stat(runtime, pid, stat_ptr, stat, attributes)?;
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
    let raw_len = if path_ptr == 0 && flags & LINUX_AT_EMPTY_PATH != 0 {
        0
    } else {
        read_c_string(runtime, pid, path_ptr)?
    };
    let (stat, attributes) = lookup_metadata(runtime, pid, dirfd, raw_len, flags)?;
    write_linux_statx(runtime, pid, statx_ptr, stat, attributes)?;
    Ok(0)
}

pub(super) fn sys_faccessat(
    runtime: &mut Runtime, pid: Word, dirfd: Word, path_ptr: Word, mode: Word, flags: Word,
) -> Result<Word, i32> {
    use super::IdentityField::{EffectiveGroup, EffectiveUser, RealGroup, RealUser};
    const AT_EACCESS: Word = 0x200;
    const AT_SYMLINK_NOFOLLOW: Word = 0x100;
    // Both arguments are int in the Linux ABI.
    let mode = mode as u32 as Word;
    let flags = flags as u32 as Word;
    if mode & !7 != 0 || flags & !(AT_EACCESS | AT_SYMLINK_NOFOLLOW | LINUX_AT_EMPTY_PATH) != 0 {
        return Err(EINVAL);
    }
    let len = read_c_string(runtime, pid, path_ptr)?;
    if len == 0 {
        if flags & LINUX_AT_EMPTY_PATH == 0 {
            return Err(ENOENT);
        }
        if mode == 0 && !is_at_fdcwd(dirfd) {
            return runtime.linux_file(pid, dirfd).map(|_| 0).ok_or(EBADF);
        }
    }
    let ((inode, _, kind, _, _), attributes) = lookup_metadata(runtime, pid, dirfd, len, flags)?;
    if mode == 0 {
        return Ok(0);
    }
    let (_, bits, _) = super::stat::unpack_inode_metadata(inode, linux_mode_for_kind(kind));
    let (user, group) = if flags & AT_EACCESS != 0 {
        (EffectiveUser, EffectiveGroup)
    } else {
        (RealUser, RealGroup)
    };
    let uid = super::identity::read_for(runtime, pid, user).map_err(map_request_error)?;
    let (owner, group_id) = attributes.map_or((0, 0), |a| (a.uid as Word, a.gid as Word));
    let member = uid != 0 && uid != owner
        && super::identity::read_for(runtime, pid, group).map_err(map_request_error)? == group_id;
    if !super::stat::allows_access(bits, mode, uid, owner, member) {
        return Err(super::EACCES);
    }
    if mode & 2 != 0 && attributes.is_some()
        && matches!(kind, posix::POSIX_FILE_TYPE_REGULAR | posix::POSIX_FILE_TYPE_DIRECTORY)
        && runtime.managed_process(pid).ok_or(ESRCH)?.rootfs.readonly
    {
        return Err(super::EROFS);
    }
    Ok(0)
}

/// Personality-independent metadata for callers with another stat layout.
pub(crate) struct FileMetadata {
    pub inode: Word,
    pub size: Word,
    pub mode: Word,
    pub links: Word,
    pub major: Word,
    pub minor: Word,
    pub attributes: Option<StatAttributes>,
}

pub(crate) fn describe(
    runtime: &mut Runtime, pid: Word, fd: Word, path: Option<Word>,
    allow_empty: bool, follow: bool,
) -> Result<FileMetadata, i32> {
    let len = match path {
        Some(address) => read_c_string(runtime, pid, address)?,
        None => 0,
    };
    if len == 0 && (!allow_empty || (path.is_none() && is_at_fdcwd(fd))) {
        return Err(if path.is_none() { EBADF } else { ENOENT });
    }
    let flags = if len == 0 { LINUX_AT_EMPTY_PATH } else if follow { 0 } else { 0x100 };
    let ((number, size, kind, major, minor), attributes) =
        lookup_metadata(runtime, pid, fd, len, flags)?;
    let (inode, mode, links) = super::stat::unpack_inode_metadata(number, linux_mode_for_kind(kind));
    Ok(FileMetadata { inode, size, mode, links, major, minor, attributes })
}

fn lookup_metadata(
    runtime: &mut Runtime, pid: Word, dirfd: Word, raw_len: Word, flags: Word,
) -> Result<((Word, Word, Word, Word, Word), Option<StatAttributes>), i32> {
    if raw_len == 0 && flags & LINUX_AT_EMPTY_PATH != 0 {
        if is_at_fdcwd(dirfd) {
            unsafe { *(runtime.posix_scratch as *mut u8) = b'.' };
            return super::namespace::stat_with_attributes(runtime, pid, dirfd, 1, true);
        }
        let file = runtime.linux_file(pid, dirfd).ok_or(EBADF)?;
        return descriptor_metadata(runtime, pid, file);
    }
    super::namespace::stat_with_attributes(runtime, pid, dirfd, raw_len, flags & 0x100 == 0)
}

fn descriptor_metadata(
    runtime: &mut Runtime, pid: Word, file: LinuxFile,
) -> Result<((Word, Word, Word, Word, Word), Option<StatAttributes>), i32> {
    // The guest root is a virtual directory backed by a POSIX handle.
    let kind = if file.is_root_directory() { LinuxFileKind::Posix } else { file.kind };
    let stat = match kind {
        LinuxFileKind::Terminal => (VirtualNode::DevTty.id(), 0, posix::POSIX_FILE_TYPE_CHAR_DEVICE, 5, 0),
        LinuxFileKind::PtySlave => return slave_metadata(runtime, file.resource),
        LinuxFileKind::PtyMaster => super::pty::stat(runtime, file.resource, true)?,
        LinuxFileKind::PipeRead | LinuxFileKind::PipeWrite => {
            (0, 4096, POSIX_FILE_TYPE_PIPE, 0, 0)
        }
        LinuxFileKind::Posix => return posix_fd_stat(runtime, file),
        LinuxFileKind::DmaBuf => (
            file.resource, super::dma_buf::view(runtime, file)?.bytes, posix::POSIX_FILE_TYPE_REGULAR, 0, 0,
        ),
        LinuxFileKind::MemoryFile => (
            file.resource,
            super::memfd::size(runtime, file)?,
            posix::POSIX_FILE_TYPE_REGULAR,
            0,
            0,
        ),
        LinuxFileKind::SocketUnix => (file.resource, 0, POSIX_FILE_TYPE_SOCKET, 0, 0),
        LinuxFileKind::SocketUdp
        | LinuxFileKind::SocketTcp
        | LinuxFileKind::SocketTcpListener
        | LinuxFileKind::SocketIcmp
        | LinuxFileKind::SocketNetlink => (0, 0, POSIX_FILE_TYPE_SOCKET, 0, 0),
        LinuxFileKind::VirtualDirectory
        | LinuxFileKind::VirtualFile
        | LinuxFileKind::EvdevKeyboard
        | LinuxFileKind::EvdevMouse
        | LinuxFileKind::Audio
        | LinuxFileKind::Drm
        | LinuxFileKind::Framebuffer => virtual_node_stat(runtime, pid, file)?,
        LinuxFileKind::Empty => return Err(EBADF),
        LinuxFileKind::EventFd
        | LinuxFileKind::DrmSync
        | LinuxFileKind::DrmFence
        | LinuxFileKind::Inotify
        | LinuxFileKind::PidFd
        | LinuxFileKind::TimerFd
        | LinuxFileKind::SignalFd
        | LinuxFileKind::Epoll => return Err(EOPNOTSUPP),
        LinuxFileKind::IoUring => return Err(EOPNOTSUPP),
    };
    Ok((stat, None))
}

fn slave_metadata(
    runtime: &Runtime, id: Word,
) -> Result<((Word, Word, Word, Word, Word), Option<StatAttributes>), i32> {
    Ok((super::pty::stat(runtime, id, false)?, Some(super::pty::slave_attrs(runtime, id)?)))
}

pub(super) fn stat_resolved_path(
    runtime: &mut Runtime,
    pid: Word,
    resolved: super::namespace::ResolvedPath,
    follow: bool,
) -> Result<((Word, Word, Word, Word, Word), Option<StatAttributes>), i32> {
    if let Some(metadata) = resolved.metadata {
        if let Some(stat) = super::namespace::decode_metadata(metadata)? {
            return Ok((stat, resolved.attributes));
        }
        // A missing final inode still has its canonical pathname. Preserve
        // the resolver/hosts fallback without another filesystem request.
        let path =
            unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, resolved.bytes) };
        if let Some(node) = virtual_fs::fallback_file(path) {
            return virtual_node_stat_from_node(runtime, pid, node).map(|stat| (stat, None));
        }
        return Err(ENOENT);
    }
    // Personality-owned /dev, /proc and /sys never request disk metadata.
    let path = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, resolved.bytes) };
    if super::pty::number(path).is_some() {
        return slave_metadata(runtime, super::pty::path_id(runtime, pid, path)?);
    }
    if let Some(fd) = super::procfs::self_fd(path) {
        let file = runtime.linux_file(pid, fd).ok_or(ENOENT)?;
        if !follow {
            let inode = (fd + 1) | (0o120700 << 32) | (1 << 48);
            return Ok(((inode, 64, posix::POSIX_FILE_TYPE_SYMLINK, 0, 0), None));
        }
        // The descriptor itself selects the open object. Do not resolve
        // its old pathname or reacquire any authority through the link.
        return descriptor_metadata(runtime, pid, file);
    }
    stat_current_path_with_follow(runtime, pid, resolved.bytes, follow).map(|stat| (stat, None))
}

pub(super) fn stat_current_path(
    runtime: &mut Runtime,
    pid: Word,
    len: Word,
) -> Result<(Word, Word, Word, Word, Word), i32> {
    stat_current_path_with_follow(runtime, pid, len, true)
}

fn stat_current_path_with_follow(
    runtime: &mut Runtime,
    pid: Word,
    len: Word,
    follow: bool,
) -> Result<(Word, Word, Word, Word, Word), i32> {
    let path =
        unsafe { ::core::slice::from_raw_parts(runtime.posix_scratch as *const u8, len as usize) };
    if super::pty::number(path).is_some() {
        let id = super::pty::path_id(runtime, pid, path)?;
        return super::pty::stat(runtime, id, false);
    }
    if let Some(resource) = super::procfs::lookup(runtime, pid, path) {
        if follow && super::procfs::node(resource).is_some_and(VirtualNode::is_namespace) {
            let inode = super::procfs::namespace_inode(runtime, pid, resource)?;
            return Ok(super::procfs::read_only_stat(inode));
        }
        return super::procfs::stat(runtime, pid, resource);
    }
    if let Some(node) = virtual_fs::lookup(path, graphics_enabled(runtime, pid))
        .or_else(|| super::alsa::node(runtime, pid, path))
        .or_else(|| super::graphics_session::render_node(runtime, pid, path)) {
        if node != VirtualNode::Root {
            return virtual_node_stat_from_node(runtime, pid, node);
        }
    }
    if is_linux_virtual_path(runtime.posix_scratch, len) {
        return Err(ENOENT);
    }
    let fallback = virtual_fs::fallback_file(path);
    let vfs_len = translate_guest_path_for_vfs(runtime, pid, len)?;
    match (
        posix::posix_stat_flags(
            &runtime.posix,
            0,
            vfs_len,
            posix::POSIX_STAT_INCLUDE_MODE | posix::POSIX_STAT_INCLUDE_LINKS,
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
        let (stat, attributes) = descriptor_metadata(runtime, pid, file)?;
        write_linux_stat(runtime, pid, stat_ptr, stat, attributes)?;
        return Ok(0);
    }
    if matches!(file.kind, LinuxFileKind::MemoryFile | LinuxFileKind::DmaBuf) {
        let size = if file.kind == LinuxFileKind::DmaBuf {
            super::dma_buf::view(runtime, file)?.bytes
        } else {
            super::memfd::size(runtime, file)?
        };
        let stat = (
            file.resource,
            size,
            posix::POSIX_FILE_TYPE_REGULAR,
            0,
            0,
        );
        write_linux_stat(runtime, pid, stat_ptr, stat, None)?;
        return Ok(0);
    }
    if let Some(stat) = fixed_descriptor_stat(file) {
        if stat_ptr == 0 { return Err(EFAULT); }
        let mut bytes = [0; STAT_SIZE];
        unsafe { stat.write(bytes.as_mut_ptr() as Word); }
        copyout_owned(runtime, pid, stat_ptr, &bytes)?;
        return Ok(0);
    }
    if !file.is_root_directory()
        && matches!(
            file.kind,
            LinuxFileKind::VirtualDirectory
                | LinuxFileKind::VirtualFile
                | LinuxFileKind::EvdevKeyboard
                | LinuxFileKind::EvdevMouse
                | LinuxFileKind::Audio
                | LinuxFileKind::Drm
                | LinuxFileKind::Framebuffer
        )
    {
        let stat = virtual_node_stat(runtime, pid, file)?;
        write_linux_stat(runtime, pid, stat_ptr, stat, None)?;
        return Ok(0);
    }
    if !file.has_posix_backend() {
        return Err(EBADF);
    }
    let (stat, attributes) = posix_fd_stat(runtime, file)?;
    write_linux_stat(runtime, pid, stat_ptr, stat, attributes)?;
    Ok(0)
}

fn posix_fd_stat(
    runtime: &mut Runtime, file: LinuxFile,
) -> Result<((Word, Word, Word, Word, Word), Option<StatAttributes>), i32> {
    runtime.with_file_reader(file, |runtime| {
        let bytes = core::mem::size_of::<StatAttributes>();
        if runtime.posix_scratch_size < bytes
            || (runtime.posix_direct_shm != 0 && runtime.posix_direct_shm_size < bytes)
        {
            return Err(super::EIO);
        }
        // Only the synchronous prefix is used. Pending I/O owns the suffix.
        unsafe {
            core::ptr::write_bytes(runtime.posix_scratch as *mut u8, 0, bytes);
            if file.posix_read_grant() != 0 && runtime.posix_direct_shm != 0 {
                core::ptr::write_bytes(runtime.posix_direct_shm as *mut u8, 0, bytes);
            }
        }
        let (stat, direct) = runtime.file_reader.fstat_with_source(
            &runtime.posix, file.posix_fd,
            posix::POSIX_STAT_INCLUDE_MODE | posix::POSIX_STAT_INCLUDE_LINKS
                | posix::POSIX_STAT_INCLUDE_ATTRIBUTES,
        ).map_err(map_request_error)?;
        let source = if direct { runtime.posix_direct_shm } else { runtime.posix_scratch };
        let a = unsafe { core::ptr::read_unaligned(source as *const StatAttributes) };
        if a == StatAttributes::default() {
            return Ok((stat, None));
        }
        if a.inode == 0 || a.inode != stat.0 as u32 || !a.block_size.is_power_of_two() {
            return Err(super::EIO);
        }
        Ok((stat, Some(a)))
    })
}

pub(super) fn virtual_node_stat(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
) -> Result<(Word, Word, Word, Word, Word), i32> {
    if file.kind == LinuxFileKind::VirtualFile && VirtualNode::from_id(file.resource).is_some_and(VirtualNode::is_namespace) {
        return Ok(super::procfs::read_only_stat(file.posix_fd));
    }
    if matches!(
        file.kind,
        LinuxFileKind::VirtualDirectory | LinuxFileKind::VirtualFile
    ) && file.resource >> 32 != 0
    {
        return super::procfs::stat(runtime, pid, file.resource);
    }
    let node = if file.kind == LinuxFileKind::Audio {
        VirtualNode::from_id(file.posix_fd).ok_or(EBADF)?
    } else if file.kind == LinuxFileKind::Drm {
        match runtime.poll_objects.get(file.resource) {
            Some(crate::state::poll_objects::Object::Drm(d)) if d.render.is_some() => VirtualNode::DevRender,
            _ => VirtualNode::DevDrm,
        }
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
    if node.is_clocksource_file() {
        return Ok(super::procfs::read_only_stat(node.id()));
    }
    let (size, major, minor) = match node {
        VirtualNode::DevFramebuffer => {
            let session = ensure_graphics_session(runtime, pid)?;
            if runtime.graphics[session - 1].window_id == 0 {
                return Err(super::ENODEV);
            }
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
        _ => fixed_device(node).unwrap_or_else(|| (
            virtual_fs::static_file(node).map_or(0, |bytes| bytes.len() as Word), 0, 0,
        )),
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

fn fixed_device(node: VirtualNode) -> Option<(Word, Word, Word)> {
    Some(match node {
        VirtualNode::DevNull => (0, 1, 3),
        VirtualNode::DevZero => (0, 1, 5),
        VirtualNode::DevRandom => (0, 1, 8),
        VirtualNode::DevUrandom => (0, 1, 9),
        VirtualNode::DevTty => (0, 5, 0),
        VirtualNode::DevConsole => (0, 4, 1),
        VirtualNode::DevPs2Mouse => (0, 13, 63),
        VirtualNode::DevPtmx => (0, 5, 2),
        VirtualNode::DevKeyboard => (0, 13, 64),
        VirtualNode::DevMouse => (0, 13, 65),
        VirtualNode::DevDrm => (0, 226, 0),
        VirtualNode::DevSndControl => (0, 116, 0),
        VirtualNode::DevSndPlayback => (0, 116, 16),
        VirtualNode::DevRender => (0, 226, 128),
        VirtualNode::DevPci => (0, 0, 1),
        _ => return None,
    })
}

/// Values remain valid until the private descriptor table can change.
/// Never snapshot mutable provider metadata, sizes or ownership.
pub(super) struct FixedStat {
    inode: Word, size: Word, mode: Word, device: Word, links: Word,
}

impl FixedStat {
    /// The caller provides STAT_SIZE bytes of native, writable storage.
    pub(super) unsafe fn write(self, base: Word) {
        unsafe { arch::write_stat_buffer(base, self.inode, self.size, self.mode, self.device, self.links); }
    }
}

pub(super) fn fixed_descriptor_stat(file: LinuxFile) -> Option<FixedStat> {
    let (number, size, kind, major, minor) = match file.kind {
        LinuxFileKind::PipeRead | LinuxFileKind::PipeWrite => (0, 4096, POSIX_FILE_TYPE_PIPE, 0, 0),
        LinuxFileKind::SocketUnix => (file.resource, 0, POSIX_FILE_TYPE_SOCKET, 0, 0),
        LinuxFileKind::Terminal => (VirtualNode::DevTty.id(), 0, posix::POSIX_FILE_TYPE_CHAR_DEVICE, 5, 0),
        LinuxFileKind::VirtualFile => {
            let node = VirtualNode::from_id(file.resource)?;
            let (size, major, minor) = fixed_device(node)?;
            (node.id(), size, posix::POSIX_FILE_TYPE_CHAR_DEVICE, major, minor)
        }
        _ => return None,
    };
    let (inode, mode, links) = super::stat::unpack_inode_metadata(number, linux_mode_for_kind(kind));
    Some(FixedStat { inode, size, mode, device: (major << 8) | minor, links })
}

fn visible_owners(runtime: &Runtime, pid: Word, attrs: Option<StatAttributes>) -> Option<StatAttributes> {
    attrs.map(|mut a| {
        if let Some(task) = runtime.managed_process(pid) {
            let root = &task.rootfs;
            a.uid = root.user_ids.user(root.credentials.uid, a.uid);
            a.gid = root.user_ids.group(root.credentials.gid, a.gid);
        }
        a
    })
}

pub(super) fn write_linux_stat(
    runtime: &mut Runtime,
    pid: Word,
    user_ptr: Word,
    stat: (Word, Word, Word, Word, Word),
    attributes: Option<StatAttributes>,
) -> Result<(), i32> {
    if user_ptr == 0 {
        return Err(EFAULT);
    }
    let (inode, size, kind, major, minor) = stat;
    let (inode, mode, links_count) = super::stat::unpack_inode_metadata(inode, linux_mode_for_kind(kind));
    let rdev = ((major & 0xfff) << 8) | (minor & 0xff);
    let mut bytes = [0; STAT_SIZE];
    let base = bytes.as_mut_ptr() as Word;
    unsafe {
        arch::write_stat_buffer(base, inode, size, mode, rdev, links_count);
        if let Some(a) = visible_owners(runtime, pid, attributes) {
            super::stat::write_stat_attributes(base, arch::STAT_UID_OFFSET, a);
        }
    }
    copyout_owned(runtime, pid, user_ptr, &bytes)
}

pub(super) fn write_linux_statx(
    runtime: &mut Runtime,
    pid: Word,
    user_ptr: Word,
    stat: (Word, Word, Word, Word, Word),
    attributes: Option<StatAttributes>,
) -> Result<(), i32> {
    let (inode, size, kind, major, minor) = stat;
    let (inode, mode, links_count) = super::stat::unpack_inode_metadata(inode, linux_mode_for_kind(kind));
    let mut bytes = [0; LINUX_STATX_SIZE];
    unsafe {
        super::stat::write_statx_buffer(
            bytes.as_mut_ptr() as Word, inode, size, mode, links_count, (major, minor),
            visible_owners(runtime, pid, attributes),
        );
    }
    copyout_owned(runtime, pid, user_ptr, &bytes)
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
