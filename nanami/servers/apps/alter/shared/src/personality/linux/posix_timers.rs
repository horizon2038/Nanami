//! Linux timer_create/settime/gettime/getoverrun/delete. libc implements
//! SIGEV_THREAD by requesting SI_TIMER delivery to its helper TID; callbacks
//! stay in guest libc. Kernel policy and timerfd open-file state are unchanged.
use super::*;
use crate::common::signals::posix_timers::{Notify, Timer, Timers};
use alloc::rc::Rc;
use core::cell::RefCell;

fn table(runtime: &Runtime, pid: Word) -> Result<Rc<RefCell<Timers>>, i32> {
    runtime
        .managed_process(pid)
        .ok_or(ESRCH)?
        .signals()
        .map(|state| state.posix_timers.clone())
        .ok_or(EINVAL)
}

fn id(value: Word) -> i32 {
    value as u32 as i32
}

pub(super) fn create(
    runtime: &mut Runtime,
    pid: Word,
    clock: Word,
    event: Word,
    output: Word,
) -> Result<Word, i32> {
    if !matches!(clock as i32, 0 | 1 | 7) {
        return Err(if matches!(clock as i32, 2 | 3) {
            EOPNOTSUPP
        } else {
            EINVAL
        });
    }
    let notify = if event == 0 {
        None
    } else {
        read_target_memory(runtime, pid, event, 64)?;
        let value = read_shm_u64(runtime, 0);
        let signal = read_shm_u32(runtime, 8) as Word;
        let notification = read_shm_u32(runtime, 12);
        let target = read_shm_u32(runtime, 16) as i32;
        match notification {
            1 => Some(Notify::None),
            0 | 4 => {
                if signal == 0 || signal > 64 {
                    return Err(EINVAL);
                }
                let tid = if notification == 4 {
                    if target <= 0
                        || runtime.managed_process(target as Word).is_none_or(|task| {
                            task.exited || task.tgid != runtime.thread_group(pid)
                        })
                    {
                        return Err(EINVAL);
                    }
                    Some(target as Word)
                } else {
                    None
                };
                Some(Notify::Signal { signal, value, tid })
            }
            _ => return Err(EINVAL),
        }
    };
    let timers = runtime
        .managed_process_mut(pid)
        .ok_or(ESRCH)?
        .signals_mut()
        .posix_timers
        .clone();
    let timer = timers
        .borrow_mut()
        .create(clock as u32 as Word, notify)
        .ok_or(EAGAIN)?;
    if let Err(errno) = copyout_owned(runtime, pid, output, &timer.to_le_bytes()) {
        timers.borrow_mut().delete(timer);
        return Err(errno);
    }
    Ok(0)
}

fn ticks(runtime: &Runtime, offset: Word) -> Result<Word, i32> {
    let seconds = read_shm_u64(runtime, offset) as isize;
    let nanos = read_shm_u64(runtime, offset + 8) as isize;
    if seconds < 0 || !(0..1_000_000_000).contains(&nanos) {
        return Err(EINVAL);
    }
    let hz = runtime.monotonic_tick_hz as u128;
    let ticks = seconds as u128 * hz + (nanos as u128 * hz).div_ceil(1_000_000_000);
    Word::try_from(ticks).map_err(|_| EINVAL)
}

fn report(runtime: &Runtime, pid: Word, timer: Timer, output: Word) -> Result<(), i32> {
    let mut bytes = [0u8; 32];
    let remaining = timer.deadline.map_or(0, |deadline| {
        // A due notification is armed, not disarmed; retain the 1ns minimum
        // required by timer_gettime until expire has processed that deadline.
        deadline.saturating_sub(runtime.monotonic_ticks).max(1)
    });
    for (index, ticks) in [timer.interval, remaining].into_iter().enumerate() {
        let (seconds, nanos) = split_ticks(ticks, runtime.monotonic_tick_hz);
        bytes[index * 16..index * 16 + 8].copy_from_slice(&(seconds as u64).to_le_bytes());
        bytes[index * 16 + 8..index * 16 + 16].copy_from_slice(&(nanos as u64).to_le_bytes());
    }
    copyout_owned(runtime, pid, output, &bytes)
}

pub(super) fn set(
    runtime: &mut Runtime,
    pid: Word,
    timer_id: Word,
    flags: Word,
    input: Word,
    output: Word,
) -> Result<Word, i32> {
    if flags & !1 != 0 {
        return Err(EINVAL);
    }
    let timers = table(runtime, pid)?;
    let mut proposed = *timers.borrow().get(id(timer_id)).ok_or(EINVAL)?;
    refresh_clock(runtime)?;
    if flags & 1 != 0 && proposed.clock == 0 {
        super::realtime::realtime(runtime)?;
    }
    read_target_memory(runtime, pid, input, 32)?;
    let interval = ticks(runtime, 0)?;
    let value = ticks(runtime, 16)?;
    let deadline = if value == 0 {
        None
    } else if flags & 1 == 0 {
        Some(runtime.monotonic_ticks.checked_add(value).ok_or(EINVAL)?)
    } else if proposed.clock == 0 {
        let (epoch, anchor) = runtime.realtime_anchor.ok_or(EIO)?;
        let deadline =
            anchor as i128 + value as i128 - epoch as i128 * runtime.monotonic_tick_hz as i128;
        Some(Word::try_from(deadline.max(0)).map_err(|_| EINVAL)?)
    } else {
        Some(value)
    };
    // Expire old settings before reporting/replacing them. Input is already
    // copied, so input==output cannot overwrite the proposed interval.
    expire(runtime);
    let previous = *timers.borrow().get(id(timer_id)).ok_or(EINVAL)?;
    if output != 0 {
        report(runtime, pid, previous, output)?;
    }
    proposed = previous;
    proposed.arm(deadline, interval);
    *timers.borrow_mut().get_mut(id(timer_id)).ok_or(EINVAL)? = proposed;
    if let Err(errno) = arm_clock_timer(runtime) {
        *timers.borrow_mut().get_mut(id(timer_id)).ok_or(EINVAL)? = previous;
        return Err(errno);
    }
    Ok(0)
}

pub(super) fn get(
    runtime: &mut Runtime,
    pid: Word,
    timer_id: Word,
    output: Word,
) -> Result<Word, i32> {
    let timers = table(runtime, pid)?;
    if timers.borrow().get(id(timer_id)).is_none() {
        return Err(EINVAL);
    }
    refresh_clock(runtime)?;
    expire(runtime);
    let timer = *timers.borrow().get(id(timer_id)).ok_or(EINVAL)?;
    report(runtime, pid, timer, output)?;
    arm_clock_timer(runtime)?;
    Ok(0)
}

pub(super) fn overrun(runtime: &Runtime, pid: Word, timer_id: Word) -> Result<Word, i32> {
    let timers = table(runtime, pid)?;
    let result = timers
        .borrow()
        .get(id(timer_id))
        .ok_or(EINVAL)?
        .last_overrun as Word;
    Ok(result)
}

pub(super) fn delete(runtime: &mut Runtime, pid: Word, timer_id: Word) -> Result<Word, i32> {
    if !table(runtime, pid)?.borrow_mut().delete(id(timer_id)) {
        return Err(EINVAL);
    }
    arm_clock_timer(runtime)?;
    Ok(0)
}

pub(super) fn next_deadline(runtime: &Runtime) -> Option<Word> {
    runtime
        .managed
        .iter()
        .filter(|process| process.pid != 0 && !process.exited)
        .filter_map(|process| {
            process.signals().and_then(|state| {
                state
                    .posix_timers
                    .borrow()
                    .entries
                    .iter()
                    .filter_map(|timer| timer.next_deadline())
                    .min()
            })
        })
        .min()
}

pub(super) fn expire(runtime: &mut Runtime) {
    let now = runtime.monotonic_ticks;
    for index in 0..runtime.managed.len() {
        let process = &runtime.managed[index];
        if process.pid == 0 || process.exited {
            continue;
        }
        let Some(state) = process.signals() else {
            continue;
        };
        let timers = state.posix_timers.clone();
        let pid = process.pid;
        let count = timers.borrow().entries.len();
        for timer_index in 0..count {
            let due = {
                let mut timers = timers.borrow_mut();
                let timer = &mut timers.entries[timer_index];
                timer.advance(now).map(|info| (timer.notify, info))
            };
            if let Some((notify, info)) = due {
                let result = match notify {
                    Notify::Signal { tid: Some(tid), .. } => {
                        signals_runtime::queue(runtime, tid, info)
                    }
                    _ => signals_runtime::queue_group(runtime, pid, info),
                };
                if result.is_err() {
                    // A directed target may have exited. Do not retain a
                    // phantom queued signal or wake endlessly for that timer.
                    let mut table = timers.borrow_mut();
                    table.complete(info);
                    if let Some(timer) = info.timer_id().and_then(|id| table.get_mut(id)) {
                        timer.arm(None, timer.interval);
                    }
                }
            }
        }
    }
}

/// Refresh lazy overruns before consuming an already-pending notification.
pub(super) fn refresh_pending(runtime: &mut Runtime, pid: Word) {
    if runtime
        .managed_process(pid)
        .and_then(|process| process.signals())
        .is_some_and(|state| state.posix_timers.borrow().has_pending())
    {
        if refresh_clock(runtime).is_ok() {
            expire(runtime);
        }
    }
}
