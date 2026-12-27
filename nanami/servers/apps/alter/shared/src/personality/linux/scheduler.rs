//! Linux's normal scheduling policy. Real-time authority is not inferred from
//! the guest UID, and unsupported policies must not report successful changes.
use super::*;

#[path = "priority_bound.rs"]
mod bounds;
pub(super) use bounds::priority_bound;

const ATTR_V0: Word = 48;
const ATTR_V1: Word = 56;
const RESET_ON_FORK: Word = 0x01;
const POLICY_RESET_ON_FORK: u32 = 0x40000000;
const KEEP_POLICY: Word = 0x08;
const KEEP_PARAMS: Word = 0x10;
const UTIL_CLAMP: Word = 0x60;

fn target(runtime: &Runtime, caller: Word, requested: Word) -> Result<Word, i32> {
    let requested = requested as i32;
    if requested < 0 {
        return Err(EINVAL);
    }
    let pid = if requested == 0 {
        caller
    } else {
        requested as Word
    };
    let domain = runtime.managed_process(caller).ok_or(ESRCH)?.rootfs.leader;
    runtime
        .managed_process(pid)
        .filter(|process| !process.exited && process.rootfs.leader == domain)
        .ok_or(ESRCH)?;
    Ok(pid)
}

pub(super) fn dispatch(
    runtime: &mut Runtime,
    caller: Word,
    context: LinuxSyscallContext,
) -> Result<Word, i32> {
    let args = context.args;
    if matches!(
        context.number,
        SYS_SCHED_GET_PRIORITY_MAX | SYS_SCHED_GET_PRIORITY_MIN
    ) {
        return priority_bound(args[0] as i32, context.number == SYS_SCHED_GET_PRIORITY_MAX).ok_or(EINVAL);
    }
    let pid = target(runtime, caller, args[0])?;
    match context.number {
        SYS_SCHED_GETATTR => {
            let bytes = args[2] as u32 as Word;
            if args[1] == 0 || !(ATTR_V0..=LINUX_PAGE_SIZE).contains(&bytes) || args[3] as u32 != 0 {
                return Err(EINVAL);
            }
            let size = bytes.min(ATTR_V1);
            let process = runtime.managed_process(pid).ok_or(ESRCH)?;
            // SCHED_OTHER, no deadline or utilization clamps.
            let mut attr = [0; ATTR_V1];
            attr[..4].copy_from_slice(&(size as u32).to_ne_bytes());
            attr[8..16].copy_from_slice(&(process.reset_on_fork as u64).to_ne_bytes());
            attr[16..20].copy_from_slice(&process.job.nice.to_ne_bytes());
            copyout_owned(runtime, caller, args[1], &attr[..size])?;
            Ok(0)
        }
        SYS_SCHED_SETATTR => {
            if args[1] == 0 || args[2] as u32 != 0 {
                return Err(EINVAL);
            }
            set_attr(runtime, caller, pid, args[1])
        }
        SYS_SCHED_GETSCHEDULER => {
            let reset = runtime.managed_process(pid).ok_or(ESRCH)?.reset_on_fork;
            Ok(if reset { POLICY_RESET_ON_FORK as Word } else { 0 })
        }
        SYS_SCHED_GETPARAM => {
            copyout_owned(runtime, caller, args[1], &fixed_abi::NORMAL_PRIORITY.to_ne_bytes())?;
            Ok(0)
        }
        SYS_SCHED_SETPARAM | SYS_SCHED_SETSCHEDULER => {
            let (policy, pointer, flags) = if context.number == SYS_SCHED_SETPARAM {
                (0, args[1], KEEP_POLICY)
            } else {
                let raw = args[1] as u32;
                (raw & !POLICY_RESET_ON_FORK, args[2], Word::from(raw & POLICY_RESET_ON_FORK != 0))
            };
            read_target_memory(runtime, caller, pointer, 4)?;
            let priority = read_shm_u32(runtime, 0);
            apply(runtime, pid, policy, priority, flags, None)
        }
        _ => Err(EINVAL),
    }
}

fn set_attr(runtime: &mut Runtime, caller: Word, pid: Word, pointer: Word) -> Result<Word, i32> {
    read_target_memory(runtime, caller, pointer, 4)?;
    let size = match read_shm_u32(runtime, 0) {
        0 => ATTR_V0,
        n => n as Word,
    };
    // Use the validated size for both the copy and parsing, even if another
    // thread races the initial size probe. Unknown extension bytes must be zero.
    let supported = if (ATTR_V0..=LINUX_PAGE_SIZE).contains(&size) {
        read_target_memory(runtime, caller, pointer, size)?;
        let attr = unsafe { core::slice::from_raw_parts(runtime.posix_shm as *const u8, size) };
        attr.iter().skip(ATTR_V1).all(|&byte| byte == 0)
    } else {
        false
    };
    if !supported {
        copyout_owned(runtime, caller, pointer, &(ATTR_V1 as u32).to_ne_bytes())?;
        return Err(E2BIG);
    }

    let flags = read_shm_u64(runtime, 8);
    if flags & !0x7f != 0 || (flags & UTIL_CLAMP != 0 && size < ATTR_V1) {
        return Err(EINVAL);
    }
    if flags & !(RESET_ON_FORK | KEEP_POLICY | KEEP_PARAMS) != 0 {
        return Err(EOPNOTSUPP);
    }
    let policy = if flags & KEEP_POLICY != 0 { 0 } else { read_shm_u32(runtime, 4) };
    let priority = read_shm_u32(runtime, 20);
    let nice = (flags & KEEP_PARAMS == 0).then(|| (read_shm_u32(runtime, 16) as i32).clamp(-20, 19));
    apply(runtime, pid, policy, priority, flags, nice)
}

fn apply(
    runtime: &mut Runtime, pid: Word, policy: u32, priority: u32, flags: Word, nice: Option<i32>,
) -> Result<Word, i32> {
    match policy {
        0 if priority == 0 => {}
        1 | 2 if (1..=99).contains(&priority) => return Err(EPERM),
        3 | 5 | 6 if priority == 0 => return Err(EOPNOTSUPP),
        _ => return Err(EINVAL),
    }
    let previous = runtime.managed_process(pid).ok_or(ESRCH)?.reset_on_fork;
    let reset = if flags & KEEP_POLICY != 0 { previous } else { flags & RESET_ON_FORK != 0 };
    if previous && !reset {
        return Err(EPERM);
    }
    if let Some(nice) = nice {
        priority::set_nice(runtime, pid, nice)?;
    }
    // No task may acquire negative nice or a real-time policy, so clearing
    // the flag on task installation is the only required child adjustment.
    runtime.managed_process_mut(pid).ok_or(ESRCH)?.reset_on_fork = reset;
    Ok(0)
}
