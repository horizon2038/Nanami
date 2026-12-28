//! Fixed backing credentials and task-local Linux namespace rights.
//! Neither Linux capset nor the guest UID grants native authority.
use super::guest_memory::copyout_owned;
use super::*;

pub(super) fn getgroups(size: Word) -> Result<Word, i32> {
    if (size as i32) < 0 {
        return Err(EINVAL);
    }
    Ok(0)
}

pub(super) fn setgroups(size: Word) -> Result<Word, i32> {
    if size as u32 != 0 {
        return Err(EPERM);
    }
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
    let version = unsafe { core::ptr::read_unaligned(runtime.posix_shm as *const u32) };
    let target = unsafe { core::ptr::read_unaligned((runtime.posix_shm + 4) as *const i32) };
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
            unsafe { core::slice::from_raw_parts(runtime.posix_shm as *const u8, bytes) };
        if requested[8..].iter().any(|byte| *byte != 0) { return Err(EPERM); }
        let effective = u32::from_ne_bytes(requested[..4].try_into().unwrap());
        let permitted = u32::from_ne_bytes(requested[4..8].try_into().unwrap());
        runtime.managed_process_mut(pid).ok_or(ESRCH)?.rootfs.ns_caps =
            caps.restrict(effective, permitted).ok_or(EPERM)?;
    }
    Ok(0)
}
