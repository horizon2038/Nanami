use super::{
    map_request_error, present_mapped_framebuffers, record_syscall_result, refresh_clock,
    LinuxSyscallContext, Runtime, Word, ALTER_FB_PRESENT_HZ,
};

pub(super) fn arm_clock_timer(runtime: &mut Runtime) -> Result<(), i32> {
    if runtime
        .graphics
        .iter()
        .any(|session| session.active && session.guest_pid != 0 && session.guest_framebuffer != 0
            && !session.honoka_polls_framebuffer)
    {
        if runtime.framebuffer_deadline.is_none() {
            runtime.framebuffer_deadline = Some(next_frame(runtime));
        }
    } else {
        runtime.framebuffer_deadline = None;
    }
    #[cfg(target_os = "none")]
    let file_io_deadline = runtime.queued_file_io.deadline;
    #[cfg(not(target_os = "none"))]
    let file_io_deadline = None;
    let deadline = runtime
        .managed
        .iter()
        .filter_map(|process| {
            if process.pid == 0 { return None; }
            let sleep = process.sleep_waiting.then_some(process.sleep_deadline);
            let readiness = if process.exited { None } else {
                process.readiness_wait.as_ref().and_then(|wait| wait.deadline)
            };
            let deadline = match (sleep, readiness) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (Some(deadline), None) | (None, Some(deadline)) => Some(deadline),
                (None, None) => None,
            };
            // The current row already owns the stopped state; do not resolve
            // its PID again while walking the task array.
            let wait = deadline.filter(|_| !process.signal_stopped());
            // Visit each task once for all its alarms. A stopped task's
            // interval and POSIX timers can still generate signals.
            let timer = if process.exited { None } else {
                process.signals().and_then(|state| state.timer_deadline())
            };
            wait.into_iter().chain(timer).min()
        })
        .chain(runtime.framebuffer_deadline)
        .chain(runtime.audio.deadline)
        .chain(runtime.deferred_mmap.deadline)
        .chain(file_io_deadline)
        .chain(runtime.poll_objects.timer_deadline())
        .chain(runtime.poll_objects.render_timelines.iter().map(|t| t.deadline))
        .chain(runtime.poll_objects.render_release_deadline)
        .chain(super::futex::next_deadline(runtime))
        .min();
    // A wake can remove the earliest timed wait. Keep the outstanding
    // one-shot if it still covers the next deadline. The notification
    // handler checks guest time and re-arms all remaining work. Sample
    // only the local clock here, since the last syscall's time can be stale.
    if let (Some(armed), Some(next)) = (runtime.clock_deadline, deadline) {
        if armed < next && runtime.clock_reader.uses_tsc()
            && runtime.clock_reader.sample(runtime.timer_port).is_ok_and(|(now, _)| now < armed)
        {
            return Ok(());
        }
    }
    if runtime.clock_deadline != deadline {
        runtime
            .clock_reader
            .set_alarm(
                runtime.timer_port,
                nanami_runtime::PROCESS_SLOT_NOTIFICATION,
                deadline,
            )
            .map_err(map_request_error)?;
        runtime.clock_deadline = deadline;
    }
    Ok(())
}

fn next_frame(runtime: &Runtime) -> Word {
    // Keep the 60 Hz phase, even after a delayed notification or clock query.
    let hz = runtime.monotonic_tick_hz as u128;
    let frame = runtime.monotonic_ticks as u128 * ALTER_FB_PRESENT_HZ as u128 / hz + 1;
    (frame * hz)
        .div_ceil(ALTER_FB_PRESENT_HZ as u128)
        .min(Word::MAX as u128) as Word
}

pub fn handle_timer_notification(runtime: &mut Runtime, identifier: Word) {
    if identifier & nanami_client::timer::TIMER_NOTIFICATION_IDENTIFIER_BIT == 0 {
        return;
    }
    if let Err(errno) = refresh_clock(runtime) {
        // Do not fabricate elapsed time on clocksource failure.
        nanami_runtime::println!("[alter/linux] timer clock failed errno={}", errno);
        return;
    }
    // A queued notification can outlive replacement/cancellation of its alarm.
    // A translated one-shot may arrive before the guest deadline if
    // the clocks drift. Recheck all due work and rearm the remainder,
    // even if this was a stale notification for a replaced alarm.
    if runtime.clock_reader.uses_tsc()
        || runtime.clock_deadline.is_some_and(|deadline| deadline <= runtime.monotonic_ticks)
    {
        runtime.clock_deadline = None;
    }
    if runtime
        .framebuffer_deadline
        .is_some_and(|deadline| deadline <= runtime.monotonic_ticks)
    {
        present_mapped_framebuffers(runtime);
        runtime.framebuffer_deadline = Some(next_frame(runtime));
    }

    if runtime.audio.deadline.is_some_and(|end| end <= runtime.monotonic_ticks) {
        runtime.audio.deadline = None;
    }
    super::signal_timers::expire(runtime);
    super::deferred_mmap::watchdog(runtime);
    #[cfg(target_os = "none")]
    super::queued_io::watchdog(runtime);
    super::posix_timers::expire(runtime);
    super::virtgpu::driver::poll_timelines(runtime);
    let drm_ready = runtime.poll_objects.expire_timers(runtime.monotonic_ticks);
    super::futex::pump_deadlines(runtime);
    super::signals_runtime::pump(runtime, 0);
    for index in 0..runtime.managed.len() {
        let process = &runtime.managed[index];
        if process.pid == 0
            || !process.sleep_waiting
            || process.sleep_deadline > runtime.monotonic_ticks
            || process.signal_stopped()
        {
            continue;
        }
        let (pid, pcb, context, personality) = (
            process.pid,
            process.pcb,
            process.sleep_context,
            process.personality,
        );
        runtime.managed[index].sleep_waiting = false;
        runtime.managed[index].sleep_deadline = 0;
        runtime.managed[index].sleep_context = LinuxSyscallContext::EMPTY;
        let value = super::signals_runtime::timed_wait_expired(runtime, pid, context.number);
        record_syscall_result(runtime, pid, context.number, value);
        if crate::process::write_personality_syscall_return(pcb, context, value, personality)
            .is_ok()
        {
            let _ = runtime.resume_guest(pid, pcb);
        }
    }
    let mut sources = crate::state::readiness::READY_TIMER;
    if drm_ready {
        sources |= crate::state::readiness::READY_OBJECT;
    }
    super::wake_readiness_waiters(runtime, sources);
    if let Err(errno) = arm_clock_timer(runtime) {
        nanami_runtime::println!("[alter/linux] timer alarm failed errno={}", errno);
    }
    #[cfg(feature = "wait-shape")]
    super::wait_shape::report(runtime);
}
