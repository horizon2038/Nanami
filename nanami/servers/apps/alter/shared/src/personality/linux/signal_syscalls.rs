use super::*;
use crate::common::signals::{self, Action, AltStack, Info, SS_ONSTACK};

pub(super) fn sys_rt_sigaction(
    runtime: &mut Runtime,
    pid: Word,
    signal: Word,
    act: Word,
    oldact: Word,
    size: Word,
) -> Result<Word, i32> {
    if signal == 0 || signal > 64 || size != 8 {
        return Err(EINVAL);
    }
    let new = if act != 0 {
        if signal == signals::SIGKILL || signal == signals::SIGSTOP {
            return Err(EINVAL);
        }
        let [handler, flags, restorer, mask] = read_guest_words(runtime, pid, act)?;
        Some(Action { handler, flags, restorer, mask: signals::blockable(mask as u64) })
    } else {
        None
    };
    let process = runtime.managed_process(pid).ok_or(ESRCH)?;
    let old = process
        .signals()
        .map_or(Action::default(), |state| state.action(signal));
    if oldact != 0 {
        write_guest_words(runtime, pid, oldact, [old.handler, old.flags, old.restorer, old.mask as Word])?;
    }
    if let Some(action) = new {
        let state = runtime.managed_process_mut(pid).ok_or(ESRCH)?.signals_mut();
        state.set_action(signal, action);
        if action.handler == signals::SIG_IGN
            || (action.handler == signals::SIG_DFL && signals::default_ignored(signal))
        {
            state.discard(signal);
        }
        if !state.posix_timers.borrow().entries.is_empty() {
            arm_clock_timer(runtime)?;
        }
    }
    Ok(0)
}

pub(super) fn sys_rt_sigprocmask(
    runtime: &mut Runtime,
    pid: Word,
    how: Word,
    set: Word,
    oldset: Word,
    size: Word,
) -> Result<Word, i32> {
    if size != 8 || (set != 0 && how > 2) {
        return Err(EINVAL);
    }
    let new = if set != 0 {
        let [bits] = read_guest_words(runtime, pid, set)?;
        Some(signals::blockable(bits as u64))
    } else {
        None
    };
    let old = runtime
        .managed_process(pid)
        .ok_or(ESRCH)?
        .signals()
        .map_or(0, |state| state.blocked);
    if oldset != 0 {
        write_guest_u64(runtime, pid, oldset, old as Word)?;
    }
    if let Some(new) = new {
        let state = runtime.managed_process_mut(pid).ok_or(ESRCH)?.signals_mut();
        state.blocked = match how {
            0 => old | new,
            1 => old & !new,
            _ => new,
        };
    }
    Ok(0)
}

pub(super) fn sys_rt_sigpending(
    runtime: &mut Runtime,
    pid: Word,
    set: Word,
    size: Word,
) -> Result<Word, i32> {
    if size != 8 {
        return Err(EINVAL);
    }
    let pending = runtime
        .managed_process(pid)
        .ok_or(ESRCH)?
        .signals()
        .map_or(0, |state| state.pending_mask() & state.blocked);
    write_guest_u64(runtime, pid, set, pending as Word)?;
    Ok(0)
}

pub(super) fn consume_wait(runtime: &mut Runtime, pid: Word, pointer: Word) -> Option<isize> {
    super::posix_timers::refresh_pending(runtime, pid);
    let state = runtime.managed_process_mut(pid)?.signals_mut();
    let mask = state.wait_mask?;
    let (info, group) = state.take_matching_record(mask)?;
    state.wait_mask = None;
    if info.timer_id().is_some() {
        let _ = arm_clock_timer(runtime);
    }
    if pointer != 0 {
        if super::copyout_owned(runtime, pid, pointer, &info.bytes).is_err() {
            runtime
                .managed_process_mut(pid)?
                .signals_mut()
                .restore_pending(info, group);
            if info.timer_id().is_some() {
                let _ = arm_clock_timer(runtime);
            }
            return Some(-(EFAULT as isize));
        }
    }
    Some(info.signal() as isize)
}

pub(super) fn sys_rt_sigtimedwait(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> EmulationAction {
    let result = (|| {
        if context.args[3] != 8 {
            return Err(EINVAL);
        }
        let [bits] = read_guest_words(runtime, pid, context.args[0])?;
        let mask = signals::blockable(bits as u64);
        runtime
            .managed_process_mut(pid)
            .ok_or(ESRCH)?
            .signals_mut()
            .wait_mask = Some(mask);
        if let Some(value) = consume_wait(runtime, pid, context.args[1]) {
            return Ok(EmulationAction::Return(value));
        }
        if context.args[2] != 0 {
            let Some(deadline) = clocks::sleep_deadline(runtime, pid, context.args[2], 1, false)?
            else {
                return Err(EAGAIN);
            };
            if let Err(errno) = clocks::park_sleep(runtime, pid, context, deadline) {
                runtime.cancel_signal_wait(pid);
                return Err(errno);
            }
        }
        runtime.park_signal_waiter(pid, Word::MAX, context);
        Ok(EmulationAction::Park)
    })();
    match result {
        Ok(action) => action,
        Err(errno) => {
            if let Some(process) = runtime.managed_process_mut(pid) {
                process.signals_mut().wait_mask = None;
            }
            EmulationAction::Return(-(errno as isize))
        }
    }
}

pub(super) fn sys_sigaltstack(
    runtime: &mut Runtime,
    pid: Word,
    new: Word,
    old: Word,
) -> Result<Word, i32> {
    let process = runtime.managed_process(pid).ok_or(ESRCH)?;
    let pcb = process.pcb;
    let stack = process
        .signals()
        .map_or(AltStack::DISABLED, |state| state.altstack);
    let sp = crate::process::read_register_value(pcb, crate::process::REG_RSP).map_err(|_| EIO)?;
    let onstack = stack.contains(sp);
    let proposed = if new != 0 {
        let bytes = read_guest_bytes::<24>(runtime, pid, new)?;
        let mut proposed = signal_frame::get_stack(&bytes, 0);
        if onstack {
            return Err(EPERM);
        }
        if proposed.flags & !(signals::SS_DISABLE | signals::SS_AUTODISARM) != 0 {
            return Err(EINVAL);
        }
        if proposed.flags & signals::SS_DISABLE != 0 {
            proposed = AltStack::DISABLED;
        } else {
            if proposed.size < signal_frame::MINSIGSTKSZ {
                return Err(ENOMEM);
            }
            if proposed
                .sp
                .checked_add(proposed.size)
                .is_none_or(|end| !signal_frame::user_address(end))
            {
                return Err(EINVAL);
            }
        }
        Some(proposed)
    } else {
        None
    };
    if old != 0 {
        let mut reported = stack;
        if onstack {
            reported.flags |= SS_ONSTACK;
        }
        let mut bytes = [0u8; 24];
        signal_frame::put_stack(&mut bytes, 0, reported);
        copyout_owned(runtime, pid, old, &bytes)?;
    }
    if let Some(stack) = proposed {
        runtime
            .managed_process_mut(pid)
            .ok_or(ESRCH)?
            .signals_mut()
            .altstack = stack;
    }
    Ok(0)
}

pub(super) fn sys_rt_sigsuspend(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> EmulationAction {
    let result = (|| {
        if context.args[1] != 8 {
            return Err(EINVAL);
        }
        let [bits] = read_guest_words(runtime, pid, context.args[0])?;
        let mask = signals::blockable(bits as u64);
        let state = runtime.managed_process_mut(pid).ok_or(ESRCH)?.signals_mut();
        state.suspend_mask = Some(state.blocked);
        state.blocked = mask;
        runtime.park_signal_waiter(pid, Word::MAX, context);
        Ok(())
    })();
    match result {
        Ok(()) => EmulationAction::Park,
        Err(errno) => EmulationAction::Return(-(errno as isize)),
    }
}

pub(super) fn sys_tgkill(
    runtime: &mut Runtime,
    caller: Word,
    tgid: Word,
    tid: Word,
    signal: Word,
    queued: Option<Word>,
) -> Result<Word, i32> {
    // rt_tgsigqueueinfo reads siginfo even for a signal-zero probe.
    let info = queued.map(|ptr| queued_info(runtime, caller, tid, signal, ptr)).transpose()?;
    if (tgid as isize) <= 0 || (tid as isize) <= 0 || signal > 64 {
        return Err(EINVAL);
    }
    if runtime.thread_group(tid) != tgid {
        return Err(ESRCH);
    }
    sys_kill(runtime, caller, tid, 0)?;
    if signal != 0 && pid_namespace::accepts(runtime, caller, tid, signal) {
        let info = info.unwrap_or_else(|| {
            let sender = pid_namespace::visible(runtime, tid, runtime.thread_group(caller));
            Info::new(signal, -6, sender)
        });
        signals_runtime::queue(runtime, tid, info)?;
    }
    Ok(0)
}

fn queued_info(
    runtime: &mut Runtime,
    caller: Word,
    target: Word,
    signal: Word,
    address: Word,
) -> Result<Info, i32> {
    let mut info = Info { bytes: read_guest_bytes(runtime, caller, address)? };
    let code = i32::from_le_bytes(info.bytes[8..12].try_into().unwrap());
    // A handler can re-raise its original fault on the calling thread.
    // Compare translated task IDs, even for two threads in the same group.
    if caller != target && (code >= 0 || code == -6 /* SI_TKILL */) {
        return Err(EPERM);
    }
    info.bytes[..4].copy_from_slice(&(signal as u32).to_le_bytes());
    Ok(info)
}

pub(super) fn sys_sigqueue(
    runtime: &mut Runtime,
    caller: Word,
    target: Word,
    signal: Word,
    info: Word,
) -> Result<Word, i32> {
    if signal == 0 || signal > 64 {
        return Err(EINVAL);
    }
    sys_kill(runtime, caller, target, 0)?;
    let info = queued_info(runtime, caller, target, signal, info)?;
    if pid_namespace::accepts(runtime, caller, target, signal) {
        signals_runtime::queue_group(runtime, target, info)?;
    }
    Ok(0)
}
