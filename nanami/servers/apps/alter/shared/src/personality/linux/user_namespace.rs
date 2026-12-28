//! Single-owner user namespaces on prepared Linux trees. Namespace IDs
//! are ABI values only. Filesystem and IPC authority keep the backing IDs.
use super::*;
use crate::common::context::UserIds;
use core::sync::atomic::{AtomicUsize, Ordering};

pub(super) const CLONE_NEWUSER: Word = 0x1000_0000;

// setresuid and setresgid accept -1 for unchanged fields. An overflow ID
// returned by getuid/getgid before map installation is not a valid target.
pub(super) fn validate_ids(
    runtime: &Runtime, pid: Word, user: bool, ids: &[Word],
) -> Result<(), i32> {
    let ns = runtime.managed_process(pid).ok_or(ESRCH)?.rootfs.user_ids;
    if ns.serial == 0 { return Ok(()); }
    let current = if user { ns.uid } else { ns.gid };
    for &value in ids {
        let id = value as u32;
        if ids.len() == 3 && id == u32::MAX { continue; }
        if id == u32::MAX || id != current { return Err(EINVAL); }
    }
    Ok(())
}

pub(super) fn create(runtime: &Runtime, pid: Word) -> Result<UserIds, i32> {
    let process = runtime.managed_process(pid).ok_or(ESRCH)?;
    if process.rootfs.root_len == 0 || process.rootfs.proc_root != 0 {
        return Err(EPERM);
    }
    let parent = process.rootfs.user_ids;
    // Linux bounds the user namespace hierarchy at 32 levels.
    if parent.depth >= 32 { return Err(ENOSPC); }
    if parent.serial != 0 && (parent.uid == u32::MAX || parent.gid == u32::MAX) {
        return Err(EPERM);
    }
    // Keep an open map descriptor from ever authorizing a replacement
    // namespace after unshare or PID reuse. Low two bits hold the open mode.
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let serial = NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n|
        (n <= usize::MAX >> 2).then_some(n + 1)).map_err(|_| ENOSPC)?;
    let owner = process.rootfs.credentials;
    Ok(parent.child(serial, owner.uid, owner.gid))
}

pub(super) fn unshare(runtime: &mut Runtime, pid: Word, flags: Word) -> Result<Word, i32> {
    if flags & CLONE_NEWUSER == 0 {
        return fd_range::unshare(runtime, pid, flags);
    }
    if runtime.has_live_threads(pid) { return Err(EINVAL); }
    let child = create(runtime, pid)?;
    // NEWUSER implies CLONE_FS. The common path checks remaining flags
    // and completes any fallible FD detachment before the identity changes.
    fd_range::unshare(runtime, pid, (flags & !CLONE_NEWUSER) | LINUX_CLONE_FS)?;
    let root = &mut runtime.managed_process_mut(pid).ok_or(ESRCH)?.rootfs;
    root.user_ids = child;
    root.ns_caps = crate::common::context::NamespaceCaps::OWNER;
    Ok(0)
}

pub(super) fn is_map(node: VirtualNode) -> bool {
    matches!(node, VirtualNode::ProcUidMap | VirtualNode::ProcGidMap | VirtualNode::ProcSetgroups)
}

fn authorize(runtime: &Runtime, pid: Word, subject: Word) -> Result<(), i32> {
    let caller = &runtime.managed_process(pid).ok_or(ESRCH)?.rootfs;
    let target = &runtime.managed_process(subject).ok_or(ENOENT)?.rootfs;
    if caller.leader != target.leader || caller.credentials != target.credentials
        || (caller.user_ids.serial != target.user_ids.parent
            && caller.user_ids.serial != target.user_ids.serial)
    {
        return Err(EPERM);
    }
    Ok(())
}

pub(super) fn open(
    runtime: &Runtime, pid: Word, resource: Word, flags: Word, fd_flags: Word,
) -> Result<LinuxFile, i32> {
    let subject = resource >> 32;
    let target = runtime.managed_process(subject).ok_or(ENOENT)?;
    let serial = target.rootfs.user_ids.serial;
    let access = flags & LINUX_O_ACCMODE;
    if access == LINUX_O_ACCMODE { return Err(EINVAL); }
    if access != LINUX_O_RDONLY || flags & (LINUX_O_TRUNC | LINUX_O_CREAT) != 0 {
        if serial == 0 { return Err(EROFS); }
        authorize(runtime, pid, subject)?;
    }
    let mut file = LinuxFile::virtual_node(LinuxFileKind::VirtualFile, resource, fd_flags);
    // Virtual files have no POSIX backend. Keep the open-time namespace
    // and access together across dup/fork, independently of FD_CLOEXEC.
    file.posix_fd = (serial << 2) | access;
    Ok(file)
}

pub(super) fn check_file(runtime: &Runtime, file: LinuxFile, write: bool) -> Result<(), i32> {
    let access = file.posix_fd & LINUX_O_ACCMODE;
    if (write && access == LINUX_O_RDONLY) || (!write && access == LINUX_O_WRONLY) {
        return Err(EBADF);
    }
    let target = runtime.managed_process(file.resource >> 32).ok_or(ENOENT)?;
    if file.posix_fd != 0 && file.posix_fd >> 2 != target.rootfs.user_ids.serial {
        return Err(ENOENT);
    }
    Ok(())
}

fn parse_map(bytes: &[u8], owner: u32) -> Result<u32, i32> {
    let line = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    if line.contains(&b'\n') { return Err(EINVAL); }
    let mut fields = line.split(u8::is_ascii_whitespace).filter(|s| !s.is_empty());
    let mut number = || {
        let digits = fields.next().ok_or(EINVAL)?;
        digits.iter().try_fold(0u32, |n, &b| {
            if !b.is_ascii_digit() { return Err(EINVAL); }
            n.checked_mul(10).and_then(|n| n.checked_add((b - b'0') as u32)).ok_or(EINVAL)
        })
    };
    let inside = number()?;
    let outside = number()?;
    let count = number()?;
    if fields.next().is_some() || inside == u32::MAX || outside == u32::MAX || count == 0
        || inside.checked_add(count).is_none() || outside.checked_add(count).is_none()
    {
        return Err(EINVAL);
    }
    if outside != owner || count != 1 { return Err(EPERM); }
    Ok(inside)
}

pub(super) fn write(
    runtime: &mut Runtime, pid: Word, fd: Word, mut file: LinuxFile,
    node: VirtualNode, source: Word, len: Word,
) -> Result<Word, i32> {
    check_file(runtime, file, true)?;
    let target = file.resource >> 32;
    authorize(runtime, pid, target)?;
    if len == 0 { return Ok(0); }
    if file.offset != 0 || len >= LINUX_PAGE_SIZE { return Err(EINVAL); }
    let task = runtime.managed_process(target).ok_or(ENOENT)?;
    let mut ns = task.rootfs.user_ids;
    if ns.serial == 0 { return Err(EPERM); }
    let mut data = [0; LINUX_PAGE_SIZE];
    let bytes = &mut data[..len];
    guest_memory::copyin_bytes(runtime, pid, source, bytes)?;
    match node {
        VirtualNode::ProcUidMap => {
            // No CAP_SETFCAP is granted in the immediate parent.
            if ns.uid != u32::MAX || ns.parent_uid == 0 { return Err(EPERM); }
            ns.uid = parse_map(bytes, ns.parent_uid)?;
        }
        VirtualNode::ProcGidMap => {
            if ns.gid != u32::MAX || !ns.deny_groups { return Err(EPERM); }
            ns.gid = parse_map(bytes, ns.parent_gid)?;
        }
        VirtualNode::ProcSetgroups => match bytes.trim_ascii_end() {
            b"deny" if ns.gid == u32::MAX => ns.deny_groups = true,
            b"allow" if !ns.deny_groups => (),
            b"allow" | b"deny" => return Err(EPERM),
            _ => return Err(EINVAL),
        },
        _ => return Err(EBADF),
    }
    file.offset = len;
    if !runtime.set_linux_file(pid, fd, file) { return Err(EBADF); }
    // The controller is the sole writer. Fork/clone inherit the current
    // snapshot, including changes made by a different member or the parent.
    for member in &mut runtime.managed {
        if member.pid != 0 && member.rootfs.user_ids.serial == ns.serial {
            member.rootfs.user_ids = ns;
        }
    }
    Ok(len)
}
