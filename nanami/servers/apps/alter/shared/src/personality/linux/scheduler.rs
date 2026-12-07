//! Linux's normal scheduling policy. Real-time authority is not inferred from
//! the guest UID, and unsupported policies must not report successful changes.
use super::*;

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
        return match args[0] as i32 {
            0 | 3 | 5 | 6 => Ok(0), // OTHER, BATCH, IDLE, DEADLINE
            1 | 2 => Ok(if context.number == SYS_SCHED_GET_PRIORITY_MAX {
                99
            } else {
                1
            }),
            _ => Err(EINVAL),
        };
    }
    target(runtime, caller, args[0])?;
    match context.number {
        SYS_SCHED_GETSCHEDULER => Ok(0), // All supported tasks use SCHED_OTHER.
        SYS_SCHED_GETPARAM => {
            copyout_owned(runtime, caller, args[1], &0i32.to_le_bytes())?;
            Ok(0)
        }
        SYS_SCHED_SETPARAM | SYS_SCHED_SETSCHEDULER => {
            let (policy, pointer) = if context.number == SYS_SCHED_SETPARAM {
                (0, args[1])
            } else {
                (args[1] as i32, args[2])
            };
            read_target_memory(runtime, caller, pointer, 4)?;
            let priority = unsafe { core::ptr::read_unaligned(runtime.posix_shm as *const i32) };
            match policy {
                0 if priority == 0 => Ok(0),
                1 | 2 if (1..=99).contains(&priority) => Err(EPERM),
                3 | 5 if priority == 0 => Err(EOPNOTSUPP),
                _ => Err(EINVAL),
            }
        }
        _ => Err(EINVAL),
    }
}
