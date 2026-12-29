use super::*;
use crate::common::signals::Info;

pub(super) fn expire(runtime: &mut Runtime) {
    let now = runtime.monotonic_ticks;
    for index in 0..runtime.managed.len() {
        let process = &mut runtime.managed[index];
        if process.pid == 0 || process.exited || process.signals().is_none() {
            continue;
        }
        let pid = process.pid;
        let state = process.signals_mut();
        let mut timer = state.timer.get();
        let Some(deadline) = timer.deadline.filter(|deadline| *deadline <= now) else {
            continue;
        };
        timer.deadline = if timer.interval == 0 {
            None
        } else {
            let intervals = (now - deadline) / timer.interval + 1;
            deadline
                .checked_add(intervals.saturating_mul(timer.interval))
                .filter(|next| *next > now)
        };
        state.timer.set(timer);
        let _ = signals_runtime::queue_group(runtime, pid, Info::new(14, 128, 0));
    }
}

fn timeval(runtime: &Runtime, [seconds, micros]: [Word; 2]) -> Result<Word, i32> {
    let seconds = seconds as isize;
    let micros = micros as isize;
    if seconds < 0 || !(0..1_000_000).contains(&micros) {
        return Err(EINVAL);
    }
    let ticks = seconds as u128 * runtime.monotonic_tick_hz as u128
        + (micros as u128 * runtime.monotonic_tick_hz as u128).div_ceil(1_000_000);
    Word::try_from(ticks).map_err(|_| EINVAL)
}

pub(super) fn get(
    runtime: &mut Runtime,
    pid: Word,
    which: Word,
    output: Word,
) -> Result<Word, i32> {
    if which > 2 {
        return Err(EINVAL);
    }
    if which != 0 {
        return Err(EOPNOTSUPP);
    }
    refresh_clock(runtime)?;
    let (interval, remaining) =
        runtime
            .managed_process(pid)
            .ok_or(ESRCH)?
            .signals()
            .map_or((0, 0), |state| {
                (
                    state.timer.get().interval,
                    state.timer.get().deadline.map_or(0, |deadline| {
                        deadline.saturating_sub(runtime.monotonic_ticks)
                    }),
                )
            });
    let (interval_sec, interval_ns) = split_ticks(interval, runtime.monotonic_tick_hz);
    let (value_sec, value_ns) = split_ticks(remaining, runtime.monotonic_tick_hz);
    write_guest_words(runtime, pid, output, [
        interval_sec, interval_ns / 1000, value_sec, value_ns / 1000,
    ])?;
    Ok(0)
}

pub(super) fn set(
    runtime: &mut Runtime,
    pid: Word,
    which: Word,
    new: Word,
    old: Word,
) -> Result<Word, i32> {
    if which > 2 {
        return Err(EINVAL);
    }
    if which != 0 {
        return Err(EOPNOTSUPP);
    }
    refresh_clock(runtime)?;
    let (interval, value) = if new == 0 {
        (0, 0)
    } else {
        let [interval_sec, interval_subsec, value_sec, value_subsec] =
            read_guest_words(runtime, pid, new)?;
        (timeval(runtime, [interval_sec, interval_subsec])?, timeval(runtime, [value_sec, value_subsec])?)
    };
    let deadline = if value == 0 {
        None
    } else {
        Some(runtime.monotonic_ticks.checked_add(value).ok_or(EINVAL)?)
    };
    if old != 0 {
        get(runtime, pid, which, old)?;
    }
    let state = runtime.managed_process_mut(pid).ok_or(ESRCH)?.signals_mut();
    let previous = state.timer.get();
    state
        .timer
        .set(crate::common::signals::Timer { interval, deadline });
    runtime.process_timers |= deadline.is_some();
    if let Err(errno) = arm_clock_timer(runtime) {
        runtime.process_timers |= previous.deadline.is_some();
        let state = runtime.managed_process_mut(pid).unwrap().signals_mut();
        state.timer.set(previous);
        return Err(errno);
    }
    Ok(0)
}

pub(super) fn alarm(runtime: &mut Runtime, pid: Word, seconds: Word) -> Result<Word, i32> {
    refresh_clock(runtime)?;
    let now = runtime.monotonic_ticks;
    let hz = runtime.monotonic_tick_hz;
    let state = runtime.managed_process_mut(pid).ok_or(ESRCH)?.signals_mut();
    let old = state
        .timer
        .get()
        .deadline
        .map_or(0, |deadline| deadline.saturating_sub(now).div_ceil(hz));
    let previous = state.timer.get();
    let deadline = if seconds == 0 {
        None
    } else {
        Some(now.saturating_add(seconds.saturating_mul(hz)))
    };
    state.timer.set(crate::common::signals::Timer {
        interval: 0,
        deadline,
    });
    runtime.process_timers |= deadline.is_some();
    if let Err(errno) = arm_clock_timer(runtime) {
        runtime.process_timers |= previous.deadline.is_some();
        let state = runtime.managed_process_mut(pid).unwrap().signals_mut();
        state.timer.set(previous);
        return Err(errno);
    }
    Ok(old)
}
