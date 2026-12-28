use super::{
    map_unit, map_word, posix, read_register_value, write_guest_u32s, write_guest_u64,
    write_register_value, IdentityField, LinuxSyscallContext,
    Runtime, Word, ARCH_GET_FS, ARCH_SET_FS, EFAULT, EINVAL, EIO, ESRCH, REG_FS_BASE,
    SYS_PRLIMIT64,
};

pub(super) fn sys_uname(runtime: &mut Runtime, pid: Word, user_buffer: Word) -> Result<Word, i32> {
    if user_buffer == 0 {
        return Err(EFAULT);
    }
    super::copyout_owned(runtime, pid, user_buffer, &super::fixed_abi::UTS)?;
    Ok(0)
}

pub(super) fn sys_arch_prctl(
    runtime: &mut Runtime,
    pid: Word,
    code: Word,
    value: Word,
) -> Result<Word, i32> {
    match code {
        ARCH_SET_FS => {
            let pcb = runtime
                .managed_process(pid)
                .map(|process| process.pcb)
                .ok_or(ESRCH)?;
            write_register_value(pcb, REG_FS_BASE, value).map_err(|_| EIO)?;
            if !runtime.set_fs_base(pid, value) {
                return Err(ESRCH);
            }
            Ok(0)
        }
        ARCH_GET_FS => {
            let pcb = runtime
                .managed_process(pid)
                .map(|process| process.pcb)
                .ok_or(ESRCH)?;
            let fs_base = read_register_value(pcb, REG_FS_BASE).unwrap_or_else(|_| {
                runtime
                    .managed_process(pid)
                    .map(|process| process.fs_base)
                    .unwrap_or(0)
            });
            write_guest_u64(runtime, pid, value, fs_base)?;
            Ok(0)
        }
        _ => Err(EINVAL),
    }
}

pub(super) fn sys_getrlimit(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Result<Word, i32> {
    const RLIMIT_DATA: Word = 2;
    const RLIMIT_STACK: Word = 3;
    const RLIMIT_NOFILE: Word = 7;
    const RLIMIT_COUNT: Word = 16;
    let task = runtime.managed_process(pid).ok_or(ESRCH)?;
    let (tgid, nofile, data_limit) = (task.tgid, task.nofile, task.data_limit);
    let (resource, update, out) = if context.number == SYS_PRLIMIT64 {
        let target = context.args[0];
        if target != 0 && target != pid && target != tgid
            && !runtime.managed_process(target).is_some_and(|other| other.tgid == tgid)
        {
            return Err(ESRCH);
        }
        (context.args[1], context.args[2], context.args[3])
    } else if context.args[1] == 0 {
        return Err(EFAULT);
    } else if context.number == super::SYS_SETRLIMIT {
        (context.args[0], context.args[1], 0)
    } else {
        (context.args[0], 0, context.args[1])
    };
    if resource >= RLIMIT_COUNT {
        return Err(EINVAL);
    }
    let old = match resource {
        RLIMIT_DATA => data_limit,
        RLIMIT_STACK => [super::LINUX_STACK_BYTES; 2],
        RLIMIT_NOFILE => nofile,
        _ => [Word::MAX; 2],
    };
    if update != 0 {
        let new = super::read_guest_words::<2>(runtime, pid, update)?;
        if new[0] > new[1] { return Err(EINVAL); }
        if matches!(resource, RLIMIT_NOFILE | RLIMIT_DATA) {
            // No guest authority to raise a hard limit. Linux associates
            // limits with the thread group, independently of CLONE_FILES.
            if new[1] > old[1] { return Err(super::EPERM); }
            for peer in &mut runtime.managed {
                if peer.pid != 0 && peer.tgid == tgid {
                    if resource == RLIMIT_DATA {
                        peer.data_limit = new;
                    } else {
                        peer.nofile = new;
                    }
                }
            }
        } else if new != old {
            return Err(super::EOPNOTSUPP);
        }
    }
    if out == 0 {
        return Ok(0);
    }
    super::write_guest_words(runtime, pid, out, old)?;
    Ok(0)
}

pub(super) fn sys_getresid(
    runtime: &mut Runtime,
    pid: Word,
    real_ptr: Word,
    effective_ptr: Word,
    saved_ptr: Word,
    is_user: bool,
) -> Result<Word, i32> {
    let id = if is_user {
        map_word(super::identity::visible_for(runtime, pid, IdentityField::RealUser))?
    } else {
        map_word(super::identity::visible_for(runtime, pid, IdentityField::RealGroup))?
    } as u32;
    write_guest_u32s(runtime, pid, [real_ptr, effective_ptr, saved_ptr], [id; 3])?;
    Ok(0)
}

pub(super) fn sys_getpgid(
    runtime: &Runtime,
    current_pid: Word,
    target_pid: Word,
) -> Result<Word, i32> {
    runtime
        .process_group(current_pid, target_pid)
        .map(|id| super::pid_namespace::visible(runtime, current_pid, id))
        .map_err(super::job_control::errno)
}

pub(super) fn sys_kill(
    runtime: &mut Runtime,
    current_pid: Word,
    target_pid: Word,
    signal: Word,
) -> Result<Word, i32> {
    if signal > super::LINUX_NSIG {
        return Err(EINVAL);
    }
    if target_pid == 0 || (target_pid as isize) < 0 {
        let current = runtime.managed_process(current_pid).ok_or(ESRCH)?;
        let domain = current.rootfs.leader;
        let group = if target_pid == 0 {
            Some(current.job.group)
        } else if target_pid == Word::MAX {
            None
        } else {
            Some((target_pid as isize).checked_neg().ok_or(ESRCH)? as Word)
        };
        let mut targets = [0; crate::abi::ALTER_MANAGED_PROCESS_MAX];
        let mut count = 0;
        let mut signal_current = false;
        for process in &runtime.managed {
            if process.pid != 0
                && process.pid == process.tgid
                && !process.exited
                && process.rootfs.leader == domain
                && super::pid_namespace::visible(runtime, current_pid, process.pid) != 0
                && group.is_none_or(|group| process.job.group == group)
                && (target_pid != Word::MAX || process.pid != current_pid)
            {
                if process.pid == current_pid {
                    signal_current = true;
                } else {
                    targets[count] = process.pid;
                    count += 1;
                }
            }
        }
        // A self-termination may wake a parent that immediately reaps the
        // caller's record. Finish selecting/delivering to the other members first.
        if signal_current {
            targets[count] = current_pid;
            count += 1;
        }
        if count == 0 {
            return Err(ESRCH);
        }
        if signal != 0 && super::diagnostics::verbose(current) {
            nanami_runtime::println!(
                "[alter/linux] group signal={} sender={} image={:?} target={} selected={}",
                signal, current_pid, super::diagnostics::image(current), target_pid as isize, count
            );
        }
        for &target in &targets[..count] {
            sys_kill(runtime, current_pid, target, signal)?;
        }
        return Ok(0);
    }
    let leader = runtime
        .managed_process(current_pid)
        .ok_or(ESRCH)?
        .rootfs
        .leader;
    if leader != 0
        || runtime
            .managed_process(target_pid)
            .is_some_and(|p| p.rootfs.leader != 0)
    {
        let target = runtime.managed_process(target_pid).ok_or(ESRCH)?;
        if target.rootfs.leader != leader
            || super::pid_namespace::visible(runtime, current_pid, target_pid) == 0
        {
            return Err(ESRCH);
        }
    }
    if signal == 0 {
        return if runtime.managed_process(target_pid).is_some() {
            Ok(0)
        } else {
            Err(ESRCH)
        };
    }
    if runtime.managed_process(target_pid).is_some() {
        if !super::pid_namespace::accepts(runtime, current_pid, target_pid, signal) {
            return Ok(0);
        }
        let sender = super::pid_namespace::visible(runtime, target_pid, runtime.thread_group(current_pid));
        super::signals_runtime::queue_group(
            runtime,
            target_pid,
            crate::common::signals::Info::new(signal, 0, sender),
        )?;
        return Ok(0);
    }
    map_unit(posix::posix_kill(runtime.posix_port, target_pid, signal), 0)
}
