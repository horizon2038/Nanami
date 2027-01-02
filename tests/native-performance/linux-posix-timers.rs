//! Production timer syscalls and signal state; only clock/guest memory/IPC mocked.
#![allow(dead_code)]
extern crate alloc;
extern crate self as nanami_runtime;
pub type Word = usize;
const EAGAIN: i32 = 11;
const EFAULT: i32 = 14;
const EINVAL: i32 = 22;
const EIO: i32 = 5;
const ESRCH: i32 = 3;
const EOPNOTSUPP: i32 = 95;
mod process {
    pub type HardwareContext = [usize; 35];
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/signals.rs"]
mod signals;
#[path = "../../nanami/servers/apps/alter/shared/src/common/pid_namespace.rs"]
mod pid_model;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/pid_namespace.rs"]
mod pid_namespace;
struct LinuxSyscallContext { number: Word, args: [Word; 6] }
use x86::*;
mod common {
    pub mod context { pub use crate::pid_model::PidNamespace; }
    pub(crate) use crate::signals;
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/arch/aarch64.rs"]
mod arm;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/signal_timers.rs"]
mod interval_timers;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/posix_timers.rs"]
mod posix_timers;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/arch/x86_64.rs"]
mod x86;

fn timers_deadline(runtime: &Runtime) -> Option<Word> {
    runtime.managed.iter()
        .filter(|p| p.pid != 0 && !p.exited)
        .filter_map(|p| p.signals().and_then(|s| s.timer_status().0))
        .min()
}

#[derive(Default)]
struct Root { pid_namespace: pid_model::PidNamespace }
struct Process {
    rootfs: Root,
    parent_pid: Word,
    pid: Word,
    tgid: Word,
    exited: bool,
    signals: signals::Signals,
}
impl Process {
    fn signals(&self) -> Option<&signals::Signals> {
        Some(&self.signals)
    }
    fn signals_mut(&mut self) -> &mut signals::Signals {
        &mut self.signals
    }
}
struct Runtime {
    managed: Vec<Process>,
    scratch: Box<[u8; 4096]>,
    posix_scratch: Word,
    monotonic_ticks: Word,
    monotonic_tick_hz: Word,
    realtime_anchor: Option<(Word, Word)>,
    clock_error: bool,
    alarm_error: bool,
    copy_error: bool,
    alarms: Vec<Option<Word>>,
    clock_deadline: Option<Word>,
    process_timers: bool,
}
impl Runtime {
    fn new() -> Self {
        let mut scratch = Box::new([0; 4096]);
        let leader = signals::Signals::new();
        let helper = leader.clone_task(true, true);
        Self {
            managed: vec![
                Process {
                    rootfs: Root::default(), parent_pid: 0,
                    pid: 10,
                    tgid: 10,
                    exited: false,
                    signals: leader,
                },
                Process {
                    rootfs: Root::default(), parent_pid: 0,
                    pid: 11,
                    tgid: 10,
                    exited: false,
                    signals: helper,
                },
                Process {
                    rootfs: Root::default(), parent_pid: 0,
                    pid: 20,
                    tgid: 20,
                    exited: false,
                    signals: signals::Signals::new(),
                },
            ],
            posix_scratch: scratch.as_mut_ptr() as Word,
            scratch,
            monotonic_ticks: 100,
            monotonic_tick_hz: 1000,
            realtime_anchor: None,
            clock_error: false,
            alarm_error: false,
            copy_error: false,
            alarms: vec![],
            clock_deadline: None,
            process_timers: false,
        }
    }
    fn managed_process(&self, pid: Word) -> Option<&Process> {
        self.managed.iter().find(|process| process.pid == pid)
    }
    fn managed_process_mut(&mut self, pid: Word) -> Option<&mut Process> {
        self.managed.iter_mut().find(|process| process.pid == pid)
    }
    fn thread_group(&self, pid: Word) -> Word {
        self.managed_process(pid)
            .map_or(pid, |process| process.tgid)
    }
    fn timer(&self, id: i32) -> signals::posix_timers::Timer {
        *self.managed[0]
            .signals
            .posix_timers
            .borrow()
            .get(id)
            .unwrap()
    }
}
fn refresh_clock(runtime: &mut Runtime) -> Result<(), i32> {
    if runtime.clock_error {
        return Err(EIO);
    }
    Ok(())
}
fn arm_clock_timer(runtime: &mut Runtime) -> Result<(), i32> {
    if runtime.alarm_error {
        // Exercise rollback after the last active timer was disarmed.
        runtime.process_timers = false;
        return Err(EIO);
    }
    let deadline = timers_deadline(runtime);
    runtime.alarms.push(deadline);
    runtime.clock_deadline = deadline;
    Ok(())
}
fn split_ticks(ticks: Word, hz: Word) -> (Word, Word) {
    (
        ticks / hz,
        ((ticks % hz) as u128 * 1_000_000_000 / hz as u128) as Word,
    )
}
fn read_target_memory(runtime: &Runtime, _: Word, pointer: Word, bytes: Word) -> Result<(), i32> {
    if pointer < 4096 {
        return Err(EFAULT);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(pointer as *const u8, runtime.posix_scratch as *mut u8, bytes);
    }
    Ok(())
}
fn copyout_owned(runtime: &Runtime, _: Word, pointer: Word, bytes: &[u8]) -> Result<(), i32> {
    if pointer < 4096 || runtime.copy_error {
        return Err(EFAULT);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer as *mut u8, bytes.len());
    }
    Ok(())
}
fn write_target_memory(
    runtime: &Runtime,
    pid: Word,
    pointer: Word,
    bytes: Word,
) -> Result<(), i32> {
    copyout_owned(runtime, pid, pointer, &runtime.scratch[..bytes])
}
mod signal_frame {
    pub fn put(bytes: &mut [u8], offset: usize, value: usize) {
        bytes[offset..offset + 8].copy_from_slice(&(value as u64).to_le_bytes());
    }
}
fn read_shm_u64(runtime: &Runtime, offset: usize) -> Word {
    u64::from_le_bytes(runtime.scratch[offset..offset + 8].try_into().unwrap()) as Word
}
fn read_shm_u32(runtime: &Runtime, offset: usize) -> u32 {
    u32::from_le_bytes(runtime.scratch[offset..offset + 4].try_into().unwrap())
}
mod realtime {
    pub fn realtime(runtime: &mut super::Runtime) -> Result<(usize, usize), i32> {
        if runtime.realtime_anchor.is_none() {
            runtime.realtime_anchor = Some((1000, 100));
        }
        Ok((1000, 0))
    }
}
mod signals_runtime {
    use super::*;
    pub fn queue(runtime: &mut Runtime, pid: Word, info: signals::Info) -> Result<(), i32> {
        let process = runtime.managed_process_mut(pid).ok_or(ESRCH)?;
        if process.exited {
            return Err(ESRCH);
        }
        assert!(process.signals.enqueue(info));
        Ok(())
    }
    pub fn queue_group(runtime: &mut Runtime, pid: Word, info: signals::Info) -> Result<(), i32> {
        assert!(runtime
            .managed_process_mut(pid)
            .ok_or(ESRCH)?
            .signals
            .enqueue_group(info));
        Ok(())
    }
}
fn event(kind: i32, signo: i32, value: u64, tid: i32) -> [u8; 64] {
    let mut result = [0u8; 64];
    result[0..8].copy_from_slice(&value.to_le_bytes());
    result[8..12].copy_from_slice(&signo.to_le_bytes());
    result[12..16].copy_from_slice(&kind.to_le_bytes());
    result[16..20].copy_from_slice(&tid.to_le_bytes());
    result
}
fn create(runtime: &mut Runtime, clock: Word, event: Option<&[u8; 64]>) -> i32 {
    let mut result = [0xa5; 8];
    assert_eq!(
        posix_timers::create(
            runtime,
            10,
            clock,
            event.map_or(0, |value| value.as_ptr() as Word),
            result.as_mut_ptr() as Word
        ),
        Ok(0)
    );
    assert_eq!(&result[4..], &[0xa5; 4]); // kernel_timer_t is int32, not timer_t.
    i32::from_le_bytes(result[..4].try_into().unwrap())
}
fn set(runtime: &mut Runtime, id: i32, flags: Word, spec: &[u64; 4]) -> Result<Word, i32> {
    posix_timers::set(runtime, 10, id as Word, flags, spec.as_ptr() as Word, 0)
}

#[test]
fn syscall_numbers_and_creation_have_the_linux_wire_widths() {
    assert_eq!(x86::SYS_RT_TGSIGQUEUEINFO, 297);
    assert_eq!(arm::SYS_RT_TGSIGQUEUEINFO, 240);
    assert_eq!(
        [
            x86::SYS_TIMER_CREATE,
            x86::SYS_TIMER_SETTIME,
            x86::SYS_TIMER_GETTIME,
            x86::SYS_TIMER_GETOVERRUN,
            x86::SYS_TIMER_DELETE
        ],
        [222, 223, 224, 225, 226]
    );
    assert_eq!(
        [
            arm::SYS_TIMER_CREATE,
            arm::SYS_TIMER_SETTIME,
            arm::SYS_TIMER_GETTIME,
            arm::SYS_TIMER_GETOVERRUN,
            arm::SYS_TIMER_DELETE
        ],
        [107, 110, 108, 109, 111]
    );
    let mut runtime = Runtime::new();
    let id = create(&mut runtime, 1, None);
    assert_eq!(
        runtime.timer(id).notify,
        signals::posix_timers::Notify::Signal {
            signal: 14,
            value: id as usize,
            tid: None
        }
    );
    assert_eq!(timers_deadline(&runtime), None);
    assert_eq!(posix_timers::delete(&mut runtime, 10, id as Word), Ok(0));
    let next = create(&mut runtime, 1, None);
    assert_ne!(next, id); // stale IDs are not immediately reused.
    assert_eq!(
        posix_timers::overrun(&runtime, 20, next as Word),
        Err(EINVAL)
    );
}

#[test]
fn sigev_thread_id_delivers_si_timer_and_the_original_callback_pointer_only_to_helper() {
    let mut runtime = Runtime::new();
    let value = 0x1234567887654321;
    let id = create(&mut runtime, 1, Some(&event(4, 32, value, 11)));
    assert_eq!(set(&mut runtime, id, 0, &[0, 0, 0, 1]), Ok(0));
    assert_eq!(timers_deadline(&runtime), Some(101)); // round up, never early.
    posix_timers::expire(&mut runtime);
    assert!(!runtime.managed[1].signals.has_pending());
    runtime.monotonic_ticks = 101;
    posix_timers::expire(&mut runtime);
    assert!(!runtime.managed[0].signals.has_pending());
    let info = runtime.managed[1]
        .signals
        .take_matching(signals::bit(32))
        .unwrap();
    assert_eq!(info.signal(), 32);
    assert_eq!(info.timer_id(), Some(id));
    assert_eq!(
        u64::from_le_bytes(info.bytes[24..32].try_into().unwrap()),
        value
    );
    assert_eq!(timers_deadline(&runtime), None);
}

#[test]
fn pending_periodic_timer_has_no_wake_storm_and_counts_lazy_overruns() {
    let mut runtime = Runtime::new();
    let id = create(&mut runtime, 1, None);
    assert_eq!(
        set(&mut runtime, id, 0, &[0, 10_000_000, 0, 20_000_000]),
        Ok(0)
    );
    assert!(runtime.process_timers);
    runtime.monotonic_ticks = 120;
    posix_timers::expire(&mut runtime);
    assert_eq!(runtime.managed[1].signals.timer_status(), (None, true));
    assert_eq!(timers_deadline(&runtime), None);
    runtime.monotonic_ticks = 159;
    posix_timers::refresh_pending(&mut runtime, 11);
    assert_eq!(runtime.managed[0].signals.pending.len(), 0); // process-directed queue
    assert_eq!(posix_timers::overrun(&runtime, 10, id as Word), Ok(0));
    let info = runtime.managed[0]
        .signals
        .take_matching(signals::bit(14))
        .unwrap();
    assert_eq!(
        u32::from_le_bytes(info.bytes[20..24].try_into().unwrap()),
        3
    );
    assert_eq!(posix_timers::overrun(&runtime, 10, id as Word), Ok(3));
    assert_eq!(timers_deadline(&runtime), Some(160));
    runtime.managed[0].signals.restore_pending(info, true);
    assert_eq!(timers_deadline(&runtime), None);
    assert_eq!(posix_timers::overrun(&runtime, 10, id as Word), Ok(0));
    runtime.managed[0]
        .signals
        .take_matching(signals::bit(14))
        .unwrap();
    assert_eq!(timers_deadline(&runtime), Some(160));
}

#[test]
fn different_timers_using_one_standard_signal_do_not_coalesce_into_a_stuck_timer() {
    let mut runtime = Runtime::new();
    for _ in 0..2 {
        let id = create(&mut runtime, 1, None);
        set(&mut runtime, id, 0, &[0, 0, 0, 1]).unwrap();
    }
    runtime.monotonic_ticks += 1;
    posix_timers::expire(&mut runtime);
    let first = runtime.managed[0]
        .signals
        .take_matching(signals::bit(14))
        .unwrap();
    let second = runtime.managed[0]
        .signals
        .take_matching(signals::bit(14))
        .unwrap();
    assert_ne!(first.timer_id(), second.timer_id());
    assert!(!runtime.managed[0]
        .signals
        .posix_timers
        .borrow()
        .has_pending());
}

#[test]
fn query_disarm_replace_alias_and_absolute_realtime_preserve_timer_semantics() {
    let mut runtime = Runtime::new();
    let id = create(&mut runtime, 0, None);
    set(&mut runtime, id, 1, &[0, 200_000_000, 1001, 50_000_000]).unwrap();
    assert_eq!(timers_deadline(&runtime), Some(1150));
    let mut output = [0u64; 4];
    assert_eq!(
        posix_timers::get(&mut runtime, 11, id as Word, output.as_mut_ptr() as Word),
        Ok(0)
    );
    assert_eq!(output, [0, 200_000_000, 1, 50_000_000]);
    let mut aliased = [0u64, 100_000_000, 0, 500_000_000];
    let pointer = aliased.as_mut_ptr() as Word;
    assert_eq!(
        posix_timers::set(&mut runtime, 10, id as Word, 0, pointer, pointer),
        Ok(0)
    );
    assert_eq!(aliased, output);
    assert_eq!(runtime.timer(id).deadline, Some(600));
    set(&mut runtime, id, 0, &[0; 4]).unwrap();
    posix_timers::get(&mut runtime, 10, id as Word, output.as_mut_ptr() as Word).unwrap();
    assert_eq!(output, [0; 4]);
    set(&mut runtime, id, 1, &[0, 0, 999, 1]).unwrap();
    posix_timers::expire(&mut runtime);
    assert!(runtime.managed[0].signals.has_pending());
}

#[test]
fn none_timers_are_queryable_without_scheduling_spurious_alarms() {
    let mut runtime = Runtime::new();
    let id = create(&mut runtime, 7, Some(&event(1, 999, 0, -1)));
    set(&mut runtime, id, 0, &[0, 100_000_000, 0, 100_000_000]).unwrap();
    assert_eq!(timers_deadline(&runtime), None);
    runtime.monotonic_ticks = 350;
    let mut output = [0u64; 4];
    posix_timers::get(&mut runtime, 10, id as Word, output.as_mut_ptr() as Word).unwrap();
    assert_eq!(output, [0, 100_000_000, 0, 50_000_000]);
    assert!(!runtime.managed[0].signals.has_pending());
}

#[test]
fn invalid_input_copyout_and_alarm_errors_do_not_install_new_settings() {
    let mut runtime = Runtime::new();
    let mut result = 0i32;
    for event in [
        event(2, 14, 0, 0),
        event(99, 14, 0, 0),
        event(0, 0, 0, 0),
        event(0, 65, 0, 0),
        event(4, 32, 0, 20),
        event(4, 32, 0, -1),
    ] {
        assert_eq!(
            posix_timers::create(
                &mut runtime,
                10,
                1,
                event.as_ptr() as Word,
                &mut result as *mut _ as Word
            ),
            Err(EINVAL)
        );
    }
    assert_eq!(
        posix_timers::create(&mut runtime, 10, 99, 0, &mut result as *mut _ as Word),
        Err(EINVAL)
    );
    assert_eq!(
        posix_timers::create(&mut runtime, 10, 2, 0, &mut result as *mut _ as Word),
        Err(EOPNOTSUPP)
    );
    assert_eq!(posix_timers::create(&mut runtime, 10, 1, 0, 0), Err(EFAULT));
    assert!(runtime.managed[0]
        .signals
        .posix_timers
        .borrow()
        .entries
        .is_empty());
    let id = create(&mut runtime, 1, None);
    set(&mut runtime, id, 0, &[0, 0, 1, 0]).unwrap();
    let original = runtime.timer(id).deadline;
    for spec in [
        [0, 0, u64::MAX, 0],
        [0, 1_000_000_000, 0, 1],
        [0, 0, 0, 1_000_000_000],
    ] {
        assert_eq!(set(&mut runtime, id, 0, &spec), Err(EINVAL));
        assert_eq!(runtime.timer(id).deadline, original);
    }
    assert_eq!(set(&mut runtime, id, 2, &[0; 4]), Err(EINVAL));
    runtime.alarm_error = true;
    assert_eq!(set(&mut runtime, id, 0, &[0; 4]), Err(EIO));
    assert!(runtime.process_timers);
    assert_eq!(runtime.timer(id).deadline, original);
    runtime.alarm_error = false;
    runtime.copy_error = true;
    assert_eq!(
        posix_timers::set(
            &mut runtime,
            10,
            id as Word,
            0,
            [0u64; 4].as_ptr() as Word,
            &mut result as *mut _ as Word
        ),
        Err(EFAULT)
    );
    assert_eq!(runtime.timer(id).deadline, original);
}

#[test]
fn fork_does_not_inherit_timers_threads_share_them_and_exec_deletes_them() {
    let mut runtime = Runtime::new();
    let id = create(&mut runtime, 1, None);
    assert!(runtime.managed[0]
        .signals
        .fork()
        .posix_timers
        .borrow()
        .entries
        .is_empty());
    assert!(runtime.managed[0]
        .signals
        .clone_task(true, false)
        .posix_timers
        .borrow()
        .entries
        .is_empty());
    assert!(runtime.managed[1]
        .signals
        .posix_timers
        .borrow()
        .get(id)
        .is_some());
    runtime.managed[0].signals.timer.set(signals::Timer {
        deadline: Some(500),
        interval: 0,
    });
    runtime.managed[0].signals.exec();
    assert!(runtime.managed[0]
        .signals
        .posix_timers
        .borrow()
        .entries
        .is_empty());
    assert_eq!(runtime.managed[0].signals.timer.get().deadline, Some(500)); // ITIMER_REAL survives.
}

#[test]
fn overrun_saturates_without_arithmetic_wrap_or_iterating_each_expiration() {
    let mut timers = signals::posix_timers::Timers::default();
    let id = timers.create(1, None).unwrap();
    timers.get_mut(id).unwrap().arm(Some(0), 1);
    let info = timers.get_mut(id).unwrap().advance(usize::MAX).unwrap();
    let info = timers.complete(info);
    assert_eq!(
        u32::from_le_bytes(info.bytes[20..24].try_into().unwrap()),
        i32::MAX as u32
    );
    assert_eq!(timers.get(id).unwrap().deadline, None);
}

#[test]
fn discarding_a_pending_timer_signal_keeps_periodic_timers_rearmable() {
    let mut runtime = Runtime::new();
    let id = create(&mut runtime, 1, Some(&event(0, 20, 1, 0)));
    set(&mut runtime, id, 0, &[0, 10_000_000, 0, 10_000_000]).unwrap();
    runtime.monotonic_ticks = 110;
    posix_timers::expire(&mut runtime);
    assert_eq!(timers_deadline(&runtime), None);
    runtime.managed[0].signals.discard_stops();
    assert_eq!(timers_deadline(&runtime), Some(120));
    assert!(!runtime.managed[0].signals.has_pending());
}

fn itimer_set(runtime: &mut Runtime, pid: Word, input: &[u64; 4]) -> Result<Word, i32> {
    interval_timers::set(runtime, pid, 0, input.as_ptr() as Word, 0)
}

#[test]
fn interval_timer_replacement_keeps_an_earlier_unrelated_alarm() {
    let mut runtime = Runtime::new();
    let id = create(&mut runtime, 1, None);
    set(&mut runtime, id, 0, &[0, 0, 0, 5_000_000]).unwrap();
    assert_eq!(runtime.clock_deadline, Some(105));
    itimer_set(&mut runtime, 10, &[0, 0, 0, 10_000]).unwrap();
    assert_eq!(runtime.managed[0].signals.timer.get().deadline, Some(110));
    assert_eq!(runtime.clock_deadline, Some(105));
    itimer_set(&mut runtime, 11, &[0, 1_000, 0, 20_000]).unwrap();
    assert_eq!(runtime.managed[0].signals.timer.get().deadline, Some(120));
    assert_eq!(runtime.managed[0].signals.timer.get().interval, 1);
    itimer_set(&mut runtime, 10, &[0, 0, 0, 0]).unwrap();
    assert_eq!(runtime.clock_deadline, Some(105));
}

#[test]
fn interval_timer_earliest_replacement_and_ties_preserve_the_global_minimum() {
    let mut runtime = Runtime::new();
    itimer_set(&mut runtime, 10, &[0, 0, 0, 10_000]).unwrap();
    let id = create(&mut runtime, 1, None);
    set(&mut runtime, id, 0, &[0, 0, 0, 10_000_000]).unwrap();
    assert_eq!(runtime.clock_deadline, Some(110));
    itimer_set(&mut runtime, 10, &[0, 0, 0, 20_000]).unwrap();
    assert_eq!(runtime.clock_deadline, Some(110));
    itimer_set(&mut runtime, 10, &[0, 0, 0, 1_000]).unwrap();
    assert_eq!(runtime.clock_deadline, Some(101));
    itimer_set(&mut runtime, 10, &[0, 0, 0, 0]).unwrap();
    assert_eq!(runtime.clock_deadline, Some(110));
}

#[test]
fn interval_timer_scheduling_failure_preserves_the_old_timer_and_alarm() {
    let mut runtime = Runtime::new();
    itimer_set(&mut runtime, 10, &[0, 5_000, 0, 10_000]).unwrap();
    let previous = runtime.managed[0].signals.timer.get();
    runtime.alarm_error = true;
    assert_eq!(
        itimer_set(&mut runtime, 10, &[0, 8_000, 0, 20_000]),
        Err(EIO)
    );
    assert!(runtime.process_timers);
    let actual = runtime.managed[0].signals.timer.get();
    assert_eq!(
        (actual.deadline, actual.interval),
        (previous.deadline, previous.interval)
    );
    assert_eq!(runtime.clock_deadline, Some(110));
}

#[test]
fn alarm_hint_survives_thread_exit_and_failed_disarm() {
    let mut runtime = Runtime::new();
    assert_eq!(interval_timers::alarm(&mut runtime, 11, 2), Ok(0));
    assert!(runtime.process_timers);
    runtime.managed[1].exited = true;
    assert_eq!(timers_deadline(&runtime), Some(2100));
    runtime.alarm_error = true;
    assert_eq!(interval_timers::alarm(&mut runtime, 10, 0), Err(EIO));
    assert!(runtime.process_timers);
    assert_eq!(timers_deadline(&runtime), Some(2100));
    runtime.alarm_error = false;
    assert_eq!(interval_timers::alarm(&mut runtime, 10, 0), Ok(2));
    assert_eq!(timers_deadline(&runtime), None);
}

#[test]
fn interval_timer_old_value_is_copied_before_mutation_even_for_overlapping_buffers() {
    let mut runtime = Runtime::new();
    itimer_set(&mut runtime, 10, &[0, 5_000, 0, 20_000]).unwrap();
    runtime.monotonic_ticks = 107;
    let mut buffer = [0u64, 9_000, 0, 40_000];
    let pointer = buffer.as_mut_ptr() as Word;
    interval_timers::set(&mut runtime, 11, 0, pointer, pointer).unwrap();
    assert_eq!(buffer, [0, 5_000, 0, 13_000]);
    let actual = runtime.managed[0].signals.timer.get();
    assert_eq!((actual.interval, actual.deadline), (9, Some(147)));
    runtime.copy_error = true;
    assert_eq!(
        interval_timers::set(&mut runtime, 10, 0, pointer, pointer),
        Err(EFAULT)
    );
    let after = runtime.managed[0].signals.timer.get();
    assert_eq!(
        (after.interval, after.deadline),
        (actual.interval, actual.deadline)
    );
}

#[test]
fn interval_timer_invalid_timevals_and_output_never_change_state() {
    for input in [
        [u64::MAX, 0, 0, 0],
        [0, 1_000_000, 0, 0],
        [0, 0, u64::MAX, 0],
        [0, 0, 0, 1_000_000],
        [0, 0, u64::MAX / 2, 0],
    ] {
        let mut runtime = Runtime::new();
        assert_eq!(itimer_set(&mut runtime, 10, &input), Err(EINVAL));
        assert_eq!(runtime.managed[0].signals.timer.get().deadline, None);
        assert!(runtime.alarms.is_empty());
    }
    let mut runtime = Runtime::new();
    assert_eq!(interval_timers::set(&mut runtime, 10, 0, 1, 0), Err(EFAULT));
    assert_eq!(interval_timers::set(&mut runtime, 10, 3, 0, 0), Err(EINVAL));
    assert_eq!(
        interval_timers::set(&mut runtime, 10, 1, 0, 0),
        Err(EOPNOTSUPP)
    );
    assert!(runtime.alarms.is_empty());
}

#[test]
fn interval_timer_expiration_skips_missed_periods_and_queues_one_group_signal() {
    let mut runtime = Runtime::new();
    itimer_set(&mut runtime, 10, &[0, 5_000, 0, 10_000]).unwrap();
    runtime.monotonic_ticks = 127;
    interval_timers::expire(&mut runtime);
    assert_eq!(runtime.managed[0].signals.timer.get().deadline, Some(130));
    let info = runtime.managed[1].signals.next().unwrap();
    assert_eq!(info.signal(), 14);
    assert!(runtime.managed[0].signals.next().is_none());
    interval_timers::expire(&mut runtime);
    assert!(!runtime.managed[0].signals.has_pending());
}

#[path = "guest-record-transport.rs"]
mod guest_records;
use guest_records::*;

#[test]
fn timer_target_and_signal_ids_resolve_in_the_callers_pid_namespace() {
    let mut rt = Runtime::new();
    let root = pid_model::PidNamespace::INITIAL;
    let child = root.child(10);
    rt.managed[0].rootfs.pid_namespace = child;
    rt.managed[1].rootfs.pid_namespace = child;
    rt.managed[0].parent_pid = 20;
    assert_eq!(pid_namespace::ppid(&rt, 10), Ok(0));
    assert_eq!(pid_namespace::tgid(&rt, 11), Ok(1));
    assert_eq!(pid_namespace::tid(&rt, 11), Ok(11));
    assert_eq!(pid_namespace::resolve(&rt, 11, 1), Ok(10));
    assert_eq!(pid_namespace::resolve(&rt, 11, 10), Err(ESRCH));
    assert_eq!(pid_namespace::resolve(&rt, 11, 20), Err(ESRCH));
    assert_eq!(pid_namespace::resolve(&rt, 20, 10), Ok(10));
    let mut syscall = LinuxSyscallContext { number: SYS_TGKILL, args: [1, 11, 0, 0, 0, 0] };
    pid_namespace::translate(&rt, 11, &mut syscall).unwrap();
    assert_eq!(syscall.args[..2], [10, 11]);

    // Resolve both IDs. The signal number and siginfo pointer are not PIDs.
    let mut queued = LinuxSyscallContext { number: SYS_RT_TGSIGQUEUEINFO, args: [1, 1, 34, 0x1234, 0, 0] };
    pid_namespace::translate(&rt, 11, &mut queued).unwrap();
    assert_eq!(queued.args, [10, 10, 34, 0x1234, 0, 0]);
    for (group, tid, error) in [(1, 0, EINVAL), (1, Word::MAX, EINVAL), (0, 11, EINVAL),
                                (1, 20, ESRCH), (20, 11, ESRCH)] {
        queued.args = [group, tid, 34, 0x1234, 0, 0];
        assert_eq!(pid_namespace::translate(&rt, 11, &mut queued), Err(error));
    }
    assert!(!pid_namespace::accepts(&rt, 11, 10, signals::SIGKILL));
    assert!(pid_namespace::accepts(&rt, 20, 10, signals::SIGKILL));
}
