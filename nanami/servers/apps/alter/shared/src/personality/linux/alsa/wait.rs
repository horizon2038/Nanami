//! Park full writes and drains on Alter's shared readiness timer. Never
//! block the supervisor in an audio-service call waiting for DMA progress.
use super::*;
use crate::state::readiness::{PollFd, ReadinessWait, READY_OBJECT, READY_TIMER};

const SOURCES: Word = READY_OBJECT | READY_TIMER;

pub(in super::super) fn is_audio_io(r: &Runtime, pid: Word, context: LinuxSyscallContext) -> bool {
    matches!(context.number, SYS_IOCTL | SYS_WRITE | SYS_WRITEV)
        && r.linux_file(pid, context.args[0])
            .is_some_and(|file| file.kind == LinuxFileKind::Audio)
}

fn poll(r: &mut Runtime, file: LinuxFile, drain: bool) -> Result<i16, i32> {
    if file.posix_fd == VirtualNode::DevSndControl.id() {
        return Ok(0);
    }
    let pcm = r
        .audio
        .playback
        .as_mut()
        .filter(|p| p.id == file.resource)
        .ok_or(EBADF)?;
    let (events, delay) = pcm.poll(drain)?;
    if let Some(ns) = delay {
        refresh_clock(r)?;
        let deadline = poll_deadline(r.monotonic_ticks, r.monotonic_tick_hz, ns);
        r.audio.deadline = Some(r.audio.deadline.map_or(deadline, |old| old.min(deadline)));
    }
    Ok(events)
}

pub(in super::super) fn readiness(r: &mut Runtime, file: LinuxFile) -> Result<i16, i32> {
    poll(r, file, false)
}

pub(in super::super) fn park(
    r: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Result<bool, i32> {
    if !matches!(context.number, SYS_WRITE | SYS_WRITEV | SYS_IOCTL) {
        return Ok(false);
    }
    if context.number == SYS_IOCTL
        && !matches!(context.args[1] as u32 as Word, pcm::DRAIN | pcm::WRITEI)
    {
        return Ok(false);
    }
    let Some(file) = r.linux_file(pid, context.args[0]) else {
        return Ok(false);
    };
    if file.kind != LinuxFileKind::Audio || flags(r, file, None)? & LINUX_O_NONBLOCK != 0 {
        return Ok(false);
    }
    // Count zero distinguishes retries from poll/epoll sets. Save the open
    // description ID, so CLONE_FILES close/reuse cannot redirect a write.
    let wait = ReadinessWait {
        context,
        unix_io_resource: 0,
        entries: [PollFd::EMPTY; PollFd::INLINE],
        count: 0,
        sources: SOURCES,
        files_generation: file.resource,
        unix_interests: Default::default(),
        deadline: None,
        select: false,
    };
    if poll(r, file, draining(context))? != 0 {
        // Progress raced the first EAGAIN. Retry on the current event pass.
        r.readiness_changes |= READY_OBJECT;
    }
    if !r.park_readiness_wait(pid, wait) {
        return Err(ENOMEM);
    }
    if let Err(errno) = arm_clock_timer(r) {
        r.clear_readiness_wait(pid);
        return Err(errno);
    }
    Ok(true)
}

fn draining(context: LinuxSyscallContext) -> bool {
    context.number == SYS_IOCTL && context.args[1] as u32 as Word == pcm::DRAIN
}

pub(in super::super) fn retry(
    r: &mut Runtime,
    pid: Word,
    wait: &ReadinessWait,
) -> Option<Result<Word, i32>> {
    if wait.count != 0
        || wait.sources != SOURCES
        || !matches!(wait.context.number, SYS_IOCTL | SYS_WRITE | SYS_WRITEV)
    {
        return None;
    }
    let ctx = wait.context;
    let [fd, arg1, arg2, ..] = ctx.args;
    Some((|| {
        let file = r
            .linux_file(pid, fd)
            .filter(|f| f.kind == LinuxFileKind::Audio && f.resource == wait.files_generation)
            .ok_or(EBADF)?;
        if poll(r, file, draining(ctx))? == 0 {
            return Err(EAGAIN);
        }
        match ctx.number {
            SYS_IOCTL => ioctl(r, pid, file, arg1 as u32 as Word, arg2),
            SYS_WRITE => write(r, pid, file, arg1, arg2),
            _ => sys_writev(r, pid, fd, arg1, arg2),
        }
    })())
}
