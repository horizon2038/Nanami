//! Task-local Linux groups and namespace rights.
//! Neither Linux capset nor the guest UID grants native authority.
use super::guest_memory::copyout_owned;
use super::*;

pub(super) fn getgroups(
    runtime: &Runtime, pid: Word, size: Word, address: Word,
) -> Result<Word, i32> {
    let root = &runtime.managed_process(pid).ok_or(ESRCH)?.rootfs;
    let count = root.group_count as Word;
    let size = size as i32;
    if size == 0 { return Ok(count); }
    if size < count as i32 { return Err(EINVAL); }
    if count != 0 {
        let mut bytes = [0; 16 * 4];
        for (index, &group) in root.groups[..count].iter().enumerate() {
            let visible = root.user_ids.group(root.credentials.gid, group);
            bytes[index * 4..][..4].copy_from_slice(&visible.to_ne_bytes());
        }
        copyout_owned(runtime, pid, address, &bytes[..count * 4])?;
    }
    Ok(count)
}

pub(super) fn setgroups(
    runtime: &mut Runtime, pid: Word, size: Word, address: Word,
) -> Result<Word, i32> {
    let root = &runtime.managed_process(pid).ok_or(ESRCH)?.rootfs;
    let count = size as u32 as Word;
    if root.user_ids.serial != 0 { return Err(EPERM); }
    if root.root_len == 0 || root.credentials.uid != 0 {
        return if count == 0 && root.group_count == 0 { Ok(0) } else { Err(EPERM) };
    }
    let mut groups = [0u32; 16];
    if count > groups.len() { return Err(EINVAL); }
    if count != 0 {
        read_target_memory(runtime, pid, address, count * 4)?;
        for (i, slot) in groups[..count].iter_mut().enumerate() {
            *slot = unsafe { core::ptr::read_unaligned((runtime.posix_scratch + i * 4) as *const u32) };
            if *slot == u32::MAX { return Err(EINVAL); }
        }
        groups[..count].sort_unstable();
    }
    let root = &mut runtime.managed_process_mut(pid).ok_or(ESRCH)?.rootfs;
    root.groups = groups;
    root.group_count = count as u8;
    Ok(0)
}

pub(super) fn capabilities(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Result<Word, i32> {
    const VERSION_1: u32 = 0x1998_0330;
    const VERSION_2: u32 = 0x2007_1026;
    const VERSION_3: u32 = 0x2008_0522;
    let header = context.args[0];
    let data = context.args[1];
    read_target_memory(runtime, pid, header, 8)?;
    let version = unsafe { core::ptr::read_unaligned(runtime.posix_scratch as *const u32) };
    let target = unsafe { core::ptr::read_unaligned((runtime.posix_scratch + 4) as *const i32) };
    let bytes = match version {
        VERSION_1 => 12,
        VERSION_2 | VERSION_3 => 24,
        _ => {
            copyout_owned(runtime, pid, header, &VERSION_3.to_le_bytes())?;
            if context.number == SYS_CAPGET && data == 0 {
                return Ok(0);
            }
            return Err(EINVAL);
        }
    };
    if target < 0 {
        return Err(EINVAL);
    }
    let task = runtime.managed_process(pid).ok_or(ESRCH)?;
    let namespace = task.rootfs.pid_namespace;
    if target != 0 && target as Word != namespace.local(pid)
        && target as Word != namespace.local(task.tgid)
    {
        return Err(EPERM);
    }
    let mut caps = task.rootfs.ns_caps;
    if context.number == SYS_CAPGET {
        if data != 0 {
            if target != 0 && target as Word != namespace.local(pid) {
                caps = runtime.managed_process(task.tgid).ok_or(ESRCH)?.rootfs.ns_caps;
            }
            let mut out = [0; 24];
            out[..4].copy_from_slice(&caps.effective.to_ne_bytes());
            out[4..8].copy_from_slice(&caps.permitted.to_ne_bytes());
            copyout_owned(runtime, pid, data, &out[..bytes])?;
        }
    } else {
        if target != 0 && target as Word != namespace.local(pid) { return Err(EPERM); }
        read_target_memory(runtime, pid, data, bytes)?;
        let requested =
            unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, bytes) };
        if requested[8..].iter().any(|byte| *byte != 0) { return Err(EPERM); }
        let effective = u32::from_ne_bytes(requested[..4].try_into().unwrap());
        let permitted = u32::from_ne_bytes(requested[4..8].try_into().unwrap());
        runtime.managed_process_mut(pid).ok_or(ESRCH)?.rootfs.ns_caps =
            caps.restrict(effective, permitted).ok_or(EPERM)?;
    }
    Ok(0)
}
