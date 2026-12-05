//! Stable task references: Alpha's PIDs increase monotonically and never wrap.
//! Polling observes process exit; reaping keeps the open description alive.
use super::*;
use crate::state::poll_objects::{Object, PidFd};

pub(super) fn open(
    runtime: &mut Runtime,
    caller: Word,
    pid: Word,
    flags: Word,
) -> Result<Word, i32> {
    let pid = pid as i32;
    if pid <= 0 || flags & !LINUX_O_NONBLOCK != 0 {
        return Err(EINVAL);
    }
    let process = runtime
        .visible_job_process(caller, pid as Word)
        .map_err(job_control::errno)?;
    if process.pid != process.tgid {
        return Err(EINVAL);
    }
    let exited = process.exited && !runtime.has_live_threads(process.pid);
    eventfd::allocate(
        runtime,
        caller,
        LinuxFileKind::PidFd,
        Object::PidFd(PidFd {
            pid: pid as Word,
            exited,
            reaped: false,
            nonblocking: flags & LINUX_O_NONBLOCK != 0,
        }),
        flags | LINUX_O_CLOEXEC,
    )
}
pub(super) fn get(runtime: &Runtime, file: LinuxFile) -> Result<PidFd, i32> {
    match runtime.poll_objects.get(file.resource) {
        Some(Object::PidFd(value)) if file.kind == LinuxFileKind::PidFd => Ok(*value),
        _ => Err(EBADF),
    }
}
pub(super) fn readiness(runtime: &mut Runtime, file: LinuxFile) -> Result<i16, i32> {
    let reference = get(runtime, file)?;
    let process = runtime.managed_process(reference.pid);
    let reaped = process.is_none();
    let exited = reaped
        || process.is_some_and(|process| process.exited && !runtime.has_live_threads(process.pid));
    if let Some(Object::PidFd(value)) = runtime.poll_objects.get_mut(file.resource) {
        value.exited |= exited;
        value.reaped |= reaped;
        return Ok(if value.exited {
            LINUX_POLLIN | if value.reaped { LINUX_POLLHUP } else { 0 }
        } else {
            0
        });
    }
    Err(EBADF)
}
pub(super) fn notify_exit(runtime: &mut Runtime, pid: Word) {
    for reference in runtime.poll_objects.pidfds_mut() {
        if reference.pid == pid {
            reference.exited = true;
        }
    }
    runtime.readiness_changes |= crate::state::readiness::READY_OBJECT;
}
pub(super) fn send_signal(
    runtime: &mut Runtime,
    caller: Word,
    args: [Word; 6],
) -> Result<Word, i32> {
    if args[3] != 0 {
        return Err(EINVAL);
    }
    if args[2] != 0 {
        return Err(EOPNOTSUPP);
    }
    let file = runtime.linux_file(caller, args[0]).ok_or(EBADF)?;
    let reference = get(runtime, file)?;
    if reference.exited || runtime.managed_process(reference.pid).is_none() {
        return Err(ESRCH);
    }
    super::sys_kill(runtime, caller, reference.pid, args[1])
}
