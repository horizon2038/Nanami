use super::*;

pub(super) fn sys_wait4(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> EmulationAction {
    // Sign-extend pid_t for both immediate and resumed group waits.
    let target = context.args[0] as i32 as Word;
    let options = context.args[2];
    if options & !(LINUX_WNOHANG | LINUX_WUNTRACED | LINUX_WCONTINUED) != 0 {
        return EmulationAction::Return(-(EINVAL as isize));
    }
    if let Some((child, status, exited)) = runtime.child_wait_event(
        pid,
        target,
        true,
        options & LINUX_WUNTRACED != 0,
        options & LINUX_WCONTINUED != 0,
    ) {
        let result = (|| {
            if context.args[1] != 0 {
                write_u32_to_target(runtime, pid, context.args[1], status)?;
            }
            if context.args[3] != 0 {
                // No execution counter is exposed by the existing Kernel ABI.
                copyout_owned(runtime, pid, context.args[3], &[0; 144])?;
            }
            if exited {
                nanami_runtime::request_process_reap(child).map_err(map_request_error)?;
                close_process_files(runtime, child);
                runtime.remove_process(child);
            } else {
                runtime
                    .managed_process_mut(child)
                    .ok_or(ESRCH)?
                    .signals_mut()
                    .child_event = None;
            }
            Ok(child)
        })();
        return EmulationAction::Return(result_to_linux_return(result));
    }
    if !runtime.has_child(pid, target) {
        return EmulationAction::Return(-(ECHILD as isize));
    }
    if options & LINUX_WNOHANG != 0 {
        return EmulationAction::Return(0);
    }
    if runtime.park_signal_waiter(pid, target, context) {
        EmulationAction::Park
    } else {
        EmulationAction::Return(-(ESRCH as isize))
    }
}

pub(super) fn sys_waitid(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
    parked_target: Option<Word>,
) -> EmulationAction {
    const EXITED: Word = 4;
    const NOWAIT: Word = 0x0100_0000;
    let options = context.args[3];
    let result = (|| {
        if options & !(LINUX_WNOHANG | LINUX_WUNTRACED | LINUX_WCONTINUED | EXITED | NOWAIT) != 0
            || options & (LINUX_WUNTRACED | LINUX_WCONTINUED | EXITED) == 0
        {
            return Err(EINVAL);
        }
        let mut nonblocking = false;
        // Alpha PIDs are never recycled. Once parked, keep the resolved
        // child even if a CLONE_FILES peer closes or replaces the pidfd.
        // P_PGID with id zero likewise binds the caller's group at entry.
        // Nonblocking misses have already returned before a wait can park.
        let target = match (parked_target, context.args[0] as u32) {
            (Some(target), _) => target,
            (None, 0) => Word::MAX,
            (None, 1) if context.args[1] as i32 > 0 => context.args[1] as u32 as Word,
            (None, 2) => {
                let group = if context.args[1] == 0 {
                    runtime.process_group(pid, 0).map_err(job_control::errno)?
                } else {
                    context.args[1] as u32 as Word
                };
                if group > i32::MAX as Word {
                    return Err(EINVAL);
                }
                (-(group as isize)) as Word
            }
            (None, 3) => {
                let file = runtime.linux_file(pid, context.args[1]).ok_or(EBADF)?;
                let reference = super::pidfd::get(runtime, file)?;
                if reference.reaped {
                    return Err(ECHILD);
                }
                nonblocking = reference.nonblocking;
                reference.pid
            }
            _ => return Err(EINVAL),
        };
        let event = runtime.child_wait_event(
            pid,
            target,
            options & EXITED != 0,
            options & LINUX_WUNTRACED != 0,
            options & LINUX_WCONTINUED != 0,
        );
        if let Some((child, status, exited)) = event {
            let (code, value) = if exited {
                if status & 0x7f == 0 {
                    (1, status >> 8)
                } else if status & 0x80 != 0 {
                    (3, status & 0x7f)
                } else {
                    (2, status & 0x7f)
                }
            } else if status == 0xffff {
                (6, 18)
            } else {
                (5, status >> 8)
            };
            let info = crate::common::signals::Info::child(child, code, value as Word);
            if context.args[2] != 0 {
                super::guest_memory::copyout_owned(runtime, pid, context.args[2], &info.bytes)?;
            }
            if context.args[4] != 0 {
                super::guest_memory::copyout_owned(runtime, pid, context.args[4], &[0; 144])?;
            }
            if options & NOWAIT == 0 {
                if exited {
                    nanami_runtime::request_process_reap(child).map_err(map_request_error)?;
                    close_process_files(runtime, child);
                    runtime.remove_process(child);
                } else {
                    runtime
                        .managed_process_mut(child)
                        .ok_or(ESRCH)?
                        .signals_mut()
                        .child_event = None;
                }
            }
            return Ok(EmulationAction::Return(0));
        }
        if !runtime.has_child(pid, target) {
            return Err(ECHILD);
        }
        if options & LINUX_WNOHANG != 0 {
            if context.args[2] != 0 {
                super::guest_memory::copyout_owned(runtime, pid, context.args[2], &[0; 128])?;
            }
            return Ok(EmulationAction::Return(0));
        }
        if nonblocking {
            return Err(EAGAIN);
        }
        if !runtime.park_signal_waiter(pid, target, context) {
            return Err(ESRCH);
        }
        Ok(EmulationAction::Park)
    })();
    result.unwrap_or_else(|errno| EmulationAction::Return(-(errno as isize)))
}

pub fn wake_waiter_for_child(runtime: &mut Runtime, child_pid: Word) {
    wake_child(runtime, child_pid, false);
}

pub(super) fn wake_vfork_waiter(runtime: &mut Runtime, child_pid: Word) {
    wake_child(runtime, child_pid, true);
}

fn wake_child(runtime: &mut Runtime, child_pid: Word, vfork_only: bool) {
    let Some(child) = runtime.managed_process(child_pid).copied() else {
        return;
    };
    // Release the exact vfork caller before a competing wait4 can reap the
    // child. An unrelated waiter in the same thread group must not hide it.
    for vfork in [true, false] {
        if vfork_only && !vfork {
            break;
        }
        for index in 0..runtime.managed.len() {
            let parent = runtime.managed[index];
            if parent.pid == 0
                || parent.tgid != child.parent_pid
                || !parent.signal_waiting
                || parent.signal_stopped()
                || super::vfork_wait::is_vfork_wait(parent.signal_context) != vfork
            {
                continue;
            }
            let (pid, pcb, context) = (parent.pid, parent.pcb, parent.signal_context);
            let value = if vfork {
                if parent.signal_wait_target != child_pid || !(child.exited || child.job.executed) {
                    continue;
                }
                child_pid as isize
            } else if context.number == SYS_WAIT4 || context.number == SYS_WAITID {
                let action = if context.number == SYS_WAIT4 {
                    sys_wait4(runtime, pid, context)
                } else {
                    sys_waitid(runtime, pid, context, Some(parent.signal_wait_target))
                };
                match action {
                    EmulationAction::Return(value) => value,
                    _ => continue,
                }
            } else {
                continue;
            };
            if let Some(parent) = runtime.managed_process_mut(pid) {
                parent.signal_waiting = false;
                parent.signal_context = LinuxSyscallContext::EMPTY;
            }
            if write_syscall_return(pcb, context, value).is_ok() {
                #[cfg(all(target_arch = "x86_64", target_os = "none"))]
                if runtime.loader_placement && vfork && pid == child.parent_pid && !child.exited {
                    if let Some(task) = runtime.managed_process_mut(child_pid) {
                        task.burst.after_vfork_exec();
                    }
                }
                let _ = a9n_abi::arch::process_control_block::resume(pcb);
            }
        }
    }
}
