#![allow(dead_code)]
extern crate self as a9n_abi;
extern crate self as nanami_client;
extern crate self as nanami_runtime;
// Real reporting uses the KVM adapter; this harness tests the timer algorithm.
#[cfg(feature = "wait-shape")]
mod wait_shape {
    pub(super) fn report(_: &mut super::Runtime) {}
    pub(super) fn clock(_: &mut super::Runtime, _: usize, _: usize) {}
}
use std::cell::RefCell;
thread_local! {
    static STOPPED_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
pub use std::println;
pub type Word = usize;
pub const PROCESS_SLOT_NOTIFICATION: Word = 18;
const ALTER_FB_PRESENT_HZ: Word = 60;
const EFAULT: i32 = 14;
const EINVAL: i32 = 22;
const EIO: i32 = 5;
const EOPNOTSUPP: i32 = 95;
const ESRCH: i32 = 3;
const LINUX_CPU_MASK_BYTES: Word = 8;
const LINUX_ITIMERVAL_BYTES: Word = 32;
const LINUX_ITIMER_PROF: Word = 2;
const LINUX_PAGE_SIZE: Word = 4096;
const SYS_NANOSLEEP: Word = 35;
const SYS_CLOCK_NANOSLEEP: Word = 230;

#[derive(Default, Clone, Copy)]
struct LinuxSyscallContext {
    number: Word,
    args: [Word; 6],
}
impl LinuxSyscallContext {
    const EMPTY: Self = Self {
        number: 0,
        args: [0; 6],
    };
}
#[derive(Debug, PartialEq)]
enum EmulationAction {
    Return(isize),
    Park,
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/pid_namespace.rs"]
mod namespace;
#[derive(Default, Clone, Copy)]
struct Context { leader: Word, pid_namespace: namespace::PidNamespace }
#[derive(Default, Clone, Copy)]
struct Job { nice: i32 }
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum OsPersonality {
    #[default]
    Linux,
    FreeBsd,
}
#[derive(Default, Clone, Copy)]
struct Process {
    cpu_time: cpu_time::ThreadTime,
    job: Job,
    tgid: Word,
    cpu_mask: Word,
    vm_group: Word,
    rootfs: Context,
    pid: Word,
    pcb: Word,
    personality: OsPersonality,
    sleep_waiting: bool,
    sleep_deadline: Word,
    sleep_context: LinuxSyscallContext,
    exited: bool,
    readiness_wait: Option<ReadinessWait>,
    stopped: bool,
    timer: Option<Word>,
}
impl Process {
    fn write_wait_result(&mut self, context: LinuxSyscallContext, value: isize) -> Result<(), ()> {
        process::write_personality_syscall_return(self.pcb, context, value, self.personality)
    }
    fn signals(&self) -> Option<&Self> { self.timer.map(|_| self) }
    fn timer_status(&self) -> (Option<Word>, bool) { (self.timer, self.timer.is_some()) }
    fn signal_stopped(&self) -> bool {
        self.stopped
    }
}
#[derive(Clone, Copy)]
struct ReadinessWait {
    deadline: Option<Word>,
}
mod state {
    pub mod readiness {
        pub const READY_TIMER: usize = 16;
        pub const READY_OBJECT: usize = 32;
    }
}
fn wake_readiness_waiters(_: &mut Runtime, _: Word) {}
mod signal_timers {
    pub fn expire(_: &mut super::Runtime) {}
}
mod deferred_mmap {
    #[derive(Default)]
    pub struct Controller { pub deadline: Option<usize> }
    pub fn watchdog(_: &mut super::Runtime) {}
}
mod posix_timers {
    pub fn expire(_: &mut super::Runtime) {}
}
mod futex {
    pub fn next_deadline(_: &super::Runtime) -> Option<usize> {
        None
    }
    pub fn pump_deadlines(_: &mut super::Runtime) {}
}
struct Timeline {
    deadline: Word,
}
mod virtgpu {
    pub mod driver {
        pub fn poll_timelines(runtime: &mut crate::Runtime) {
            // In this clock fixture every due completion is ready.
            let now = runtime.monotonic_ticks;
            if runtime.poll_objects.render_release_deadline.is_some_and(|d| d <= now) {
                runtime.poll_objects.render_release_deadline = None;
            }
            runtime.poll_objects.render_timelines.retain(|t| t.deadline > now);
        }
    }
}
#[derive(Default)]
struct PollObjects {
    render_release_deadline: Option<Word>,
    render_timelines: Vec<Timeline>,
}
struct TimerEvents { drm: bool }
impl PollObjects {
    fn timer_deadline(&self) -> Option<Word> {
        None
    }
    fn expire_timers(&mut self, _: Word) -> TimerEvents { TimerEvents { drm: false } }
}
mod signals_runtime {
    pub fn pump(_: &mut super::Runtime, _: usize) {}
    pub fn timed_wait_expired(_: &mut super::Runtime, _: usize, _: usize) -> isize {
        0
    }
}
#[derive(Default, Clone, Copy)]
struct Graphics {
    active: bool,
    guest_pid: Word,
    guest_framebuffer: Word,
    honoka_polls_framebuffer: bool,
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/wait_slots.rs"]
mod wait_slots;

// Scan all parked slots to exercise deadline selection independently
// of the source filter covered by linux-readiness.
impl wait_slots::WaitSlots {
    fn next_deadline(&self, limit: usize, mut live: impl FnMut(usize) -> Option<Word>) -> Option<Word> {
        let mut cursor = 0;
        let mut next = None;
        while let Some(index) = self.next(cursor, limit) {
            cursor = index + 1;
            if let Some(end) = live(index) { next = Some(end.min(next.unwrap_or(end))); }
        }
        next
    }
}

#[path = "../../nanami/servers/apps/alter/shared/src/common/state/fault_route.rs"]
mod fault_route;
use fault_route::FaultRoute;
#[derive(Clone, Copy, Debug)]
pub enum RequestError { Status(Word), Transport, Protocol }

#[derive(Default)]
struct Runtime {
    current_fault_pid: Word,
    online_cores: Word,
    fault_routes: [std::cell::Cell<FaultRoute>; 4],
    sleepers: wait_slots::WaitSlots,
    readiness_waiters: wait_slots::WaitSlots,
    process_timers: bool,
    cpu_accounting: cpu_time::Accounting,
    audio: deferred_mmap::Controller,
    deferred_mmap: deferred_mmap::Controller,
    poll_objects: PollObjects,
    posix_scratch: Word,
    timer_port: Word,
    clock_reader: timer::MonotonicReader,
    monotonic_ticks: Word,
    monotonic_tick_hz: Word,
    realtime_anchor: Option<(Word, Word)>,
    clock_deadline: Option<Word>,
    framebuffer_deadline: Option<Word>,
    managed: [Process; 4],
    graphics: [Graphics; 4],
}
pub type CapabilityResult = Result<(), ()>;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/cpu_time.rs"]
mod cpu_time;
impl Runtime {
    fn vm_member_indices(&self, _: Word) -> core::ops::Range<usize> {
        0..self.managed.len()
    }
    fn managed_slot(&self, pid: Word) -> Option<usize> {
        self.managed.iter().position(|p| p.pid == pid)
    }
    fn is_signal_stopped(&self, pid: Word) -> bool {
        STOPPED_QUERIES.with(|count| count.set(count.get() + 1));
        self.managed_process(pid)
            .is_some_and(Process::signal_stopped)
    }
    fn managed_process(&self, pid: Word) -> Option<&Process> {
        self.managed.iter().find(|p| p.pid == pid)
    }
    fn managed_process_mut(&mut self, pid: Word) -> Option<&mut Process> {
        self.managed.iter_mut().find(|p| p.pid == pid)
    }
}
#[derive(Default)]
struct Fake {
    moves: Vec<(Word, Word, usize)>,
    move_error: Option<RequestError>,
    cores: Word,
    masks: [Word; 4],
    mask_requests: Vec<(Word, Option<Word>)>,
    mask_failure: bool,
    suspended: Vec<Word>,
    killed: Vec<Word>,
    resume_error: bool,
    ticks: Word,
    hz: Word,
    clock_reads: usize,
    continuous_hz: Option<Word>,
    local_stamp: Option<u64>,
    clock_error: bool,
    alarm_error: bool,
    alarms: Vec<Option<Word>>,
    resumed: Vec<Word>,
    presented: usize,
    rtc_reads: usize,
    rtc_error: bool,
    write_error: bool,
    memory_writes: Vec<(Word, Word, Word)>,
    completed: Vec<(Word, Word)>,
    read_error: bool,
    timer_available: bool,
    timer_connects: usize,
}
pub mod diagnostics {
    pub fn local_stamp() -> Option<u64> {
        super::FAKE.with_borrow(|f| f.local_stamp)
    }
}
pub mod abi {
    pub const SLOT_RTC_SERVICE: usize = 32;
    pub const SLOT_TIMER_SERVICE: usize = 31;
}
pub mod ipc {
    pub fn process_slot_descriptor(slot: usize) -> usize {
        slot
    }
}
pub mod registry {
    pub fn connect_rtc_service(_: usize) -> Result<(), i32> {
        Ok(())
    }
    pub fn connect_timer_service(slot: usize) -> Result<(), i32> {
        assert_eq!(slot, super::abi::SLOT_TIMER_SERVICE);
        super::FAKE.with_borrow_mut(|fake| {
            fake.timer_connects += 1;
            if fake.timer_available {
                Ok(())
            } else {
                Err(super::EOPNOTSUPP)
            }
        })
    }
}
pub mod rtc {
    use super::*;
    #[derive(Clone, Copy)]
    pub struct RtcDateTime {
        pub year: u16,
        pub month: u8,
        pub day: u8,
        pub hour: u8,
        pub minute: u8,
        pub second: u8,
    }
    pub fn rtc_service_read(_: Word) -> Result<RtcDateTime, i32> {
        FAKE.with(|f| {
            let mut fake = f.borrow_mut();
            fake.rtc_reads += 1;
            if fake.rtc_error {
                return Err(EIO);
            }
            Ok(())
        })?;
        Ok(RtcDateTime {
            year: 2000,
            month: 2,
            day: 29,
            hour: 12,
            minute: 34,
            second: 56,
        })
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/realtime.rs"]
mod realtime;
thread_local! { static FAKE: RefCell<Fake> = RefCell::new(Fake::default()); }
pub mod timer {
    use super::*;
    #[derive(Default)]
    pub struct MonotonicReader { pub native_offset: Option<Word> }
    impl MonotonicReader {
        pub fn uses_tsc(&self) -> bool { self.native_offset.is_some() }
        pub fn set_alarm(&mut self, port: Word, slot: Word, deadline: Option<Word>) -> Result<(), i32> {
            timer_service_set_alarm_ticks(port, slot,
                deadline.map(|end| end.saturating_add(self.native_offset.unwrap_or(0))))
        }
        pub fn continuous_tick_hz(&self, port: Word) -> Option<Word> {
            if port == 0 { return None; }
            FAKE.with_borrow(|f| f.continuous_hz)
        }
        pub fn sample_query(&mut self, port: Word) -> Result<(Word, Word), i32> {
            self.sample(port)
        }
        pub fn sample(&mut self, port: Word) -> Result<(Word, Word), i32> {
            timer_service_monotonic_ticks(port)
        }
    }
    pub const TIMER_NOTIFICATION_IDENTIFIER_BIT: Word = 1 << 63;
    pub fn timer_service_monotonic_ticks(port: Word) -> Result<(Word, Word), i32> {
        assert_ne!(port, 0, "clock query used a missing capability");
        FAKE.with(|fake| {
            let mut fake = fake.borrow_mut();
            fake.clock_reads += 1;
            if fake.clock_error {
                Err(EIO)
            } else {
                Ok((fake.ticks, fake.hz))
            }
        })
    }
    pub fn timer_service_set_alarm_ticks(
        _: Word,
        _: Word,
        deadline: Option<Word>,
    ) -> Result<(), i32> {
        FAKE.with(|fake| {
            let mut fake = fake.borrow_mut();
            if fake.alarm_error {
                return Err(EIO);
            }
            fake.alarms.push(deadline);
            Ok(())
        })
    }
}
mod process {
    use super::*;
    pub fn write_personality_syscall_return(
        _: Word,
        _: LinuxSyscallContext,
        _: isize,
        _: OsPersonality,
    ) -> Result<(), ()> {
        Ok(())
    }
}
pub mod arch {
    pub mod process_control_block {
        pub fn resume(pcb: usize) -> Result<(), ()> {
            if super::super::FAKE.with_borrow(|f| f.resume_error) { return Err(()); }
            super::super::FAKE.with(|fake| fake.borrow_mut().resumed.push(pcb));
            Ok(())
        }
    }
}
fn map_request_error(error: i32) -> i32 {
    error
}

mod supervised {
    use super::*;
    pub fn balance_local_worker(pid: Word, idle: Word) -> Result<Option<Word>, RequestError> {
        FAKE.with_borrow_mut(|f| {
            f.moves.push((pid, idle, f.resumed.len()));
            if let Some(error) = f.move_error {
                return Err(error);
            }
            Ok(Some(idle.trailing_zeros() as Word))
        })
    }
    pub fn affinity(pid: Word, mask: Option<Word>) -> Result<(Word, Option<Word>), i32> {
        let effective = request_process_affinity(pid, mask)?;
        Ok((effective, Some(effective.trailing_zeros() as Word)))
    }
}
fn request_process_affinity(pid: Word, mask: Option<Word>) -> Result<Word, i32> {
    FAKE.with_borrow_mut(|f| {
        f.mask_requests.push((pid, mask));
        if f.mask_failure { return Err(EIO); }
        let supported = Word::MAX >> (64 - f.cores.max(1));
        let previous = &mut f.masks[pid - 1];
        if let Some(requested) = mask {
            if requested & supported == 0 { return Err(EINVAL); }
            *previous = requested & supported;
        }
        Ok(if *previous == 0 { supported } else { *previous })
    })
}
fn request_process_kill(pid: Word, _: Word) -> Result<(), i32> {
    FAKE.with_borrow_mut(|f| f.killed.push(pid));
    Ok(())
}
mod private_memory {
    pub fn active_vm_user(r: &super::Runtime, i: usize, _: usize) -> bool {
        !r.managed[i].sleep_waiting && !r.managed[i].stopped
    }
}
mod fault_peer {
    pub fn suspend(_: &super::Runtime, _: usize, pcb: usize) -> Result<(), ()> {
        super::FAKE.with_borrow_mut(|f| f.suspended.push(pcb));
        Ok(())
    }
}
fn record_syscall_result(_: &mut Runtime, pid: Word, number: Word, _: isize) {
    FAKE.with(|f| f.borrow_mut().completed.push((pid, number)));
}
fn read_target_memory(_: &mut Runtime, _: Word, _: Word, _: Word) -> Result<(), i32> {
    FAKE.with(|f| {
        if f.borrow().read_error {
            return Err(EINVAL);
        }
        Ok(())
    })
}
fn write_guest_u32(_: &mut Runtime, _: Word, target: Word, value: u32) -> Result<(), i32> {
    if target < 4096 { return Err(EFAULT); }
    // Test destinations are local u32s, or the explicit invalid address above.
    unsafe { (target as *mut u32).write_unaligned(value); }
    Ok(())
}
fn write_target_memory(_: &mut Runtime, pid: Word, target: Word, bytes: Word) -> Result<(), i32> {
    FAKE.with(|f| {
        let mut fake = f.borrow_mut();
        fake.memory_writes.push((pid, target, bytes));
        if fake.write_error {
            return Err(EINVAL);
        }
        Ok(())
    })
}
unsafe fn write_u64(address: Word, value: Word) {
    unsafe {
        (address as *mut u64).write_unaligned(value as u64);
    }
}
fn present_mapped_framebuffers(_: &Runtime) {
    FAKE.with(|fake| fake.borrow_mut().presented += 1);
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/clocks.rs"]
mod clocks;
use clocks::*;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/affinity.rs"]
mod affinity;
use affinity::*;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/clock_events.rs"]
mod clock_events;
use clock_events::*;

fn runtime(hz: Word) -> Runtime {
    FAKE.with(|fake| {
        *fake.borrow_mut() = Fake {
            hz,
            timer_available: true,
            ..Fake::default()
        }
    });
    let mut runtime = Runtime::default();
    runtime.timer_port = abi::SLOT_TIMER_SERVICE;
    for index in 0..4 {
        runtime.managed[index].pid = index + 1;
        runtime.managed[index].tgid = index + 1;
        runtime.managed[index].pcb = index + 1;
    }
    runtime
}

#[test]
fn absent_timer_does_not_query_zero_or_fabricate_time_and_can_connect_later() {
    let mut runtime = runtime(1_000_000_000);
    runtime.timer_port = 0;
    runtime.monotonic_ticks = 123;
    runtime.monotonic_tick_hz = 456;
    FAKE.with_borrow_mut(|fake| fake.timer_available = false);
    assert_eq!(refresh_clock(&mut runtime), Err(EOPNOTSUPP));
    assert_eq!(runtime.timer_port, 0);
    assert_eq!(runtime.monotonic_ticks, 123);
    assert_eq!(runtime.monotonic_tick_hz, 456);
    FAKE.with_borrow(|fake| {
        assert_eq!(fake.timer_connects, 1);
        assert_eq!(fake.clock_reads, 0);
    });
    FAKE.with_borrow_mut(|fake| {
        fake.timer_available = true;
        fake.ticks = 789;
    });
    refresh_clock(&mut runtime).unwrap();
    refresh_clock(&mut runtime).unwrap();
    assert_eq!(runtime.timer_port, abi::SLOT_TIMER_SERVICE);
    assert_eq!(runtime.monotonic_ticks, 789);
    assert_eq!(runtime.monotonic_tick_hz, 1_000_000_000);
    FAKE.with_borrow(|fake| {
        assert_eq!(fake.timer_connects, 2);
        assert_eq!(fake.clock_reads, 2);
    });
}
fn sleep(runtime: &mut Runtime, pid: Word, ns: Word) -> EmulationAction {
    let mut request = [ns / 1_000_000_000, ns % 1_000_000_000];
    runtime.posix_scratch = request.as_mut_ptr() as Word;
    sys_nanosleep_action(
        runtime,
        pid,
        LinuxSyscallContext {
            number: SYS_NANOSLEEP,
            args: [1, 0, 0, 0, 0, 0],
        },
    )
}
fn notify(runtime: &mut Runtime, ticks: Word) {
    FAKE.with(|fake| fake.borrow_mut().ticks = ticks);
    handle_timer_notification(runtime, timer::TIMER_NOTIFICATION_IDENTIFIER_BIT);
}

#[test]
fn render_poll_uses_earliest_alarm_and_keeps_unrelated_deadlines() {
    let mut runtime = runtime(1000);
    runtime.deferred_mmap.deadline = Some(20);
    runtime.poll_objects.render_timelines = vec![
        Timeline { deadline: 13 },
        Timeline { deadline: 7 },
        Timeline { deadline: 7 },
    ];
    arm_clock_timer(&mut runtime).unwrap();
    notify(&mut runtime, 6);
    assert_eq!(runtime.poll_objects.render_timelines.len(), 3);
    notify(&mut runtime, 7);
    assert_eq!(runtime.poll_objects.render_timelines.len(), 1);
    notify(&mut runtime, 15);
    assert!(runtime.poll_objects.render_timelines.is_empty());
    FAKE.with_borrow(|fake| assert_eq!(fake.alarms, [Some(7), Some(13), Some(20)]));
}

#[test]
fn release_watchdog_preempts_a_later_alarm_without_losing_it() {
    let mut runtime = runtime(1000);
    runtime.deferred_mmap.deadline = Some(20);
    arm_clock_timer(&mut runtime).unwrap();
    runtime.poll_objects.render_release_deadline = Some(8);
    arm_clock_timer(&mut runtime).unwrap();
    notify(&mut runtime, 7);
    assert_eq!(runtime.poll_objects.render_release_deadline, Some(8));
    notify(&mut runtime, 8);
    assert_eq!(runtime.poll_objects.render_release_deadline, None);
    assert_eq!(runtime.clock_deadline, Some(20));
    FAKE.with_borrow(|fake| assert_eq!(fake.alarms, [Some(20), Some(8), Some(20)]));
}

#[test]
fn timer_notification_reads_stopped_rows_without_pid_queries() {
    let mut counts = Vec::new();
    for shape in 0..4 {
        let mut r = runtime(1_000_000_000);
        if shape != 0 {
            assert!(matches!(sleep(&mut r, 1, 100), EmulationAction::Park));
            r.managed[0].stopped = shape == 3;
        }
        STOPPED_QUERIES.with(|count| count.set(0));
        notify(&mut r, if shape == 1 { 50 } else { 100 });
        counts.push(STOPPED_QUERIES.with(|count| count.get()));
        assert_eq!(r.managed[0].sleep_waiting, shape == 1 || shape == 3);
    }
    println!("TIMER-EXPIRY-FILTER idle/future/due/stopped={counts:?}");
    assert_eq!(counts, [0, 0, 0, 0]);
}

#[test]
fn clock_queries_sample_time_without_creating_periodic_notifications() {
    let mut runtime = runtime(1_000_000_000);
    let mut timespec = [0usize; 2];
    runtime.posix_scratch = timespec.as_mut_ptr() as Word;
    for ticks in [123, 1_234_567_890] {
        FAKE.with(|fake| fake.borrow_mut().ticks = ticks);
        sys_clock_gettime(&mut runtime, 1, 1, 1).unwrap();
        assert_eq!(timespec, [ticks / 1_000_000_000, ticks % 1_000_000_000]);
    }
    FAKE.with(|fake| {
        assert!(fake.borrow().alarms.is_empty());
        assert_eq!(fake.borrow().clock_reads, 2);
    });
}

#[test]
fn timespec_fraction_preserves_non_divisor_frequency() {
    let mut runtime = runtime(3);
    let mut timespec = [0usize; 2];
    runtime.posix_scratch = timespec.as_mut_ptr() as Word;
    FAKE.with(|fake| fake.borrow_mut().ticks = 2);
    sys_clock_gettime(&mut runtime, 1, 1, 1).unwrap();
    assert_eq!(timespec, [0, 666_666_666]);
}

#[test]
fn realtime_and_gettimeofday_share_one_rtc_anchor_but_always_sample_current_time() {
    let mut runtime = runtime(1_000_000_000);
    let mut result = [0usize; 2];
    runtime.posix_scratch = result.as_mut_ptr() as Word;
    FAKE.with(|fake| fake.borrow_mut().ticks = 10_000_000_000);
    sys_clock_gettime(&mut runtime, 1, 0, 1).unwrap();
    assert_eq!(result, [951827696, 0]); // 2000-02-29 12:34:56 UTC
    FAKE.with(|fake| fake.borrow_mut().ticks += 1_234_567_890);
    sys_gettimeofday(&mut runtime, 1, 1).unwrap();
    assert_eq!(result, [951827697, 234567]);
    sys_clock_gettime(&mut runtime, 1, 5, 1).unwrap();
    assert_eq!(result, [951827697, 234567890]);
    FAKE.with(|fake| {
        assert_eq!(fake.borrow().rtc_reads, 1);
        assert_eq!(fake.borrow().clock_reads, 3);
        assert!(fake.borrow().alarms.is_empty());
    });
}

#[test]
fn time_null_returns_unix_seconds_without_touching_guest_memory() {
    let mut runtime = runtime(1_000_000_000);
    assert_eq!(sys_time(&mut runtime, 1, 0), Ok(951827696));
    FAKE.with(|f| f.borrow_mut().ticks = 1_999_999_999);
    assert_eq!(sys_time(&mut runtime, 1, 0), Ok(951827697));
    FAKE.with(|f| f.borrow_mut().ticks = 2_000_000_000);
    assert_eq!(sys_time(&mut runtime, 1, 0), Ok(951827698));
    FAKE.with(|f| {
        let fake = f.borrow();
        assert_eq!(fake.rtc_reads, 1);
        assert_eq!(fake.clock_reads, 3);
        assert!(fake.memory_writes.is_empty());
        assert!(fake.alarms.is_empty());
    });
}

#[test]
fn time_writes_exactly_eight_bytes_and_shares_the_realtime_anchor() {
    let mut runtime = runtime(3);
    let mut staging = [0usize, Word::MAX];
    runtime.posix_scratch = staging.as_mut_ptr() as Word;
    // The ABI uses a 64-bit time_t even after the 2038 boundary.
    runtime.realtime_anchor = Some((2_200_000_000, 0));
    FAKE.with(|f| f.borrow_mut().ticks = 7);
    assert_eq!(sys_time(&mut runtime, 2, 0x1235), Ok(2_200_000_002));
    assert_eq!(staging, [2_200_000_002, Word::MAX]);
    sys_clock_gettime(&mut runtime, 2, 0, 0x1235).unwrap();
    assert_eq!(staging, [2_200_000_002, 333333333]);
    FAKE.with(|f| {
        let fake = f.borrow();
        assert_eq!(fake.rtc_reads, 0);
        assert_eq!(fake.memory_writes, [(2, 0x1235, 8), (2, 0x1235, 16)]);
    });
}

#[test]
fn time_reports_bad_destinations_and_clock_failures() {
    let mut runtime = runtime(1_000_000_000);
    let mut staging = [0usize];
    runtime.posix_scratch = staging.as_mut_ptr() as Word;
    FAKE.with(|f| f.borrow_mut().write_error = true);
    assert_eq!(sys_time(&mut runtime, 1, 1), Err(EFAULT));
    FAKE.with(|f| {
        let mut fake = f.borrow_mut();
        fake.memory_writes.clear();
        fake.clock_error = true;
    });
    assert_eq!(sys_time(&mut runtime, 1, 1), Err(EIO));
    runtime.realtime_anchor = None;
    FAKE.with(|f| f.borrow_mut().rtc_error = true);
    assert_eq!(sys_time(&mut runtime, 1, 1), Err(EIO));
    FAKE.with(|f| assert!(f.borrow().memory_writes.is_empty()));
}

fn clock_sleep(
    runtime: &mut Runtime,
    clock: Word,
    flags: Word,
    request: &mut [Word; 2],
) -> EmulationAction {
    runtime.posix_scratch = request.as_mut_ptr() as Word;
    sys_clock_nanosleep_action(
        runtime,
        1,
        LinuxSyscallContext {
            number: SYS_CLOCK_NANOSLEEP,
            args: [clock, flags, 1, Word::MAX, 0, 0],
        },
    )
}

#[test]
fn nanosecond_sleep_deadlines_keep_saturation_and_absolute_relative_bases() {
    for hz in [1usize, 1000, 999_999_999, 1_000_000_000, 1_000_000_001, Word::MAX] {
        for seconds in [0usize, 1, Word::MAX / 1_000_000_000 - 1, Word::MAX / 1_000_000_000, Word::MAX / 1_000_000_000 + 1, isize::MAX as Word] {
            for nanos in [0usize, 1, 999_999_999] {
                for absolute in [false, true] {
                    let mut r = runtime(hz); FAKE.with_borrow_mut(|f| f.ticks = 17);
                    let mut request = [seconds, nanos]; r.posix_scratch = request.as_mut_ptr() as Word;
                    let ticks = (seconds as u128 * hz as u128 + (nanos as u128 * hz as u128).div_ceil(1_000_000_000)).min(Word::MAX as u128) as Word;
                    let deadline = (if absolute { 0usize } else { 17usize }).saturating_add(ticks);
                    let expected = if (seconds == 0 && nanos == 0 && !absolute) || deadline <= 17 { None } else { Some(deadline) };
                    assert_eq!(sleep_deadline(&mut r, 1, 1, 1, absolute), Ok(expected));
                }
            }
        }
    }
}

#[test]
fn clock_sleep_relative_uses_existing_alarm_and_preserves_syscall_context() {
    for clock in [0, 1, 7] {
        let mut runtime = runtime(1000);
        FAKE.with(|f| f.borrow_mut().ticks = 500);
        let mut request = [0, 1];
        assert_eq!(
            clock_sleep(&mut runtime, clock, 0, &mut request),
            EmulationAction::Park
        );
        assert_eq!(runtime.managed[0].sleep_deadline, 501);
        assert_eq!(
            runtime.managed[0].sleep_context.args,
            [clock, 0, 1, Word::MAX, 0, 0]
        );
        notify(&mut runtime, 500);
        assert!(runtime.managed[0].sleep_waiting);
        notify(&mut runtime, 501);
        assert!(!runtime.managed[0].sleep_waiting);
        FAKE.with(|f| {
            let fake = f.borrow();
            assert_eq!(fake.completed, [(1, SYS_CLOCK_NANOSLEEP)]);
            assert_eq!(fake.resumed, [1]);
            assert_eq!(fake.rtc_reads, 0);
            assert!(fake.memory_writes.is_empty()); // remain is untouched on success.
        });
    }
}

#[test]
fn absolute_clock_sleep_rounds_deadlines_and_past_deadlines_return_immediately() {
    for clock in [1, 7] {
        let mut runtime = runtime(3);
        FAKE.with(|f| f.borrow_mut().ticks = 2);
        assert_eq!(
            clock_sleep(&mut runtime, clock, 1, &mut [0, 999999999]),
            EmulationAction::Park
        );
        assert_eq!(runtime.managed[0].sleep_deadline, 3);
        notify(&mut runtime, 3);
        assert_eq!(
            clock_sleep(&mut runtime, clock, 1, &mut [1, 0]),
            EmulationAction::Return(0)
        );
        assert!(!runtime.managed[0].sleep_waiting);
    }
    let mut runtime = runtime(3);
    runtime.realtime_anchor = Some((951827696, 30));
    FAKE.with(|f| f.borrow_mut().ticks = 31);
    assert_eq!(
        clock_sleep(&mut runtime, 0, 1, &mut [951827697, 0]),
        EmulationAction::Park
    );
    assert_eq!(runtime.managed[0].sleep_deadline, 33);
    notify(&mut runtime, 33);
    assert_eq!(
        clock_sleep(&mut runtime, 0, 1, &mut [951827697, 0]),
        EmulationAction::Return(0)
    );
    assert_eq!(
        clock_sleep(&mut runtime, 0, 1, &mut [0, 0]),
        EmulationAction::Return(0)
    );
}

#[test]
fn clock_sleep_validates_requests_and_rolls_back_failed_alarm() {
    let mut runtime = runtime(1_000_000_000);
    for clock in [3, 10, 12, Word::MAX] {
        assert_eq!(
            clock_sleep(&mut runtime, clock, 0, &mut [0, 1]),
            EmulationAction::Return(-(EINVAL as isize))
        );
    }
    for clock in [2, 4, 5, 6, 8, 9, 11] {
        assert_eq!(
            clock_sleep(&mut runtime, clock, 0, &mut [0, 1]),
            EmulationAction::Return(-(EOPNOTSUPP as isize))
        );
    }
    for mut request in [[Word::MAX, 0], [0, 1_000_000_000]] {
        assert_eq!(
            clock_sleep(&mut runtime, 1, 0, &mut request),
            EmulationAction::Return(-(EINVAL as isize))
        );
    }
    FAKE.with(|f| f.borrow_mut().read_error = true);
    assert_eq!(
        clock_sleep(&mut runtime, 1, 0, &mut [0, 1]),
        EmulationAction::Return(-(EFAULT as isize))
    );
    FAKE.with(|f| {
        let mut fake = f.borrow_mut();
        fake.read_error = false;
        fake.alarm_error = true;
    });
    assert_eq!(
        clock_sleep(&mut runtime, 1, 0, &mut [0, 1]),
        EmulationAction::Return(-(EIO as isize))
    );
    assert!(!runtime.managed[0].sleep_waiting);
    assert_eq!(runtime.clock_deadline, None);
    assert_eq!(runtime.managed[0].sleep_context.number, 0);
}

#[test]
fn thread_cpu_clock_shares_only_runnable_intervals_and_does_not_double_resume() {
    let mut r = runtime(1000);
    let mut scratch = [0u64; 2];
    r.posix_scratch = scratch.as_mut_ptr() as Word;
    let mut ts = [0u64; 2];
    let out = ts.as_mut_ptr() as Word;
    FAKE.with_borrow_mut(|f| { f.ticks = 5000; f.cores = 2; });
    r.note_guest_cpu(1, Some(0));
    r.note_guest_cpu(2, Some(0));
    r.note_guest_cpu(3, Some(1));
    r.resume_guest(1, 1).unwrap();
    FAKE.with_borrow_mut(|f| f.ticks += 100);
    r.resume_guest(2, 2).unwrap();
    r.resume_guest(3, 3).unwrap();
    r.resume_guest(3, 3).unwrap();
    FAKE.with_borrow_mut(|f| f.ticks += 300);
    r.pause_guest(1);
    r.pause_guest(1);
    FAKE.with_borrow_mut(|f| f.ticks += 1100);
    assert_eq!(sys_clock_gettime(&mut r, 2, 3, out), Ok(0));
    assert_eq!(scratch, [1, 250_000_000]);
    assert_eq!(sys_clock_gettime(&mut r, 3, 3, out), Ok(0));
    assert_eq!(scratch, [1, 400_000_000]);
    assert_eq!(sys_clock_gettime(&mut r, 1, 3, out), Ok(0));
    assert_eq!(scratch, [0, 250_000_000]);
    r.resume_guest(1, 1).unwrap();
    FAKE.with_borrow_mut(|f| f.ticks += 30);
    assert_eq!(sys_clock_gettime(&mut r, 1, 3, out), Ok(0));
    assert_eq!(scratch, [0, 265_000_000]);
    assert_eq!(sys_clock_getres(&mut r, 2, 3, out), Ok(0));
    assert_eq!(scratch, [0, 1_000_000]);
    assert_eq!(sys_clock_getres(&mut r, 1, 3, 0), Ok(0));
    assert_eq!(sys_clock_gettime(&mut r, 99, 3, out), Err(ESRCH));
    assert_eq!(sys_clock_gettime(&mut r, 1, 3, 0), Err(EFAULT));
}

#[test]
fn only_the_highest_runnable_native_class_advances_on_each_known_cpu() {
    const HZ: Word = 1_000_000_000;
    let mut r = runtime(HZ);
    for (pid, nice) in [(1, 0), (2, 5), (3, 10), (4, 15)] {
        r.managed[pid - 1].tgid = 1;
        r.note_guest_cpu(pid, Some(0));
        r.note_guest_nice(pid, nice);
        assert_eq!(cpu_time::native_priority(nice), 5 - pid);
        r.resume_guest(pid, pid).unwrap();
    }
    for pid in 1..=3 {
        let now = 100 * pid;
        FAKE.with_borrow_mut(|f| f.ticks = now);
        assert_eq!(r.thread_cpu_ns(pid, now, HZ), Some(100));
        assert_eq!(r.thread_cpu_ns(pid + 1, now, HZ), Some(0));
        r.pause_guest(pid);
    }
    assert_eq!(r.thread_cpu_ns(4, 400, HZ), Some(100));
    assert_eq!(r.process_cpu_ns(1, 400, HZ), Some(400));
    // A parked change takes effect on the next successful resume.
    FAKE.with_borrow_mut(|f| f.ticks = 400);
    r.note_guest_nice(1, 19);
    r.resume_guest(1, 1).unwrap();
    FAKE.with_borrow_mut(|f| f.ticks = 500);
    r.note_guest_cpu(4, Some(63));
    for pid in [1, 4] {
        assert_eq!(r.thread_cpu_ns(pid, 600, HZ), Some(250));
    }
    assert_eq!(r.process_cpu_ns(1, 600, HZ), Some(700));
}

#[test]
fn live_nice_changes_settle_the_previous_class_once_without_charging_other_cpus() {
    const HZ: Word = 1_000_000_000;
    let mut r = runtime(HZ);
    for (pid, cpu) in [(1, 2), (2, 2), (3, 3)] {
        r.note_guest_cpu(pid, Some(cpu));
        r.resume_guest(pid, pid).unwrap();
    }
    let reads = FAKE.with_borrow(|f| f.clock_reads);
    FAKE.with_borrow_mut(|f| f.ticks = 100);
    r.note_guest_nice(1, 4);
    assert_eq!(FAKE.with_borrow(|f| f.clock_reads), reads);
    r.note_guest_nice(1, 5);
    assert_eq!(FAKE.with_borrow(|f| f.clock_reads), reads + 1);
    FAKE.with_borrow_mut(|f| f.ticks = 300);
    r.note_guest_nice(2, 9);
    assert_eq!(r.thread_cpu_ns(1, 400, HZ), Some(100));
    assert_eq!(r.thread_cpu_ns(2, 400, HZ), Some(300));
    assert_eq!(r.thread_cpu_ns(3, 400, HZ), Some(400));
}

#[test]
fn an_unknown_cpu_does_not_let_an_unrelated_priority_starve_a_clock() {
    let mut r = runtime(1_000_000_000);
    r.note_guest_nice(1, 19);
    r.resume_guest(1, 1).unwrap();
    r.resume_guest(2, 2).unwrap();
    assert_eq!(r.thread_cpu_ns(1, 200, 1_000_000_000), Some(100));
    assert_eq!(r.thread_cpu_ns(2, 200, 1_000_000_000), Some(100));
}

#[test]
fn migration_settles_both_cores_at_one_boundary_and_keeps_parked_tasks_idle() {
    let mut r = runtime(1_000_000_000);
    for (pid, cpu) in [(1, 0), (2, 0), (3, 63)] {
        r.note_guest_cpu(pid, Some(cpu));
        r.resume_guest(pid, pid).unwrap();
    }
    FAKE.with_borrow_mut(|f| f.ticks = 100);
    let reads = FAKE.with_borrow(|f| f.clock_reads);
    r.note_guest_cpu(2, Some(63));
    r.note_guest_cpu(2, Some(63));
    assert_eq!(FAKE.with_borrow(|f| f.clock_reads), reads + 1);
    FAKE.with_borrow_mut(|f| f.ticks = 300);
    r.pause_guest(2);
    r.note_guest_cpu(2, Some(0));
    assert_eq!(r.thread_cpu_ns(1, 400, 1_000_000_000), Some(350));
    assert_eq!(r.thread_cpu_ns(2, 400, 1_000_000_000), Some(150));
    assert_eq!(r.thread_cpu_ns(3, 400, 1_000_000_000), Some(300));
    assert_eq!(r.guest_cpu(2), Some(0));
    assert_eq!(r.guest_cpu(3), Some(63));
    assert_eq!(r.guest_cpu(4), None);
}

#[cfg(target_arch = "x86_64")]
fn loaded_supervisor() -> Runtime {
    // CPU 2 hosts the supervisor and a spinning peer. CPU 0 is busy too.
    let mut r = runtime(1_000_000_000);
    r.online_cores = 4;
    r.clock_reader.native_offset = Some(0);
    r.note_supervisor_cpu(Some(2));
    for (pid, cpu) in [(1, 2), (2, 2), (3, 0), (4, 2)] {
        r.managed[pid - 1].cpu_mask = 15;
        r.note_guest_cpu(pid, Some(cpu));
    }
    r.managed[1].tgid = 1;
    r.managed[3].tgid = 1;
    r.resume_guest(1, 1).unwrap();
    r.resume_guest(3, 3).unwrap();
    FAKE.with_borrow_mut(|f| {
        f.ticks = 2_000_000;
        f.resumed.clear();
    });
    r
}

#[cfg(target_arch = "x86_64")]
#[test]
fn idle_cpu_hint_precedes_resume_preserving_the_mask_and_parked_time() {
    let mut r = loaded_supervisor();
    r.resume_guest(2, 2).unwrap();
    assert_eq!(r.guest_cpu(2), Some(1));
    assert_eq!(r.managed[1].cpu_mask, 15);
    FAKE.with_borrow(|f| {
        assert_eq!(f.moves, [(2, 0b1010, 0)]);
        assert_eq!(f.resumed, [2]);
    });
    assert_eq!(r.thread_cpu_ns(2, 5_000_000, 1_000_000_000), Some(3_000_000));
    assert_eq!(r.thread_cpu_ns(1, 5_000_000, 1_000_000_000), Some(5_000_000));
    FAKE.with_borrow_mut(|f| f.ticks = 6_000_000);
    r.resume_guest(4, 4).unwrap();
    r.pause_guest(2);
    r.pause_guest(4);
    FAKE.with_borrow_mut(|f| f.ticks = 102_000_000);
    r.resume_guest(2, 2).unwrap();
    FAKE.with_borrow(|f| assert_eq!(f.moves.len(), 1));
    r.resume_guest(4, 4).unwrap();
    assert_eq!(r.guest_cpu(4), Some(3));
    FAKE.with_borrow(|f| assert_eq!(f.moves, [(2, 0b1010, 0), (4, 8, 3)]));
}

#[cfg(target_arch = "x86_64")]
#[test]
fn idle_cpu_hints_require_a_busy_supervisor_and_an_unconstrained_stopped_worker() {
    #[track_caller]
    fn stays(change: impl FnOnce(&mut Runtime)) {
        let mut r = loaded_supervisor();
        change(&mut r);
        r.resume_guest(2, 2).unwrap();
        assert!(FAKE.with_borrow(|f| f.moves.is_empty()));
    }

    stays(|r| r.note_supervisor_cpu(None));
    stays(|r| r.note_supervisor_cpu(Some(64)));
    stays(|r| r.online_cores = 0);
    stays(|r| r.online_cores = 65);
    stays(|r| r.clock_reader.native_offset = None);
    stays(|r| r.managed[1].tgid = 2);
    stays(|r| r.managed[1].personality = OsPersonality::FreeBsd);
    stays(|r| r.managed[1].cpu_mask = 4);
    stays(|r| r.managed[1].cpu_mask = 12);
    stays(|r| r.note_guest_cpu(2, None));
    stays(|r| r.note_guest_cpu(2, Some(3)));
    stays(|r| r.fault_routes[1].set(FaultRoute::Local));
    stays(|r| r.current_fault_pid = 1);
    stays(|r| r.pause_guest(1));
    stays(|r| r.managed[1].exited = true);
    stays(|_| FAKE.with_borrow_mut(|f| f.ticks = 999_999));
    stays(|_| FAKE.with_borrow_mut(|f| f.clock_error = true));
    stays(|r| {
        // No idle destination.
        r.online_cores = 3;
        r.managed[1].cpu_mask = 7;
        r.note_guest_cpu(4, Some(1));
        r.resume_guest(4, 4).unwrap();
    });
    stays(|r| {
        // A repeated resume must never treat an active task as parked.
        r.current_fault_pid = 1;
        r.resume_guest(2, 2).unwrap();
        r.current_fault_pid = 0;
        FAKE.with_borrow_mut(|f| f.ticks += 2_000_000);
    });
}

#[cfg(target_arch = "x86_64")]
#[test]
fn idle_hints_use_the_actual_cpu_sets_after_pending_joins_and_leaves() {
    for leaving in [false, true] {
        let mut r = loaded_supervisor();
        r.note_guest_cpu(4, Some(1));
        if leaving {
            r.resume_guest(4, 4).unwrap();
        }
        FAKE.with_borrow_mut(|f| {
            f.continuous_hz = Some(f.hz);
            f.local_stamp = Some(1);
        });
        // Queue a change on CPU 1 before selecting the calibrated clock.
        r.clock_reader.native_offset = None;
        r.thread_cpu_ns(3, 2_000_000, 1_000_000_000).unwrap();
        FAKE.with_borrow_mut(|f| f.local_stamp = Some(101));
        if leaving {
            r.pause_guest(4);
        } else {
            r.resume_guest(4, 4).unwrap();
        }
        FAKE.with_borrow_mut(|f| {
            f.ticks = 2_000_200;
            f.local_stamp = Some(201);
        });
        r.clock_reader.native_offset = Some(0);
        r.resume_guest(2, 2).unwrap();
        let expected = if leaving { 0b1010 } else { 0b1000 };
        FAKE.with_borrow(|f| assert_eq!(f.moves, [(2, expected, 1)]));
        assert_eq!(r.thread_cpu_ns(4, 2_000_300, 1_000_000_000), Some(if leaving { 100 } else { 200 }));
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn the_highest_cpu_can_be_the_supervisor_or_an_idle_destination() {
    let mut r = loaded_supervisor();
    r.online_cores = 64;
    r.managed[1].cpu_mask = Word::MAX;
    r.resume_guest(2, 2).unwrap();
    FAKE.with_borrow(|f| assert_eq!(f.moves, [(2, !0b101, 0)]));

    let mut r = loaded_supervisor();
    r.online_cores = 64;
    r.note_supervisor_cpu(Some(63));
    for pid in [1, 2] {
        r.managed[pid - 1].cpu_mask = Word::MAX;
        r.note_guest_cpu(pid, Some(63));
    }
    FAKE.with_borrow_mut(|f| f.ticks += 2_000_000);
    r.resume_guest(2, 2).unwrap();
    FAKE.with_borrow(|f| assert_eq!(f.moves, [(2, Word::MAX ^ (1 << 63) ^ 1, 0)]));
}

#[cfg(target_arch = "x86_64")]
#[test]
fn a_rejected_hint_cannot_break_a_wake_and_lost_replies_invalidate_placement() {
    for err in [RequestError::Status(1), RequestError::Transport, RequestError::Protocol] {
        let mut r = loaded_supervisor();
        FAKE.with_borrow_mut(|f| f.move_error = Some(err));
        r.resume_guest(2, 2).unwrap();
        if matches!(err, RequestError::Status(_)) {
            assert_eq!(r.guest_cpu(2), Some(2));
            assert_eq!(r.managed[1].cpu_mask, 15);
        } else {
            assert_eq!(r.guest_cpu(2), None);
            assert_eq!(r.managed[1].cpu_mask, 0);
        }
        FAKE.with_borrow(|f| assert_eq!(f.resumed, [2]));
    }
    let mut r = loaded_supervisor();
    FAKE.with_borrow_mut(|f| f.resume_error = true);
    assert!(r.resume_guest(2, 2).is_err());
    assert_eq!(r.guest_cpu(2), Some(1));
    assert_eq!(r.thread_cpu_ns(2, 3_000_000, 1_000_000_000), Some(0));
}

#[test]
fn getcpu_reports_real_placement_and_single_node_in_optional_32_bit_outputs() {
    let mut r = runtime(1_000_000_000);
    let mut outputs = [u32::MAX; 3];
    let cpu = outputs.as_mut_ptr() as Word;
    assert_eq!(sys_getcpu(&mut r, 1, cpu, 0), Err(EOPNOTSUPP));
    assert_eq!(sys_getcpu(&mut r, 1, 0, 0), Ok(0));
    r.note_guest_cpu(1, Some(3));
    assert_eq!(sys_getcpu(&mut r, 1, cpu, cpu + 4), Ok(0));
    assert_eq!(outputs, [3, 0, u32::MAX]);
    assert_eq!(sys_getcpu(&mut r, 1, 1, cpu + 8), Err(EFAULT));
    assert_eq!(outputs, [3, 0, 0]);
    assert_eq!(sys_getcpu(&mut r, 1, 0, 1), Err(EFAULT));
    assert_eq!(sys_getcpu(&mut r, 1, 0, cpu), Ok(0));
    assert_eq!(outputs, [0, 0, 0]);
    FAKE.with_borrow(|f| assert!(f.mask_requests.is_empty()));
}

#[test]
fn cpu_accounting_excludes_failed_resume_and_lost_timer_boundaries() {
    let mut r = runtime(1_000_000_000);
    r.resume_guest(1, 1).unwrap();
    FAKE.with_borrow_mut(|f| { f.ticks = 50; f.resume_error = true; });
    assert!(r.resume_guest(2, 2).is_err());
    assert_eq!(r.thread_cpu_ns(1, 50, 1_000_000_000), Some(50));
    assert_eq!(r.thread_cpu_ns(2, 50, 1_000_000_000), Some(0));
    FAKE.with_borrow_mut(|f| f.clock_error = true);
    r.pause_guest(1);
    assert_eq!(sys_clock_gettime(&mut r, 1, 3, 8), Err(EIO));
    FAKE.with_borrow_mut(|f| { f.ticks = 2000; f.clock_error = false; f.resume_error = false; });
    r.resume_guest(1, 1).unwrap();
    assert_eq!(r.thread_cpu_ns(1, 2010, 1_000_000_000), Some(60));
}

#[cfg(target_arch = "x86_64")]
#[path = "linux-cpu-transitions.rs"]
mod cpu_transitions;

#[test]
fn process_clock_follows_the_group_through_exit_reap_and_slot_reuse() {
    let mut r = runtime(1_000_000_000);
    let mut scratch = [0u64; 2];
    r.posix_scratch = scratch.as_mut_ptr() as Word;
    for pid in 1..=4 {
        // A CLONE_VM process shares the VM but owns its own CPU time.
        r.managed[pid - 1].tgid = if pid == 4 { 4 } else { 1 };
        r.note_guest_cpu(pid, Some(pid - 1));
        r.resume_guest(pid, pid).unwrap();
    }
    FAKE.with_borrow_mut(|f| f.ticks = 100);
    assert_eq!(sys_clock_gettime(&mut r, 3, 2, 1), Ok(0));
    assert_eq!(scratch, [0, 300]);
    assert_eq!(sys_clock_getres(&mut r, 1, 2, 1), Ok(0));
    assert_eq!(scratch, [0, 1]);
    assert_eq!(r.process_cpu_ns(4, 100, 1_000_000_000), Some(100));
    r.pause_guest(2);
    r.managed[1].exited = true;
    FAKE.with_borrow_mut(|f| f.ticks = 150);
    assert_eq!(r.process_cpu_ns(1, 150, 1_000_000_000), Some(400));
    r.retire_cpu_time(1);
    r.managed[1] = Process { pid: 22, tgid: 22, ..Process::default() };
    assert_eq!(r.process_cpu_ns(22, 150, 1_000_000_000), Some(0));
    assert_eq!(r.process_cpu_ns(3, 150, 1_000_000_000), Some(400));
    assert_eq!(r.thread_cpu_ns(1, 150, 1_000_000_000), Some(150));
    // Preserve the group balance even if the original leader leaves first.
    r.pause_guest(1);
    r.retire_cpu_time(0);
    r.managed[0] = Process::default();
    assert_eq!(r.process_cpu_ns(3, 200, 1_000_000_000), Some(450));
    assert_eq!(r.thread_cpu_ns(3, 200, 1_000_000_000), Some(200));
    assert_eq!(r.process_cpu_ns(2, 200, 1_000_000_000), None);
}

#[test]
fn polling_does_not_round_every_runnable_share_down_to_zero() {
    let mut r = runtime(1_000_000_000);
    for pid in 1..=3 {
        r.managed[pid - 1].tgid = 1;
        r.note_guest_cpu(pid, Some(0));
        r.resume_guest(pid, pid).unwrap();
    }
    for now in 1..=302 {
        assert_eq!(r.thread_cpu_ns(2, now, 1_000_000_000), Some(now / 3));
        assert_eq!(r.process_cpu_ns(1, now, 1_000_000_000), Some(3 * (now / 3)));
    }
    FAKE.with_borrow_mut(|f| f.ticks = 302);
    r.pause_guest(2);
    assert_eq!(r.thread_cpu_ns(1, 303, 1_000_000_000), Some(100));
    assert_eq!(r.thread_cpu_ns(1, 304, 1_000_000_000), Some(101));
    assert_eq!(r.thread_cpu_ns(2, 304, 1_000_000_000), Some(100));
}

#[test]
fn encoded_scheduler_clocks_resolve_the_task_at_each_query() {
    let mut r = runtime(1_000_000_000);
    let mut scratch = [0u64; 2];
    r.posix_scratch = scratch.as_mut_ptr() as Word;
    r.managed[1].tgid = 1;
    for pid in 1..=4 {
        r.note_guest_cpu(pid, Some(pid - 1));
        r.resume_guest(pid, pid).unwrap();
        FAKE.with_borrow_mut(|f| f.ticks += 100);
    }
    let process = |id: Word| (!id << 3) | 2;
    let thread = |id: Word| (!id << 3) | 6;
    for (caller, id, expected) in [
        (1, thread(2), 300), (2, thread(1) as u32 as Word, 400),
        (2, thread(0), 300), (2, process(0), 700), (2, process(1), 700),
        (2, process(2), 700), (2, process(3), 200),
    ] {
        assert_eq!(sys_clock_gettime(&mut r, caller, id, 1), Ok(0));
        assert_eq!(scratch, [0, expected]);
    }
    assert_eq!(sys_clock_getres(&mut r, 2, process(2), 0), Err(EINVAL));
    assert_eq!(sys_clock_getres(&mut r, 1, thread(2), 1), Ok(0));
    assert_eq!(scratch, [0, 1]);
    assert_eq!(sys_clock_getres(&mut r, 2, process(3) as u32 as Word, 0), Ok(0));
    r.managed[3].rootfs.leader = 99;
    let reads = FAKE.with_borrow(|f| f.clock_reads);
    for id in [process(2), thread(3), process(4), thread(5), thread(1) - 1, process(1) - 2] {
        assert_eq!(sys_clock_gettime(&mut r, 1, id, 1), Err(EINVAL));
        assert_eq!(sys_clock_getres(&mut r, 1, id, 0), Err(EINVAL));
    }
    r.managed[1].pid = 8;
    assert_eq!(sys_clock_gettime(&mut r, 1, thread(2), 1), Err(EINVAL));
    assert_eq!(sys_clock_getres(&mut r, 1, thread(2), 1), Err(EINVAL));
    FAKE.with_borrow(|f| assert_eq!(f.clock_reads, reads));
}

#[test]
fn scheduler_clock_ids_obey_the_callers_pid_namespace() {
    let mut r = runtime(1_000_000_000);
    let mut scratch = [0u64; 2];
    r.posix_scratch = scratch.as_mut_ptr() as Word;
    let inner = namespace::PidNamespace::INITIAL.child(3);
    r.managed[2].rootfs.pid_namespace = inner;
    r.managed[3].rootfs.pid_namespace = inner;
    for pid in 1..=4 {
        r.note_guest_cpu(pid, Some(pid - 1));
        r.resume_guest(pid, pid).unwrap();
        FAKE.with_borrow_mut(|f| f.ticks += 100);
    }
    let process = |id: Word| (!id << 3) | 2;
    let thread = |id: Word| (!id << 3) | 6;
    // Task 3 is init in its namespace. The real task 1 remains outside.
    for (caller, id, expected) in [
        (3, process(1), 200), (3, thread(1), 200), (4, process(1), 200),
        (4, process(0), 100), (2, process(3), 200), (2, process(1), 400),
    ] {
        assert_eq!(sys_clock_getres(&mut r, caller, id, 0), Ok(0));
        assert_eq!(sys_clock_gettime(&mut r, caller, id, 1), Ok(0));
        assert_eq!(scratch, [0, expected]);
    }
    let reads = FAKE.with_borrow(|f| f.clock_reads);
    for (caller, id) in [
        (3, process(3)), (3, thread(3)), (3, process(2)), (4, thread(1)), (4, process(3)),
    ] {
        assert_eq!(sys_clock_gettime(&mut r, caller, id, 1), Err(EINVAL));
        assert_eq!(sys_clock_getres(&mut r, caller, id, 0), Err(EINVAL));
    }
    FAKE.with_borrow(|f| assert_eq!(f.clock_reads, reads));
}

#[test]
fn unavailable_and_tai_clocks_fail_without_timer_ipc() {
    let mut runtime = runtime(1_000_000_000);
    for id in [10, 11, Word::MAX] {
        assert_eq!(sys_clock_gettime(&mut runtime, 1, id, 1), Err(EINVAL));
    }
    FAKE.with(|fake| assert_eq!(fake.borrow().clock_reads, 0));
}

#[test]
fn clock_deadlines_exclude_stopped_sleep_and_readiness_waiters() {
    let mut r = runtime(1000);
    r.sleepers.insert(0);
    r.sleepers.insert(2);
    r.readiness_waiters.insert(1);
    r.managed[0].sleep_waiting = true;
    r.managed[0].sleep_deadline = 40;
    r.managed[1].readiness_wait = Some(ReadinessWait { deadline: Some(30) });
    r.managed[2].sleep_waiting = true;
    r.managed[2].sleep_deadline = 20;
    r.managed[2].stopped = true;
    arm_clock_timer(&mut r).unwrap();
    assert_eq!(r.clock_deadline, Some(30));
    r.managed[1].stopped = true;
    arm_clock_timer(&mut r).unwrap();
    assert_eq!(r.clock_deadline, Some(40));
    r.managed[0].stopped = true;
    arm_clock_timer(&mut r).unwrap();
    assert_eq!(r.clock_deadline, None);
}

#[test]
fn indexed_task_deadlines_match_full_scan_and_preserve_alarm_deduplication() {
    let mut idle = runtime(1000);
    STOPPED_QUERIES.with(|count| count.set(0));
    arm_clock_timer(&mut idle).unwrap();
    let idle_queries = STOPPED_QUERIES.with(|count| count.get());
    let mut dual = runtime(1000);
    dual.sleepers.insert(0);
    for index in [0, 1, 3] { dual.readiness_waiters.insert(index); }
    dual.managed[0].sleep_waiting = true;
    dual.managed[0].sleep_deadline = 50;
    dual.managed[0].readiness_wait = Some(ReadinessWait { deadline: Some(40) });
    dual.managed[1].readiness_wait = Some(ReadinessWait { deadline: None });
    dual.managed[3].exited = true;
    dual.managed[3].readiness_wait = Some(ReadinessWait { deadline: Some(1) });
    STOPPED_QUERIES.with(|count| count.set(0));
    arm_clock_timer(&mut dual).unwrap();
    let dual_queries = STOPPED_QUERIES.with(|count| count.get());
    assert_eq!(dual.clock_deadline, Some(40));
    println!("CLOCK-DEADLINE-PASS processes=4 idle-stop-queries={idle_queries} dual-waiter-stop-queries={dual_queries}");
    assert_eq!((idle_queries, dual_queries), (0, 0));
    let mut random = 0x39c5_172bu32;
    for _ in 0..2048 {
        let mut r = runtime(1000);
        for (index, process) in r.managed.iter_mut().enumerate() {
            random = random.wrapping_mul(1664525).wrapping_add(1013904223);
            let shape = random ^ random.rotate_left(13);
            process.pid = if shape & 1 == 0 { 0 } else { index + 1 };
            process.sleep_waiting = shape & 2 != 0;
            process.exited = shape & 4 != 0;
            process.stopped = shape & 8 != 0;
            process.timer = (shape & 64 != 0).then_some((shape as usize >> 16) % 101);
            process.sleep_deadline = ((random >> 8) % 101) as usize;
            if process.sleep_waiting { r.sleepers.insert(index); }
            if (shape >> 4) & 3 != 0 { r.readiness_waiters.insert(index); }
            r.process_timers |= process.timer.is_some();
            process.readiness_wait = match (shape >> 4) & 3 {
                0 => None,
                1 => Some(ReadinessWait { deadline: None }),
                2 => Some(ReadinessWait { deadline: Some(0) }),
                _ => Some(ReadinessWait { deadline: Some(((random >> 16) % 101) as usize) }),
            };
        }
        let expected = r.managed.iter().filter(|p|
            p.pid != 0 && p.sleep_waiting && !r.is_signal_stopped(p.pid))
            .map(|p| p.sleep_deadline).chain(r.managed.iter().filter(|p|
                p.pid != 0 && !p.exited && !r.is_signal_stopped(p.pid))
                .filter_map(|p| p.readiness_wait.as_ref().and_then(|wait| wait.deadline)))
            .chain(r.managed.iter().filter(|p| p.pid != 0 && !p.exited).filter_map(|p| p.timer))
            .min();
        r.clock_deadline = Some(Word::MAX);
        arm_clock_timer(&mut r).unwrap();
        assert_eq!(r.clock_deadline, expected);
        arm_clock_timer(&mut r).unwrap();
        FAKE.with_borrow(|fake| assert_eq!(fake.alarms, [expected]));
    }
}

#[test]
fn task_clock_rechecks_cancelled_slots_pty_updates_and_stopped_timers() {
    let mut r = runtime(1000);
    assert_eq!(sleep(&mut r, 1, 2_000_000), EmulationAction::Park);
    assert_eq!(r.sleepers.next(0, 4), Some(0));
    r.managed[0].sleep_waiting = false;
    r.managed[0].pid = 9;
    r.managed[1].readiness_wait = Some(ReadinessWait { deadline: None });
    r.readiness_waiters.insert(1);
    r.process_timers = true;
    r.managed[2].stopped = true;
    r.managed[2].timer = Some(15);
    arm_clock_timer(&mut r).unwrap();
    assert_eq!(r.clock_deadline, Some(15));
    assert_eq!(r.sleepers.next(0, 4), None);
    assert!(r.process_timers);
    r.managed[1].readiness_wait.as_mut().unwrap().deadline = Some(7);
    arm_clock_timer(&mut r).unwrap();
    assert_eq!(r.clock_deadline, Some(7));
    r.managed[2].exited = true;
    r.managed[1].readiness_wait = None;
    arm_clock_timer(&mut r).unwrap();
    assert_eq!(r.clock_deadline, None);
    assert!(!r.process_timers);
}

#[test]
fn timer_does_not_complete_a_stopped_sleep_until_continue() {
    let mut r = runtime(1000);
    assert_eq!(sleep(&mut r, 1, 1_000_000), EmulationAction::Park);
    r.managed[0].stopped = true;
    notify(&mut r, 100);
    assert!(r.managed[0].sleep_waiting);
    FAKE.with_borrow(|fake| assert!(fake.resumed.is_empty()));
    r.managed[0].stopped = false;
    notify(&mut r, 100);
    assert!(!r.managed[0].sleep_waiting);
    FAKE.with_borrow(|fake| assert_eq!(fake.resumed, [1]));
}

#[test]
fn poll_sleep_and_framebuffer_share_the_earliest_deadline() {
    let mut runtime = runtime(1000);
    runtime.readiness_waiters.insert(0);
    runtime.sleepers.insert(1);
    runtime.managed[0].readiness_wait = Some(ReadinessWait { deadline: Some(50) });
    runtime.managed[1].sleep_waiting = true;
    runtime.managed[1].sleep_deadline = 100;
    arm_clock_timer(&mut runtime).unwrap();
    assert_eq!(runtime.clock_deadline, Some(50));
    runtime.managed[0].readiness_wait = None;
    arm_clock_timer(&mut runtime).unwrap();
    assert_eq!(runtime.clock_deadline, Some(100));
}

#[test]
fn continuation_health_deadline_shares_the_alarm_and_idle_work_has_no_polling_timer() {
    let mut runtime = runtime(1000);
    arm_clock_timer(&mut runtime).unwrap();
    assert_eq!(runtime.clock_deadline, None);
    runtime.deferred_mmap.deadline = Some(5000);
    arm_clock_timer(&mut runtime).unwrap();
    assert_eq!(runtime.clock_deadline, Some(5000));
    runtime.readiness_waiters.insert(0);
    runtime.managed[0].readiness_wait = Some(ReadinessWait { deadline: Some(50) });
    arm_clock_timer(&mut runtime).unwrap();
    assert_eq!(runtime.clock_deadline, Some(50));
    runtime.managed[0].readiness_wait = None;
    runtime.deferred_mmap.deadline = None;
    arm_clock_timer(&mut runtime).unwrap();
    assert_eq!(runtime.clock_deadline, None);
}

#[test]
fn nanosleep_uses_backend_units_and_never_wakes_before_deadline() {
    for hz in [100, 1_000_000_000] {
        let mut runtime = runtime(hz);
        FAKE.with(|fake| fake.borrow_mut().ticks = 5 * hz);
        assert_eq!(sleep(&mut runtime, 1, 1_000_000), EmulationAction::Park);
        let deadline = 5 * hz + hz.div_ceil(1000);
        assert_eq!(runtime.managed[0].sleep_deadline, deadline);
        notify(&mut runtime, deadline - 1);
        assert!(runtime.managed[0].sleep_waiting);
        notify(&mut runtime, deadline);
        assert!(!runtime.managed[0].sleep_waiting);
        assert_eq!(runtime.clock_deadline, None);
        FAKE.with(|fake| assert_eq!(fake.borrow().resumed, [1]));
    }
}

#[test]
fn translated_alarm_can_cover_a_later_wait_after_the_first_wait_is_removed() {
    let mut r = runtime(1_000_000_000);
    r.clock_reader.native_offset = Some(100);
    r.audio.deadline = Some(1_000_000);
    assert_eq!(sleep(&mut r, 1, 5_000_000), EmulationAction::Park);
    r.audio.deadline = None;
    arm_clock_timer(&mut r).unwrap();
    assert_eq!(r.clock_deadline, Some(1_000_000));
    FAKE.with_borrow(|f| assert_eq!(f.alarms, [Some(1_000_100)]));

    r.clock_reader.native_offset = Some(115);
    notify(&mut r, 1_000_000);
    assert!(r.managed[0].sleep_waiting);
    assert_eq!(r.clock_deadline, Some(5_000_000));
    notify(&mut r, 5_000_000);
    FAKE.with_borrow(|f| {
        assert_eq!(f.alarms, [Some(1_000_100), Some(5_000_115)]);
        assert_eq!(f.resumed, [1]);
    });
}

#[test]
fn translated_alarm_retention_still_advances_cancels_and_rechecks_the_clock() {
    let mut r = runtime(1_000_000_000);
    r.clock_reader.native_offset = Some(10);
    for (end, armed) in [(500, 500), (600, 500), (400, 400)] {
        r.audio.deadline = Some(end);
        arm_clock_timer(&mut r).unwrap();
        assert_eq!(r.clock_deadline, Some(armed));
    }
    // The cached guest time is stale. The local clock has reached the alarm.
    FAKE.with_borrow_mut(|f| f.ticks = 400);
    r.audio.deadline = Some(800);
    arm_clock_timer(&mut r).unwrap();
    assert_eq!(r.clock_deadline, Some(800));

    FAKE.with_borrow_mut(|f| {
        f.clock_error = true;
        f.alarm_error = true;
    });
    r.audio.deadline = Some(900);
    assert_eq!(arm_clock_timer(&mut r), Err(EIO));
    assert_eq!(r.clock_deadline, Some(800));
    FAKE.with_borrow_mut(|f| f.alarm_error = false);
    r.audio.deadline = None;
    arm_clock_timer(&mut r).unwrap();
    assert_eq!(r.clock_deadline, None);
    FAKE.with_borrow(|f| assert_eq!(f.alarms, [Some(510), Some(410), Some(810), None]));
}

#[test]
fn local_hint_requires_an_armed_tsc_deadline_and_a_fresh_successful_sample() {
    let mut r = runtime(1_000_000_000);
    let reads = FAKE.with_borrow(|f| f.clock_reads);
    r.clock_reader.native_offset = Some(100);
    assert_eq!(elapsed_alarm_hint(&mut r), 0);
    r.clock_reader.native_offset = None;
    r.clock_deadline = Some(900);
    assert_eq!(elapsed_alarm_hint(&mut r), 0);
    FAKE.with_borrow_mut(|f| {
        assert_eq!(f.clock_reads, reads);
        f.ticks = 899;
    });
    r.clock_reader.native_offset = Some(100);
    assert_eq!(elapsed_alarm_hint(&mut r), 0);
    FAKE.with_borrow_mut(|f| {
        f.ticks = 900;
        f.clock_error = true;
    });
    assert_eq!(elapsed_alarm_hint(&mut r), 0);
    FAKE.with_borrow_mut(|f| f.clock_error = false);
    assert_eq!(elapsed_alarm_hint(&mut r), timer::TIMER_NOTIFICATION_IDENTIFIER_BIT);
    assert_eq!(r.clock_deadline, Some(900));
    FAKE.with_borrow(|f| assert!(f.alarms.is_empty() && f.resumed.is_empty()));
}

#[test]
fn alarm_hint_then_delayed_irq_preserves_the_next_sleeper() {
    let mut r = runtime(1_000_000_000);
    r.clock_reader.native_offset = Some(100);
    assert_eq!(sleep(&mut r, 1, 1_000_000), EmulationAction::Park);
    assert_eq!(sleep(&mut r, 2, 1_200_000), EmulationAction::Park);
    FAKE.with_borrow_mut(|f| f.ticks = 1_000_000);
    let hint = elapsed_alarm_hint(&mut r);
    assert_eq!(hint, timer::TIMER_NOTIFICATION_IDENTIFIER_BIT);
    handle_timer_notification(&mut r, hint);
    assert_eq!(r.clock_deadline, Some(1_200_000));
    notify(&mut r, 1_100_000);
    assert_eq!(elapsed_alarm_hint(&mut r), 0);
    FAKE.with_borrow(|f| assert_eq!(f.resumed, [1]));
    notify(&mut r, 1_200_000);
    FAKE.with_borrow(|f| assert_eq!(f.resumed, [1, 2]));
}

#[test]
fn translated_alarm_rearms_early_notification_and_expires_at_guest_deadline() {
    let mut runtime = runtime(1_000_000_000);
    runtime.clock_reader.native_offset = Some(100);
    assert_eq!(sleep(&mut runtime, 1, 1_000_000), EmulationAction::Park);
    assert_eq!(runtime.clock_deadline, Some(1_000_000));
    runtime.clock_reader.native_offset = Some(101);
    notify(&mut runtime, 999_999);
    assert!(runtime.managed[0].sleep_waiting);
    assert_eq!(runtime.clock_deadline, Some(1_000_000));
    notify(&mut runtime, 1_000_000);
    assert_eq!(runtime.clock_deadline, None);
    FAKE.with_borrow(|fake| {
        assert_eq!(fake.resumed, [1]);
        assert_eq!(fake.alarms, [Some(1_000_100), Some(1_000_101)]);
    });
}

#[test]
fn earlier_sleep_replaces_alarm_and_rearms_later_sleep() {
    let mut runtime = runtime(1_000_000_000);
    assert_eq!(sleep(&mut runtime, 1, 500_000_000), EmulationAction::Park);
    assert_eq!(sleep(&mut runtime, 2, 1_000_000), EmulationAction::Park);
    assert_eq!(runtime.clock_deadline, Some(1_000_000));
    notify(&mut runtime, 1_000_000);
    assert_eq!(runtime.clock_deadline, Some(500_000_000));
    // The coalesced old notification must not consume the replacement alarm.
    notify(&mut runtime, 1_000_000);
    assert_eq!(runtime.clock_deadline, Some(500_000_000));
    notify(&mut runtime, 500_000_000);
    FAKE.with(|fake| {
        assert_eq!(fake.borrow().resumed, [2, 1]);
        assert_eq!(
            fake.borrow().alarms,
            [Some(500_000_000), Some(1_000_000), Some(500_000_000)]
        );
    });
}

#[test]
fn framebuffer_only_arms_when_mapped_and_stops_after_unmapping() {
    let mut runtime = runtime(1_000_000_000);
    refresh_clock(&mut runtime).unwrap();
    arm_clock_timer(&mut runtime).unwrap();
    assert_eq!(runtime.clock_deadline, None);
    runtime.graphics[0] = Graphics {
        active: true,
        guest_pid: 1,
        guest_framebuffer: 0x1000,
        honoka_polls_framebuffer: false,
    };
    arm_clock_timer(&mut runtime).unwrap();
    assert_eq!(runtime.clock_deadline, Some(16_666_667));
    // A clock query cannot consume the presentation boundary.
    FAKE.with(|fake| fake.borrow_mut().ticks = 20_000_000);
    refresh_clock(&mut runtime).unwrap();
    notify(&mut runtime, 20_000_000);
    assert_eq!(runtime.clock_deadline, Some(33_333_334));
    FAKE.with(|fake| assert_eq!(fake.borrow().presented, 1));
    runtime.graphics[0].guest_framebuffer = 0;
    arm_clock_timer(&mut runtime).unwrap();
    assert_eq!(runtime.clock_deadline, None);
    FAKE.with(|fake| assert_eq!(fake.borrow().alarms.last(), Some(&None)));
}

#[test]
fn zero_sleep_is_immediate_and_arm_error_does_not_park_guest() {
    let mut runtime = runtime(1_000_000_000);
    assert_eq!(sleep(&mut runtime, 1, 0), EmulationAction::Return(0));
    FAKE.with(|fake| {
        assert_eq!(fake.borrow().clock_reads, 0);
        fake.borrow_mut().alarm_error = true;
    });
    assert_eq!(sleep(&mut runtime, 1, 1), EmulationAction::Return(-5));
    assert!(!runtime.managed[0].sleep_waiting);
}

#[test]
fn continuous_resolution_uses_metadata_but_time_still_samples_the_clock() {
    let mut runtime = runtime(1_000_000_000);
    let mut scratch = [0u64; 2];
    runtime.posix_scratch = scratch.as_mut_ptr() as Word;
    let mut ts = [0u64; 2];
    let pointer = ts.as_mut_ptr() as Word;
    FAKE.with_borrow_mut(|f| f.continuous_hz = Some(f.hz));
    assert_eq!(sys_clock_getres(&mut runtime, 1, 1, pointer), Ok(0));
    assert_eq!(scratch, [0, 1]);
    let reads = FAKE.with_borrow(|f| f.clock_reads);
    let local = option_env!("NANAMI_ALTER_LOCAL_CLOCK").map_or(cfg!(target_arch = "x86_64"), |v| v == "1");
    assert_eq!(reads, usize::from(!local));
    assert_eq!(sys_clock_gettime(&mut runtime, 1, 1, pointer), Ok(0));
    FAKE.with_borrow(|f| assert_eq!(f.clock_reads, reads + 1));
}

#[test]
fn clock_getres_reports_backend_tick_and_accepts_null_destination() {
    let mut runtime = runtime(250);
    let mut scratch = [0u64; 2];
    runtime.posix_scratch = scratch.as_mut_ptr() as Word;
    let mut ts = [0u64; 2];
    let pointer = ts.as_mut_ptr() as Word;
    assert_eq!(sys_clock_getres(&mut runtime, 1, 1, pointer), Ok(0));
    assert_eq!(scratch, [0, 4_000_000]);
    assert_eq!(sys_clock_getres(&mut runtime, 1, 1, 0), Ok(0));
    assert_eq!(sys_clock_getres(&mut runtime, 1, 99, 0), Err(EINVAL));
    runtime.monotonic_tick_hz = 1_000_000_000;
    FAKE.with(|fake| fake.borrow_mut().hz = 1_000_000_000);
    assert_eq!(sys_clock_getres(&mut runtime, 1, 0, pointer), Ok(0));
    assert_eq!(scratch, [0, 1]);
}

#[path = "guest-record-transport.rs"]
mod guest_records;
use guest_records::*;

#[test]
fn scheduler_intersects_requested_cpus_with_the_guest_mask() {
    let mut r = runtime(1_000_000);
    let mut mask = [0u8; 8];
    r.posix_scratch = mask.as_mut_ptr() as Word;
    assert_eq!(sys_sched_setaffinity(&mut r, 1, 0, 0, 1), Err(EINVAL));
    assert_eq!(sys_sched_setaffinity(&mut r, 1, 0, 8, 0), Err(EFAULT));
    assert_eq!(sys_sched_setaffinity(&mut r, 1, 0, 8, 1), Err(EINVAL));
    mask[0] = 2;
    assert_eq!(sys_sched_setaffinity(&mut r, 1, 1, 1, 1), Err(EINVAL));
    mask[0] = 1;
    assert_eq!(sys_sched_setaffinity(&mut r, 1, 0, 1, 1), Ok(0));
    mask.fill(0xff);
    assert_eq!(sys_sched_setaffinity(&mut r, 1, 2, 128, 1), Ok(0));
    assert_eq!(sys_sched_setaffinity(&mut r, 1, 99, 128, 1), Err(ESRCH));
    FAKE.with(|f| f.borrow_mut().read_error = true);
    assert_eq!(sys_sched_setaffinity(&mut r, 1, 0, 8, 1), Err(EFAULT));
}

#[test]
fn confirmed_initial_mask_skips_alpha_and_unexpected_placement_invalidates_it() {
    let mut r = runtime(1_000_000);
    FAKE.with_borrow_mut(|f| f.cores = 4);
    let mut mask = [0usize; 2];
    r.posix_scratch = mask.as_mut_ptr() as Word;
    r.managed[0].cpu_mask = 0b1010;
    for cpu in [1, 3] {
        r.note_guest_cpu(1, Some(cpu));
        assert_eq!(sys_sched_getaffinity(&mut r, 1, 0, 8, 15), Ok(8));
        assert_eq!(mask[0], 0b1010);
    }
    FAKE.with_borrow(|f| assert!(f.mask_requests.is_empty()));
    r.note_guest_cpu(1, Some(0));
    assert_eq!(r.managed[0].cpu_mask, 0);
    assert_eq!(sys_sched_getaffinity(&mut r, 1, 0, 8, 15), Ok(8));
    assert_eq!(mask[0], 15);
    FAKE.with_borrow(|f| assert_eq!(f.mask_requests, [(1, None)]));
    r.note_guest_cpu(1, None);
    assert_eq!(r.managed[0].cpu_mask, 0);
}

#[test]
fn raw_affinity_returns_a_word_caches_queries_and_does_not_wake_parked_targets() {
    let mut r = runtime(1_000_000);
    FAKE.with_borrow_mut(|f| f.cores = 4);
    let mut mask = [0xa5usize; 2];
    r.posix_scratch = mask.as_mut_ptr() as Word;
    for size in [8, 16, 8192] {
        assert_eq!(sys_sched_getaffinity(&mut r, 1, 0, size, 15), Ok(8));
        assert_eq!(mask, [15, 0xa5]);
    }
    FAKE.with_borrow(|f| {
        assert_eq!(f.mask_requests, [(1, None)]);
        assert_eq!(f.memory_writes, [(1, 15, 8); 3]);
    });
    assert_eq!(sys_sched_getaffinity(&mut r, 1, 0, 9, 15), Err(EINVAL));
    assert_eq!(sys_sched_getaffinity(&mut r, 1, 0, 8, 0), Err(EFAULT));
    mask[0] = 0b10110;
    assert_eq!(sys_sched_setaffinity(&mut r, 1, 0, 1, 17), Ok(0));
    assert_eq!(sys_sched_getaffinity(&mut r, 1, 0, 8, 17), Ok(8));
    assert_eq!(mask[0], 6);
    r.managed[1].sleep_waiting = true;
    assert_eq!(sys_sched_setaffinity(&mut r, 1, 2, 8, 17), Ok(0));
    assert_eq!(r.managed[1].cpu_mask, 6);
    FAKE.with_borrow(|f| assert!(f.suspended.is_empty() && f.resumed.is_empty()));
    r.managed[2].rootfs.leader = 12;
    assert_eq!(sys_sched_setaffinity(&mut r, 1, 3, 8, 17), Err(ESRCH));
    r.managed[3].exited = true;
    assert_eq!(sys_sched_getaffinity(&mut r, 1, 4, 8, 17), Err(ESRCH));
}

#[test]
fn peer_affinity_releases_the_stopped_task_on_error_and_invalidates_its_snapshot() {
    let mut r = runtime(1_000_000);
    FAKE.with_borrow_mut(|f| f.cores = 4);
    let mut mask = 4usize;
    r.posix_scratch = (&mut mask as *mut Word) as Word;
    assert_eq!(sys_sched_setaffinity(&mut r, 1, 2, 8, 1), Ok(0));
    assert_eq!(r.managed[1].cpu_mask, 4);
    mask = 3;
    FAKE.with_borrow_mut(|f| f.mask_failure = true);
    assert_eq!(sys_sched_setaffinity(&mut r, 1, 2, 8, 1), Err(EIO));
    assert_eq!(r.managed[1].cpu_mask, 0);
    FAKE.with_borrow_mut(|f| {
        assert_eq!(f.suspended, [2, 2]);
        assert_eq!(f.resumed, [2, 2]);
        f.mask_failure = false;
    });
    assert_eq!(sys_sched_getaffinity(&mut r, 1, 2, 8, 1), Ok(8));
    assert_eq!(mask, 4);
    FAKE.with_borrow_mut(|f| f.resume_error = true);
    mask = 1;
    assert_eq!(sys_sched_setaffinity(&mut r, 1, 2, 8, 1), Err(EIO));
    assert_eq!(r.managed[1].cpu_mask, mask);
    FAKE.with_borrow(|f| assert_eq!(f.killed, [2]));
}
