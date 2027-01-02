//! Production signal pump, with synchronous-stop and guest-memory mocks.
#![allow(dead_code, private_interfaces)]
extern crate alloc;
thread_local! {
    static GROUP_ALLOCATIONS: core::cell::Cell<Option<usize>> = const { core::cell::Cell::new(None) };
    static EXIT_LOG: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}
#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => {
        $crate::EXIT_LOG.with_borrow_mut(|lines| lines.push(format!($($arg)*)))
    };
}
struct CountingAllocator;
fn note_group_allocation() {
    let _ = GROUP_ALLOCATIONS.try_with(|count| {
        if let Some(value) = count.get() { count.set(Some(value + 1)); }
    });
}
unsafe impl std::alloc::GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        note_group_allocation();
        unsafe { std::alloc::GlobalAlloc::alloc(&std::alloc::System, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, size: usize) -> *mut u8 {
        note_group_allocation();
        unsafe { std::alloc::GlobalAlloc::realloc(&std::alloc::System, ptr, layout, size) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        unsafe { std::alloc::GlobalAlloc::dealloc(&std::alloc::System, ptr, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;
extern crate self as a9n_abi;
extern crate self as nanami_client;
extern crate self as nanami_runtime;
use std::cell::RefCell;
pub type Word = usize;

#[path = "../../nanami/servers/apps/alter/shared/src/common/signals.rs"]
pub mod signals;
mod common {
    pub(crate) use crate::signals;
}
mod abi {
    pub const A9N_FAULT_INVALID_KERNEL_CALL: usize = 5;
}
mod state {
    pub(crate) use crate::ManagedProcess;
    pub mod pty {
        pub const TERMINAL_TAG: usize = 1 << (usize::BITS - 1);
    }
    pub mod readiness {
        pub const READY_OBJECT: usize = 32;
    }
    pub const LINUX_FD_MAX: usize = 64;
    pub(crate) use crate::OsPersonality;
}
#[path = "../../nanami/servers/uapi/src/terminal.rs"]
mod terminal_protocol;
const RING_BYTES: usize = 4096;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/constants.rs"]
mod constants;
#[path = "../../nanami/servers/apps/terminal-service/src/ring.rs"]
mod ring;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/terminal_signals.rs"]
mod terminal_signals;
use constants::*;
#[cfg(target_arch = "x86_64")]
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/arch/x86_64.rs"]
mod syscalls;
#[cfg(target_arch = "aarch64")]
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/arch/aarch64.rs"]
mod syscalls;
use syscalls::*;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/vfork_wait.rs"]
mod vfork_wait;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/signals_runtime.rs"]
mod delivery;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/orphans.rs"]
mod orphans;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/signal_frame.rs"]
mod signal_frame;
use delivery as signals_runtime;
mod fault_peer {
    pub(super) fn suspend(_: &mut super::Runtime, _: usize, pcb: usize) -> Result<(), ()> {
        super::arch::process_control_block::suspend(pcb)
    }
}
mod futex {
    pub(super) fn pump(_: &mut super::Runtime) {}
}
mod posix_timers {
    pub fn refresh_pending(_: &mut super::Runtime, _: usize) {}
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/group_exit.rs"]
mod group_exit;
use group_exit::GroupExit;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/diagnostics.rs"]
mod diagnostics;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/child_wait.rs"]
mod child_wait;
fn wait_target_matches(pid: Word, target: Word, _: Word, _: Word) -> bool {
    pid == target
}
use process::{HardwareContext, LinuxSyscallContext};
enum EmulationAction { Return(isize), Park }
use signals::{Action, Info, Signals};

#[derive(Clone, Copy, PartialEq, Eq)]
enum OsPersonality {
    Linux,
    FreeBsd,
}
#[derive(Clone, Copy)]
struct Job {
    session: Word,
    group: Word,
    controlling_terminal: Word,
}
#[derive(Clone, Copy)]
struct TerminalControl {
    id: Word,
    session: Word,
    foreground: Word,
}
#[derive(Clone, Copy, Default)]
struct Rootfs {
    pid_namespace: pid_model::PidNamespace,
    prepared: bool,
    leader: Word,
}
#[derive(Clone, Copy)]
struct ManagedProcess {
    image_name: [u8; 24],
    image_name_len: usize,
    last_syscall: Word,
    last_syscall_return: isize,
    trace_enabled: bool,
    diagnostics_enabled: bool,
    mmap_waiting: bool,
    pid: Word,
    tgid: Word,
    exit_status: Word,
    parent_pid: Word,
    child_subreaper: bool,
    orphaned: bool,
    children_may_exist: bool,
    pcb: Word,
    exited: bool,
    signal_state: Word,
    signal_waiting: bool,
    signal_wait_target: Word,
    signal_context: LinuxSyscallContext,
    sleep_deadline: Word,
    rootfs: Rootfs,
    personality: OsPersonality,
    job: Job,
    terminal_id: Word,
    terminal_echo: bool,
    terminal_termios: Option<[u8; 36]>,
    terminal_line_len: usize,
    terminal_line_read: usize,
    terminal_line_ready: bool,
}
impl ManagedProcess {
    fn signals(&self) -> Option<&Signals> {
        Some(unsafe { &*(self.signal_state as *const Signals) })
    }
    fn signals_mut(&mut self) -> &mut Signals {
        unsafe { &mut *(self.signal_state as *mut Signals) }
    }
    fn parked_context(&self) -> Option<LinuxSyscallContext> {
        self.signal_waiting.then_some(self.signal_context)
    }
    fn signal_stopped(&self) -> bool {
        self.signals().is_some_and(|state| state.stopped)
    }
    fn cancel_signal_wait(&mut self) {
        self.signal_waiting = false;
    }
}
struct Runtime {
    consumed_signal_wait: Option<isize>,
    readiness_changes: Word,
    managed: Vec<ManagedProcess>,
    signals_pending: bool,
    posix_scratch: Word,
    posix_scratch_size: Word,
    monotonic_ticks: Word,
    monotonic_tick_hz: Word,
    timer_port: Word,
    scratch: Box<[u8; 8192]>,
    terminal_port: Word,
    terminal_controls: Vec<TerminalControl>,
}
impl Runtime {
    fn resume_guest(&mut self, _: usize, pcb: usize) -> Result<(), ()> {
        a9n_abi::arch::process_control_block::resume(pcb).map_err(|_| ())
    }
    fn pause_guest(&mut self, _: usize) {}
    fn cancel_signal_wait(&mut self, pid: Word) {
        if let Some(process) = self.managed_process_mut(pid) {
            process.cancel_signal_wait();
        }
    }
    fn thread_group(&self, pid: Word) -> Word {
        self.managed_process(pid)
            .map_or(pid, |process| process.tgid)
    }
    fn has_live_threads(&self, pid: Word) -> bool {
        let group = self.thread_group(pid);
        self.managed
            .iter()
            .any(|other| other.pid != 0 && other.pid != pid && !other.exited && other.tgid == group)
    }
    fn new() -> Self {
        BACKEND.with(|state| *state.borrow_mut() = Backend::new());
        let mut scratch = Box::new([0; 8192]);
        let mut runtime = Self {
            consumed_signal_wait: None,
            readiness_changes: 0,
            managed: Vec::new(),
            signals_pending: false,
            posix_scratch: scratch.as_mut_ptr() as Word,
            posix_scratch_size: scratch.len(),
            monotonic_ticks: 0,
            monotonic_tick_hz: 1_000_000_000,
            timer_port: 0,
            scratch,
            terminal_port: 1,
            terminal_controls: vec![TerminalControl {
                id: 1,
                session: 10,
                foreground: 10,
            }],
        };
        runtime.managed.push(ManagedProcess {
            image_name: [0; 24],
            image_name_len: 0,
            last_syscall: Word::MAX,
            last_syscall_return: 0,
            trace_enabled: false,
            diagnostics_enabled: false,
            mmap_waiting: false,
            pid: 10,
            tgid: 10,
            exit_status: 0,
            parent_pid: 0,
            child_subreaper: false,
            orphaned: false,
            children_may_exist: false,
            pcb: 42,
            exited: false,
            signal_state: Box::into_raw(Box::new(Signals::new())) as Word,
            signal_waiting: false,
            signal_wait_target: 0,
            signal_context: LinuxSyscallContext::EMPTY,
            sleep_deadline: 0,
            rootfs: Rootfs::default(),
            personality: OsPersonality::Linux,
            job: Job {
                session: 10,
                group: 10,
                controlling_terminal: 1,
            },
            terminal_id: 1,
            terminal_echo: true,
            terminal_termios: None,
            terminal_line_len: 5,
            terminal_line_read: 0,
            terminal_line_ready: false,
        });
        BACKEND.with(|state| state.borrow_mut().input_shm = runtime.posix_scratch);
        runtime.managed[0].signals_mut().trampoline.set(0x6000);
        runtime.managed[0].signals_mut().actions.borrow_mut()[9] = Action {
            handler: 0x2000,
            restorer: 0x3000,
            flags: signals::SA_RESTORER,
            ..Action::default()
        };
        runtime
    }
    fn detach_local_receiver(&self, pid: Word) -> Result<(), ()> {
        BACKEND.with_borrow_mut(|b| {
            b.revocations.push((pid, self.managed_process(pid).unwrap().parent_pid));
            if b.fail_suspend { Err(()) } else { Ok(()) }
        })
    }
    fn managed_process(&self, pid: Word) -> Option<&ManagedProcess> {
        self.managed.iter().find(|p| pid != 0 && p.pid == pid)
    }
    fn managed_process_mut(&mut self, pid: Word) -> Option<&mut ManagedProcess> {
        self.managed.iter_mut().find(|p| pid != 0 && p.pid == pid)
    }
    fn mark_process_exited(&mut self, pid: Word, status: Word) {
        let process = self.managed_process_mut(pid).unwrap();
        process.exited = true;
        process.exit_status = status;
    }
    fn remove_process(&mut self, pid: Word) {
        if let Some(process) = self.managed_process_mut(pid) {
            drop(unsafe { Box::from_raw(process.signal_state as *mut Signals) });
            process.signal_state = 0;
            process.pid = 0;
            process.exited = true;
        }
    }
    fn has_child(&self, _: Word, _: Word) -> bool {
        false
    }
    fn queue(&mut self, signal: Word) {
        delivery::queue(self, 10, Info::new(signal, 0, 20)).unwrap();
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        for process in &self.managed {
            if process.signal_state != 0 {
                drop(unsafe { Box::from_raw(process.signal_state as *mut Signals) });
            }
        }
    }
}
struct Backend {
    revocations: Vec<(Word, Word)>,
    registers: HardwareContext,
    stopped: bool,
    fail_suspend: bool,
    fail_read: bool,
    fail_write: bool,
    fail_resume: bool,
    queued_syscall: bool,
    calls: Vec<&'static str>,
    frame: Vec<u8>,
    input: ring::ByteRing,
    input_shm: Word,
    fail_reap: Option<Word>,
    reap_attempts: Vec<Word>,
    reaped: Vec<Word>,
    pidfd_exits: Vec<Word>,
}
impl Backend {
    fn new() -> Self {
        let mut registers = [0; 35];
        for (index, value) in registers.iter_mut().enumerate() {
            *value = 0x1000 + index;
        }
        registers[signal_frame::PC] = 0x4000;
        registers[signal_frame::SP] = 0x800000;
        Self {
            revocations: Vec::new(),
            registers,
            stopped: false,
            fail_suspend: false,
            fail_read: false,
            fail_write: false,
            fail_resume: false,
            queued_syscall: false,
            calls: Vec::new(),
            frame: Vec::new(),
            input: ring::ByteRing::EMPTY,
            input_shm: 0,
            fail_reap: None,
            reap_attempts: Vec::new(),
            reaped: Vec::new(),
            pidfd_exits: Vec::new(),
        }
    }
}
thread_local! {
    static BACKEND: RefCell<Backend> = RefCell::new(Backend::new());
}
fn instruction_bytes() -> Word {
    if cfg!(target_arch = "x86_64") {
        2
    } else {
        4
    }
}
fn calls() -> Vec<&'static str> {
    BACKEND.with(|state| state.borrow().calls.clone())
}
pub mod terminal {
    pub use crate::terminal_protocol::*;
    use crate::*;
    pub fn terminal_read_input(_: Word, _: Word, _: Word, max_len: Word) -> Result<Word, ()> {
        BACKEND.with(|state| {
            let mut state = state.borrow_mut();
            state.calls.push("tty-read");
            if max_len == 0 {
                return Ok(state.input.len);
            }
            let address = state.input_shm;
            Ok(unsafe { state.input.read_into(address as *mut u8, max_len) })
        })
    }
    pub fn terminal_read_input_filtered(
        _: Word,
        _: Word,
        max_len: Word,
        controls: Word,
    ) -> Result<(Word, Word), ()> {
        let events = BACKEND.with(|state| {
            state.borrow_mut().input.take_controls(
                [
                    controls as u8,
                    (controls >> 8) as u8,
                    (controls >> 16) as u8,
                ],
                controls & TERMINAL_INPUT_FLUSH != 0,
            )
        });
        Ok((terminal_read_input(0, 0, 0, max_len)?, events))
    }
}
pub mod arch {
    pub mod process_control_block {
        use crate::*;
        pub fn suspend(_: Word) -> Result<(), ()> {
            BACKEND.with(|state| {
                let mut state = state.borrow_mut();
                state.calls.push("suspend");
                if state.fail_suspend {
                    return Err(());
                }
                state.stopped = true;
                if state.queued_syscall {
                    state.registers[signal_frame::PC] -= instruction_bytes();
                    state.queued_syscall = false;
                }
                Ok(())
            })
        }
        pub fn resume(_: Word) -> Result<(), ()> {
            BACKEND.with(|state| {
                let mut state = state.borrow_mut();
                assert!(state.stopped, "never resume a target still running");
                state.calls.push("resume");
                if state.fail_resume {
                    return Err(());
                }
                state.stopped = false;
                Ok(())
            })
        }
    }
}
pub mod process {
    use crate::*;
    pub type HardwareContext = [Word; 35];
    #[derive(Clone, Copy)]
    pub struct LinuxSyscallContext {
        pub number: Word,
        pub args: [Word; 6],
        pub program_counter: Word,
    }
    impl LinuxSyscallContext {
        pub const EMPTY: Self = Self {
            number: 0,
            args: [0; 6],
            program_counter: 0,
        };
    }
    pub fn read_hardware_context(_: Word) -> Result<HardwareContext, ()> {
        BACKEND.with(|state| {
            let mut state = state.borrow_mut();
            assert!(state.stopped, "register reads require a completed stop");
            state.calls.push("read");
            if state.fail_read {
                return Err(());
            }
            Ok(state.registers)
        })
    }
    pub fn write_hardware_context(_: Word, registers: &HardwareContext) -> Result<(), ()> {
        BACKEND.with(|state| {
            let mut state = state.borrow_mut();
            assert!(state.stopped);
            state.calls.push("write");
            if state.fail_write {
                return Err(());
            }
            state.registers = *registers;
            Ok(())
        })
    }
    pub fn configure_personality_syscall_reply(
        registers: &mut HardwareContext,
        context: LinuxSyscallContext,
        value: isize,
        _: OsPersonality,
    ) -> usize {
        registers[0] = value as Word;
        registers[signal_frame::PC] = context.program_counter;
        1
    }
}
fn map_anonymous_tracked(_: &mut Runtime, _: Word, _: Word, _: Word) -> Result<(Word, Word), i32> {
    Err(EFAULT)
}
fn sys_mprotect(_: &mut Runtime, _: Word, _: Word, _: Word, _: Word) -> Result<Word, i32> {
    Err(EFAULT)
}
fn sys_munmap(_: &mut Runtime, _: Word, _: Word, _: Word) -> Result<Word, i32> {
    Err(EFAULT)
}
fn write_target_memory_from(_: &Runtime, _: Word, _: Word, _: Word, _: Word) -> Result<(), i32> {
    Err(EFAULT)
}
fn write_target_memory(runtime: &mut Runtime, _: Word, _: Word, bytes: Word) -> Result<(), i32> {
    BACKEND.with(|state| {
        state.borrow_mut().frame =
            unsafe { core::slice::from_raw_parts(runtime.posix_scratch as *const u8, bytes).to_vec() };
    });
    Ok(())
}
fn read_target_memory(_: &mut Runtime, _: Word, _: Word, _: Word) -> Result<(), i32> {
    Err(EFAULT)
}
fn refresh_clock(_: &mut Runtime) -> Result<(), i32> {
    Ok(())
}
fn map_request_error(_: ()) -> i32 {
    EIO
}
fn split_ticks(ticks: Word, hz: Word) -> (Word, Word) {
    (ticks / hz, ticks % hz)
}
unsafe fn write_u64(address: Word, value: Word) {
    (address as *mut Word).write_unaligned(value);
}
fn close_process_files(_: &mut Runtime, _: Word) {}
fn notify_terminal_process_exit(_: &mut Runtime, _: Word, _: Word) {}
fn wake_waiter_for_child(_: &mut Runtime, _: Word) {}
mod pidfd {
    pub(super) fn notify_exit(_: &mut super::Runtime, pid: super::Word) {
        super::BACKEND.with_borrow_mut(|backend| backend.pidfd_exits.push(pid));
    }
}
mod wait_signals {
    pub(super) fn wake_vfork_waiter(_: &mut super::Runtime, _: super::Word) {}
    pub(super) fn sys_waitid(
        _: &mut super::Runtime, _: super::Word, _: super::LinuxSyscallContext,
        _: Option<super::Word>,
    ) -> super::EmulationAction {
        super::EmulationAction::Return(-(super::ECHILD as isize))
    }
}
fn sys_wait4(_: &mut Runtime, _: Word, _: LinuxSyscallContext) -> EmulationAction {
    EmulationAction::Return(-(ECHILD as isize))
}
fn wake_terminal_readers(_: &mut Runtime) {}
fn wake_network_waiters(_: &mut Runtime) {}
fn wake_device_readers(_: &mut Runtime) {}
fn wake_readiness_waiters(_: &mut Runtime, _: Word) {}
fn arm_clock_timer(_: &mut Runtime) -> Result<(), i32> {
    Ok(())
}
fn write_syscall_return(_: Word, _: LinuxSyscallContext, _: isize) -> Result<(), ()> {
    Ok(())
}
mod signal_syscalls {
    use super::*;
    pub(super) fn consume_wait(runtime: &mut Runtime, _: Word, _: Word) -> Option<isize> {
        let result = runtime.consumed_signal_wait.take()?;
        let _ = runtime.managed[0].signals_mut().next();
        Some(result)
    }
}
pub fn request_process_kill(_: Word, _: Word) -> Result<(), ()> {
    BACKEND.with(|state| state.borrow_mut().calls.push("kill"));
    Ok(())
}
pub fn request_process_reap(pid: Word) -> Result<(), ()> {
    BACKEND.with_borrow_mut(|backend| {
        backend.reap_attempts.push(pid);
        if backend.fail_reap == Some(pid) { return Err(()); }
        backend.reaped.push(pid);
        Ok(())
    })
}
fn saved_context() -> HardwareContext {
    BACKEND.with(|state| {
        let state = state.borrow();
        let mut registers = state.registers;
        assert!(signal_frame::restore(&state.frame, &mut registers));
        registers
    })
}

#[test]
fn hardware_fault_keeps_its_own_frame_and_does_not_consume_async_signals() {
    let mut runtime = Runtime::new();
    // A synchronous exception has already stopped the thread in fault IPC.
    BACKEND.with_borrow_mut(|backend| backend.stopped = true);
    runtime.queue(10);
    let state = runtime.managed[0].signals_mut();
    state.set_action(11, state.action(10));
    let queued = Info::new(11, -6, 20);
    assert!(state.enqueue(queued));
    let info = Info::fault(11, 1, 0x57c);
    let fault = delivery::Exception { reason: 1, code: 4, address: 0x57c };
    delivery::deliver_fault(&mut runtime, 0, info, fault).unwrap();
    assert_eq!(calls(), ["read", "write"]);
    assert_eq!(saved_context()[signal_frame::PC], 0x4000);
    BACKEND.with_borrow(|backend| {
        let offset = signal_frame::INFO_OFFSET;
        assert_eq!(&backend.frame[offset..offset + 128], &info.bytes);
    });
    let state = runtime.managed[0].signals_mut();
    assert_eq!(state.next().unwrap().signal(), 10);
    assert!(state.next().is_none()); // Handler masks SIGSEGV until sigreturn.
    assert_eq!(state.take_matching(!0).unwrap().bytes, queued.bytes);
}

#[test]
fn undeliverable_faults_and_pending_kill_do_not_enter_a_handler() {
    for (handler, blocked, kill, expected) in [
        (0, 0, false, 11),
        (1, 0, false, 11),
        (0x2000, 1 << 10, false, 11),
        (0x2000, 0, true, 9),
    ] {
        let mut runtime = Runtime::new();
        let state = runtime.managed[0].signals_mut();
        state.set_action(11, Action { handler, ..state.action(10) });
        state.blocked = blocked;
        if kill {
            assert!(state.enqueue_group(Info::new(9, 0, 20)));
        }
        let info = Info::fault(11, 1, 0x57c);
        let fault = delivery::Exception { reason: 1, code: 4, address: 0x57c };
        assert_eq!(delivery::deliver_fault(&mut runtime, 0, info, fault), Err(expected));
        assert!(calls().is_empty());
    }
}

#[test]
fn running_target_is_stopped_before_sampling_and_retains_its_continuation() {
    let mut runtime = Runtime::new();
    let original = BACKEND.with(|state| state.borrow().registers);
    runtime.queue(10);
    delivery::pump(&mut runtime, 0);
    assert_eq!(calls(), ["suspend", "read", "write", "resume"]);
    let saved = saved_context();
    assert_eq!(&saved[..15], &original[..15]);
    assert_eq!(saved[signal_frame::PC], original[signal_frame::PC]);
    assert_eq!(saved[signal_frame::SP], original[signal_frame::SP]);
    assert!(!runtime.signals_pending);
}

#[test]
fn unaccepted_syscall_replays_from_the_kernel_prepared_pc_without_eintr() {
    let mut runtime = Runtime::new();
    BACKEND.with(|state| state.borrow_mut().queued_syscall = true);
    runtime.queue(10);
    delivery::pump(&mut runtime, 0);
    let saved = saved_context();
    assert_eq!(saved[signal_frame::PC], 0x4000 - instruction_bytes());
    assert_eq!(saved[0], 0x1000);
}

#[test]
fn failed_stop_never_reads_or_consumes_the_pending_signal() {
    let mut runtime = Runtime::new();
    BACKEND.with(|state| state.borrow_mut().fail_suspend = true);
    runtime.queue(10);
    delivery::pump(&mut runtime, 0);
    assert_eq!(calls(), ["suspend"]);
    assert_eq!(
        runtime.managed[0].signals().unwrap().pending_mask(),
        signals::bit(10)
    );
    BACKEND.with(|state| {
        state.borrow_mut().fail_suspend = false;
    });
    delivery::pump(&mut runtime, 0);
    assert_eq!(calls(), ["suspend", "suspend", "read", "write", "resume"]);
}

#[test]
fn ignored_pending_signal_resumes_without_rewriting_an_unchanged_context() {
    let mut runtime = Runtime::new();
    runtime.queue(10);
    runtime.managed[0].signals_mut().actions.borrow_mut()[9].handler = signals::SIG_IGN;
    delivery::pump(&mut runtime, 0);
    assert_eq!(calls(), ["suspend", "read", "resume"]);
    assert!(!runtime.signals_pending);
}

#[test]
fn kill_can_terminate_a_created_bundle_without_starting_it() {
    let mut runtime = Runtime::new();
    runtime.managed[0].rootfs.prepared = true;
    runtime.queue(signals::SIGKILL);
    delivery::pump(&mut runtime, 0);
    assert_eq!(calls(), ["kill"]);
    assert!(runtime.managed[0].exited);
}

#[test]
fn active_fault_masked_signal_and_unstarted_bundle_do_not_get_suspended() {
    for case in 0..3 {
        let mut runtime = Runtime::new();
        let mut excluded = 0;
        match case {
            0 => excluded = 10,
            1 => runtime.managed[0].signals_mut().blocked = signals::bit(10),
            _ => runtime.managed[0].rootfs.prepared = true,
        }
        runtime.queue(10);
        delivery::pump(&mut runtime, excluded);
        assert!(calls().is_empty());
        assert_eq!(
            runtime.managed[0].signals().unwrap().pending_mask(),
            signals::bit(10)
        );
    }
}

#[test]
fn pending_mmap_defers_handlers_without_replaying_the_syscall_but_remains_killable() {
    let mut runtime = Runtime::new();
    runtime.managed[0].mmap_waiting = true;
    runtime.queue(10);
    delivery::pump(&mut runtime, 0);
    assert!(calls().is_empty() && runtime.signals_pending);
    runtime.queue(signals::SIGKILL);
    delivery::pump(&mut runtime, 0);
    assert_eq!(calls(), ["kill"]);
    assert!(runtime.managed[0].exited);
}

#[test]
fn blocked_group_pending_keeps_delivery_cache_live_until_a_temporary_mask_unblocks_it() {
    let mut runtime = Runtime::new();
    runtime.managed[0].signals_mut().blocked = signals::bit(10);
    delivery::queue_group(&mut runtime, 10, Info::new(10, 0, 10)).unwrap();
    delivery::pump(&mut runtime, 0);
    assert!(calls().is_empty());
    assert!(runtime.signals_pending);
    runtime.managed[0].signals_mut().blocked = 0;
    delivery::pump(&mut runtime, 0);
    assert_eq!(calls(), ["suspend", "read", "write", "resume"]);
    assert!(!runtime.signals_pending);
}

fn signal_group_runtime(count: usize) -> Runtime {
    let mut r = Runtime::new();
    let template = r.managed[0];
    for i in 1..count {
        r.managed.push(ManagedProcess {
            pid: 10 + i, pcb: 42 + i,
            signal_state: Box::into_raw(Box::new(Signals::new())) as Word,
            ..template
        });
    }
    r
}

#[test]
fn exit_diagnostics_distinguish_faults_signals_and_explicit_status() {
    let mut r = signal_group_runtime(2);
    let task = &mut r.managed[1];
    task.image_name[..16].copy_from_slice(b"WebKitWebProcess");
    task.image_name_len = 16;
    let syscall = abi::A9N_FAULT_INVALID_KERNEL_CALL;
    diagnostics::fault_exit(task, 0, 0, syscall, 0, SYS_EXIT, 0);
    diagnostics::fault_exit(task, 1, 0, syscall, 0, SYS_EXIT_GROUP, 0);
    diagnostics::fault_exit(task, 139, 11, 1, 0x18058da20, 0x57c, 4);
    diagnostics::signal_exit(task, 6);
    EXIT_LOG.with_borrow_mut(|log| {
        assert_eq!(log.len(), 4 * usize::from(diagnostics::verbose(task)));
        log.clear();
    });
    task.diagnostics_enabled = true;
    diagnostics::fault_exit(task, 139, 0, syscall, 0, SYS_EXIT_GROUP, 0);
    task.last_syscall = 0;
    diagnostics::fault_exit(task, 139, 11, 1, 0x18058da20, 0x57c, 4);
    diagnostics::fault_exit(task, 132, 4, 3, 0xabc, 0, 0);
    diagnostics::fault_exit(task, 141, 13, syscall, 0xdef, SYS_WRITE, 0);
    diagnostics::fault_exit(task, 0, 0, syscall, 0, SYS_EXIT_GROUP, 0);
    task.diagnostics_enabled = false;
    task.trace_enabled = true;
    task.last_syscall_return = -32;
    diagnostics::fault_exit(task, 1, 0, syscall, 0, SYS_EXIT_GROUP, 0);
    delivery::terminate(&mut r, 11, 6);
    EXIT_LOG.with_borrow(|log| {
        assert_eq!(log.len(), 7);
        for line in log {
            assert!(line.contains("pid=11 ") && line.contains("tgid=10 image=\"WebKitWebProcess\""));
        }
        assert!(log[0].contains("status=139 last_syscall=-1") && !log[0].contains("signal="));
        assert!(log[1].contains("fatal signal=11 pid=11 reason=1 pc=0x18058da20 address=0x57c code=0x4"));
        assert!(log[1].contains("last_syscall=0"));
        assert!(log[2].contains("pc=0xabc address=0xabc"));
        assert!(log[3].contains("signal=13 status=141") && !log[3].contains("address="));
        assert!(log[4].contains("status=0"));
        assert!(log[5].contains("last_ret=-32"));
        assert!(log[6].contains("signal=6") && log[6].contains("origin=async"));
    });
}

#[test]
fn native_exit_reports_status_without_inventing_a_signal() {
    let mut r = Runtime::new();
    let task = &mut r.managed[0];
    task.image_name[..4].copy_from_slice(b"surf");
    task.image_name_len = 4;
    diagnostics::native_exit(task, 0);
    diagnostics::native_exit(task, 139);
    let verbose = match option_env!("NANAMI_LINUX_EXIT_TRACE") {
        Some("1") => true,
        Some(names) => names.split(',').any(|name| name == "surf"),
        None => false,
    };
    EXIT_LOG.with_borrow_mut(|log| {
        assert_eq!(log.len(), 2 * usize::from(verbose));
        log.clear();
    });
    task.diagnostics_enabled = true;
    diagnostics::native_exit(task, 139);
    EXIT_LOG.with_borrow(|log| {
        assert_eq!(log.len(), 1);
        let line = log.last().unwrap();
        assert!(line.contains("origin=native status=139"));
        assert!(!line.contains("signal="));
    });
}

#[test]
fn worker_group_exit_reports_the_cause_on_the_waitable_leader() {
    for leader_exited in [false, true] {
        for fatal in [true, false] {
            let mut r = signal_group_runtime(3);
            r.managed[0].signals_mut().set_action(
                signals::SIGCHLD, Action { handler: 0x2000, ..Action::default() },
            );
            for task in &mut r.managed[1..] {
                task.tgid = 11;
                task.parent_pid = 10;
            }
            if leader_exited {
                r.mark_process_exited(11, 7);
                assert_eq!(r.child_wait_event(10, 11, true, false, false), None);
            }
            if fatal {
                delivery::terminate(&mut r, 12, 11);
            } else {
                GroupExit::Code(139).exit_peers(&mut r, 12);
                r.mark_process_exited(12, 139);
                delivery::notify_child(&mut r, 12, 1, 139);
            }
            assert!(r.managed_process(12).is_none());
            let expected = if fatal { 11 } else { 139 << 8 };
            assert_eq!(r.child_wait_event(10, 11, true, false, false), Some((11, expected, true)));
            let (info, _) = r.managed[0].signals_mut()
                .take_matching_record(signals::bit(signals::SIGCHLD)).unwrap();
            let expected = if fatal { Info::child(11, 2, 11) } else { Info::child(11, 1, 139) };
            assert_eq!(info.bytes, expected.bytes);
            BACKEND.with_borrow(|b| assert_eq!(b.pidfd_exits, [11]));
        }
    }
}

#[test]
fn job_control_group_queue_avoids_temporary_pid_allocations() {
    for handler in [signals::SIG_DFL, 0x2000] {
        let mut counts = Vec::new();
        for tasks in [1, 8, 64, 256] {
            let mut r = signal_group_runtime(tasks);
            for p in &mut r.managed {
                let state = p.signals_mut();
                state.set_action(20, Action { handler, ..Action::default() });
                assert!(state.enqueue(Info::new(20, 0, 0)));
                assert!(state.enqueue_group(Info::new(20, 0, 0)));
                state.discard(20); // Keep queue capacity, isolate only the PID snapshot.
            }
            GROUP_ALLOCATIONS.with(|count| count.set(Some(0)));
            assert_eq!(delivery::queue_group(&mut r, 10, Info::new(20, 0, 99)), Ok(()));
            counts.push(GROUP_ALLOCATIONS.with(|count| count.replace(None).unwrap()));
            for (i, p) in r.managed.iter_mut().enumerate() {
                let record = p.signals_mut().take_matching_record(signals::bit(20));
                if handler == signals::SIG_DFL || i == 0 {
                    let (info, group) = record.unwrap();
                    assert_eq!(info.signal(), 20); assert_eq!(group, handler != signals::SIG_DFL);
                } else { assert!(record.is_none()); }
            }
        }
        println!("job-control handler={handler} PID allocations1/8/64/256: {counts:?}");
        assert_eq!(counts, [0; 4]);
    }
}

#[test]
fn job_control_group_queue_preserves_recipient_filter_and_stop_continue_cancellation() {
    for signal in [signals::SIGSTOP, 20, signals::SIGCONT] {
        for handler in [signals::SIG_DFL, signals::SIG_IGN, 0x2000] {
            if signal == signals::SIGSTOP && handler != signals::SIG_DFL { continue; }
            let mut r = signal_group_runtime(6);
            r.managed[1].pid = 0;
            r.managed[2].exited = true;
            r.managed[3].tgid = 99;
            for p in &mut r.managed {
                let state = p.signals_mut();
                state.set_action(signal, Action { handler, ..Action::default() });
                state.stopped = true;
                state.blocked = signals::bit(signals::SIGCONT);
                let opposite = if signal == signals::SIGCONT { signals::SIGSTOP } else { signals::SIGCONT };
                assert!(state.enqueue(Info::new(opposite, 0, 7)));
            }
            assert_eq!(delivery::queue_group(&mut r, 10, Info::new(signal, 0, 99)), Ok(()));
            for (i, p) in r.managed.iter_mut().enumerate() {
                let eligible = [0, 4, 5].contains(&i);
                let notified = if handler == signals::SIG_DFL { eligible } else { i == 0 };
                let state = p.signals_mut();
                let opposite = if signal == signals::SIGCONT { signals::SIGSTOP } else { signals::SIGCONT };
                assert_eq!(state.pending_mask() & signals::bit(opposite) != 0, !notified);
                assert_eq!(state.stopped, !(notified && signal == signals::SIGCONT));
                let record = state.take_matching_record(signals::bit(signal));
                if notified && handler != signals::SIG_IGN {
                    let (info, group) = record.unwrap();
                    assert_eq!(info.signal(), signal); assert_eq!(group, handler != signals::SIG_DFL);
                } else { assert!(record.is_none()); }
            }
            assert!(r.signals_pending);
            assert_eq!(r.readiness_changes & state::readiness::READY_OBJECT, state::readiness::READY_OBJECT);
            assert!(calls().is_empty()); // Queueing never starts delivery/suspend.
        }
    }
}

#[test]
fn parked_syscalls_keep_existing_eintr_and_sa_restart_without_another_stop() {
    for restart in [false, true] {
        let mut runtime = Runtime::new();
        runtime.managed[0].signal_waiting = true;
        runtime.managed[0].signal_context = LinuxSyscallContext {
            number: SYS_READ,
            args: [7, 0x5000, 16, 0, 0, 0],
            program_counter: 0x4000,
        };
        if restart {
            runtime.managed[0].signals_mut().actions.borrow_mut()[9].flags |= signals::SA_RESTART;
        }
        BACKEND.with(|state| state.borrow_mut().stopped = true);
        runtime.queue(10);
        delivery::pump(&mut runtime, 0);
        assert_eq!(calls(), ["read", "write", "resume"]);
        let saved = saved_context();
        if restart {
            assert_eq!(saved[signal_frame::PC], 0x4000 - instruction_bytes());
        } else {
            assert_eq!(saved[signal_frame::PC], 0x4000);
            assert_eq!(saved[0] as isize, -(EINTR as isize));
        }
        assert!(!runtime.managed[0].signal_waiting);
    }
}

#[test]
fn interrupted_uring_wait_returns_accepted_submissions_without_restarting_them() {
    for submitted in [0, 3] {
        let mut runtime = Runtime::new();
        runtime.managed[0].signal_waiting = true;
        runtime.managed[0].signal_context = LinuxSyscallContext {
            number: SYS_IO_URING_ENTER,
            args: [7, submitted, 4, 1, 0, 0],
            program_counter: 0x4000,
        };
        runtime.managed[0].signals_mut().actions.borrow_mut()[9].flags |= signals::SA_RESTART;
        BACKEND.with(|state| state.borrow_mut().stopped = true);
        runtime.queue(10);
        delivery::pump(&mut runtime, 0);
        assert_eq!(calls(), ["read", "write", "resume"]);
        let saved = saved_context();
        assert_eq!(saved[signal_frame::PC], 0x4000);
        assert_eq!(
            saved[0] as isize,
            if submitted == 0 {
                -(EINTR as isize)
            } else {
                submitted as isize
            }
        );
    }
}

#[test]
fn stop_and_continue_preserve_a_running_context_and_defer_handlers_until_continue() {
    let mut runtime = Runtime::new();
    runtime.queue(signals::SIGSTOP);
    delivery::pump(&mut runtime, 0);
    assert_eq!(calls(), ["suspend", "read"]);
    assert!(runtime.managed[0].signals().unwrap().stopped);
    runtime.queue(10);
    delivery::pump(&mut runtime, 0);
    assert_eq!(calls(), ["suspend", "read"]);
    runtime.queue(signals::SIGCONT);
    delivery::pump(&mut runtime, 0);
    assert_eq!(calls(), ["suspend", "read", "write", "resume"]);
    assert!(!runtime.managed[0].signals().unwrap().stopped);
    assert!(runtime.managed[0]
        .signals()
        .unwrap()
        .stopped_context
        .is_none());
    assert_eq!(saved_context()[signal_frame::PC], 0x4000);
}

#[test]
fn default_continue_resumes_saved_context_even_when_continue_is_blocked() {
    let mut runtime = Runtime::new();
    let original = BACKEND.with(|state| state.borrow().registers);
    runtime.managed[0].signals_mut().blocked = signals::bit(signals::SIGCONT);
    runtime.queue(signals::SIGSTOP);
    delivery::pump(&mut runtime, 0);
    runtime.queue(signals::SIGCONT);
    delivery::pump(&mut runtime, 0);
    assert_eq!(calls(), ["suspend", "read", "write", "resume"]);
    BACKEND.with(|state| assert_eq!(state.borrow().registers, original));
}

#[test]
fn context_failures_terminate_instead_of_resuming_partial_handler_state() {
    for failure in 0..3 {
        let mut runtime = Runtime::new();
        BACKEND.with(|state| {
            let mut state = state.borrow_mut();
            state.fail_read = failure == 0;
            state.fail_write = failure == 1;
            state.fail_resume = failure == 2;
        });
        runtime.queue(10);
        delivery::pump(&mut runtime, 0);
        assert_eq!(calls().last(), Some(&"kill"));
        assert!(runtime.managed[0].exited);
    }
}

fn input(bytes: &[u8]) {
    BACKEND.with(|state| unsafe {
        assert_eq!(
            state
                .borrow_mut()
                .input
                .write_from(bytes.as_ptr(), bytes.len()),
            bytes.len()
        );
    });
}

fn termios(flags: u32, interrupt: u8) -> [u8; 36] {
    let mut value = [0; 36];
    value[12..16].copy_from_slice(&flags.to_ne_bytes());
    value[17 + LINUX_VINTR] = interrupt;
    value[17 + LINUX_VQUIT] = 28;
    value[17 + LINUX_VSUSP] = 26;
    value
}

#[test]
fn terminal_interrupt_reaches_only_the_foreground_group_in_its_controlling_session() {
    let mut runtime = Runtime::new();
    runtime.terminal_controls[0].foreground = 11;
    for pid in [11, 12, 20] {
        let mut child = runtime.managed[0];
        child.pid = pid;
        child.tgid = pid;
        child.job.group = 11;
        if pid == 20 {
            child.job.session = 20;
        }
        child.signal_state = Box::into_raw(Box::new(Signals::new())) as Word;
        runtime.managed.push(child);
    }
    input(b"pending\x03after");
    terminal_signals::handle_terminal_input(&mut runtime);
    for process in &runtime.managed {
        let mask = process.signals().unwrap().pending_mask();
        if process.pid == 11 || process.pid == 12 {
            assert_eq!(mask, signals::bit(2));
            let mut snapshot = process.signals().unwrap().clone();
            assert_eq!(snapshot.take_matching(mask), Some(Info::new(2, 128, 0)));
        } else {
            assert_eq!(mask, 0);
        }
        assert_eq!(process.terminal_line_len, 0);
    }
    BACKEND.with(|state| assert_eq!(state.borrow().input.len, 5));
}

#[test]
fn isig_disabled_and_disabled_vintr_return_ctrl_c_as_an_ordinary_byte() {
    for attributes in [termios(0, 3), termios(LINUX_ISIG, 0)] {
        let mut runtime = Runtime::new();
        runtime.managed[0].terminal_termios = Some(attributes);
        input(b"\x03");
        assert_eq!(
            terminal_signals::read_terminal_input(&mut runtime, 10, 1),
            Ok(1)
        );
        assert_eq!(runtime.scratch[0], 3);
        assert!(!runtime.signals_pending);
        assert_eq!(runtime.managed[0].terminal_line_len, 5);
    }
}

#[test]
fn remapped_vintr_and_noflsh_preserve_ordinary_queued_and_partial_line_bytes() {
    let mut runtime = Runtime::new();
    runtime.managed[0].terminal_termios = Some(termios(LINUX_ISIG | LINUX_NOFLSH, b'x'));
    input(b"abx\x03");
    assert_eq!(
        terminal_signals::read_terminal_input(&mut runtime, 10, 0),
        Ok(3)
    );
    assert_eq!(
        runtime.managed[0].signals().unwrap().pending_mask(),
        signals::bit(2)
    );
    assert_eq!(runtime.managed[0].terminal_line_len, 5);
    assert_eq!(
        terminal_signals::read_terminal_input(&mut runtime, 10, 3),
        Ok(3)
    );
    assert_eq!(&runtime.scratch[..3], b"ab\x03");
}

#[test]
fn quit_and_suspend_characters_queue_their_linux_signals() {
    let mut runtime = Runtime::new();
    input(b"\x1c\x1a");
    terminal_signals::handle_terminal_input(&mut runtime);
    assert_eq!(
        runtime.managed[0].signals().unwrap().pending_mask(),
        signals::bit(3) | signals::bit(20)
    );
}

#[path = "linux-orphan-cases.rs"]
mod orphan_cases;

fn syscall_argument_registers() -> [usize; 6] {
    #[cfg(target_arch = "x86_64")]
    { [4, 5, 3, 9, 7, 8] }
    #[cfg(target_arch = "aarch64")]
    { [0, 1, 2, 3, 4, 5] }
}

fn clobber_parked_arguments() {
    BACKEND.with_borrow_mut(|backend| {
        backend.stopped = true;
        for register in syscall_argument_registers() { backend.registers[register] = 0; }
    });
}

fn assert_completed_arguments(registers: &HardwareContext, context: LinuxSyscallContext, value: isize) {
    let expected = context.args;
    #[cfg(target_arch = "aarch64")]
    let expected = {
        let mut expected = expected;
        expected[0] = value as Word;
        expected
    };
    let observed = syscall_argument_registers().map(|index| registers[index]);
    assert_eq!(observed, expected);
    assert_eq!(registers[0] as isize, value);
    assert_eq!(registers[signal_frame::PC], context.program_counter);
}

#[test]
fn interrupted_poll_and_partial_uring_restore_arguments_in_the_signal_frame() {
    for restart in [false, true] {
        for number in [SYS_PPOLL, SYS_IO_URING_ENTER] {
            let mut runtime = Runtime::new();
            let context = LinuxSyscallContext { number,
                args: [7, 3, 0x5000, 0x6000, 8, 0x7000], program_counter: 0x4000 };
            runtime.managed[0].signal_waiting = true;
            runtime.managed[0].signal_context = context;
            if restart { runtime.managed[0].signals_mut().actions.borrow_mut()[9].flags |= signals::SA_RESTART; }
            clobber_parked_arguments();
            runtime.queue(10);
            delivery::pump(&mut runtime, 0);
            assert_eq!(calls(), ["read", "write", "resume"]);
            let value = if number == SYS_IO_URING_ENTER { 3 } else { -(EINTR as isize) };
            assert_completed_arguments(&saved_context(), context, value);
            assert!(!runtime.managed[0].signal_waiting);
        }
    }
}

#[test]
fn consumed_signal_wait_restores_arguments_without_entering_a_handler() {
    let mut runtime = Runtime::new();
    let context = LinuxSyscallContext { number: SYS_RT_SIGTIMEDWAIT,
        args: [0x5000, 0x6000, 0x7000, 8, 0x8000, 0x9000], program_counter: 0x4000 };
    runtime.managed[0].signal_waiting = true;
    runtime.managed[0].signal_context = context;
    runtime.consumed_signal_wait = Some(10);
    clobber_parked_arguments();
    runtime.queue(10);
    delivery::pump(&mut runtime, 0);
    assert_eq!(calls(), ["read", "write", "resume"]);
    BACKEND.with_borrow(|backend| {
        assert!(backend.frame.is_empty());
        assert_completed_arguments(&backend.registers, context, 10);
    });
    assert!(!runtime.managed[0].signal_waiting);
}

#[allow(dead_code)]
#[path = "../../nanami/servers/apps/alter/shared/src/common/pid_namespace.rs"]
mod pid_model;
