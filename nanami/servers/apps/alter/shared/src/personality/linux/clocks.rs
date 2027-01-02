use super::{
    arm_clock_timer, map_request_error, read_guest_words, write_guest_words,
    EmulationAction, LinuxSyscallContext, Runtime, Word, EFAULT, EINVAL, EIO, EOPNOTSUPP, ESRCH,
};

pub(super) const LOCAL: bool = match option_env!("NANAMI_ALTER_LOCAL_CLOCK") {
    Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
    None => cfg!(target_arch = "x86_64"),
};

pub(super) fn sys_time(runtime: &mut Runtime, pid: Word, tloc: Word) -> Result<Word, i32> {
    let (seconds, _) = super::realtime::realtime(runtime)?;
    if tloc != 0 {
        write_guest_words(runtime, pid, tloc, [seconds]).map_err(|_| EFAULT)?;
    }
    Ok(seconds)
}

pub(super) fn sys_gettimeofday(
    runtime: &mut Runtime,
    pid: Word,
    timeval: Word,
) -> Result<Word, i32> {
    if timeval != 0 {
        let (seconds, nanos) = super::realtime::realtime(runtime)?;
        write_guest_words(runtime, pid, timeval, [seconds, nanos / 1000])?;
    }
    Ok(0)
}

enum CpuClock {
    Process(Word),
    Thread(Word),
}

// Linux clockid_t is signed and 32 bits wide. glibc encodes a PID/TID
// as its complemented high 29 bits, followed by the per-thread flag
// and a two-bit clock type. Only CPUCLOCK_SCHED reports elapsed CPU time.
fn cpu_clock(runtime: &Runtime, caller: Word, id: i32, resolution: bool) -> Result<CpuClock, i32> {
    match id {
        2 => return Ok(CpuClock::Process(caller)),
        3 => return Ok(CpuClock::Thread(caller)),
        _ if id >= 0 || id & 3 != 2 => return Err(EINVAL),
        _ => {}
    }
    let target = (!id >> 3) as Word;
    let thread = id & 4 != 0;
    if target == 0 {
        return Ok(if thread { CpuClock::Thread(caller) } else { CpuClock::Process(caller) });
    }
    let current = runtime.managed_process(caller).ok_or(EINVAL)?;
    // clockid_t retains the caller's PID/TID numbering across dispatch.
    // A hidden task is an invalid clock, including for getres probes.
    let target = current.rootfs.pid_namespace.resolve(target, |pid| {
        runtime.managed_process(pid).map(|task| task.rootfs.pid_namespace)
    }).ok_or(EINVAL)?;
    let task = runtime.managed_process(target).ok_or(EINVAL)?;
    if task.rootfs.leader != current.rootfs.leader {
        return Err(EINVAL);
    }
    if thread {
        return (task.tgid == current.tgid).then_some(CpuClock::Thread(target)).ok_or(EINVAL);
    }
    // clock_getcpuclockid probes with getres and requires a group leader.
    // A direct gettime also accepts the calling thread's own TID.
    (task.tgid == target || (!resolution && target == caller))
        .then_some(CpuClock::Process(target)).ok_or(EINVAL)
}

pub(super) fn sys_clock_gettime(
    runtime: &mut Runtime,
    pid: Word,
    clock_id: Word,
    timespec: Word,
) -> Result<Word, i32> {
    if timespec == 0 {
        return Err(EFAULT);
    }
    let (seconds, nanoseconds) = match clock_id as i32 {
        0 | 5 | 8 => super::realtime::realtime(runtime)?,
        1 | 4 | 6 | 7 | 9 => {
            refresh_clock_for(runtime, true)?;
            split_ticks(runtime.monotonic_ticks, runtime.monotonic_tick_hz)
        }
        id => {
            let clock = cpu_clock(runtime, pid, id, false)?;
            refresh_clock_for(runtime, true)?;
            let ticks = runtime.monotonic_ticks;
            let hz = runtime.monotonic_tick_hz;
            let ns = match clock {
                CpuClock::Process(target) => runtime.process_cpu_ns(target, ticks, hz),
                CpuClock::Thread(target) => runtime.thread_cpu_ns(target, ticks, hz),
            }.ok_or(ESRCH)?;
            split_ticks(ns, 1_000_000_000)
        }
    };
    write_guest_words(runtime, pid, timespec, [seconds, nanoseconds])?;
    Ok(0)
}

pub(super) fn sys_clock_getres(
    runtime: &mut Runtime,
    pid: Word,
    clock_id: Word,
    timespec: Word,
) -> Result<Word, i32> {
    match clock_id as i32 {
        0..=9 => {}
        id => { cpu_clock(runtime, pid, id, true)?; }
    }
    if timespec != 0 {
        // The advertised timebase of a continuous source is immutable.
        // Other providers can change frequency and must be queried afresh.
        let hz = match runtime.clock_reader.continuous_tick_hz(runtime.timer_port) {
            Some(hz) if LOCAL => hz,
            _ => {
                refresh_clock(runtime)?;
                runtime.monotonic_tick_hz
            }
        };
        if hz == 0 {
            return Err(EIO);
        }
        let nanos = 1_000_000_000usize.div_ceil(hz).max(1);
        write_guest_words(runtime, pid, timespec, [nanos / 1_000_000_000, nanos % 1_000_000_000]).map_err(|_| EFAULT)?;
    }
    Ok(0)
}

pub(super) fn split_ticks(ticks: Word, tick_hz: Word) -> (Word, Word) {
    if tick_hz == 1_000_000_000 {
        // HPET already reports nanoseconds. Constant division avoids the
        // generic 128-bit scale/divide on every clock_gettime call.
        (ticks / 1_000_000_000, ticks % 1_000_000_000)
    } else {
        (
            ticks / tick_hz,
            ((ticks % tick_hz) as u128 * 1_000_000_000 / tick_hz as u128) as Word,
        )
    }
}

pub(super) fn sys_nanosleep_action(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> EmulationAction {
    sleep_action(runtime, pid, context, context.args[0], 1, false)
}

pub(super) fn sys_clock_nanosleep_action(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> EmulationAction {
    match context.args[0] {
        0 | 1 | 7 => {}
        // Known clocks without a sleep backend. Never substitute uptime for
        // CPU/TAI/alarm clocks, or imply that RAW/COARSE support sleeping.
        2 | 4 | 5 | 6 | 8 | 9 | 11 => {
            return EmulationAction::Return(-(EOPNOTSUPP as isize));
        }
        _ => return EmulationAction::Return(-(EINVAL as isize)),
    }
    sleep_action(
        runtime,
        pid,
        context,
        context.args[2],
        context.args[0],
        context.args[1] & 1 != 0, // TIMER_ABSTIME; Linux ignores other flag bits.
    )
}

fn sleep_action(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
    request: Word,
    clock_id: Word,
    absolute: bool,
) -> EmulationAction {
    let deadline = match sleep_deadline(runtime, pid, request, clock_id, absolute) {
        Ok(Some(deadline)) => deadline,
        Ok(None) => return EmulationAction::Return(0),
        Err(errno) => return EmulationAction::Return(-(errno as isize)),
    };
    match park_sleep(runtime, pid, context, deadline) {
        Ok(()) => EmulationAction::Park,
        Err(errno) => EmulationAction::Return(-(errno as isize)),
    }
}

pub(super) fn park_sleep(
    runtime: &mut Runtime, pid: Word, context: LinuxSyscallContext, deadline: Word,
) -> Result<(), i32> {
    let index = runtime.managed_slot(pid).ok_or(ESRCH)?;
    let process = &mut runtime.managed[index];
    process.sleep_waiting = true;
    process.sleep_deadline = deadline;
    process.sleep_context = context;
    runtime.sleepers.insert(index);
    if let Err(errno) = arm_clock_timer(runtime) {
        let process = &mut runtime.managed[index];
        process.sleep_waiting = false;
        process.sleep_deadline = 0;
        process.sleep_context = LinuxSyscallContext::EMPTY;
        runtime.sleepers.remove(index);
        return Err(errno);
    }
    Ok(())
}

pub(super) fn sleep_deadline(
    runtime: &mut Runtime,
    pid: Word,
    request: Word,
    clock_id: Word,
    absolute: bool,
) -> Result<Option<Word>, i32> {
    if request == 0 {
        return Err(EFAULT);
    }
    let [seconds, nanoseconds] = read_guest_words(runtime, pid, request)
        .map_err(|_| EFAULT)?.map(|v| v as i64);
    if seconds < 0 || !(0..1_000_000_000).contains(&nanoseconds) {
        return Err(EINVAL);
    }

    if !absolute && seconds == 0 && nanoseconds == 0 {
        return Ok(None);
    }
    let mut seconds = seconds as Word;
    let nanoseconds = nanoseconds as Word;
    let base = if absolute && clock_id == 0 {
        super::realtime::realtime(runtime)?;
        let (epoch, anchor) = runtime.realtime_anchor.ok_or(EIO)?;
        if seconds < epoch {
            return Ok(None);
        }
        seconds -= epoch;
        // Convert from the same RTC anchor as CLOCK_REALTIME, avoiding a
        // second rounding of now's fractional nanoseconds at low tick rates.
        anchor
    } else {
        refresh_clock(runtime)?;
        if absolute {
            0
        } else {
            runtime.monotonic_ticks
        }
    };
    let hz = runtime.monotonic_tick_hz;
    let ticks = if hz == 1_000_000_000 {
        seconds.saturating_mul(1_000_000_000).saturating_add(nanoseconds)
    } else {
        (seconds as u128 * hz as u128 + (nanoseconds as u128 * hz as u128).div_ceil(1_000_000_000))
            .min(Word::MAX as u128) as Word
    };
    let deadline = base.saturating_add(ticks);
    if deadline <= runtime.monotonic_ticks {
        return Ok(None);
    }
    Ok(Some(deadline))
}

pub(super) fn refresh_clock(runtime: &mut Runtime) -> Result<(), i32> {
    refresh_clock_for(runtime, false)
}

fn refresh_clock_for(runtime: &mut Runtime, query: bool) -> Result<(), i32> {
    if runtime.timer_port == 0 {
        // Initial absence is not a permanent failure: policy can start/import
        // the provider later. Never substitute a clock or call descriptor zero.
        nanami_client::registry::connect_timer_service(crate::abi::SLOT_TIMER_SERVICE)
            .map_err(map_request_error)?;
        runtime.timer_port =
            nanami_runtime::ipc::process_slot_descriptor(crate::abi::SLOT_TIMER_SERVICE);
    }
    let sample = if LOCAL && query {
        runtime.clock_reader.sample_query(runtime.timer_port)
    } else if LOCAL {
        runtime.clock_reader.sample(runtime.timer_port)
    } else {
        nanami_client::timer::timer_service_monotonic_ticks(runtime.timer_port)
    };
    let (ticks, tick_hz) = sample.map_err(map_request_error)?;
    if tick_hz == 0 {
        return Err(EIO);
    }
    runtime.monotonic_ticks = ticks;
    runtime.monotonic_tick_hz = tick_hz;
    #[cfg(feature = "wait-shape")]
    super::wait_shape::clock(runtime, ticks, tick_hz);
    Ok(())
}
