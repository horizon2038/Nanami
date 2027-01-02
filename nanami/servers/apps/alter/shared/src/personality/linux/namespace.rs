//! Rooted path resolution and directory-FD operations, including real symlinks.
use super::*;
use nanami_client::vfs::*;

const DESCRIPTOR: Word = 0xc000;
const ROOT: Word = DESCRIPTOR + 128;
const PATH: Word = DESCRIPTOR + 512;
const TARGET: Word = PATH + LINUX_CWD_MAX;
const OUTPUT: Word = TARGET + 4096;

#[cfg(test)]
std::thread_local! {
    static REPLY_STAGING_BYTES: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn take_reply_staging_bytes() -> usize {
    REPLY_STAGING_BYTES.replace(0)
}

pub(super) fn path_error(error: PathError) -> i32 {
    match error {
        PathError::Transport(error) => map_request_error(error),
        PathError::Filesystem(code) => match code {
            VFS_PATH_ERROR_MISSING => ENOENT,
            VFS_PATH_ERROR_NOT_DIRECTORY => ENOTDIR,
            VFS_PATH_ERROR_IS_DIRECTORY => EISDIR,
            VFS_PATH_ERROR_LOOP => ELOOP,
            VFS_PATH_ERROR_TOO_LONG => ENAMETOOLONG,
            VFS_PATH_ERROR_EXISTS => EEXIST,
            VFS_PATH_ERROR_IO => EIO,
            VFS_PATH_ERROR_NO_SPACE => ENOSPC,
            VFS_PATH_ERROR_READ_ONLY => EROFS,
            VFS_PATH_ERROR_UNSUPPORTED => EOPNOTSUPP,
            VFS_PATH_ERROR_ACCESS => EACCES,
            VFS_PATH_ERROR_NOT_EMPTY => ENOTEMPTY,
            VFS_PATH_ERROR_PERMISSION => EPERM,
            VFS_PATH_ERROR_FD_LIMIT => EMFILE,
            _ => EINVAL,
        },
    }
}

pub(super) fn request_path(
    runtime: &mut Runtime,
    pid: Word,
    operation: Word,
    directory: Word,
    path: &[u8],
    target: &[u8],
    flags: Word,
    output_bytes: Word,
) -> Result<(Word, Word), i32> {
    let details = request_path_reply(runtime, pid, operation, directory, path, target, flags, output_bytes)?;
    if matches!(operation, VFS_PATH_RESOLVE | VFS_PATH_READLINK | VFS_PATH_OPEN_READONLY | VFS_PATH_HANDLE_NAME) {
        copy_reply_to_shm(runtime, details.0);
    }
    Ok(details)
}

/// The Linux caller has already handled virtual mounts. Rewalk the canonical
/// path under the guest root and test the final component in the same dispatch
/// as insertion. Do not reopen by name after a successful create.
pub(super) fn create_current(
    runtime: &mut Runtime, pid: Word, len: Word, options: PathCreate, directory: bool,
) -> Result<Word, i32> {
    let op = if directory { VFS_PATH_MKDIR } else { VFS_PATH_CREATE_FILE };
    open_current(runtime, pid, len, options, op, 0)
}

pub(super) fn open_current(
    runtime: &mut Runtime, pid: Word, len: Word, options: PathCreate, op: Word, flags: Word,
) -> Result<Word, i32> {
    let path = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, len) };
    if path.first() != Some(&b'/') || len >= LINUX_CWD_MAX { return Err(EINVAL); }
    let (result, kind) = request_path_reply(runtime, pid, op, VFS_PATH_DIRECTORY_ROOT,
        path, &options.encode().to_le_bytes(), flags, 0)?;
    if op == VFS_PATH_MKDIR {
        if result != 0 || kind != 0 { return Err(EIO); }
    } else if kind != VFS_FILE_TYPE_REGULAR || result == VFS_PATH_OPEN_NONE {
        if result != VFS_PATH_OPEN_NONE { let _ = posix::posix_close(&runtime.posix, result); }
        return Err(EIO);
    }
    Ok(result)
}

/// Bind without following an existing final symlink. The filesystem uses
/// the guest's credentials for both the parent check and the new inode,
/// and pins that inode before the name can be renamed or removed.
pub(super) fn bind_socket(
    runtime: &mut Runtime, pid: Word, input_bytes: Word, mode: Word,
) -> Result<(Word, Word), i32> {
    let len = resolve_for_check(runtime, pid, LINUX_AT_FDCWD, input_bytes, false)?.bytes;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_scratch, len)?;
    let path = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, len) };
    let (pin, inode) = request_path_reply(runtime, pid, VFS_PATH_CREATE_SOCKET,
        VFS_PATH_DIRECTORY_ROOT, path, &(mode & 0o777).to_le_bytes(), 0, 0)?;
    if pin == VFS_PATH_OPEN_NONE { return Err(EIO); }
    if inode == 0 || inode > u32::MAX as Word {
        let _ = posix::posix_close(&runtime.posix, pin);
        return Err(EIO);
    }
    Ok((inode, pin))
}

/// Preserve the final component before canonicalization. In particular,
/// "link/" must never turn an unlink or rmdir into removal of its target.
pub(super) fn remove_at(
    runtime: &mut Runtime, pid: Word, dirfd: Word, input_bytes: Word, directory: bool,
) -> Result<Word, i32> {
    if input_bytes == 0 { return Err(ENOENT); }
    if input_bytes >= LINUX_CWD_MAX { return Err(ENAMETOOLONG); }
    let input = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, input_bytes) };
    let end = input.iter().rposition(|&b| b != b'/').ok_or(EBUSY)? + 1;
    let special = match input[..end].rsplit(|&b| b == b'/').next() {
        Some(b".") => Some(if directory { EINVAL } else { EISDIR }),
        Some(b"..") => Some(if directory { ENOTEMPTY } else { EISDIR }),
        _ => None,
    };
    let resolved = resolve_for_check(runtime, pid, dirfd, end, false)?;
    if let Some(error) = special { return Err(error); }
    let len = resolved.bytes;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_scratch, len)?;
    if !directory && end != input_bytes {
        return Err(match resolved.file_type {
            VFS_FILE_TYPE_DIRECTORY => EISDIR,
            VFS_FILE_TYPE_UNKNOWN => ENOENT,
            _ => ENOTDIR,
        });
    }
    let op = if directory { VFS_PATH_RMDIR } else { VFS_PATH_UNLINK };
    let path = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, len) };
    match request_path_reply(runtime, pid, op, VFS_PATH_DIRECTORY_ROOT, path, &[], 0, 0)? {
        (0, 0) => Ok(0),
        _ => Err(EIO),
    }
}

/// Strip trailing slashes before the no-follow walk so a symlink to a
/// directory never becomes the object moved. Both dirfds are resolved
/// independently before submitting one rooted namespace mutation.
pub(super) fn rename_path(
    runtime: &mut Runtime, pid: Word, dirfd: Word, pointer: Word, source_kind: Option<Word>,
) -> Result<ResolvedPath, i32> {
    let len = read_c_string(runtime, pid, pointer)?;
    if len == 0 { return Err(ENOENT); }
    let path = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, len) };
    let end = path.iter().rposition(|&b| b != b'/').ok_or(EBUSY)? + 1;
    let special = matches!(path[..end].rsplit(|&b| b == b'/').next(), Some(b"." | b".."));
    let resolved = resolve_for_check(runtime, pid, dirfd, end, false)?;
    if special { return Err(EBUSY); }
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_scratch, resolved.bytes)?;
    if end != len {
        let kind = source_kind.unwrap_or(resolved.file_type);
        if kind == VFS_FILE_TYPE_UNKNOWN { return Err(ENOENT); }
        if kind != VFS_FILE_TYPE_DIRECTORY { return Err(ENOTDIR); }
    }
    Ok(resolved)
}

#[derive(Clone, Copy)]
pub(super) enum LinkPath {
    Source { follow: bool },
    Destination,
}

/// A destination with trailing slashes must already exist, so a link can
/// never create it. Resolve the last component without following symlinks.
pub(super) fn link_path(
    runtime: &mut Runtime, pid: Word, dirfd: Word, pointer: Word, path: LinkPath,
) -> Result<Word, i32> {
    let len = read_c_string(runtime, pid, pointer)?;
    if len == 0 { return Err(ENOENT); }
    let (end, follow) = match path {
        LinkPath::Source { follow } => (len, follow),
        LinkPath::Destination => {
            let input = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, len) };
            (input.iter().rposition(|&b| b != b'/').ok_or(EEXIST)? + 1, false)
        }
    };
    let resolved = resolve_for_check(runtime, pid, dirfd, end, follow)?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_scratch, resolved.bytes)?;
    match (path, resolved.file_type) {
        (LinkPath::Source { .. }, VFS_FILE_TYPE_UNKNOWN) => Err(ENOENT),
        (LinkPath::Source { .. }, _) => Ok(resolved.bytes),
        (LinkPath::Destination, VFS_FILE_TYPE_UNKNOWN) if end != len => Err(ENOENT),
        (LinkPath::Destination, VFS_FILE_TYPE_UNKNOWN) => Ok(resolved.bytes),
        (LinkPath::Destination, _) => Err(EEXIST),
    }
}

pub(super) enum PairMutation {
    Link { follow: bool },
    Rename { no_replace: bool },
}

pub(super) fn mutate_pair(
    runtime: &mut Runtime, pid: Word, old_offset: Word, old_len: Word, new_len: Word,
    mutation: PairMutation,
) -> Result<Word, i32> {
    // Keep the two inputs below the disjoint high request area.
    if new_len > old_offset || old_offset.checked_add(old_len).is_none_or(|end| end > DESCRIPTOR) {
        return Err(ENAMETOOLONG);
    }
    let old = unsafe { core::slice::from_raw_parts((runtime.posix_scratch + old_offset) as *const u8, old_len) };
    let new = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, new_len) };
    let (op, flags) = match mutation {
        PairMutation::Rename { no_replace: true } => (VFS_PATH_RENAME_NOREPLACE, 0),
        PairMutation::Rename { no_replace: false } => (VFS_PATH_RENAME, 0),
        PairMutation::Link { follow } => (VFS_PATH_LINK, if follow { VFS_PATH_FOLLOW_FINAL } else { 0 }),
    };
    match request_path_reply(runtime, pid, op, VFS_PATH_DIRECTORY_ROOT, old, new, flags, 0)? {
        (0, 0) => Ok(0),
        _ => Err(EIO),
    }
}

pub(super) fn readlink_current_path(
    runtime: &mut Runtime,
    pid: Word,
    path_bytes: Word,
    output_bytes: Word,
) -> Result<Word, i32> {
    if path_bytes >= LINUX_CWD_MAX {
        return Err(ENAMETOOLONG);
    }
    let details = {
        // Request fields and reply occupy separate high SHM offsets. Finish
        // borrowing the prefix before staging the reply over that prefix.
        let path = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, path_bytes) };
        request_path_reply(runtime, pid, VFS_PATH_READLINK, VFS_PATH_DIRECTORY_ROOT,
            path, &[], 0, output_bytes)?
    };
    copy_reply_to_shm(runtime, details.0);
    Ok(details.0)
}

fn copy_reply_to_shm(runtime: &Runtime, bytes: Word) {
    // Only called after request_path_reply has validated the reply extent.
    #[cfg(test)]
    REPLY_STAGING_BYTES.set(REPLY_STAGING_BYTES.get() + bytes);
    unsafe {
        core::ptr::copy((runtime.posix_scratch + OUTPUT) as *const u8,
            runtime.posix_scratch as *mut u8, bytes);
    }
}

// Keep the validated wire reply in OUTPUT so resolve_inner can decode its
// metadata there and commit the canonical path without staging it twice.
fn request_path_reply(
    runtime: &mut Runtime,
    pid: Word,
    operation: Word,
    directory: Word,
    path: &[u8],
    target: &[u8],
    flags: Word,
    output_bytes: Word,
) -> Result<(Word, Word), i32> {
    let reply_prefix = match operation {
        VFS_PATH_RESOLVE if flags & VFS_PATH_WITH_ATTRIBUTES != 0 =>
            core::mem::size_of::<PathStat>(),
        VFS_PATH_RESOLVE if flags & VFS_PATH_WITH_METADATA != 0 =>
            core::mem::size_of::<PathMetadata>(),
        VFS_PATH_OPEN_READONLY => core::mem::size_of::<PathOpenResult>(),
        _ => 0,
    };
    if path.len() >= LINUX_CWD_MAX
        || target.len() > 4096
        || output_bytes > 4096 + reply_prefix
        || OUTPUT
            .checked_add(output_bytes)
            .is_none_or(|end| end > runtime.posix_scratch_size)
    {
        return Err(ENAMETOOLONG);
    }
    if operation == VFS_PATH_OPEN_READONLY && output_bytes < core::mem::size_of::<PathOpenResult>() {
        return Err(EINVAL);
    }
    let (root, caller) = guest_namespace(runtime, pid)?;
    if root.len() > PATH - ROOT {
        return Err(ENAMETOOLONG);
    }
    // The receiver is shared. Only the request carrying this flag may
    // consume the identity in the descriptor tail, including after reuse.
    let mut flags = flags;
    if caller != PathCredentials::default() {
        let offset = PathCredentials::offset(DESCRIPTOR, ROOT).ok_or(EIO)?;
        unsafe {
            core::ptr::write_unaligned((runtime.posix_scratch + offset) as *mut PathCredentials, caller);
        }
        flags |= VFS_PATH_WITH_CREDENTIALS;
    }
    let request = PathRequest {
        operation,
        directory,
        root_offset: ROOT,
        root_bytes: root.len(),
        path_offset: PATH,
        path_bytes: path.len(),
        target_offset: TARGET,
        target_bytes: target.len(),
        output_offset: OUTPUT,
        output_bytes,
        flags,
    };
    unsafe {
        core::ptr::copy_nonoverlapping(
            root.as_ptr(),
            (runtime.posix_scratch + ROOT) as *mut u8,
            root.len(),
        );
        core::ptr::copy_nonoverlapping(
            path.as_ptr(),
            (runtime.posix_scratch + PATH) as *mut u8,
            path.len(),
        );
        core::ptr::copy_nonoverlapping(
            target.as_ptr(),
            (runtime.posix_scratch + TARGET) as *mut u8,
            target.len(),
        );
        core::ptr::write_unaligned(
            (runtime.posix_scratch + DESCRIPTOR) as *mut PathRequest,
            request,
        );
        if operation == VFS_PATH_OPEN_READONLY {
            core::ptr::write_unaligned(
                (runtime.posix_scratch + OUTPUT) as *mut PathOpenResult,
                PathOpenResult { descriptor: VFS_PATH_OPEN_NONE },
            );
        }
    }
    #[cfg(feature = "wait-shape")]
    match operation {
        VFS_PATH_RESOLVE => super::wait_shape::path_step(runtime, pid, 0),
        VFS_PATH_READLINK => super::wait_shape::path_step(runtime, pid, 1),
        _ => {},
    }
    let details = if PathCreate::opens_file(operation) {
        // A lost reply may have created the inode. Never retry the operation.
        crate::posix::posix_rooted_open_request(&runtime.posix, DESCRIPTOR)
    } else if operation == VFS_PATH_OPEN_READONLY {
        loop {
            let result = match runtime.rooted_grants {
                2 => crate::posix::posix_rooted_open_cursor_granted_request(&runtime.posix, DESCRIPTOR),
                1 => crate::posix::posix_rooted_open_granted_request(&runtime.posix, DESCRIPTOR),
                _ => break crate::posix::posix_rooted_open_request(&runtime.posix, DESCRIPTOR),
            };
            match result {
                Err(PathError::Filesystem(VFS_PATH_ERROR_UNSUPPORTED)) => {
                    runtime.rooted_grants -= 1;
                }
                result => break result,
            }
        }
    } else {
        crate::posix::posix_path_request(&runtime.posix, DESCRIPTOR)
    }.map_err(path_error)?;
    if matches!(operation, VFS_PATH_RESOLVE | VFS_PATH_READLINK | VFS_PATH_OPEN_READONLY | VFS_PATH_HANDLE_NAME) {
        if details.0 > output_bytes
            || (operation == VFS_PATH_OPEN_READONLY && details.0 <= core::mem::size_of::<PathOpenResult>())
        {
            if operation == VFS_PATH_OPEN_READONLY {
                let fd = unsafe {
                    core::ptr::read_unaligned((runtime.posix_scratch + OUTPUT) as *const PathOpenResult).descriptor
                };
                if fd != VFS_PATH_OPEN_NONE { let _ = posix::posix_close(&runtime.posix, fd); }
            }
            return Err(EIO);
        }
    }
    Ok(details)
}

fn virtual_directory(node: VirtualNode) -> Option<&'static [u8]> {
    match node {
        VirtualNode::Root => Some(b"/"),
        VirtualNode::Dev => Some(b"/dev"),
        VirtualNode::DevInput => Some(b"/dev/input"),
        VirtualNode::DevSnd => Some(b"/dev/snd"),
        VirtualNode::ProcAsound => Some(b"/proc/asound"),
        VirtualNode::ProcAsoundCard => Some(b"/proc/asound/card0"),
        VirtualNode::DevPts => Some(b"/dev/pts"),
        VirtualNode::DevShm => Some(b"/dev/shm"),
        VirtualNode::Proc => Some(b"/proc"),
        VirtualNode::ProcSys => Some(b"/proc/sys"),
        VirtualNode::ProcSysFs => Some(b"/proc/sys/fs"),
        VirtualNode::ProcInotify => Some(b"/proc/sys/fs/inotify"),
        VirtualNode::ProcSelf => Some(b"/proc/self"),
        VirtualNode::ProcNet => Some(b"/proc/net"),
        VirtualNode::ProcSysKernel => Some(b"/proc/sys/kernel"),
        VirtualNode::Sys => Some(b"/sys"),
        VirtualNode::SysDevices => Some(b"/sys/devices"),
        VirtualNode::SysSystem => Some(b"/sys/devices/system"),
        VirtualNode::SysClocksource => Some(b"/sys/devices/system/clocksource"),
        VirtualNode::SysClocksource0 => Some(b"/sys/devices/system/clocksource/clocksource0"),
        VirtualNode::SysCpu => Some(b"/sys/devices/system/cpu"),
        VirtualNode::SysClass => Some(b"/sys/class"),
        VirtualNode::SysClassInput => Some(b"/sys/class/input"),
        VirtualNode::SysClassGraphics => Some(b"/sys/class/graphics"),
        _ => None,
    }
}

pub(super) fn resolve_at(
    runtime: &mut Runtime,
    pid: Word,
    dirfd: Word,
    input_bytes: Word,
    follow: bool,
) -> Result<Word, i32> {
    Ok(resolve_at_with_metadata(runtime, pid, dirfd, input_bytes, follow, false)?.bytes)
}

pub(super) struct ResolvedPath {
    pub bytes: Word,
    pub metadata: Option<PathMetadata>,
    pub attributes: Option<StatAttributes>,
    pub file_type: Word,
    pub opened: Option<Word>,
    pub read_grant: Word,
    pub read_cursor: bool,
}

pub(super) fn resolve_for_readlink(
    runtime: &mut Runtime, pid: Word, dirfd: Word, input_bytes: Word,
) -> Result<ResolvedPath, i32> {
    resolve_at_with_metadata(runtime, pid, dirfd, input_bytes, false, false)
}

pub(super) fn resolve_for_check(
    runtime: &mut Runtime, pid: Word, dirfd: Word, input_bytes: Word, follow: bool,
) -> Result<ResolvedPath, i32> {
    resolve_at_with_metadata(runtime, pid, dirfd, input_bytes, follow, false)
}

/// The path walk checks search on each parent. chdir and fchdir also
/// require search on the resolved directory itself. Include its mode and
/// ownership in this same reply for an unprivileged filesystem identity.
pub(super) fn resolve_directory(
    runtime: &mut Runtime, pid: Word, dirfd: Word, input_bytes: Word,
) -> Result<ResolvedPath, i32> {
    let root = &runtime.managed_process(pid).ok_or(ESRCH)?.rootfs;
    let ids = root.credentials;
    let check = ids.uid != 0 && root.proc_root == 0;
    let result = resolve_at_with_metadata(runtime, pid, dirfd, input_bytes, true, check)?;
    if check && result.file_type == VFS_FILE_TYPE_DIRECTORY {
        let (Some(meta), Some(attrs)) = (result.metadata, result.attributes) else {
            return Err(EACCES);
        };
        let mode = u16::try_from(meta.mode).map_err(|_| EIO)?;
        if !ids.allows(mode, attrs.uid, attrs.gid, 1) {
            return Err(EACCES);
        }
    }
    Ok(result)
}

pub(super) fn resolve_for_open(
    runtime: &mut Runtime, pid: Word, dirfd: Word, input_bytes: Word,
    follow: bool, open_flags: Word,
) -> Result<ResolvedPath, i32> {
    let last = if follow { FinalComponent::Read } else { FinalComponent::NoFollow };
    resolve_inner(runtime, pid, dirfd, input_bytes, last, false, Some(open_flags))
}

pub(super) fn resolve_for_read(
    runtime: &mut Runtime, pid: Word, dirfd: Word, input_bytes: Word,
) -> Result<Word, i32> {
    resolve_read_path(runtime, pid, dirfd, input_bytes).map(|resolved| resolved.bytes)
}

pub(super) fn resolve_read_path(
    runtime: &mut Runtime, pid: Word, dirfd: Word, input_bytes: Word,
) -> Result<ResolvedPath, i32> {
    resolve_inner(runtime, pid, dirfd, input_bytes, FinalComponent::Read, false, None)
}

pub(super) fn resolve_for_mkdir(
    runtime: &mut Runtime, pid: Word, dirfd: Word, input_bytes: Word,
) -> Result<Word, i32> {
    Ok(resolve_inner(runtime, pid, dirfd, input_bytes, FinalComponent::Mkdir, false, None)?.bytes)
}

pub(super) fn decode_metadata(
    value: PathMetadata,
) -> Result<Option<(Word, Word, Word, Word, Word)>, i32> {
    if value.inode == 0 {
        if value.size != 0 || value.mode != 0 || value.file_type != 0 || value.links_count != 0 {
            return Err(EIO);
        }
        return Ok(None);
    }
    if value.inode > u32::MAX as Word || value.mode > u16::MAX as Word
        || value.links_count > u16::MAX as Word
    {
        return Err(EIO);
    }
    let kind = match value.file_type {
        VFS_FILE_TYPE_REGULAR => posix::POSIX_FILE_TYPE_REGULAR,
        VFS_FILE_TYPE_DIRECTORY => posix::POSIX_FILE_TYPE_DIRECTORY,
        VFS_FILE_TYPE_SOCKET => posix::POSIX_FILE_TYPE_SOCKET,
        VFS_FILE_TYPE_SYMLINK => posix::POSIX_FILE_TYPE_SYMLINK,
        _ => return Err(EIO),
    };
    Ok(Some((
        value.inode | (value.mode << 32) | (value.links_count << 48),
        value.size,
        kind,
        0,
        0,
    )))
}

pub(super) fn stat_at(
    runtime: &mut Runtime,
    pid: Word,
    dirfd: Word,
    input_bytes: Word,
    follow: bool,
) -> Result<(Word, Word, Word, Word, Word), i32> {
    stat_with_attributes(runtime, pid, dirfd, input_bytes, follow).map(|(stat, _)| stat)
}

pub(super) fn stat_with_attributes(
    runtime: &mut Runtime, pid: Word, dirfd: Word, input_bytes: Word, follow: bool,
) -> Result<((Word, Word, Word, Word, Word), Option<StatAttributes>), i32> {
    let resolved = resolve_at_with_metadata(runtime, pid, dirfd, input_bytes, follow, true)?;
    super::metadata::stat_resolved_path(runtime, pid, resolved, follow)
}

fn resolve_at_with_metadata(
    runtime: &mut Runtime,
    pid: Word,
    dirfd: Word,
    input_bytes: Word,
    follow: bool,
    with_metadata: bool,
) -> Result<ResolvedPath, i32> {
    let last = if follow && with_metadata {
        FinalComponent::Read
    } else {
        FinalComponent::lookup(follow)
    };
    resolve_inner(runtime, pid, dirfd, input_bytes, last, with_metadata, None)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FinalComponent {
    Follow,
    // Only read, metadata and exec lookups can follow a procfs executable
    // link. A mutation must still encounter the read-only virtual mount.
    Read,
    NoFollow,
    Mkdir,
}

impl FinalComponent {
    fn lookup(follow: bool) -> Self {
        if follow { Self::Follow } else { Self::NoFollow }
    }
}

fn resolve_inner(
    runtime: &mut Runtime,
    pid: Word,
    dirfd: Word,
    input_bytes: Word,
    last: FinalComponent,
    with_metadata: bool,
    open_flags: Option<Word>,
) -> Result<ResolvedPath, i32> {
    if input_bytes == 0 {
        return Err(ENOENT);
    }
    if input_bytes >= LINUX_CWD_MAX {
        return Err(ENAMETOOLONG);
    }
    let mut path = [0u8; LINUX_CWD_MAX];
    let input = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, input_bytes) };
    let root = runtime.managed_process(pid).ok_or(ESRCH)?.rootfs.proc_root;
    if root != 0 {
        let from_root = if input[0] == b'/' || is_at_fdcwd(dirfd) {
            true
        } else {
            // Existing proc handles remain usable for relative lookups.
            // Never reinterpret them as the original filesystem root.
            let dir = runtime.linux_file(pid, dirfd).ok_or(EBADF)?;
            if dir.kind != LinuxFileKind::VirtualDirectory { return Err(ENOTDIR); }
            let node = super::procfs::node(dir.resource).ok_or(ENOTDIR)?;
            if node == VirtualNode::ProcFdInfo && dir.resource >> 32 == root {
                true
            } else {
                if !matches!(node, VirtualNode::Proc | VirtualNode::ProcFd | VirtualNode::ProcTask)
                    || input.split(|b| *b == b'/').any(|c| c == b"..")
                {
                    return Err(ENOENT);
                }
                false
            }
        };
        if from_root {
            // This virtual directory has no subdirectories. Never normalize
            // missing/.. into success, or fall through to a VFS mount.
            if !input.split(|b| *b == b'/').all(|c| matches!(c, b"" | b"." | b"..")) {
                return Err(ENOENT);
            }
            unsafe { (runtime.posix_scratch as *mut u8).write(b'/'); }
            return Ok(ResolvedPath {
                bytes: 1, metadata: None, attributes: None, file_type: VFS_FILE_TYPE_DIRECTORY,
                opened: None, read_grant: 0, read_cursor: false,
            });
        }
    }
    let mut directory = VFS_PATH_DIRECTORY_ROOT;
    let mut proc_directory = [0u8; 64];
    let (prefix, prefix_bytes) = if input[0] == b'/' {
        (&[][..], 0)
    } else if is_at_fdcwd(dirfd) {
        let process = runtime.managed_process(pid).ok_or(ESRCH)?;
        (&process.cwd[..process.cwd_len], process.cwd_len)
    } else {
        let file = runtime.linux_file(pid, dirfd).ok_or(EBADF)?;
        if file.has_posix_backend() {
            directory = file.posix_fd;
            (&[][..], 0)
        } else {
            if file.kind != LinuxFileKind::VirtualDirectory {
                return Err(ENOTDIR);
            }
            super::procfs::validate(runtime, pid, file.resource)?;
            let node = super::procfs::node(file.resource).ok_or(ENOTDIR)?;
            let prefix = if let Some(len) =
                super::procfs::directory_path(file.resource, &mut proc_directory)
            {
                &proc_directory[..len]
            } else {
                virtual_directory(node).ok_or(ENOTDIR)?
            };
            (prefix, prefix.len())
        }
    };
    let separator = usize::from(prefix_bytes != 0 && prefix != b"/");
    let total = prefix_bytes + separator + input_bytes;
    if total >= path.len() {
        return Err(ENAMETOOLONG);
    }
    path[..prefix_bytes].copy_from_slice(prefix);
    if separator != 0 {
        path[prefix_bytes] = b'/';
    }
    path[prefix_bytes + separator..total].copy_from_slice(input);
    // For mkdir the final directory is the object being created. Other
    // operations still require an existing directory before a trailing slash.
    // Preserve the original length checks, root and every interior component.
    let mut total = total;
    if last == FinalComponent::Mkdir {
        while total > 1 && path[total - 1] == b'/' {
            total -= 1;
        }
    }
    // /dev, /proc and /sys are personality-owned mounts, not disk directories.
    if is_linux_virtual_path(path.as_ptr() as Word, total) {
        unsafe {
            core::ptr::copy_nonoverlapping(path.as_ptr(), runtime.posix_scratch as *mut u8, total);
        }
        let bytes = resolve_lexical_shm_path(runtime, pid, total)?;
        if is_linux_virtual_path(runtime.posix_scratch, bytes) {
            if last == FinalComponent::Read {
                let current = unsafe {
                    core::slice::from_raw_parts(runtime.posix_scratch as *const u8, bytes)
                };
                if let Some((prefix, name)) = super::procfs::executable_link(runtime, pid, current) {
                    let size = prefix.len() + name.len();
                    if size >= LINUX_CWD_MAX {
                        return Err(ENAMETOOLONG);
                    }
                    path[..prefix.len()].copy_from_slice(prefix);
                    path[prefix.len()..size].copy_from_slice(name);
                    // Resolve the recorded absolute name inside the caller's
                    // root. Never send a virtual target or a relative name
                    // to the provider, or recursively follow another link.
                    if path[0] != b'/' || is_linux_virtual_path(path.as_ptr() as Word, size) {
                        return Err(ELOOP);
                    }
                    unsafe {
                        core::ptr::copy_nonoverlapping(path.as_ptr(), runtime.posix_scratch as *mut u8, size);
                    }
                    return resolve_inner(
                        runtime, pid, LINUX_AT_FDCWD, size, FinalComponent::Follow, with_metadata, open_flags,
                    );
                }
            }
            return Ok(ResolvedPath {
                bytes,
                metadata: None,
                attributes: None,
                file_type: VFS_FILE_TYPE_UNKNOWN,
                opened: None,
                read_grant: 0,
                read_cursor: false,
            });
        }
        return resolve_inner(
            runtime,
            pid,
            LINUX_AT_FDCWD,
            bytes,
            last,
            with_metadata,
            open_flags,
        );
    }
    let mut flags = VFS_PATH_ALLOW_MISSING;
    if matches!(last, FinalComponent::Follow | FinalComponent::Read) {
        flags |= VFS_PATH_FOLLOW_FINAL;
    }
    let mut open = open_flags;
    let mut metadata_bytes = if open.is_some() {
        core::mem::size_of::<PathOpenResult>()
    } else if with_metadata {
        core::mem::size_of::<PathStat>()
    } else {
        0
    };
    if with_metadata {
        flags |= VFS_PATH_WITH_METADATA | VFS_PATH_WITH_ATTRIBUTES;
    }
    let target = open.unwrap_or(0).to_le_bytes();
    let operation = if open.is_some() { VFS_PATH_OPEN_READONLY } else { VFS_PATH_RESOLVE };
    let result = request_path_reply(
        runtime,
        pid,
        operation,
        directory,
        &path[..total],
        if open.is_some() { &target } else { &[] },
        flags,
        metadata_bytes + LINUX_CWD_MAX - 1,
    );
    let (output_bytes, wire_type) = match result {
        // Unsupported means the older service did not acquire a descriptor.
        // Reuse our owned path bytes; never repeat after a transport/other error.
        Err(EOPNOTSUPP) if open.is_some() => {
            open = None;
            metadata_bytes = 0;
            request_path_reply(runtime, pid, VFS_PATH_RESOLVE, directory, &path[..total],
                &[], flags, LINUX_CWD_MAX - 1)?
        }
        other => other?,
    };
    let read_cursor = open.is_some() && wire_type & VFS_OPEN_CURSOR_TYPE_FLAG != 0;
    let file_type = if open.is_some() { wire_type & VFS_OPEN_GRANT_TYPE_MASK & !VFS_OPEN_CURSOR_TYPE_FLAG } else { wire_type };
    let read_grant = if open.is_some() { wire_type >> VFS_OPEN_GRANT_TYPE_BITS } else { 0 };
    let opened = if open.is_some() && output_bytes >= metadata_bytes {
        let descriptor = unsafe {
            core::ptr::read_unaligned((runtime.posix_scratch + OUTPUT) as *const PathOpenResult).descriptor
        };
        if descriptor == VFS_PATH_OPEN_NONE { None } else { Some(descriptor) }
    } else {
        None
    };
    if read_cursor && (runtime.rooted_grants != 2 || opened.is_none() || read_grant == 0 || file_type != VFS_FILE_TYPE_REGULAR) {
        if let Some(fd) = opened { let _ = posix::posix_close(&runtime.posix, fd); }
        return Err(EIO);
    }
    if output_bytes <= metadata_bytes {
        copy_reply_to_shm(runtime, output_bytes);
        if let Some(fd) = opened { let _ = posix::posix_close(&runtime.posix, fd); }
        return Err(EIO);
    }
    if (with_metadata || open.is_some())
        && (unsafe { *((runtime.posix_scratch + OUTPUT + metadata_bytes) as *const u8) } != b'/'
            || (opened.is_some() && !matches!(file_type, VFS_FILE_TYPE_REGULAR | VFS_FILE_TYPE_DIRECTORY)))
    {
        copy_reply_to_shm(runtime, output_bytes);
        if let Some(fd) = opened { let _ = posix::posix_close(&runtime.posix, fd); }
        return Err(EIO);
    }
    let (metadata, attributes) = if with_metadata {
        let reply = unsafe { core::ptr::read_unaligned((runtime.posix_scratch + OUTPUT) as *const PathStat) };
        if reply.metadata.file_type != file_type
            || reply.attributes.inode as Word != reply.metadata.inode
            || (reply.metadata.inode != 0 && !reply.attributes.block_size.is_power_of_two())
            || (reply.metadata.inode == 0 && reply.attributes != StatAttributes::default())
        {
            copy_reply_to_shm(runtime, output_bytes);
            return Err(EIO);
        }
        (Some(reply.metadata), (reply.metadata.inode != 0).then_some(reply.attributes))
    } else {
        (None, None)
    };
    let bytes = output_bytes - metadata_bytes;
    unsafe {
        // Retain even the old scratch tail after the canonical path. Only the
        // metadata-sized tail needs restoring; the path itself is copied once.
        if metadata_bytes != 0 {
            core::ptr::copy((runtime.posix_scratch + OUTPUT + bytes) as *const u8,
                (runtime.posix_scratch + bytes) as *mut u8, metadata_bytes);
        }
        core::ptr::copy(
            (runtime.posix_scratch + OUTPUT + metadata_bytes) as *const u8,
            runtime.posix_scratch as *mut u8,
            bytes,
        );
        *((runtime.posix_scratch + bytes) as *mut u8) = 0;
    }
    Ok(ResolvedPath { bytes, metadata, attributes, file_type, opened, read_grant: if opened.is_some() { read_grant } else { 0 }, read_cursor })
}

pub(super) fn fchdir(runtime: &mut Runtime, pid: Word, fd: Word) -> Result<Word, i32> {
    unsafe {
        *(runtime.posix_scratch as *mut u8) = b'.';
    }
    let bytes = resolve_directory(runtime, pid, fd, 1)?.bytes;
    if bytes != 1 && runtime.managed_process(pid).ok_or(ESRCH)?.rootfs.proc_root != 0 {
        return Err(ENOENT);
    }
    // set_cwd only copies into process records; it does not mutate SHM or do I/O.
    let path = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, bytes) };
    if !runtime.set_cwd(pid, path) {
        return Err(ENAMETOOLONG);
    }
    Ok(0)
}

pub(super) fn symlink(
    runtime: &mut Runtime,
    pid: Word,
    target: Word,
    dirfd: Word,
    path: Word,
) -> Result<Word, i32> {
    if runtime.managed_process(pid).ok_or(ESRCH)?.rootfs.readonly {
        return Err(EROFS);
    }
    let target_bytes = read_c_string(runtime, pid, target)?;
    let target =
        unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, target_bytes) }
            .to_vec();
    let path_bytes = read_c_string(runtime, pid, path)?;
    let bytes = resolve_at(runtime, pid, dirfd, path_bytes, false)?;
    reject_virtual_fs_mutation(runtime, pid, runtime.posix_scratch, bytes)?;
    // SYMLINK has no reply payload to stage over this prefix. Request fields
    // and the target are copied into the disjoint high SHM regions.
    let path = unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, bytes) };
    request_path(
        runtime,
        pid,
        VFS_PATH_SYMLINK,
        VFS_PATH_DIRECTORY_ROOT,
        path,
        &target,
        0,
        0,
    )?;
    Ok(0)
}
