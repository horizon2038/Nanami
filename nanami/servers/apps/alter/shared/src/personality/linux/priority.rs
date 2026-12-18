//! Nice policy belongs to Alter, not the kernel. The native priority classes
//! approximate nice weights; Linux capabilities never confer A9N authority.
use super::*;

pub(super) fn native(nice: i32) -> Word {
    LINUX_TASK_PRIORITY
        .saturating_sub(nice.clamp(0, 19) as Word * LINUX_TASK_PRIORITY / 20)
        .max(1)
}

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
            targets.push((process.pid, process.pcb, process.job.nice));
        }
    }
    if targets.is_empty() {
        return Err(ESRCH);
    }
    if context.number == SYS_GETPRIORITY {
        return Ok((20 - targets.iter().map(|target| target.2).min().ok_or(ESRCH)?) as Word);
    }
    let nice = (context.args[2] as i32).clamp(-20, 19);
    if targets.iter().any(|target| nice < target.2) {
        return Err(EACCES);
    } // No CAP_SYS_NICE.
    for (pid, pcb, _) in targets {
        let configuration = a9n_abi::capability_call::process_control_block::ConfigurationInfo::new(
            false, false, false, false, false, false, false, false, true, false,
        );
        a9n_abi::arch::process_control_block::configure(
            pcb,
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
        )
        .map_err(|_| EPERM)?;
        runtime.managed_process_mut(pid).ok_or(ESRCH)?.job.nice = nice;
    }
    Ok(0)
}
