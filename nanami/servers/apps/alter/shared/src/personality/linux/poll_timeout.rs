use super::*;
use crate::state::readiness::ReadinessWait;

pub(super) fn poll_timeout(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Result<Option<u128>, i32> {
    if context.number == SYS_POLL || super::epoll::is_wait(context.number) {
        let millis = if context.number == SYS_POLL {
            context.args[2]
        } else {
            context.args[3]
        } as i32;
        return Ok(if millis < 0 {
            None
        } else {
            Some(millis as u128 * 1_000_000)
        });
    }
    let ptr = timeout_pointer(context);
    if ptr == 0 {
        return Ok(None);
    }
    let [seconds, fraction] = read_guest_words(runtime, pid, ptr)?.map(|v| v as i64);
    let scale = if context.number == SYS_SELECT {
        1_000_000
    } else {
        1_000_000_000
    };
    if seconds < 0 || !(0..scale).contains(&fraction) {
        return Err(EINVAL);
    }
    Ok(Some(
        seconds as u128 * 1_000_000_000 + fraction as u128 * (1_000_000_000 / scale) as u128,
    ))
}

pub(super) fn temporary_signal_mask(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Result<Option<u64>, i32> {
    let (mask, size) = match context.number {
        SYS_PPOLL => (context.args[3], context.args[4]),
        number if number == super::SYS_EPOLL_PWAIT => (context.args[4], context.args[5]),
        super::SYS_IO_URING_ENTER => (context.args[4], context.args[5]),
        SYS_PSELECT6 if context.args[5] != 0 => {
            let [mask, bytes] = read_guest_words(runtime, pid, context.args[5])?;
            (mask, bytes)
        }
        _ => (0, 0),
    };
    if mask != 0 {
        if size != 8 {
            return Err(EINVAL);
        }
        let [mask] = read_guest_words(runtime, pid, mask)?;
        let mask = mask as u64;
        return Ok(Some(crate::common::signals::blockable(mask)));
    }
    Ok(None)
}

pub(super) fn poll_deadline(now: Word, hz: Word, nanos: u128) -> Word {
    if hz == 1_000_000_000 {
        return now.saturating_add(nanos.min(Word::MAX as u128) as Word);
    }
    // Split seconds/fraction to avoid overflowing u128 for very long waits.
    let ticks = (nanos / 1_000_000_000 * hz as u128)
        .saturating_add(((nanos % 1_000_000_000) * hz as u128).div_ceil(1_000_000_000));
    now.saturating_add(ticks.min(Word::MAX as u128) as Word)
}

pub(super) fn write_poll_timeout(
    runtime: &mut Runtime,
    pid: Word,
    wait: &ReadinessWait,
) -> Result<(), i32> {
    let ptr = timeout_pointer(wait.context);
    if ptr == 0 {
        return Ok(());
    }
    let ticks = wait
        .deadline
        .unwrap_or(runtime.monotonic_ticks)
        .saturating_sub(runtime.monotonic_ticks);
    let hz = runtime.monotonic_tick_hz;
    let (seconds, nanos) = if ticks == 0 {
        (0, 0)
    } else {
        split_ticks(ticks, hz)
    };
    // Raw ppoll/pselect6 update the timeout. libc preserves its own copy.
    let fraction = if wait.context.number == SYS_SELECT { nanos / 1000 } else { nanos };
    write_guest_words(runtime, pid, ptr, [seconds, fraction])
}

fn timeout_pointer(context: LinuxSyscallContext) -> Word {
    match context.number {
        SYS_PPOLL => context.args[2],
        SYS_SELECT | SYS_PSELECT6 => context.args[4],
        _ => 0,
    }
}
