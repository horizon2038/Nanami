//! Translate only at the Linux boundary. Child wait queues, the UtD
//! receiver, Alpha, and process references always carry the native number.
use super::*;
use crate::common::context::PidNamespace;

pub(super) const CLONE_NEWPID: Word = 0x2000_0000;

fn of(runtime: &Runtime, pid: Word) -> Result<PidNamespace, i32> {
    Ok(runtime.managed_process(pid).ok_or(ESRCH)?.rootfs.pid_namespace)
}

pub(super) fn tid(runtime: &Runtime, pid: Word) -> Result<Word, i32> {
    Ok(of(runtime, pid)?.local(pid))
}

pub(super) fn tgid(runtime: &Runtime, pid: Word) -> Result<Word, i32> {
    let task = runtime.managed_process(pid).ok_or(ESRCH)?;
    Ok(task.rootfs.pid_namespace.local(task.tgid))
}

pub(super) fn ppid(runtime: &Runtime, pid: Word) -> Result<Word, i32> {
    let task = runtime.managed_process(pid).ok_or(ESRCH)?;
    if task.rootfs.pid_namespace.init == 0 { return Ok(task.parent_pid.max(1)); }
    Ok(visible(runtime, pid, task.parent_pid))
}

pub(super) fn visible(runtime: &Runtime, caller: Word, target: Word) -> Word {
    let Ok(ns) = of(runtime, caller) else { return 0; };
    if ns.init == 0 { return target; }
    let Ok(other) = of(runtime, target) else { return 0; };
    if ns.contains(other, |id| of(runtime, id).ok()) { ns.local(target) } else { 0 }
}

pub(super) fn resolve(runtime: &Runtime, caller: Word, id: Word) -> Result<Word, i32> {
    if id == 0 { return Ok(0); }
    let ns = of(runtime, caller)?;
    if ns.init == 0 { return Ok(id); }
    let native = ns.native(id).ok_or(ESRCH)?;
    let target = of(runtime, native)?;
    if !ns.contains(target, |id| of(runtime, id).ok()) { return Err(ESRCH); }
    Ok(native)
}

// The remaining dispatch and all parked operations bind to native IDs.
// Never run a saved syscall through a second translation on wakeup.
pub(super) fn translate(
    runtime: &Runtime, pid: Word, context: &mut LinuxSyscallContext,
) -> Result<(), i32> {
    let args = &mut context.args;
    let resolve = |id| resolve(runtime, pid, id);
    match context.number {
        SYS_KILL => {
            let target = args[0] as i32;
            args[0] = if target > 0 {
                resolve(target as Word)?
            } else if target < -1 {
                (-(resolve(target.unsigned_abs() as Word)? as isize)) as Word
            } else {
                target as isize as Word
            };
        }
        SYS_TKILL | SYS_TGKILL | SYS_RT_SIGQUEUEINFO => {
            if args[0] as i32 <= 0 { return Err(EINVAL); }
            args[0] = resolve(args[0] as u32 as Word)?;
            if context.number == SYS_TGKILL {
                if args[1] as i32 <= 0 { return Err(EINVAL); }
                args[1] = resolve(args[1] as u32 as Word)?;
            }
        }
        SYS_SETPGID => {
            args[0] = resolve(args[0])?;
            args[1] = resolve(args[1])?;
        }
        SYS_GETPRIORITY | SYS_SETPRIORITY if args[0] as u32 <= 1 => {
            args[1] = resolve(args[1] as u32 as Word)?;
        }
        SYS_PIDFD_OPEN | SYS_GETPGID | SYS_GETSID | SYS_PRLIMIT64 | SYS_GET_ROBUST_LIST
        | SYS_SCHED_GETAFFINITY | SYS_SCHED_SETPARAM | SYS_SCHED_GETPARAM
        | SYS_SCHED_SETSCHEDULER | SYS_SCHED_GETSCHEDULER => {
            if args[0] as i32 > 0 { args[0] = resolve(args[0] as u32 as Word)?; }
        }
        _ => {}
    }
    Ok(())
}

// Namespace init ignores signals without an installed handler from its
// members. Ancestors may still force SIGKILL/SIGSTOP. Synchronous faults
// never pass through this user-originated signal path.
pub(super) fn accepts(runtime: &Runtime, sender: Word, target: Word, signal: Word) -> bool {
    use crate::common::signals::{SIG_DFL, SIGKILL, SIGSTOP};
    let Some(task) = runtime.managed_process(target) else { return false; };
    let ns = task.rootfs.pid_namespace;
    if ns.init != task.tgid { return true; }
    if matches!(signal, SIGKILL | SIGSTOP) && of(runtime, sender).is_ok_and(|s| s != ns) {
        return true;
    }
    task.signals().is_some_and(|state| state.action(signal).handler != SIG_DFL)
}
