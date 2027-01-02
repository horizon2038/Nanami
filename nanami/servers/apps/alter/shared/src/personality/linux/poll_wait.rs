use super::{
    arm_clock_timer, poll_deadline, poll_timeout, read_poll_set, record_syscall_result,
    refresh_clock, write_poll_set, write_poll_timeout, EmulationAction,
    LinuxSyscallContext, Runtime, Word, EAGAIN, ESRCH,
};
use crate::state::readiness::*;

#[cfg(test)]
std::thread_local! {
    static PENDING_WAIT_BYTES: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}
#[cfg(test)]
pub(super) fn take_pending_wait_bytes() -> usize {
    PENDING_WAIT_BYTES.replace(0)
}

fn retain_pending_wait(runtime: &mut Runtime, index: usize, wait: &ReadinessWait) {
    // A retry can change the provider set, including epoll subscriptions.
    runtime.readiness_waiters.insert(index, wait.sources, wait.deadline);
    // Small ordinary waitsets retain their immutable interest snapshot. The
    // scan updates only sources/revents; publish the deadline as well. I/O
    // retry contexts keep the original whole-snapshot replacement below.
    let number = wait.context.number;
    // Bound the strided field stores; larger sets keep the contiguous copy.
    if wait.count <= 8 && (matches!(number,
        super::SYS_POLL | super::SYS_PPOLL | super::SYS_SELECT | super::SYS_PSELECT6)
        || super::epoll::is_wait(number))
    {
        if let Some(stored) = runtime.managed[index].readiness_wait.as_mut() {
            stored.sources = wait.sources;
            stored.files_generation = wait.files_generation;
            stored.unix_interests = wait.unix_interests;
            stored.deadline = wait.deadline;
            for (target, scanned) in stored.entries[..wait.count].iter_mut()
                .zip(&wait.entries[..wait.count])
            {
                target.revents = scanned.revents;
            }
            #[cfg(test)]
            PENDING_WAIT_BYTES.set(
                PENDING_WAIT_BYTES.get() + core::mem::size_of_val(&wait.sources)
                    + core::mem::size_of_val(&wait.deadline)
                    + core::mem::size_of_val(&wait.files_generation)
                    + core::mem::size_of_val(&wait.unix_interests)
                    + wait.count * core::mem::size_of::<i16>(),
            );
            return;
        }
    }
    runtime.managed[index].readiness_wait = Some(*wait);
    #[cfg(test)]
    PENDING_WAIT_BYTES.set(PENDING_WAIT_BYTES.get() + core::mem::size_of::<ReadinessWait>());
}

pub(super) fn sys_poll_action(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> EmulationAction {
    let mask = match super::poll_timeout::temporary_signal_mask(runtime, pid, context) {
        Ok(mask) => mask,
        Err(errno) => return EmulationAction::Return(-(errno as isize)),
    };
    if let Some(mask) = mask {
        let Some(process) = runtime.managed_process_mut(pid) else {
            return EmulationAction::Return(-(ESRCH as isize));
        };
        let state = process.signals_mut();
        state.suspend_mask = Some(state.blocked);
        state.blocked = mask;
    }
    match start_wait(runtime, pid, context) {
        Ok(Some(value)) => {
            restore_signal_mask(runtime, pid);
            EmulationAction::Return(value as isize)
        }
        Ok(None) => EmulationAction::Park,
        Err(errno) => {
            restore_signal_mask(runtime, pid);
            EmulationAction::Return(-(errno as isize))
        }
    }
}

fn restore_signal_mask(runtime: &mut Runtime, pid: Word) {
    if let Some(process) = runtime.managed_process_mut(pid) {
        if process
            .signals()
            .is_some_and(|state| state.suspend_mask.is_some())
        {
            let state = process.signals_mut();
            state.blocked = state.suspend_mask.take().unwrap();
        }
    }
}

fn completion_needs_clock(context: LinuxSyscallContext) -> bool {
    // Integer poll/epoll timeouts are input-only. Other wait contexts retain
    // their completion sample, including APIs that write remaining time.
    context.number != super::SYS_POLL && !super::epoll::is_wait(context.number)
}

fn ordinary_wait(context: LinuxSyscallContext) -> bool {
    matches!(context.number,
        super::SYS_POLL | super::SYS_PPOLL | super::SYS_SELECT | super::SYS_PSELECT6)
        || super::epoll::is_wait(context.number)
}

fn scan_wait(
    runtime: &mut Runtime, pid: Word, wait: &mut ReadinessWait,
    selected: Option<Word>, wide: &mut [PollFd],
) -> Result<(Word, Option<Word>), i32> {
    if wait.sources == READY_DRM_SYNC {
        let result = super::drm_sync::retry(runtime, pid, wait.deadline)?;
        return Ok((Word::from(result.is_some()), result));
    }
    if wait.count == 0 {
        if let Some(result) = super::alsa::retry(runtime, pid, wait) {
            return match result {
                Err(EAGAIN) => Ok((0, None)),
                result => result.map(|value| (1, Some(value))),
            };
        }
    }
    if wait.sources == READY_RECORD_LOCK {
        // A close in a CLONE_FILES peer invalidates the saved request even
        // if the same descriptor number has already been allocated again.
        let request = runtime.record_locks.pending(pid).ok_or(super::EBADF)?;
        if !runtime.record_locks.apply(request)? { return Ok((0, None)); }
        runtime.readiness_changes |= READY_RECORD_LOCK;
        return Ok((1, Some(0)));
    }
    if wait.unix_io_resource != 0 {
        // A blocked syscall owns its description, not the current FD slot.
        // Keep the cheap readiness test before any guest-memory marshaling.
        let file = super::unix::file(wait.unix_io_resource, 0);
        let ready = super::unix::readiness(runtime, file.resource)?;
        wait.entries[0].revents = ready & (wait.entries[0].events | super::LINUX_POLLERR
            | super::LINUX_POLLHUP | super::LINUX_POLLNVAL);
        if wait.entries[0].revents == 0 {
            return Ok((0, None));
        }
        return match super::unix::retry_file(runtime, pid, wait.context, file) {
            Some(Err(EAGAIN)) => Ok((0, None)),
            Some(result) => result.map(|value| (1, Some(value))),
            None => Err(super::EBADF),
        };
    }
    if super::epoll::is_wait(wait.context.number) {
        if let Some(file) = runtime.linux_file(pid, wait.context.args[0])
            .filter(|file| file.kind == super::LinuxFileKind::Epoll)
        {
            // complete() changes cursor/ONESHOT only after successful output;
            // an empty collection has no output or commit. The full empty
            // scan also attaches the same input interests before parking.
            wait.sources = READY_OBJECT | super::epoll::sources(runtime, file.resource);
            wait.unix_interests = UnixWakeTargets::ALL;
            let value = super::epoll::complete(runtime, pid, wait.context)?;
            wait.files_generation = runtime.files_generation(pid);
            let ready = Word::from(value != 0);
            wait.entries[0].revents = if ready != 0 { super::LINUX_POLLIN } else { 0 };
            return Ok((ready, Some(value)));
        }
    }
    // A closed or recycled descriptor keeps the ordinary scan/error path.
    super::readiness::scan_selected(runtime, pid, wait, selected, wide).map(|ready| (ready, None))
}

// A strictly earlier alarm already covers this wait. Its handler will
// reconsider every deadline, even if the later waiter is still parked.
// Do not rely on an expired alarm, or one whose installation failed.
pub(super) fn can_change_alarm(runtime: &Runtime, deadline: Option<Word>) -> bool {
    deadline.is_some_and(|end| {
        !runtime.clock_deadline.is_some_and(|armed| {
            runtime.monotonic_ticks < armed && armed < end
        })
    })
}

fn start_wait(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Result<Option<Word>, i32> {
    let timeout = poll_timeout(runtime, pid, context)?;
    let mut wide = alloc::vec::Vec::new();
    let mut wait = read_poll_set(runtime, pid, context, &mut wide)?;
    if let Some(nanos) = timeout.filter(|nanos| *nanos != 0) {
        refresh_clock(runtime)?;
        wait.deadline = Some(poll_deadline(
            runtime.monotonic_ticks,
            runtime.monotonic_tick_hz,
            nanos,
        ));
    }
    let (ready, completion) = scan_wait(runtime, pid, &mut wait, None, &mut wide)?;
    if ready != 0 || timeout == Some(0) {
        if wait.deadline.is_some() && completion_needs_clock(context) {
            refresh_clock(runtime)?;
        }
        #[cfg(feature = "wait-shape")]
        super::wait_shape::note(runtime, pid, &wait, 0, timeout, Some(ready), 0, false, 0);
        return match completion {
            Some(value) => Ok(Some(value)),
            None => complete_wait(runtime, pid, &wait, &wide).map(Some),
        };
    }
    // Notifications are attached before the readiness query. IPC preserves
    // notifications received during the query, closing the check/park race.
    let process = runtime.managed_process_mut(pid).ok_or(ESRCH)?;
    let previous_deadline = process.readiness_wait.as_ref().and_then(|old| old.deadline);
    if !runtime.park_with_entries(pid, wait, wide) {
        return Err(super::ENOMEM);
    }
    // An indefinite wait adds no alarm. TimerFD queries can expire/advance
    // provider deadlines, and replacing an old finite wait must cancel it.
    if previous_deadline.is_some() || wait.sources & READY_TIMER != 0
        || can_change_alarm(runtime, wait.deadline)
    {
        if let Err(errno) = arm_clock_timer(runtime) {
            runtime.clear_readiness_wait(pid);
            return Err(errno);
        }
    }
    #[cfg(feature = "wait-shape")]
    super::wait_shape::note(runtime, pid, &wait, 1, timeout, Some(ready), 0, false, 0);
    Ok(None)
}

pub(super) fn park_vblank(
    runtime: &mut Runtime, pid: Word, context: LinuxSyscallContext, deadline: Word,
) -> Result<(), i32> {
    // A deadline-only wait owns no fd interest. Unrelated object changes
    // cannot resume it, and normal signal/cancellation bookkeeping applies.
    let wait = ReadinessWait {
        context, unix_io_resource: 0, entries: [PollFd::EMPTY; PollFd::INLINE],
        count: 0, sources: 0, files_generation: 0, unix_interests: Default::default(),
        deadline: Some(deadline), select: false,
    };
    if !runtime.park_readiness_wait(pid, wait) {
        return Err(super::ENOMEM);
    }
    if can_change_alarm(runtime, Some(deadline)) {
        if let Err(error) = arm_clock_timer(runtime) {
            runtime.clear_readiness_wait(pid);
            return Err(error);
        }
    }
    Ok(())
}

fn complete_wait(runtime: &mut Runtime, pid: Word, wait: &ReadinessWait, wide: &[PollFd]) -> Result<Word, i32> {
    if wait.context.number == super::SYS_IOCTL
        && wait.context.args[1] as u32 == super::drm_refresh::WAIT_VBLANK
    {
        return super::drm_refresh::reply(runtime, pid, wait.context.args[2]);
    }
    if let Some(result) = super::unix::retry(runtime, pid, wait.context) {
        return result;
    }
    if let Some(result) = super::pipe_wait::retry(runtime, pid, wait.context) {
        return result;
    }
    let ready = write_poll_set(runtime, pid, wait, wide)?;
    write_poll_timeout(runtime, pid, wait)?;
    Ok(ready)
}

pub fn wake_readiness_waiters(runtime: &mut Runtime, sources: Word) {
    wake_readiness_targets(runtime, sources, UnixWakeTargets::default(), 0);
}

fn unix_wait_selection(runtime: &Runtime, index: usize, wait: &ReadinessWait,
    sources: Word, targets: UnixWakeTargets) -> Option<Word>
{
    let relevant = wait.sources & sources;
    if relevant & !(READY_UNIX_READ | READY_UNIX_WRITE) != 0 { return None; }
    if wait.unix_io_resource != 0 {
        return if targets.matches(relevant, wait.unix_io_resource,
            wait.entries[0].events & (super::LINUX_POLLIN | super::LINUX_POLLRDNORM) != 0,
            wait.entries[0].events & (super::LINUX_POLLOUT | super::LINUX_POLLWRNORM) != 0)
        { None } else { Some(0) };
    }
    let (files, generation) = runtime.linux_files_at(index)?;
    let descriptions_unchanged = option_env!("NANAMI_STABLE_FD_WAKE_FILTER") != Some("0")
        && wait.files_generation != 0
        && wait.files_generation == generation;
    // Bypass the per-entry walk only for a certified miss. Hash collisions
    // and broadcasts still use the live descriptions and provider checks.
    if descriptions_unchanged && !targets.intersects(relevant, wait.unix_interests.masks()) {
        return Some(0);
    }
    // A full scan records interests from the entire snapshot, including
    // wide polls. Only inline entries can use a per-position bit mask.
    if wait.count > Word::BITS as usize { return None; }
    let mut selected = 0;
    let mut previously_empty = true;
    // Consult current descriptions rather than caching descriptor identities:
    // another task may replace an FD through CLONE_FILES while this one waits.
    for (position, entry) in wait.entries.get(..wait.count)?.iter().enumerate() {
        previously_empty &= entry.revents == 0;
        if entry.fd < 0 { continue; }
        let Some(file) = files.get(entry.fd as usize)
            .filter(|file| file.kind != super::LinuxFileKind::Empty) else { return None; };
        if descriptions_unchanged && file.kind == super::LinuxFileKind::Epoll {
            // Consult the object's current registration cache, not the wait's
            // old snapshot: another task can MOD/DEL/rearm it while parked.
            if super::epoll::unix_targets_match(runtime, file.resource, relevant, targets) {
                selected |= 1 << position;
            }
            continue;
        }
        if file.kind != super::LinuxFileKind::SocketUnix {
            // Without the full-scan epoch, this might be a UNIX FD replaced
            // through CLONE_FILES: preserve the old full rescan. With it,
            // unrelated providers cannot have changed kind since that scan.
            // Epoll reaches this fallback only without a stable description
            // proof; its current interest cache is consulted above otherwise.
            if descriptions_unchanged && file.kind != super::LinuxFileKind::Epoll
                && super::readiness::file_sources(*file, entry.events) & relevant == 0
            { continue; }
            return None;
        }
        if targets.matches(relevant, file.resource,
            entry.events & (super::LINUX_POLLIN | super::LINUX_POLLRDNORM) != 0,
            entry.events & (super::LINUX_POLLOUT | super::LINUX_POLLWRNORM) != 0)
        { selected |= 1 << position; }
    }
    // Non-poll I/O retry contexts, epoll's open-description collection and any
    // stale/partly-ready snapshot keep their ordinary full scan on a match.
    if selected == 0 || (descriptions_unchanged && previously_empty
        && matches!(wait.context.number,
            super::SYS_POLL | super::SYS_PPOLL | super::SYS_SELECT | super::SYS_PSELECT6))
    { Some(selected) } else { None }
}

// A pipe transition cannot change an unrelated waiter. Check current epoll
// registrations even with a stable fd table. Keep mixed wakes, close, unknown
// descriptions and very large polls on the ordinary scan path.
fn unrelated_pipes(
    runtime: &Runtime, index: usize, wait: &ReadinessWait, targets: Word,
) -> bool {
    // Bound the extra walk on a matching wake independently of the inline capacity.
    const FILTER_LIMIT: usize = 256;
    if wait.files_generation == 0 || wait.count == 0 || wait.count > FILTER_LIMIT
        || option_env!("NANAMI_STABLE_FD_WAKE_FILTER") == Some("0")
    {
        return false;
    }
    let Some((files, generation)) = runtime.linux_files_at(index) else { return false };
    if generation != wait.files_generation { return false; }
    let Some(entries) = runtime.readiness_waiters.parked_entries(index, wait) else { return false };
    for entry in entries {
        if entry.revents != 0 { return false; }
        if entry.fd < 0 { continue; }
        let Some(file) = files.get(entry.fd as usize) else { return false };
        match file.kind {
            super::LinuxFileKind::Empty => return false,
            super::LinuxFileKind::PipeRead | super::LinuxFileKind::PipeWrite => {
                if targets & crate::state::pipe_target(file.posix_fd) != 0 { return false; }
            }
            super::LinuxFileKind::Epoll => {
                if super::epoll::pipe_targets_match(runtime, file.resource, targets) { return false; }
            }
            _ => {}
        }
    }
    true
}

fn wake_readiness_targets(
    runtime: &mut Runtime, sources: Word, targets: UnixWakeTargets, pipes: Word,
) {
    let pipe_only = pipes != 0 && sources & !(READY_PIPE_READ | READY_PIPE_WRITE) == 0;
    let timer = sources & READY_TIMER != 0;
    let mut clock_sampled = timer;
    let mut deadline_changed = false;
    let mut cursor = 0;
    while let Some(index) = runtime.readiness_waiters.next_wake(
        cursor, runtime.managed.len(), sources, runtime.monotonic_ticks,
    ) {
        cursor = index + 1;
        let process = &runtime.managed[index];
        let Some(wait) = process.readiness_wait.as_ref() else {
            runtime.readiness_waiters.remove(index);
            continue;
        };
        if process.pid == 0 || process.exited {
            runtime.readiness_waiters.remove(index);
            continue;
        }
        let expired = timer
            && wait
                .deadline
                .is_some_and(|deadline| deadline <= runtime.monotonic_ticks);
        // Only stable descriptions can exclude an object notification.
        // A CLONE_FILES peer might now refer to a different object. Promote
        // a stale miss to the ordinary object scan, even on a mixed wake.
        let sources = if sources & READY_OBJECT_HINTS != 0
            && wait.sources & READY_OBJECT != 0
            && wait.sources & sources & READY_OBJECT_HINTS == 0
            && (wait.files_generation == 0 || !runtime.linux_files_at(index)
                .is_some_and(|(_, generation)| generation == wait.files_generation))
        {
            sources | READY_OBJECT
        } else {
            sources
        };
        if !expired && wait.sources & sources == 0 {
            continue;
        }
        if pipe_only && unrelated_pipes(runtime, index, wait, pipes) {
            continue;
        }
        let selected = if !expired && targets.qualified(sources)
            && option_env!("NANAMI_UNIX_ENDPOINT_WAKE") != Some("0")
        { unix_wait_selection(runtime, index, wait, sources, targets) } else { None };
        if selected == Some(0) {
            #[cfg(target_os = "none")]
            if option_env!("NANAMI_UNIX_ENDPOINT_WAKE_DIAG") == Some("1") {
                use core::sync::atomic::{AtomicUsize, Ordering};
                static SKIPPED: AtomicUsize = AtomicUsize::new(0);
                let count = SKIPPED.fetch_add(1, Ordering::Relaxed) + 1;
                if count <= 8 || count.is_power_of_two() {
                    nanami_runtime::println!("[unix.wake] unrelated count={} pid={} call={} sources={}",
                        count, process.pid, wait.context.number, sources);
                }
            }
            continue;
        }
        if process.signal_stopped() {
            continue;
        }
        let (pid, pcb) = (process.pid, process.pcb);
        let mut wait = *wait;
        let previous_deadline = wait.deadline;
        super::pty::update_deadline(runtime, pid, &mut wait);
        if previous_deadline != wait.deadline {
            deadline_changed = true;
            // update_deadline changes only this field. Publish it before the
            // scan/PTY retry without copying the entire interest snapshot.
            runtime.managed[index].readiness_wait.as_mut().unwrap().deadline = wait.deadline;
            runtime.readiness_waiters.insert(index, wait.sources, wait.deadline);
        }
        #[cfg(feature = "wait-shape")]
        let mut scanned = None;
        let mut wide = runtime.readiness_waiters.take_entries(index);
        let result = scan_wait(runtime, pid, &mut wait, selected, &mut wide).and_then(|(ready, completion)| {
            #[cfg(feature = "wait-shape")]
            { scanned = Some(ready); }
            if wait.unix_io_resource != 0 || matches!(wait.sources, READY_RECORD_LOCK | READY_DRM_SYNC) {
                // The current FD may now belong to a completely different
                // provider. Only the held description can complete this call.
                return Ok(completion);
            }
            if let Some(result) = super::pty::retry(runtime, pid, wait.context) {
                return match result {
                    Err(EAGAIN) => Ok(None),
                    result => result.map(Some),
                };
            }
            if wait.context.number == super::SYS_IO_URING_ENTER {
                return match super::io_uring::retry(runtime, pid, wait.context) {
                    Err(EAGAIN) => {
                        wait.sources = READY_OBJECT;
                        Ok(None)
                    }
                    result => result.map(Some),
                };
            }
            if wait.context.number == super::SYS_FLOCK {
                return match super::flock::lock(
                    runtime,
                    pid,
                    wait.context.args[0],
                    wait.context.args[1],
                ) {
                    Err(EAGAIN) => {
                        wait.sources = READY_FLOCK;
                        Ok(None)
                    }
                    result => result.map(Some),
                };
            }
            if ready == 0 && !expired {
                return Ok(None);
            }
            if wait.deadline.is_some()
                && !clock_sampled
                && completion_needs_clock(wait.context)
            {
                refresh_clock(runtime)?;
                clock_sampled = true;
            }
            let result = match completion {
                Some(value) => Ok(value),
                None => complete_wait(runtime, pid, &wait, &wide),
            };
            match result {
                Err(EAGAIN) => Ok(None),
                result => result.map(Some),
            }
        });
        // A TimerFD readiness query may advance an underlying timer even if
        // its events were not requested. Preserve that provider's re-arm path.
        deadline_changed |= wait.sources & READY_TIMER != 0;
        #[cfg(feature = "wait-shape")]
        {
            let (phase, value) = match result {
                Ok(None) => (2, 0),
                Ok(Some(value)) => (3, value as isize),
                Err(errno) => (4, -(errno as isize)),
            };
            super::wait_shape::note(runtime, pid, &wait, phase, None, scanned, sources, expired, value);
        }
        let value = match result {
            Ok(None) => {
                // Another process can modify a shared epoll interest set.
                // Retain the newly discovered notification sources even when
                // this change did not immediately make an FD ready.
                // take_entries leaves the slot allocated; restoring cannot grow it.
                runtime.readiness_waiters.store_entries(index, wide);
                retain_pending_wait(runtime, index, &wait);
                continue;
            }
            Ok(Some(value)) => value as isize,
            Err(errno) => -(errno as isize),
        };
        // A successful native receive only removes its idle timeout.
        // Keeping an early wake is safe: the clock handler rechecks all
        // deadlines, and the next receive can use the outstanding alarm.
        let retain_alarm = value == 0 && wait.sources == READY_DRM_SYNC
            && super::drm_sync::native_receiver(runtime, index);
        runtime.clear_readiness_wait_at(index);
        restore_signal_mask(runtime, pid);
        // Ordinary indefinite poll/epoll completion removes no deadline.
        // I/O retries retain their conservative path because completion can
        // change provider state beyond the wait snapshot itself.
        deadline_changed |= !retain_alarm
            && (!ordinary_wait(wait.context) || can_change_alarm(runtime, wait.deadline));
        record_syscall_result(runtime, pid, wait.context.number, value);
        if runtime.managed[index].write_wait_result(wait.context, value).is_ok() {
            // Only move an already parked group leader. Alpha verifies the
            // original placement policy and excludes active local receivers.
            #[cfg(all(target_os = "none", target_arch = "x86_64"))]
            if matches!(wait.context.number, super::SYS_POLL | super::SYS_PPOLL) {
                let task = &mut runtime.managed[index];
                if task.tgid == pid && runtime.fault_routes[index].get() != crate::state::FaultRoute::Local
                    && task.poll_locality.note(sources & wait.sources, expired, value)
                {
                    if let Ok(cpu) = nanami_runtime::supervised::prefer_supervisor(pid) {
                        runtime.note_guest_cpu(pid, cpu);
                    }
                }
            }
            let _ = runtime.resume_guest(pid, pcb);
        }
    }
    if deadline_changed && !timer {
        if let Err(errno) = arm_clock_timer(runtime) {
            nanami_runtime::println!("[alter/linux] poll alarm failed errno={}", errno);
        }
    }
}

pub fn handle_readiness_changes(runtime: &mut Runtime) {
    // Completing a reader can free a buffer for a writer already scanned in
    // this pass. Propagate that change before blocking in receive again.
    // Each successful I/O removes one waiter; bound passes by the task count
    // as a safeguard against a provider reporting changes without progress.
    for _ in 0..=runtime.managed.len() {
        while let Some(memory) = runtime.readiness_waiters.retired_imports.pop() {
            super::memfd::collect(runtime, memory);
        }
        let mut sources = ::core::mem::take(&mut runtime.readiness_changes);
        if runtime.posix.take_lock_change() { sources |= READY_FLOCK; }
        if sources & (READY_DRM_SYNC | READY_OBJECT) != 0 && !runtime.poll_objects.render_waiters.is_empty() {
            super::virtgpu::driver::resume(runtime);
            sources |= ::core::mem::take(&mut runtime.readiness_changes);
        }
        if sources & READY_UNIX_COLLECT != 0 {
            sources &= !READY_UNIX_COLLECT;
            super::unix::collect(runtime);
            sources |= ::core::mem::take(&mut runtime.readiness_changes);
        }
        if sources & READY_DRM_SYNC != 0 && !runtime.poll_objects.drm_commits.is_empty() {
            super::drm::drain_commits(runtime);
            sources |= ::core::mem::take(&mut runtime.readiness_changes);
        }
        if sources == 0 {
            break;
        }
        let targets = ::core::mem::take(&mut runtime.unix_wake_targets);
        let pipes = ::core::mem::take(&mut runtime.pipe_wake_targets);
        wake_readiness_targets(runtime, sources, targets, pipes);
    }
}

pub fn handle_readiness_notification(runtime: &mut Runtime, identifier: Word) {
    if identifier & nanami_uapi::gpu::venus::render::EVENT_MASK != 0 {
        super::virtgpu::driver::notify_timelines(runtime, identifier);
    }
    if identifier & nanami_client::vfs::watch::NOTIFICATION != 0 {
        super::inotify::drain(runtime);
    }
    let sources = (if identifier & nanami_client::vfs::VFS_FLOCK_NOTIFICATION != 0 {
        READY_FLOCK
    } else {
        0
    }) | (if identifier & nanami_client::terminal::TERMINAL_NOTIFICATION_INPUT != 0 {
        READY_TERMINAL
    } else {
        0
    }) | (if identifier & nanami_client::net::NET_NOTIFICATION_RX != 0 {
        READY_NETWORK
    } else {
        0
    }) | (if identifier & nanami_client::input::INPUT_NOTIFICATION_IDENTIFIER != 0 {
        READY_INPUT
    } else {
        0
    });
    if sources != 0 {
        wake_readiness_waiters(runtime, sources);
    }
}
