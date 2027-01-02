//! Nice policy belongs to Alter, not the kernel. The native priority classes
//! approximate nice weights; Linux capabilities never confer A9N authority.
use super::*;

pub(super) use crate::state::native_priority as native;

pub(super) fn dispatch(
    runtime: &mut Runtime,
    caller: Word,
    context: LinuxSyscallContext,
) -> Result<Word, i32> {
    let which = context.args[0] as u32;
    let who = context.args[1] as u32 as Word;
    let current = runtime.managed_process(caller).ok_or(ESRCH)?;
    let domain = current.rootfs.leader;
    let group = current.job.group;
    if which > 2 {
        return Err(EINVAL);
    }
    let mut targets = alloc::vec::Vec::new();
    for process in &runtime.managed {
        if process.pid == 0 || process.exited || process.rootfs.leader != domain {
            continue;
        }
        let selected = match which {
            0 => process.pid == if who == 0 { caller } else { who },
            1 => process.job.group == if who == 0 { group } else { who },
            2 => who == 0, // The POSIX identity is fixed to UID 0.
            _ => false,
        };
        if selected && pid_namespace::visible(runtime, caller, process.pid) != 0 {
            targets.push((process.pid, process.job.nice));
        }
    }
    if targets.is_empty() {
        return Err(ESRCH);
    }
    if context.number == SYS_GETPRIORITY {
        return Ok((20 - targets.iter().map(|target| target.1).min().ok_or(ESRCH)?) as Word);
    }
    let nice = (context.args[2] as i32).clamp(-20, 19);
    if targets.iter().any(|target| nice < target.1) {
        return Err(EACCES);
    } // No CAP_SYS_NICE.
    for (pid, _) in targets {
        set_nice(runtime, pid, nice)?;
    }
    Ok(0)
}

/// The caller has checked the target domain. No guest may raise its priority.
pub(super) fn set_nice(runtime: &mut Runtime, pid: Word, nice: i32) -> Result<(), i32> {
    let process = runtime.managed_process(pid).ok_or(ESRCH)?;
    if nice < process.job.nice {
        return Err(EPERM);
    }
    if nice == process.job.nice {
        return Ok(());
    }
    // A different task can lower our priority while getpriority is local.
    // Hand back before either the native policy or the visible value changes.
    runtime.detach_local_receiver(pid).map_err(|_| EIO)?;
    let configuration = a9n_abi::capability_call::process_control_block::ConfigurationInfo::new(
        false, false, false, false, false, false, false, false, true, false, false,
    );
    a9n_abi::arch::process_control_block::configure(
        process.pcb,
        configuration,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        0,
        native(nice),
        0,
        false,
    )
    .map_err(|_| EPERM)?;
    runtime.note_guest_nice(pid, nice);
    Ok(())
}
