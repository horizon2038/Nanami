//! Drive Alter's actual queue, with guest memory, IPC and register writes observed at the boundary.
#![allow(dead_code)]
extern crate alloc;
extern crate self as a9n_abi;
extern crate self as nanami_client;
extern crate self as nanami_runtime;

use nanami_uapi::{os::OS_RESPONSE_OK, vfs};
use std::cell::RefCell;
pub use std::println;
use std::rc::Rc;
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
type Word = usize;

#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/arch/x86_64.rs"]
mod numbers;
use numbers::*;
const LINUX_IOV_MAX: usize = 1024;
const LINUX_O_RDONLY: Word = 0;
const LINUX_O_WRONLY: Word = 1;
const LINUX_O_ACCMODE: Word = 3;
const PROCESS_SLOT_NOTIFICATION: Word = 21;
const EFAULT: i32 = 14;
const EINVAL: i32 = 22;
const EIO: i32 = 5;
const ENOMEM: i32 = 12;
const ESRCH: i32 = 3;
const ADDRESS: Word = 0x10000;
const FD: Word = 7;
const BACKEND: Word = 81;
const GRANT: Word = 123;
const POSIX: Word = 10;
const EXT2: Word = 11;

#[derive(Default)]
struct Effects {
    notifications: Vec<Word>,
    probes: Vec<Word>,
    failed_notify: bool,
    dead: bool,
    writes: Vec<(Word, Word, Vec<u8>)>,
    resumes: Vec<Word>,
    registers: Vec<(Word, isize)>,
    interrupted: Vec<Word>,
}
thread_local! { static EFFECTS: RefCell<Effects> = RefCell::new(Effects::default()); }

#[derive(Debug, PartialEq)]
enum RequestError {
    Status(Word),
    Transport,
}
fn map_request_error(_: RequestError) -> i32 {
    EIO
}
fn request_process_kill(_: Word, _: Word) -> Result<(), ()> {
    panic!("unexpected kill")
}
fn request_process_alive(pid: Word) -> Result<bool, RequestError> {
    EFFECTS.with_borrow_mut(|e| {
        e.probes.push(pid);
        Ok(!e.dead)
    })
}
fn request_notification_port_copy(_: Word, _: Word, _: Word, _: Word) -> Result<(), RequestError> {
    unreachable!()
}
mod ipc {
    use super::*;
    pub fn process_slot_descriptor(slot: Word) -> Word {
        slot
    }
    pub fn notification_notify(slot: Word) -> Result<(), RequestError> {
        EFFECTS.with_borrow_mut(|e| {
            e.notifications.push(slot);
            if e.failed_notify {
                Err(RequestError::Transport)
            } else {
                Ok(())
            }
        })
    }
}
mod posix {
    use super::*;
    include!("../../nanami/servers/libs/nanami-client/src/posix/constants.rs");
    pub fn posix_attach_file_sync(_: Word, _: Word) -> Result<Word, RequestError> {
        unreachable!()
    }
    pub fn posix_attach_file_io(
        _: Word,
        _: Word,
        _: Word,
    ) -> Result<(Word, Word, bool), RequestError> {
        unreachable!()
    }
}
mod state {
    pub enum OsPersonality {
        Linux,
    }
}
mod process {
    use super::*;
    pub type HardwareContext = isize;
    pub fn read_hardware_context(_: Word) -> Result<HardwareContext, ()> {
        Ok(0)
    }
    pub fn configure_personality_syscall_reply(
        out: &mut HardwareContext,
        _: LinuxSyscallContext,
        value: isize,
        _: state::OsPersonality,
    ) {
        *out = value;
    }
    pub fn write_hardware_context(pcb: Word, value: &HardwareContext) -> Result<(), ()> {
        EFFECTS.with_borrow_mut(|e| e.registers.push((pcb, *value)));
        Ok(())
    }
}
mod arch {
    pub mod process_control_block {
        pub fn resume(pcb: usize) -> Result<(), ()> {
            crate::EFFECTS.with_borrow_mut(|e| e.resumes.push(pcb));
            Ok(())
        }
    }
}

#[derive(Clone, Copy)]
struct LinuxSyscallContext {
    number: Word,
    args: [Word; 6],
}
#[derive(Clone, Copy, PartialEq)]
enum LinuxFileKind {
    Posix,
}
#[derive(Clone, Copy)]
struct LinuxFile {
    posix_fd: Word,
    kind: LinuxFileKind,
    resource: Word,
}
impl LinuxFile {
    fn posix_read_grant(&self) -> Word {
        GRANT
    }
    fn posix_read_cursor(&self) -> bool {
        false
    }
}
#[derive(Debug, PartialEq)]
enum EmulationAction {
    Park,
    Return(isize),
}
#[derive(Default)]
struct Signals {
    pending: Word,
    blocked: Word,
    stopped_context: Option<process::HardwareContext>,
}
impl Signals {
    fn pending_mask(&self) -> Word {
        self.pending
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProcessMapping {
    base: Word,
    size: Word,
    prot: Word,
    data_exempt: bool, anonymous: bool,
}
impl ProcessMapping {
    const EMPTY: Self = Self {
        base: 0,
        size: 0,
        prot: 0,
        data_exempt: false, anonymous: false,
    };
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/mapping_table.rs"]
mod mapping_table;
use mapping_table::MappingTable;
type ManagedProcess = Task;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/mappings.rs"]
mod mappings;

impl Drop for Runtime {
    fn drop(&mut self) {
        if !self.tasks[0].mappings.same_storage(self.tasks[1].mappings) {
            self.tasks[1].mappings.release();
        }
        self.tasks[0].mappings.release();
    }
}
struct Task {
    pcb: Word,
    vm_group: Word,
    mappings: MappingTable,
    exited: bool,
    file_io_waiting: bool,
    signals: Signals,
}
impl Task {
    fn signals(&self) -> Option<&Signals> {
        Some(&self.signals)
    }
    fn signals_mut(&mut self) -> &mut Signals {
        &mut self.signals
    }
}
struct Runtime {
    queued_file_io: queued_io::Controller,
    _windows: Rc<Provider>,
    tasks: [Task; 2],
    fd: Word,
    closed: Vec<Word>,
    results: Vec<(Word, isize)>,
    posix_direct_shm_size: Word,
    posix_direct_shm: Word,
    posix_port: Word,
    rooted_grants: Word,
    monotonic_ticks: Word,
    monotonic_tick_hz: Word,
    timer_port: Word,
}
impl Runtime {
    fn resume_guest(&mut self, _: usize, pcb: usize) -> Result<(), ()> {
        a9n_abi::arch::process_control_block::resume(pcb).map_err(|_| ())
    }
    fn managed_process(&self, pid: Word) -> Option<&Task> {
        self.tasks.get(pid - 1)
    }
    fn managed_process_mut(&mut self, pid: Word) -> Option<&mut Task> {
        self.tasks.get_mut(pid - 1)
    }
    fn linux_file(&self, _: Word, fd: Word) -> Option<LinuxFile> {
        assert_eq!(fd, FD);
        Some(LinuxFile {
            posix_fd: self.fd,
            kind: LinuxFileKind::Posix,
            resource: LINUX_O_RDONLY,
        })
    }
    fn start(&mut self, pid: Word, number: Word, length: Word) -> EmulationAction {
        let ctx = LinuxSyscallContext {
            number,
            args: [FD, ADDRESS, length, 23, 0, 0],
        };
        queued_io::start(self, pid, ctx).unwrap()
    }
    fn park(&mut self, pid: Word, number: Word, length: Word) {
        assert_eq!(self.start(pid, number, length), EmulationAction::Park);
        queued_io::drive(self);
    }
    fn expire(&mut self) {
        self.monotonic_ticks = self.queued_file_io.deadline.unwrap();
        queued_io::watchdog(self);
        queued_io::drive(self);
    }
}

fn arm_clock_timer(_: &mut Runtime) -> Result<(), i32> {
    Ok(())
}
fn refresh_clock(_: &mut Runtime) -> Result<(), i32> {
    Ok(())
}
fn result_to_linux_return(result: Result<Word, i32>) -> isize {
    result.map_or_else(|e| -(e as isize), |n| n as isize)
}
fn record_syscall_result(r: &mut Runtime, pid: Word, _: Word, value: isize) {
    r.results.push((pid, value));
}
fn trace_syscall_action(_: &mut Runtime, _: Word, _: LinuxSyscallContext, _: EmulationAction) {}
fn read_linux_iovecs(
    _: &Runtime,
    _: Word,
    _: Word,
    count: Word,
    bases: &mut [Word],
    lengths: &mut [Word],
) -> Result<(), i32> {
    assert_eq!(count, 2);
    bases[..2].copy_from_slice(&[ADDRESS, ADDRESS + 8192]);
    lengths[..2].copy_from_slice(&[4, 4]);
    Ok(())
}
mod descriptors {
    use super::*;
    pub fn release_file_description(r: &mut Runtime, file: LinuxFile) {
        r.closed.push(file.posix_fd);
    }
}
mod guest_memory {
    use super::*;
    pub fn copyin_owned(
        _: &Runtime,
        _: Word,
        _: Word,
        _: &mut [std::mem::MaybeUninit<u8>],
    ) -> Result<(), i32> {
        unreachable!()
    }
    pub fn copyout_owned(_: &Runtime, pid: Word, address: Word, data: &[u8]) -> Result<(), i32> {
        EFFECTS.with_borrow_mut(|e| e.writes.push((pid, address, data.to_vec())));
        Ok(())
    }
}
mod signals_runtime {
    use super::*;
    pub enum Delivery {
        Unchanged,
        Stopped,
        Handler,
        Terminate(Word),
    }
    pub fn terminate(_: &mut Runtime, _: Word, _: Word) {
        unreachable!()
    }
    pub fn deliver(
        r: &mut Runtime,
        pid: Word,
        _: &mut process::HardwareContext,
        ctx: Option<LinuxSyscallContext>,
    ) -> Delivery {
        // Building a signal frame can trigger COW and a VM barrier. The job
        // still owns the stopped PCB until the reply registers are ready.
        assert!(r.tasks[pid - 1].file_io_waiting);
        if let Some(ctx) = ctx {
            EFFECTS.with_borrow_mut(|e| e.interrupted.push(ctx.number));
            r.tasks[pid - 1].signals.pending = 0;
            Delivery::Handler
        } else {
            Delivery::Unchanged
        }
    }
}

// Keep both real UAPI control blocks and their distinct data windows alive through all completions.
#[repr(C, align(4096))]
struct Page<T>(T);
#[repr(C)]
struct Cache {
    header: Page<vfs::CachedRead>,
    data: [u8; 4096],
}
struct Provider {
    mailbox: posix::FileIoMailbox,
    data: [u8; 8],
    cache: Cache,
}
impl Provider {
    fn cached(&self, ticket: Word, status: Word, bytes: Word) {
        let done = &self.cache.header.0.result;
        done.status.store(status, Relaxed);
        done.bytes.store(bytes, Relaxed);
        done.ticket.store(ticket, Release);
    }
    fn posix(&self, ticket: Word, status: Word, bytes: Word) {
        self.mailbox.status.store(status, Relaxed);
        self.mailbox.bytes.store(bytes, Relaxed);
        self.mailbox.completed.store(ticket, Release);
    }
}
mod queued_io {
    include!("../../nanami/servers/apps/alter/shared/src/personality/linux/queued_io.rs");

    pub(super) fn control_only(io: &mut Controller) {
        io.capacity = 0;
        io.data = 0;
        io.cache = 0;
        io.async_cursor = false;
    }

    pub(super) fn attached(p: &Provider) -> Controller {
        let mut io = Controller::new();
        io.enabled = true;
        io.async_cursor = true;
        io.provider = POSIX;
        io.mailbox = &p.mailbox as *const _ as Word;
        io.data = p.data.as_ptr() as Word;
        io.capacity = p.data.len();
        io.cache = &p.cache as *const _ as Word;
        io.cache_provider = EXT2;
        io
    }
}

fn setup() -> (Runtime, Rc<Provider>) {
    EFFECTS.with_borrow_mut(|e| *e = Effects::default());
    // Both repr(C) UAPI records contain only AtomicUsize fields, initially zero.
    let p = Rc::new(Provider {
        mailbox: unsafe { std::mem::zeroed() },
        data: [0x77; 8],
        cache: Cache {
            header: Page(unsafe { std::mem::zeroed() }),
            data: [0x55; 4096],
        },
    });
    let mut r = Runtime {
        queued_file_io: queued_io::attached(&p),
        _windows: p.clone(),
        tasks: [101, 102].map(|pcb| Task {
            pcb,
            vm_group: pcb + 10,
            mappings: MappingTable::EMPTY,
            exited: false,
            file_io_waiting: false,
            signals: Signals::default(),
        }),
        fd: BACKEND,
        closed: Vec::new(),
        results: Vec::new(),
        posix_direct_shm_size: 0,
        posix_direct_shm: 0,
        posix_port: 0,
        rooted_grants: 1,
        monotonic_ticks: 0,
        monotonic_tick_hz: 1000,
        timer_port: 1,
    };
    assert!(r.add_anonymous_mapping(1, ADDRESS, 4096, 3));
    assert!(r.add_anonymous_mapping(2, ADDRESS, 4096, 3));
    (r, p)
}

#[test]
fn sync_only_is_the_x86_default_and_transfers_remain_explicit() {
    use posix::FileIoQueue::{self, Disabled, Sync, Transfers};
    assert_eq!(FileIoQueue::from_setting(None), if cfg!(target_arch = "x86_64") { Sync } else { Disabled });
    assert_eq!(FileIoQueue::from_setting(Some("sync")), Sync);
    assert_eq!(FileIoQueue::from_setting(Some("1")), Transfers);
    for setting in ["", "0", "unknown"] {
        assert_eq!(FileIoQueue::from_setting(Some(setting)), Disabled);
    }
}

#[test]
fn idle_transfer_queue_keeps_the_existing_synchronous_route() {
    let (mut r, _p) = setup();
    for number in [SYS_FSYNC, SYS_FDATASYNC] {
        assert!(queued_io::start(&mut r, 1, LinuxSyscallContext {
            number, args: [FD, 0, 0, 0, 0, 0],
        }).is_none());
    }
    assert!(!r.tasks[0].file_io_waiting);
}

#[test]
fn idle_sync_parks_just_the_caller_and_retains_the_original_fd_until_completion() {
    let (mut r, p) = setup();
    queued_io::control_only(&mut r.queued_file_io);
    for number in [SYS_READ, SYS_WRITE, SYS_PREAD64, SYS_LSEEK] {
        assert!(queued_io::start(&mut r, 1, LinuxSyscallContext {
            number, args: [FD, ADDRESS, 8, 0, 0, 0],
        }).is_none());
    }
    assert!(!r.queued_file_io.has_work());
    r.park(1, SYS_FDATASYNC, usize::MAX);
    assert!(r.queued_file_io.has_work());
    assert!(r.tasks[0].file_io_waiting && !r.tasks[1].file_io_waiting);
    let m = &p.mailbox;
    assert_eq!(m.ticket.load(Acquire), 1);
    assert_eq!(m.operation.load(Relaxed), posix::POSIX_REQUEST_FSYNC);
    assert_eq!((m.fd.load(Relaxed), m.offset.load(Relaxed), m.length.load(Relaxed)), (BACKEND, 0, 0));
    assert!(r.queued_file_io.delay_close(BACKEND));
    r.fd = BACKEND + 1;
    r.park(2, SYS_FSYNC, 1);
    assert_eq!(m.ticket.load(Acquire), 1);
    assert!(r.closed.is_empty() && r.results.is_empty());
    p.posix(1, OS_RESPONSE_OK, 0);
    queued_io::drive(&mut r);
    assert_eq!(r.closed, [BACKEND]);
    assert_eq!(r.results, [(1, 0)]);
    assert!(r.queued_file_io.has_work());
    assert_eq!((m.ticket.load(Acquire), m.fd.load(Relaxed)), (2, BACKEND + 1));
    queued_io::drive(&mut r);
    assert_eq!(r.results, [(1, 0)]);
    p.posix(2, nanami_uapi::os::OS_RESPONSE_FATAL, 0);
    queued_io::drive(&mut r);
    queued_io::drive(&mut r);
    assert_eq!(r.results, [(1, 0), (2, -(EIO as isize))]);
    assert!(!r.queued_file_io.has_work());
    assert_eq!(m.ticket.load(Acquire), 2);
}

#[test]
fn sync_rejects_a_transfer_length_in_place_of_an_acknowledgement() {
    let (mut r, p) = setup();
    queued_io::control_only(&mut r.queued_file_io);
    r.park(1, SYS_FSYNC, 0);
    p.posix(1, OS_RESPONSE_OK, 1);
    queued_io::drive(&mut r);
    assert_eq!(r.results, [(1, -(EIO as isize))]);
    assert!(r.queued_file_io.delay_close(BACKEND));
}

#[test]
fn cached_short_read_and_eof_resume_once_per_matching_ticket() {
    let (mut r, p) = setup();
    let c = &p.cache.header.0;
    r.park(1, SYS_PREAD64, 8);
    assert_eq!(c.submitted.load(Acquire), 1);
    assert_eq!(c.grant.load(Relaxed), GRANT);
    assert_eq!(c.offset.load(Relaxed), 23);
    assert_eq!(c.length.load(Relaxed), 8);
    p.cached(1, OS_RESPONSE_OK, 3);
    queued_io::drive(&mut r);
    r.park(1, SYS_PREAD64, 8);
    assert_eq!(c.submitted.load(Acquire), 2);
    // A duplicate wake still sees the previous completion.
    queued_io::drive(&mut r);
    assert_eq!(r.results, [(1, 3)]);
    assert!(r.tasks[0].file_io_waiting);
    p.cached(2, OS_RESPONSE_OK, 0);
    queued_io::drive(&mut r);
    queued_io::drive(&mut r);
    assert_eq!(r.results, [(1, 3), (1, 0)]);
    assert_eq!(p.mailbox.ticket.load(Acquire), 0);
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.writes, [(1, ADDRESS, vec![0x55; 3])]);
        assert_eq!(e.registers, [(101, 3), (101, 0)]);
        assert_eq!(e.resumes, [101, 101]);
    });
}

#[test]
fn declined_cache_lookup_retries_only_the_pinned_description() {
    let (mut r, p) = setup();
    r.park(1, SYS_PREAD64, 8);
    assert!(r.queued_file_io.delay_close(BACKEND));
    r.fd = BACKEND + 1;
    p.cached(1, vfs::VFS_RESPONSE_FILE_READ_DECLINED, 0);
    queued_io::drive(&mut r);
    assert_eq!(p.mailbox.ticket.load(Acquire), 2);
    assert_eq!(
        p.mailbox.operation.load(Relaxed),
        posix::POSIX_REQUEST_PREAD
    );
    assert_eq!(p.mailbox.fd.load(Relaxed), BACKEND);
    assert_eq!(p.mailbox.offset.load(Relaxed), 23);
    assert!(r.closed.is_empty());
    EFFECTS.with_borrow(|e| assert!(e.writes.is_empty()));
    queued_io::drive(&mut r);
    p.posix(2, OS_RESPONSE_OK, 4);
    queued_io::drive(&mut r);
    assert_eq!(r.results, [(1, 4)]);
    assert_eq!(r.closed, [BACKEND]);
    assert_eq!(p.mailbox.consumed.load(Acquire), 0);
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.writes, [(1, ADDRESS, vec![0x77; 4])]);
        assert_eq!(e.notifications, [37, 36]);
    });
}

fn share_vm(r: &mut Runtime) {
    r.tasks[1].mappings.release();
    r.tasks[1].mappings = r.tasks[0].mappings;
    r.tasks[1].vm_group = r.tasks[0].vm_group;
}

#[test]
fn peer_edits_outside_the_buffer_preserve_both_cached_and_queued_copyout() {
    for syscall in [SYS_PREAD64, SYS_READ] {
        let (mut r, p) = setup();
        share_vm(&mut r);
        r.park(1, syscall, 8);
        let old = r.tasks[0].mappings.layout_generation();
        // Includes adjacent merges, permission splits, removals and COW.
        for _ in 0..64 {
            assert!(r.add_anonymous_mapping(2, ADDRESS + 4096, 4096, 3));
            assert!(r.protect_mapping(2, ADDRESS + 4096, 4096, 1));
            assert!(r.remove_mapping(2, ADDRESS + 4096, 4096));
        }
        r.tasks[1].mappings.invalidate_views();
        assert_ne!(old, r.tasks[0].mappings.layout_generation());
        if syscall == SYS_PREAD64 {
            p.cached(1, OS_RESPONSE_OK, 8);
        } else {
            p.posix(1, OS_RESPONSE_OK, 8);
        }
        queued_io::drive(&mut r);
        assert_eq!(r.results, [(1, 8)]);
        EFFECTS.with_borrow(|e| assert_eq!(e.writes.len(), 1));
    }
}

#[test]
fn later_unrelated_changes_cannot_revalidate_a_revoked_buffer() {
    for reset in [false, true] {
        let (mut r, p) = setup();
        share_vm(&mut r);
        r.park(1, SYS_READ, 8);
        if reset {
            r.tasks[1].mappings.clear();
            assert!(r.add_anonymous_mapping(2, ADDRESS, 4096, 3));
        } else {
            assert!(r.protect_mapping(2, ADDRESS, 4096, 1));
            assert!(r.protect_mapping(2, ADDRESS, 4096, 3));
        }
        assert!(r.add_mapping(2, ADDRESS + 8192, 4096, 1));
        p.posix(1, OS_RESPONSE_OK, 8);
        queued_io::drive(&mut r);
        assert_eq!(r.results, [(1, -(EFAULT as isize))]);
        assert_eq!(p.mailbox.consumed_bytes.load(Relaxed), 0);
        EFFECTS.with_borrow(|e| assert!(e.writes.is_empty()));
    }
}

#[test]
fn disjoint_edits_advance_queued_waiters_as_well_as_the_active_read() {
    let (mut r, p) = setup();
    r.park(1, SYS_READ, 8);
    r.park(2, SYS_READ, 8);
    assert!(r.add_mapping(2, ADDRESS + 8192, 4096, 1));
    assert!(r.remove_mapping(1, ADDRESS, 4096));
    p.posix(1, OS_RESPONSE_OK, 8);
    queued_io::drive(&mut r);
    p.posix(2, OS_RESPONSE_OK, 8);
    queued_io::drive(&mut r);
    assert_eq!(r.results, [(1, -(EFAULT as isize)), (2, 8)]);
    EFFECTS.with_borrow(|e| assert_eq!(e.writes, [(2, ADDRESS, vec![0x77; 8])]));
}

#[test]
fn readv_checks_each_destination_and_not_the_hole_between_them() {
    for overlap in [false, true] {
        let (mut r, p) = setup();
        share_vm(&mut r);
        assert!(r.add_anonymous_mapping(1, ADDRESS + 4096, 8192, 3));
        r.park(1, SYS_READV, 2);
        let base = if overlap { ADDRESS + 8192 } else { ADDRESS + 4096 };
        assert!(r.remove_mapping(2, base, 4096));
        p.posix(1, OS_RESPONSE_OK, 8);
        queued_io::drive(&mut r);
        if overlap {
            assert_eq!(r.results, [(1, -(EFAULT as isize))]);
            EFFECTS.with_borrow(|e| assert!(e.writes.is_empty()));
        } else {
            assert_eq!(r.results, [(1, 8)]);
            EFFECTS.with_borrow(|e| assert_eq!(e.writes, [
                (1, ADDRESS, vec![0x77; 4]), (1, ADDRESS + 8192, vec![0x77; 4]),
            ]));
        }
    }
}

#[test]
fn replaced_mapping_is_never_a_target_for_a_delayed_read() {
    for syscall in [SYS_PREAD64, SYS_READ] {
        let (mut r, p) = setup();
        r.park(1, syscall, 8);
        assert!(r.remove_mapping(1, ADDRESS, 4096));
        assert!(r.add_anonymous_mapping(1, ADDRESS, 4096, 3));
        if syscall == SYS_PREAD64 {
            p.cached(1, OS_RESPONSE_OK, 8);
        } else {
            p.posix(1, OS_RESPONSE_OK, 8);
        }
        queued_io::drive(&mut r);
        assert_eq!(r.results, [(1, -(EFAULT as isize))]);
        assert_eq!(
            p.mailbox.consumed.load(Acquire),
            Word::from(syscall == SYS_READ)
        );
        assert_eq!(p.mailbox.consumed_bytes.load(Relaxed), 0);
        EFFECTS.with_borrow(|e| assert!(e.writes.is_empty()));
    }
}

#[test]
fn exit_exec_and_task_reuse_discard_old_completions_and_unblock_the_next_job() {
    for change in ["exit", "exec", "reuse"] {
        let (mut r, p) = setup();
        r.park(1, SYS_PREAD64, 8);
        assert!(r.queued_file_io.delay_close(BACKEND));
        queued_io::cancel_waiting(&mut r, 1);
        match change {
            "exit" => r.tasks[0].exited = true,
            "exec" => r.tasks[0].vm_group += 1,
            _ => r.tasks[0].pcb += 10,
        }
        r.fd += 1;
        r.park(2, SYS_READ, 8);
        assert_eq!(p.mailbox.ticket.load(Acquire), 0);
        assert!(r.closed.is_empty());
        p.cached(1, OS_RESPONSE_OK, 8);
        queued_io::drive(&mut r);
        assert_eq!(r.closed, [BACKEND]);
        assert_eq!(p.mailbox.ticket.load(Acquire), 2);
        assert_eq!(p.mailbox.fd.load(Relaxed), BACKEND + 1);
        p.posix(2, OS_RESPONSE_OK, 5);
        queued_io::drive(&mut r);
        assert_eq!(r.results, [(2, 5)]);
        EFFECTS.with_borrow(|e| {
            assert_eq!(e.resumes, [102]);
            assert_eq!(e.writes, [(2, ADDRESS, vec![0x77; 5])]);
        });
    }
}

#[test]
fn cancelling_the_last_waiter_keeps_the_shared_fd_until_the_first_read_is_fenced() {
    let (mut r, p) = setup();
    r.park(1, SYS_READ, 8);
    r.park(2, SYS_PREAD64, 8);
    assert!(r.queued_file_io.delay_close(BACKEND));
    queued_io::cancel_waiting(&mut r, 2);
    assert!(!r.tasks[1].file_io_waiting);
    assert!(r.closed.is_empty());
    assert_eq!(p.cache.header.0.submitted.load(Acquire), 0);
    r.tasks[0].exited = true;
    p.posix(1, OS_RESPONSE_OK, 8);
    queued_io::drive(&mut r);
    assert_eq!(p.mailbox.consumed.load(Acquire), 1);
    assert_eq!(p.mailbox.consumed_bytes.load(Relaxed), 0);
    assert_eq!(r.closed, [BACKEND]);
    assert!(r.results.is_empty());
    EFFECTS.with_borrow(|e| assert!(e.writes.is_empty() && e.resumes.is_empty()));
}

#[test]
fn partial_read_returns_copied_bytes_on_a_later_error_or_signal() {
    for signal in [false, true] {
        let (mut r, p) = setup();
        r.park(1, SYS_READ, 13);
        assert_eq!(p.mailbox.length.load(Relaxed), 8);
        r.tasks[0].signals.pending = Word::from(signal);
        p.posix(1, OS_RESPONSE_OK, 8);
        queued_io::drive(&mut r);
        assert_eq!(p.mailbox.consumed.load(Acquire), 1);
        assert_eq!(p.mailbox.consumed_bytes.load(Relaxed), 8);
        if signal {
            assert_eq!(p.mailbox.ticket.load(Acquire), 1);
        } else {
            assert_eq!(p.mailbox.ticket.load(Acquire), 2);
            assert_eq!(p.mailbox.length.load(Relaxed), 5);
            p.posix(2, nanami_uapi::os::OS_RESPONSE_FATAL, 0);
            queued_io::drive(&mut r);
        }
        assert_eq!(r.results, [(1, 8)]);
        EFFECTS.with_borrow(|e| {
            assert_eq!(e.writes, [(1, ADDRESS, vec![0x77; 8])]);
            assert!(e.interrupted.is_empty());
            assert_eq!(e.resumes, [101]);
        });
    }
}

#[test]
fn signal_after_an_explicit_miss_can_interrupt_before_any_posix_transfer() {
    let (mut r, p) = setup();
    r.park(1, SYS_PREAD64, 8);
    r.tasks[0].signals.pending = 1;
    p.cached(1, vfs::VFS_RESPONSE_FILE_READ_DECLINED, 0);
    queued_io::drive(&mut r);
    assert_eq!(p.mailbox.ticket.load(Acquire), 0);
    assert!(!r.tasks[0].file_io_waiting);
    assert!(r.results.is_empty());
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.interrupted, [SYS_PREAD64]);
        assert_eq!(e.resumes, [101]);
        assert!(e.writes.is_empty());
    });
}

#[test]
fn watchdog_recovers_a_lost_cached_reply_without_resubmitting() {
    let (mut r, p) = setup();
    r.park(1, SYS_PREAD64, 8);
    r.expire();
    assert_eq!(p.cache.header.0.submitted.load(Acquire), 1);
    assert!(r.results.is_empty());
    p.cached(1, OS_RESPONSE_OK, 6);
    r.expire();
    assert_eq!(r.results, [(1, 6)]);
    assert_eq!(p.mailbox.ticket.load(Acquire), 0);
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.probes, [EXT2]);
        assert_eq!(e.notifications, [37, 37]);
        assert_eq!(e.resumes, [101]);
    });
}

#[test]
fn dead_provider_future_ticket_and_overrun_quarantine_the_published_request() {
    for cause in ["dead", "future", "overrun", "unfenced"] {
        let (mut r, p) = setup();
        EFFECTS.with_borrow_mut(|e| e.failed_notify = cause == "dead");
        r.park(1, SYS_PREAD64, 8);
        assert!(r.queued_file_io.delay_close(BACKEND));
        r.fd += 1;
        r.park(2, SYS_READ, 8);
        match cause {
            "dead" => {
                EFFECTS.with_borrow_mut(|e| e.dead = true);
                r.expire();
                EFFECTS.with_borrow(|e| assert_eq!(e.probes, [EXT2]));
            }
            "future" => p.cached(2, OS_RESPONSE_OK, 8),
            "overrun" => p.cached(1, OS_RESPONSE_OK, 9),
            _ => p.cached(1, posix::POSIX_RESPONSE_FILE_IO_UNFENCED, 0),
        }
        queued_io::drive(&mut r);
        assert!(r.queued_file_io.delay_close(BACKEND));
        assert!(!r.queued_file_io.delay_close(BACKEND + 1));
        assert_eq!(
            r.start(1, SYS_PREAD64, 8),
            EmulationAction::Return(-(EIO as isize))
        );
        p.cached(1, OS_RESPONSE_OK, 8);
        queued_io::drive(&mut r);
        assert!(r.closed.is_empty());
        assert_eq!(r.results, [(1, -5), (2, -5)]);
        assert_eq!(p.cache.header.0.submitted.load(Acquire), 1);
        assert_eq!(p.mailbox.ticket.load(Acquire), 0);
        EFFECTS.with_borrow(|e| {
            assert!(e.writes.is_empty());
            assert_eq!(e.resumes, [101, 102]);
        });
    }
}

#[test]
fn cache_errors_and_inconsistent_misses_never_retry_through_posix() {
    for (status, bytes) in [
        (nanami_uapi::os::OS_RESPONSE_FATAL, 0),
        (vfs::VFS_RESPONSE_FILE_READ_DECLINED, 1),
    ] {
        let (mut r, p) = setup();
        r.park(1, SYS_PREAD64, 8);
        p.cached(1, status, bytes);
        queued_io::drive(&mut r);
        assert_eq!(r.results, [(1, -(EIO as isize))]);
        assert_eq!(p.mailbox.ticket.load(Acquire), 0);
        EFFECTS.with_borrow(|e| assert!(e.writes.is_empty()));
    }
}

#[test]
fn cached_successor_wakes_the_posix_cursor_owner_to_release_its_pin() {
    let (mut r, p) = setup();
    r.park(1, SYS_READ, 8);
    r.park(2, SYS_PREAD64, 8);
    assert_eq!(p.cache.header.0.submitted.load(Acquire), 0);
    p.posix(1, OS_RESPONSE_OK, 5);
    queued_io::drive(&mut r);
    assert_eq!(p.mailbox.consumed.load(Acquire), 1);
    assert_eq!(p.mailbox.consumed_bytes.load(Relaxed), 5);
    assert_eq!(p.cache.header.0.submitted.load(Acquire), 2);
    EFFECTS.with_borrow(|e| assert_eq!(e.notifications, [36, 36, 37]));
    p.cached(2, OS_RESPONSE_OK, 6);
    queued_io::drive(&mut r);
    assert_eq!(r.results, [(1, 5), (2, 6)]);
    assert_eq!(p.mailbox.consumed.load(Acquire), 1);
    EFFECTS.with_borrow(|e| {
        assert_eq!(
            e.writes,
            [(1, ADDRESS, vec![0x77; 5]), (2, ADDRESS, vec![0x55; 6]),]
        )
    });
}
