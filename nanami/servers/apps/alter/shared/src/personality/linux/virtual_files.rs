use super::{
    align_up_word, ensure_graphics_session, ensure_input, graphics_enabled, input_resource,
    is_linux_virtual_path, map_request_error, virtual_fs, write_target_memory,
    LinuxFile, LinuxFileKind, Runtime, VirtualNode, Word, EBADF, EINVAL, EISDIR, EMFILE,
    ENOENT, ENOTDIR, EROFS, ESRCH, LINUX_DIRENT64_NAME_OFFSET, LINUX_DT_CHR, LINUX_DT_DIR,
    LINUX_DT_REG, LINUX_FD_CLOEXEC, LINUX_O_ACCMODE, LINUX_O_CLOEXEC, LINUX_O_CREAT,
    LINUX_O_DIRECTORY, LINUX_O_NONBLOCK, LINUX_O_RDONLY, LINUX_O_TRUNC,
};

pub(super) fn sys_virtual_getdents(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    user_buffer: Word,
    count: Word,
) -> Result<Word, i32> {
    virtual_entries(runtime, pid, fd, user_buffer, count,
        LINUX_DIRENT64_NAME_OFFSET, super::directory::write_entry)
}

/// Common virtual node enumeration. Each caller supplies its own record
/// layout, so an entry is never consumed before it fits the destination.
pub(crate) fn virtual_entries(
    runtime: &mut Runtime, pid: Word, fd: Word, user_buffer: Word, count: Word,
    name_offset: usize, write_entry: impl Fn(Word, Word, Word, Word, &[u8]),
) -> Result<Word, i32> {
    let mut file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    let directory = super::procfs::node(file.resource).ok_or(ENOTDIR)?;
    if !directory.is_directory() {
        return Err(ENOTDIR);
    }
    if directory == VirtualNode::DevPts {
        if name_offset != LINUX_DIRENT64_NAME_OFFSET { return Err(super::EOPNOTSUPP); }
        return super::pty::getdents(runtime, pid, fd, user_buffer, count);
    }
    let graphics = graphics_enabled(runtime, pid);
    let mut out = 0usize;
    let mut index = file.offset as usize;
    loop {
        let mut name = [0u8; 20];
        let entry = if let Some(audio) = super::alsa::entry(runtime, pid, directory, index, graphics) {
            Some(super::procfs::Entry { name: audio.name, resource: audio.node.id(), next: index + 1 })
        } else if matches!(
            directory,
            VirtualNode::Proc | VirtualNode::ProcProcess | VirtualNode::ProcTask | VirtualNode::ProcFd
                | VirtualNode::ProcNamespaces | VirtualNode::ProcFdInfo
        ) {
            super::procfs::directory_entry(runtime, pid, file.resource, index, &mut name)?
        } else {
            virtual_fs::directory_entry(directory, index, graphics)
                .or_else(|| virtual_fs::render_entry(directory, index).filter(|_| super::graphics_session::render_enabled(runtime, pid)))
                .map(|entry| {
                super::procfs::Entry {
                    name: entry.name,
                    resource: entry.node.id(),
                    next: index + 1,
                }
            })
        };
        let Some(entry) = entry else {
            break;
        };
        let node = super::procfs::node(entry.resource).ok_or(EINVAL)?;
        let reclen = align_up_word(
            (name_offset + entry.name.len() + 1) as Word,
            8,
        ) as usize;
        if out + reclen > count as usize || out + reclen > runtime.posix_scratch_size as usize {
            if out == 0 {
                return Err(EINVAL);
            }
            break;
        }
        let dtype = if matches!(node, VirtualNode::ProcFdEntry | VirtualNode::ProcUserNamespace | VirtualNode::ProcPidNamespace | VirtualNode::SysDrmSubsystem) {
            super::LINUX_DT_LNK
        } else if node.is_directory() {
            LINUX_DT_DIR
        } else if node.is_regular_file() {
            LINUX_DT_REG
        } else {
            LINUX_DT_CHR
        };
        // The common writer initializes NUL/padding only; its header/name
        // writes cover every other byte of the already capacity-checked record.
        write_entry(
            runtime.posix_scratch + out as Word, entry.resource, entry.next, dtype, entry.name,
        );
        out += reclen;
        index = entry.next;
    }
    if out != 0 {
        write_target_memory(runtime, pid, user_buffer, out as Word)?;
    }
    file.offset = index as Word;
    if !runtime.set_linux_file(pid, fd, file) {
        return Err(EBADF);
    }
    Ok(out as Word)
}

pub(super) fn sys_virtual_read(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    mut file: LinuxFile,
    user_buffer: Word,
    len: Word,
) -> Result<Word, i32> {
    let node = super::procfs::node(file.resource).ok_or(EBADF)?;
    if node.is_namespace() { return Err(EINVAL); }
    if super::user_namespace::is_map(node) {
        super::user_namespace::check_file(runtime, file, false)?;
    }
    if node.is_random_device() {
        return super::random::read_device(
            runtime, pid, user_buffer, len, file.flags & LINUX_O_NONBLOCK != 0,
        );
    }
    if node.reads_as_eof() {
        return Ok(0);
    }
    if node == VirtualNode::DevZero {
        let bytes = len.min(runtime.posix_scratch_size);
        unsafe { ::core::ptr::write_bytes(runtime.posix_scratch as *mut u8, 0, bytes as usize) };
        write_target_memory(runtime, pid, user_buffer, bytes)?;
        return Ok(bytes);
    }
    let amount = read_contents(runtime, pid, node, file, file.offset, user_buffer, len)?;
    if amount != 0 {
        file.offset = file.offset.checked_add(amount).ok_or(EINVAL)?;
        if !runtime.set_linux_file(pid, fd, file) {
            return Err(EBADF);
        }
    }
    Ok(amount)
}

pub(super) fn pread(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    buffer: Word,
    len: Word,
    offset: Word,
) -> Result<Word, i32> {
    let resource = file.resource;
    let node = super::procfs::node(resource).ok_or(EBADF)?;
    if node.is_namespace() { return Err(super::ESPIPE); }
    if super::user_namespace::is_map(node) {
        super::user_namespace::check_file(runtime, file, false)?;
    }
    if !node.is_regular_file() {
        return Err(super::ESPIPE);
    }
    if offset > isize::MAX as Word {
        return Err(EINVAL);
    }
    if len == 0 {
        return Ok(0);
    }
    if buffer == 0 || buffer.checked_add(len).is_none() {
        return Err(super::EFAULT);
    }
    read_contents(runtime, pid, node, file, offset, buffer, len)
}

// Both reads resolve the same subject and permissions on every call. Only
// sequential reads commit a new cursor, after successful guest copyout.
fn read_contents(
    runtime: &mut Runtime,
    pid: Word,
    node: VirtualNode,
    file: LinuxFile,
    offset: Word,
    user_buffer: Word,
    len: Word,
) -> Result<Word, i32> {
    let resource = file.resource;
    // An fd opened before unshare still selects the initial namespace,
    // even when /proc/self now points at different ID maps.
    if file.posix_fd == 0 && super::user_namespace::is_map(node) {
        super::procfs::validate(runtime, pid, resource)?;
        let bytes = super::procfs::initial_id_map(node);
        let suffix = &bytes[offset.min(bytes.len())..];
        let count = suffix.len().min(len);
        if count != 0 {
            super::guest_memory::copyout_owned(runtime, pid, user_buffer, &suffix[..count])?;
        }
        return Ok(count);
    }
    if resource >> 32 != 0 && !matches!(node, VirtualNode::ProcSelfExe | VirtualNode::ProcMounts | VirtualNode::ProcMountInfo)
        || node == VirtualNode::ProcUptime
        || node == VirtualNode::ProcSystemStat
        || node == VirtualNode::ProcCapLastCap
        || node == VirtualNode::ProcCpuInfo
        || node.is_cpu_list()
        || node.is_clocksource_file()
        || matches!(node, VirtualNode::ProcInotifyWatches | VirtualNode::ProcInotifyInstances
            | VirtualNode::ProcInotifyEvents)
    {
        let amount = if let Some(result) = super::procfs::try_read_current_shm(
            runtime, pid, resource, offset, len,
        ) {
            result?
        } else {
            let mut buffer = [0u8; 4096];
            let limit = len.min(buffer.len()).min(runtime.posix_scratch_size);
            let amount = super::procfs::read(
                runtime, pid, resource, offset, &mut buffer[..limit],
            )?;
            unsafe {
                core::ptr::copy_nonoverlapping(buffer.as_ptr(), runtime.posix_scratch as *mut u8, amount);
            }
            amount
        };
        write_target_memory(runtime, pid, user_buffer, amount)?;
        return Ok(amount);
    }
    let memory_text;
    let memory_text_len;
    let mut network_text;
    let mut resolver_text;
    let image_name;
    let bytes = if node == VirtualNode::ProcMemInfo {
        let info = nanami_runtime::request_nanami_info_memory().map_err(map_request_error)?;
        (memory_text, memory_text_len) = super::proc_meminfo::format(info.total_bytes, info.free_bytes);
        &memory_text[..memory_text_len]
    } else if node == VirtualNode::ProcNetArp {
        network_text = [0u8; 4096];
        let len = super::proc_net::read_arp(runtime, &mut network_text)?;
        &network_text[..len]
    } else if node == VirtualNode::ResolvConf {
        resolver_text = [0u8; 64];
        let len = super::resolver::read_resolv_conf(runtime, &mut resolver_text)?;
        &resolver_text[..len]
    } else if matches!(node, VirtualNode::ProcMountInfo | VirtualNode::ProcMounts) {
        super::procfs::validate(runtime, pid, resource)?;
        if node == VirtualNode::ProcMountInfo {
            virtual_fs::mount_info(runtime.managed_process(pid).ok_or(ESRCH)?.rootfs.readonly)
        } else {
            virtual_fs::static_file(node).ok_or(EINVAL)?
        }
    } else if node == VirtualNode::ProcSelfExe {
        super::procfs::validate(runtime, pid, resource)?;
        let subject = if resource >> 32 == 0 {
            pid
        } else {
            resource >> 32
        };
        let process = runtime.managed_process(subject).ok_or(ESRCH)?;
        image_name = process.image_name;
        &image_name[..process.image_name_len]
    } else {
        virtual_fs::static_file(node).ok_or(EINVAL)?
    };
    if offset >= bytes.len() {
        return Ok(0);
    }
    let amount = (bytes.len() - offset)
        .min(len as usize)
        .min(runtime.posix_scratch_size as usize);
    unsafe {
        ::core::ptr::copy_nonoverlapping(
            bytes[offset..offset + amount].as_ptr(),
            runtime.posix_scratch as *mut u8,
            amount,
        );
    }
    if node == VirtualNode::ProcMounts && offset <= 15 && offset + amount > 15
        && runtime.managed_process(pid).is_some_and(|process| process.rootfs.readonly)
    {
        unsafe { *((runtime.posix_scratch + 15 - offset) as *mut u8) = b'o'; }
    }
    write_target_memory(runtime, pid, user_buffer, amount as Word)?;
    Ok(amount as Word)
}

pub(super) fn sys_virtual_write(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    user_buffer: Word,
    len: Word,
) -> Result<Word, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    let node = super::procfs::node(file.resource).ok_or(EBADF)?;
    if super::user_namespace::is_map(node) {
        return super::user_namespace::write(runtime, pid, fd, file, node, user_buffer, len);
    }
    node.discards_writes().then_some(len).ok_or(EBADF)
}

pub(super) fn append_bytes_to_array(out: &mut [u8], mut pos: usize, value: &[u8]) -> usize {
    for byte in value {
        if pos >= out.len() {
            break;
        }
        out[pos] = *byte;
        pos += 1;
    }
    pos
}

pub(super) fn append_decimal_to_array(out: &mut [u8], pos: usize, mut value: Word) -> usize {
    if value == 0 {
        return append_bytes_to_array(out, pos, b"0");
    }
    let mut digits = [0u8; 20];
    let mut count = 0usize;
    while value != 0 {
        digits[count] = b'0' + (value % 10) as u8;
        value /= 10;
        count += 1;
    }
    let mut out_pos = pos;
    while count != 0 {
        count -= 1;
        out_pos = append_bytes_to_array(out, out_pos, &digits[count..count + 1]);
    }
    out_pos
}

pub(super) fn open_virtual_path(
    runtime: &mut Runtime,
    pid: Word,
    len: Word,
    linux_flags: Word,
) -> Result<Option<Word>, i32> {
    let graphics_enabled = runtime
        .managed_process(pid)
        .map(|process| process.graphics_enabled)
        .ok_or(ESRCH)?;
    let path =
        unsafe { ::core::slice::from_raw_parts(runtime.posix_scratch as *const u8, len as usize) };
    if super::pty::number(path).is_some() {
        let id = super::pty::path_id(runtime, pid, path)?;
        return super::pty::open_slave(runtime, pid, id, linux_flags).map(Some);
    }
    if let Some(resource) = super::procfs::lookup(runtime, pid, path) {
        return open_virtual_resource(runtime, pid, resource, linux_flags).map(Some);
    }
    let Some(node) = virtual_fs::lookup(path, graphics_enabled)
        .or_else(|| super::alsa::node(runtime, pid, path))
        .or_else(|| super::graphics_session::render_node(runtime, pid, path)) else {
        return if is_linux_virtual_path(runtime.posix_scratch, len) {
            Err(ENOENT)
        } else {
            Ok(None)
        };
    };
    open_virtual_node(runtime, pid, node, linux_flags).map(Some)
}

pub(super) fn open_virtual_node(
    runtime: &mut Runtime,
    pid: Word,
    node: VirtualNode,
    linux_flags: Word,
) -> Result<Word, i32> {
    open_virtual_resource(runtime, pid, node.id(), linux_flags)
}

fn open_virtual_resource(
    runtime: &mut Runtime,
    pid: Word,
    resource: Word,
    linux_flags: Word,
) -> Result<Word, i32> {
    let node = super::procfs::node(resource).ok_or(ENOENT)?;
    super::procfs::validate(runtime, pid, resource)?;
    if (linux_flags & LINUX_O_DIRECTORY) != 0 && !node.is_directory() {
        return Err(ENOTDIR);
    }
    let access_mode = linux_flags & LINUX_O_ACCMODE;
    // Random devices currently expose reading only. Do not accept a writable
    // descriptor and pretend that untrusted seed input has been mixed.
    if node.is_random_device() && access_mode != LINUX_O_RDONLY {
        return Err(super::EACCES);
    }
    if node.is_directory() && access_mode != LINUX_O_RDONLY {
        return Err(EISDIR);
    }
    if node.is_regular_file() && !super::user_namespace::is_map(node)
        && (access_mode != LINUX_O_RDONLY || (linux_flags & (LINUX_O_CREAT | LINUX_O_TRUNC)) != 0)
    {
        return Err(EROFS);
    }
    let fd_flags = if (linux_flags & LINUX_O_CLOEXEC) != 0 {
        LINUX_FD_CLOEXEC
    } else {
        0
    } | (linux_flags & LINUX_O_NONBLOCK);
    let file = match node {
        VirtualNode::ProcUserNamespace | VirtualNode::ProcPidNamespace => {
            if linux_flags & super::LINUX_O_NOFOLLOW != 0 { return Err(super::ELOOP); }
            // Hold an immutable nsfs identity, independent of PID lifetime
            // and subsequent unshare. There is no POSIX backend for this fd.
            let mut file = LinuxFile::virtual_node(LinuxFileKind::VirtualFile, node.id(), fd_flags);
            file.posix_fd = super::procfs::namespace_inode(runtime, pid, resource)?;
            file
        }
        node if super::user_namespace::is_map(node) => {
            super::user_namespace::open(runtime, pid, resource, linux_flags, fd_flags)?
        }
        VirtualNode::Root => {
            let root = super::guest_root_for_process(runtime, pid)?;
            unsafe {
                core::ptr::copy_nonoverlapping(
                    root.as_ptr(),
                    runtime.posix_scratch as *mut u8,
                    root.len(),
                );
            }
            let backing = super::posix::posix_open(
                &runtime.posix,
                0,
                root.len() as Word,
                super::posix::POSIX_O_DIRECTORY,
            )
            .map_err(super::map_path_request_error)?;
            let mut file =
                LinuxFile::virtual_node(LinuxFileKind::VirtualDirectory, node.id(), fd_flags);
            file.posix_fd = backing;
            file
        }
        VirtualNode::DevPtmx => return super::pty::open_master(runtime, pid, linux_flags),
        VirtualNode::DevTty => {
            let process = runtime.managed_process(pid).ok_or(ESRCH)?;
            if process.job.controlling_terminal == 0 {
                return Err(super::ENXIO);
            }
            let id = process.job.controlling_terminal;
            if id & crate::state::pty::TERMINAL_TAG != 0 {
                return super::pty::open_slave(
                    runtime,
                    pid,
                    id & !crate::state::pty::TERMINAL_TAG,
                    linux_flags,
                );
            }
            LinuxFile {
                flags: fd_flags,
                ..LinuxFile::terminal()
            }
        }
        VirtualNode::DevNull | VirtualNode::DevZero => {
            LinuxFile::virtual_node(LinuxFileKind::VirtualFile, node.id(), fd_flags)
        }
        VirtualNode::DevKeyboard | VirtualNode::DevConsole => {
            if runtime
                .managed_process(pid)
                .is_some_and(|process| process.rootfs.leader != 0 && !process.graphics_enabled)
            {
                return Err(super::EPERM);
            }
            ensure_input(runtime, pid)?;
            LinuxFile::virtual_node(
                LinuxFileKind::EvdevKeyboard,
                input_resource(runtime, pid, node.id())?,
                fd_flags,
            )
        }
        VirtualNode::DevMouse | VirtualNode::DevPs2Mouse => {
            if runtime
                .managed_process(pid)
                .is_some_and(|process| process.rootfs.leader != 0 && !process.graphics_enabled)
            {
                return Err(super::EPERM);
            }
            ensure_input(runtime, pid)?;
            LinuxFile::virtual_node(
                LinuxFileKind::EvdevMouse,
                input_resource(runtime, pid, node.id())?,
                fd_flags,
            )
        }
        VirtualNode::DevRender => return super::virtgpu::open(runtime, pid, linux_flags),
        VirtualNode::DevSndControl | VirtualNode::DevSndPlayback => {
            return super::alsa::open(runtime, pid, node, linux_flags);
        }
        VirtualNode::DevPci if linux_flags & 3 != 0 => return Err(super::EACCES),
        VirtualNode::DevDrm => return super::drm::open(runtime, pid, linux_flags),
        VirtualNode::DevFramebuffer => {
            let session = ensure_graphics_session(runtime, pid)?;
            if runtime.graphics[session - 1].window_id == 0 {
                return Err(super::ENODEV);
            }
            let mut file = LinuxFile::virtual_node(LinuxFileKind::Framebuffer, node.id(), fd_flags);
            file.resource = session;
            file
        }
        node if node.is_directory() => {
            LinuxFile::virtual_node(LinuxFileKind::VirtualDirectory, resource, fd_flags)
        }
        _ => LinuxFile::virtual_node(LinuxFileKind::VirtualFile, resource, fd_flags),
    };
    super::console::open(runtime, file)?;
    match runtime.allocate_linux_file(pid, file, 0) {
        Some(fd) => Ok(fd),
        None => {
            if file.has_posix_backend() {
                let _ = super::posix::posix_close(&runtime.posix, file.posix_fd);
            }
            Err(EMFILE)
        }
    }
}
