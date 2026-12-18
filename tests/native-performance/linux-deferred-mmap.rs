//! Execute the production continuation state machine with explicit I/O effects.
#![allow(dead_code)]
extern crate alloc;
extern crate self as nanami_runtime;
extern crate self as nanami_client;
extern crate self as a9n_abi;
use std::cell::RefCell;
#[path = "../../nanami/servers/apps/alter/shared/src/common/elf.rs"]
mod elf;
#[path = "../../nanami/servers/apps/alter/shared/src/common/read_worker.rs"]
mod actor_protocol;
#[path = "../../nanami/servers/apps/alter/shared/src/common/image_cache.rs"]
pub mod image_cache;
type Word = usize;
#[derive(Debug, PartialEq, Eq)]
enum RequestError { InvalidArgument, Protocol, Unsupported }
const LINUX_MAP_ANONYMOUS: Word = 32;
const LINUX_MAP_FIXED: Word = 16;
const LINUX_PROT_READ: Word = 1;
const LINUX_O_ACCMODE: Word = 3;
const LINUX_O_WRONLY: Word = 1;
const LINUX_PAGE_SIZE: Word = 4096;
const EIO: i32 = 5;
const ENOMEM: i32 = 12;
const ESRCH: i32 = 3;
const OS_RESPONSE_OK: Word = 0;
const OS_RESPONSE_PERMISSION_DENIED: Word = 1;
const OS_RESPONSE_INVALID_ARGUMENT: Word = 4;
const OS_RESPONSE_FATAL: Word = 5;
const ACTOR_PID: Word = 501;
const CHANNEL_TOKEN: Word = 1 << 32;
const DATA_VIEW: Word = 0x22000;
const SIZE: Word = 96 * 1024 * 1024 + 17;
#[derive(Clone, Copy, PartialEq)]
enum LinuxFileKind { Posix, Other }
#[derive(Clone, Copy)]
struct LinuxFile { kind: LinuxFileKind, resource: Word, posix_fd: Word }
impl LinuxFile {
    fn posix_read_grant(self) -> Word { EFFECTS.with_borrow(|e| if e.no_grant { 0 } else { 7 }) }
}
#[derive(Clone, Copy)]
struct LinuxSyscallContext { args: [Word; 6], number: Word }
#[derive(Default)]
struct Effects {
    unique_fds: bool, pins: usize, stat_overrides: Vec<(Word, Word, Word)>, fail_stat: Option<Word>,
    source_map_details: Vec<(Word, Word, Word, Word)>,
    source_enabled: bool, source_steps: Vec<(Word, Word)>, source_owners: Vec<Word>,
    source_releases: Vec<(Word, Word)>, source_retained: Vec<Word>, source_maps: Vec<Word>,
    reservations: Vec<Word>, fail_source: bool, fail_release: bool, fail_map: bool, retain_source: bool,
    rebased: Vec<Word>,
    clock_requests: usize,
    pieces: Vec<(Word, Word, Word, Word, Word)>,
    closed: Vec<Word>, released: Vec<Word>, resumed: Vec<Word>, killed: Vec<Word>,
    returned: Vec<isize>, fail_piece: bool, fail_timer: bool, fail_dup: bool,
    fail_spawn: bool, fail_notify: bool, fail_copy: bool, worker_dead: bool,
    no_grant: bool, fail_actor: bool, actor_dead: bool, accepted_pieces: Vec<(Word, Word)>,
    accepted_views: Vec<Word>,
    early_replies: Vec<usize>, fail_reply: bool,
    mailbox: Option<Box<ControlPage>>,
}
#[repr(align(4096))]
struct ControlPage([u8; 4096]);
thread_local! { static EFFECTS: RefCell<Effects> = RefCell::new(Effects::default()); }
struct Process { pid: Word, pcb: Word, vm_group: Word, mmap_waiting: bool, exited: bool }
struct Reader { size: Word, identity: Word }
impl Reader {
    fn fstat(&self, _: Word, fd: Word, _: Word) -> Result<(Word, Word, Word, Word, Word), ()> {
        EFFECTS.with_borrow(|e| {
            if e.fail_stat == Some(fd) { return Err(()); }
            let (identity, size) = e.stat_overrides.iter().find(|entry| entry.0 == fd)
                .map_or((self.identity, self.size), |entry| (entry.1, entry.2));
            Ok((identity, size, 1, 0, 0))
        })
    }
}
struct Runtime {
    deferred_mmap: deferred_mmap::Controller,
    managed: Vec<Process>, file_reader: Reader, posix_port: Word,
    monotonic_ticks: Word, monotonic_tick_hz: Word, protected: bool,
    image_cache: image_cache::ImageCache,
    rooted_channel: RootedChannel,
}
struct RootedChannel;
impl RootedChannel {
    fn endpoint(&mut self, _: Word) -> Option<(Word, Word)> { Some((32, 503)) }
}
impl Runtime {
    fn posix_image_read_buffer_size(&self) -> Word { 64 * 1024 }
    fn linux_file(&self, _: Word, _: Word) -> Option<LinuxFile> {
        Some(LinuxFile { kind: LinuxFileKind::Posix, resource: 0, posix_fd: 10 })
    }
    fn vm_member_indices(&self, pid: Word) -> impl Iterator<Item = usize> + '_ {
        let group = self.managed_process(pid).unwrap().vm_group;
        self.managed.iter().enumerate().filter(move |(_, p)| p.vm_group == group).map(|(i, _)| i)
    }
    fn managed_process(&self, pid: Word) -> Option<&Process> { self.managed.iter().find(|p| p.pid == pid) }
    fn managed_process_mut(&mut self, pid: Word) -> Option<&mut Process> { self.managed.iter_mut().find(|p| p.pid == pid) }
    fn with_file_reader<T>(&mut self, _: LinuxFile, f: impl FnOnce(&mut Self) -> T) -> T { f(self) }
    fn can_protect_mapping(&self, _: Word, _: Word, _: Word) -> bool { true }
    fn protect_mapping(&mut self, _: Word, _: Word, _: Word, _: Word) -> bool { self.protected = true; true }
}
mod common {
pub use crate::image_cache;
pub mod read_worker {
    pub(crate) use crate::actor_protocol::{Mailbox, Queue, ReadJob, DONE, HELLO, WAKE_SLOT, WINDOW_BYTES};
    pub fn spawn(owner: usize, provider: usize) -> Result<usize, crate::RequestError> {
        assert_eq!((owner, provider), (502, 503));
        if crate::EFFECTS.with_borrow(|e| e.fail_actor) { return Err(crate::RequestError::Unsupported); }
        Ok(crate::ACTOR_PID)
    }
}
pub mod continuation_worker {
    pub const WAKE_SLOT: usize = 23;
    pub fn spawn(_: &str, _: usize, _: usize) -> Result<usize, ()> {
        if super::super::EFFECTS.with_borrow(|e| e.fail_spawn) { Err(()) } else { Ok(500) }
    }
} }
mod posix {
    pub const POSIX_STAT_INCLUDE_VERSION: usize = 1;
    pub const POSIX_FILE_TYPE_REGULAR: usize = 1;
}
mod vfs {
    use super::*;
    pub struct ReadChannel;
    impl ReadChannel {
        pub fn from_wire(token: Word, bytes: Word) -> Option<Self> {
            (token == CHANNEL_TOKEN && bytes == actor_protocol::WINDOW_BYTES).then_some(Self)
        }
    }
    pub fn vfs_read_channel_accept(port: Word, _: ReadChannel) -> Result<Word, RequestError> {
        assert_eq!(port, 32);
        Ok(DATA_VIEW)
    }
}
mod descriptors {
    use super::*;
    pub fn duplicate_linux_file(r: &mut Runtime, mut f: LinuxFile) -> Result<LinuxFile, i32> {
        if EFFECTS.with_borrow(|e| e.fail_dup) { return Err(ENOMEM); }
        f.posix_fd = EFFECTS.with_borrow_mut(|e| {
            let fd = if e.unique_fds { 11 + e.pins } else { 11 };
            e.pins += 1;
            if e.unique_fds { e.stat_overrides.push((fd, r.file_reader.identity, r.file_reader.size)); }
            fd
        });
        Ok(f)
    }
    pub fn release_file_description(_: &mut Runtime, f: LinuxFile) { EFFECTS.with_borrow_mut(|e| e.closed.push(f.posix_fd)); }
}
mod vm {
    use super::*;
    pub fn reserve_none_mapping(_: &mut Runtime, pid: Word, size: Word, _: bool) -> Result<(Word, Word), i32> {
        EFFECTS.with_borrow_mut(|e| e.reservations.push(pid));
        Ok((pid * 0x100000000, size))
    }
    pub fn map_completed_source(r: &mut Runtime, pid: Word, mapped: Word, prot: Word, _: Word,
        source: &loader::CompletedSource) -> Result<Word, i32> {
        EFFECTS.with_borrow_mut(|e| {
            assert_eq!(source.copied, source.size);
            e.source_maps.push(pid);
            e.source_map_details.push((pid, mapped, prot, source.owner().0));
            if e.fail_map { return Err(EIO); }
            r.protected = true;
            Ok(pid * 0x100000000)
        })
    }
    pub fn sys_munmap(_: &mut Runtime, pid: Word, _: Word, _: Word) -> Result<Word, i32> {
        EFFECTS.with_borrow_mut(|e| e.released.push(pid)); Ok(0)
    }
}
// Explicit effects at the same sealed-source boundary. The production builder
// byte/short-read/opaque-owner behavior is covered by alter-image-cache.rs.
mod loader {
    use super::*;
    pub struct SourceBuilder { owner: Word, size: Word, capacity: Word, copied: Word }
    pub struct CompletedSource { pub size: Word, pub copied: Word, owner: Word }
    pub struct ReadPiece { offset: Word, bytes: Word }
    impl ReadPiece {
        pub fn offset(&self) -> Word { self.offset }
        pub fn bytes(&self) -> Word { self.bytes }
    }
    impl CompletedSource {
        pub fn owner(&self) -> (Word, Word) { (self.owner, self.size.next_multiple_of(4096)) }
    }
    pub fn continuation_sources_supported() -> Result<bool, ()> { Ok(EFFECTS.with_borrow(|e| e.source_enabled)) }
    impl SourceBuilder {
        pub fn new(size: Word, capacity: Word, _: Option<usize>) -> Result<Self, ()> {
            Ok(Self { owner: 0, size, capacity, copied: 0 })
        }
        pub fn owner(&self) -> Option<(Word, Word)> { (self.owner != 0).then_some((self.owner, self.capacity)) }
        pub fn plan(&self, budget: Word) -> Result<Option<ReadPiece>, ()> {
            let bytes = budget.min(self.size - self.copied);
            Ok((bytes != 0).then_some(ReadPiece { offset: self.copied, bytes }))
        }
        pub unsafe fn accept_window(&mut self, _: &mut Runtime, piece: ReadPiece, view: Word, bytes: Word)
            -> Result<bool, ()>
        {
            assert_eq!((piece.offset, piece.bytes), (self.copied, bytes));
            assert!(view == DATA_VIEW || view == DATA_VIEW + actor_protocol::WINDOW_BYTES / 2);
            if EFFECTS.with_borrow(|e| e.fail_source) { return Err(()); }
            self.owner = 0x500000000000;
            self.copied += bytes;
            EFFECTS.with_borrow_mut(|e| {
                e.accepted_pieces.push((piece.offset, bytes));
                e.accepted_views.push(view);
            });
            Ok(self.copied == self.size)
        }
        pub fn advance(&mut self, _: &mut Runtime, fd: Word, budget: Word) -> Result<bool, ()> {
            assert!(fd >= 11);
            EFFECTS.with_borrow_mut(|e| {
                if self.owner == 0 {
                    self.owner = 0x500000000000 + e.source_owners.len() * 0x10000000;
                    e.source_owners.push(self.owner);
                }
                e.source_steps.push((fd, budget));
                if e.fail_source { return Err(()); }
                self.copied += budget.min(self.size - self.copied);
                Ok(self.copied == self.size)
            })
        }
        pub fn completed(&self) -> Result<CompletedSource, ()> {
            assert_eq!(self.copied, self.size);
            Ok(CompletedSource { size: self.size, copied: self.copied, owner: self.owner })
        }
    }
    pub fn retain_completed_source(_: &mut Runtime, _: Word, source: &CompletedSource) -> bool {
        EFFECTS.with_borrow_mut(|e| {
            if e.retain_source { e.source_retained.push(source.owner); }
            e.retain_source
        })
    }
}
fn map_load_error(_: ()) -> i32 { EIO }
fn request_mapping_release(address: Word, bytes: Word) -> Result<(), ()> {
    EFFECTS.with_borrow_mut(|e| {
        e.source_releases.push((address, bytes));
        if e.fail_release { Err(()) } else { Ok(()) }
    })
}
mod file_mapping {
    use super::*;
    pub fn initialize_piece(_: &mut Runtime, pid: Word, base: Word, mapped: Word, f: LinuxFile,
        offset: Word, bytes: Word, _: Word) -> Result<(), i32>
    {
        assert_eq!(f.posix_fd, 11);
        EFFECTS.with_borrow_mut(|e| {
            e.pieces.push((pid, base, mapped, offset, bytes));
            if e.fail_piece { Err(EIO) } else { Ok(()) }
        })
    }
}
mod file_remap { pub fn remember_copy(_: &mut super::Runtime, _: usize, _: usize, _: usize, _: usize, _: usize, _: usize, _: usize) {} }
mod guest_views {
    pub struct BeforeMmap;
    impl BeforeMmap {
        pub fn capture(_: &super::Runtime, _: usize) -> Option<Self> { Some(Self) }
        pub fn completed(self, _: &super::Runtime, pid: usize, _: usize, _: usize) {
            super::EFFECTS.with_borrow_mut(|e| e.rebased.push(pid));
        }
    }
}
mod state {
    #[derive(Debug, PartialEq)]
    pub enum ReplyAction { Reply(usize, usize, usize), DropReply }
    pub enum OsPersonality { Linux }
}
mod ipc {
    #[derive(Clone, Copy, Default)]
    pub struct ServiceRequest {
        pub identifier: usize, pub code: usize, pub arg0: usize,
        pub arg1: usize, pub arg2: usize, pub arg3: usize,
    }
    pub fn process_slot_descriptor(s: usize) -> usize { s }
    pub fn service_reply(port: usize, status: usize, next: usize, reserved: usize)
        -> Result<(), super::RequestError> {
        assert_eq!((port, status, next, reserved), (32, super::OS_RESPONSE_OK, 1, 0));
        super::EFFECTS.with_borrow_mut(|e| {
            e.early_replies.push(e.accepted_pieces.len());
            if e.fail_reply { Err(super::RequestError::Protocol) } else { Ok(()) }
        })
    }
    pub fn notification_notify(_: usize) -> Result<(), super::RequestError> {
        if super::EFFECTS.with_borrow(|e| e.fail_notify) {
            Err(super::RequestError::Protocol)
        } else { Ok(()) }
    }
}
mod arch {
    pub const ELF_MACHINE: u16 = 62;
    pub mod process_control_block {
    pub fn resume(pcb: usize) -> Result<(), ()> { super::super::EFFECTS.with_borrow_mut(|e| e.resumed.push(pcb)); Ok(()) }
} }
mod process {
    pub fn write_personality_syscall_return(_: usize, _: super::LinuxSyscallContext, v: isize, _: super::state::OsPersonality) -> Result<(), ()> {
        super::EFFECTS.with_borrow_mut(|e| e.returned.push(v)); Ok(())
    }
}
fn request_notification_port_copy(_: Word, _: Word, _: Word, _: Word) -> Result<(), RequestError> {
    if EFFECTS.with_borrow(|e| e.fail_copy) { return Err(RequestError::Protocol); }
    Ok(())
}
fn request_process_kill(pid: Word, _: Word) -> Result<(), ()> { EFFECTS.with_borrow_mut(|e| e.killed.push(pid)); Ok(()) }
fn request_process_reap(_: Word) -> Result<(), ()> { Ok(()) }
fn request_process_status(pid: Word) -> Result<(bool, Word), ()> {
    Ok((EFFECTS.with_borrow(|e| if pid == ACTOR_PID { e.actor_dead } else { e.worker_dead }), 0))
}
fn request_shared_memory(pid: Word, size: Word) -> Result<(Word, Word), RequestError> {
    assert_eq!((pid, size), (ACTOR_PID, 4096));
    Ok(EFFECTS.with_borrow_mut(|e| {
        let page = e.mailbox.insert(Box::new(ControlPage([0; 4096])));
        (page.0.as_mut_ptr() as Word, 0x17000)
    }))
}
fn refresh_clock(_: &mut Runtime) -> Result<(), i32> {
    EFFECTS.with_borrow_mut(|e| e.clock_requests += 1); Ok(())
}
fn arm_clock_timer(_: &mut Runtime) -> Result<(), i32> {
    if EFFECTS.with_borrow(|e| e.fail_timer) { Err(EIO) } else { Ok(()) }
}
fn map_request_error<T>(_: T) -> i32 { EIO }
fn result_to_linux_return(r: Result<Word, i32>) -> isize { match r { Ok(v) => v as isize, Err(e) => -(e as isize) } }
fn record_syscall_result(_: &mut Runtime, _: Word, _: Word, _: isize) {}
enum EmulationAction { Return(isize) }
fn trace_syscall_action(_: &mut Runtime, _: Word, _: LinuxSyscallContext, _: EmulationAction) {}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/deferred_mmap.rs"]
mod deferred_mmap;
fn setup() -> Runtime {
    EFFECTS.with_borrow_mut(|e| *e = Effects::default());
    Runtime { deferred_mmap: deferred_mmap::Controller::new(),
        managed: vec![Process { pid: 1, pcb: 101, vm_group: 1, mmap_waiting: false, exited: false }],
        file_reader: Reader { size: SIZE, identity: 72 }, posix_port: 22, monotonic_ticks: 10, monotonic_tick_hz: 1000,
        protected: false, image_cache: image_cache::ImageCache::new(), rooted_channel: RootedChannel }
}
fn start(r: &mut Runtime, pid: Word) -> Option<Result<(), i32>> {
    deferred_mmap::start(r, pid, LinuxSyscallContext { number: 9, args: [0, SIZE, 1, 2, 10, 0] })
}
fn hello(r: &mut Runtime) { assert_eq!(deferred_mmap::request(r, ipc::ServiceRequest {
    identifier: 500, code: deferred_mmap::HELLO, arg0: 23, ..Default::default() }), Some(state::ReplyAction::Reply(0, 0, 0))); }
fn work(r: &mut Runtime) -> Option<state::ReplyAction> {
    deferred_mmap::request(r, ipc::ServiceRequest { identifier: 500, code: deferred_mmap::WORK, arg0: 0, ..Default::default() })
}
#[test]
fn mmap_admission_uses_the_single_fill_limit_not_cache_retention() {
    assert!(image_cache::MAX_MAPPING_BYTES < SIZE);
    if image_cache::IMMUTABLE_STORAGE && image_cache::LARGE_READONLY_WORKING_SET {
        assert!(SIZE < image_cache::MAX_RETAINED_BYTES);
    }
    let mut runtime = setup();
    assert_eq!(start(&mut runtime, 1), Some(Ok(())));
    assert!(runtime.managed[0].mmap_waiting);
    EFFECTS.with_borrow(|effects| {
        assert!(effects.pieces.is_empty());
        assert!(effects.resumed.is_empty());
    });
}
#[test]
fn without_actor_both_file_and_mapping_must_exceed_the_synchronous_boundary() {
    let limit = image_cache::MAX_MAPPING_BYTES;
    for (size, len, queued) in [(limit, limit + 1, false), (limit + 1, limit, false),
        (limit + 1, limit + 1, true), (SIZE, SIZE, true),
        (image_cache::MAX_RETAINED_BYTES + 4096, image_cache::MAX_RETAINED_BYTES + 4096, true),
        (SIZE, usize::MAX, false)] {
        let mut runtime = setup();
        runtime.file_reader.size = size;
        assert_eq!(deferred_mmap::start(&mut runtime, 1,
            LinuxSyscallContext { number: 9, args: [0, len, 1, 2, 10, 0] }),
            queued.then_some(Ok(())), "size={size} len={len}");
        assert_eq!(runtime.managed[0].mmap_waiting, queued);
        EFFECTS.with_borrow(|effects| {
            assert!(effects.pieces.is_empty() && effects.resumed.is_empty());
            assert_eq!(effects.clock_requests, usize::from(queued));
        });
    }
}
#[test]
fn each_request_initializes_at_most_two_mib_and_completion_is_exactly_once() {
    let mut r = setup();
    assert_eq!(start(&mut r, 1), Some(Ok(())));
    assert!(r.managed[0].mmap_waiting);
    hello(&mut r);
    for _ in 0..49 { work(&mut r); }
    assert!(!r.managed[0].mmap_waiting && r.protected);
    assert!(r.deferred_mmap.deadline.is_none());
    work(&mut r); // stale coalesced wake is harmless
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.pieces.len(), 49);
        assert!(e.pieces.iter().all(|p| p.2 <= 2 * 1024 * 1024));
        assert_eq!(e.pieces.iter().map(|p| p.4).sum::<usize>(), SIZE);
        assert_eq!(e.closed, [11]); assert_eq!(e.resumed, [101]);
        assert_eq!(e.returned, [0x100000000]);
        assert_eq!(e.rebased, [1]);
    });
}
#[test]
fn dead_or_reused_targets_are_never_touched_or_resumed() {
    for reused in [false, true] {
        let mut r = setup(); start(&mut r, 1).unwrap().unwrap(); hello(&mut r);
        work(&mut r);
        if reused { r.managed[0].pcb = 999; } else { r.managed[0].exited = true; }
        work(&mut r);
        EFFECTS.with_borrow(|e| {
            assert_eq!(e.pieces.len(), 1); assert_eq!(e.closed, [11]);
            assert!(e.resumed.is_empty() && e.released.is_empty());
            assert!(e.rebased.is_empty());
        });
    }
}
#[test]
fn failed_piece_rolls_back_and_returns_errno_once() {
    let mut r = setup(); start(&mut r, 1).unwrap().unwrap(); hello(&mut r);
    work(&mut r); EFFECTS.with_borrow_mut(|e| e.fail_piece = true); work(&mut r); work(&mut r);
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.closed, [11]); assert_eq!(e.released, [1]);
        assert_eq!(e.resumed, [101]); assert_eq!(e.returned, [-5]);
        assert!(e.rebased.is_empty());
    });
}
#[test]
fn helper_failure_finishes_pending_jobs_instead_of_stranding_the_caller() {
    let mut r = setup(); start(&mut r, 1).unwrap().unwrap();
    EFFECTS.with_borrow_mut(|e| e.worker_dead = true);
    r.monotonic_ticks = 5010; deferred_mmap::watchdog(&mut r);
    EFFECTS.with_borrow(|e| { assert_eq!(e.closed, [11]); assert_eq!(e.resumed, [101]); assert_eq!(e.returned, [-5]); });
    assert_eq!(start(&mut r, 1), None); // synchronous safe fallback after a failed helper
}

#[test]
fn failed_hello_drops_the_dead_native_reply_after_draining_guest_jobs() {
    for copy in [false, true] {
        let mut runtime = setup();
        start(&mut runtime, 1).unwrap().unwrap();
        EFFECTS.with_borrow_mut(|effects| {
            effects.fail_copy = copy;
            effects.fail_notify = !copy;
        });
        let reply = deferred_mmap::request(&mut runtime, ipc::ServiceRequest {
            identifier: 500, code: deferred_mmap::HELLO, arg0: 23, ..Default::default() });
        assert_eq!(reply, Some(state::ReplyAction::DropReply));
        assert!(!runtime.managed[0].mmap_waiting);
        assert!(runtime.deferred_mmap.deadline.is_none());
        work(&mut runtime);
        assert_eq!(start(&mut runtime, 1), None);
        EFFECTS.with_borrow(|effects| {
            assert_eq!(effects.killed, [500]);
            assert_eq!(effects.closed, [11]);
            assert_eq!(effects.resumed, [101]);
            assert_eq!(effects.returned, [-5]);
            assert!(effects.pieces.is_empty());
        });
    }
}
#[test]
fn setup_errors_never_leave_a_wait_marker_or_pinned_fd() {
    for timer in [false, true] {
        let mut r = setup();
        EFFECTS.with_borrow_mut(|e| { e.fail_timer = timer; e.fail_notify = !timer; });
        if !timer { hello_ready_for_test(&mut r); }
        assert_eq!(start(&mut r, 1), Some(Err(EIO)));
        assert!(!r.managed[0].mmap_waiting && r.deferred_mmap.deadline.is_none());
        EFFECTS.with_borrow(|e| { assert_eq!(e.closed, [11]); assert_eq!(e.released, [1]); assert!(e.resumed.is_empty()); });
    }
}
fn hello_ready_for_test(r: &mut Runtime) {
    // Create the worker without inducing a notify failure during its handshake.
    EFFECTS.with_borrow_mut(|e| e.fail_notify = false);
    start(r, 1).unwrap().unwrap(); hello(r);
    for _ in 0..49 { work(r); }
    EFFECTS.with_borrow_mut(|e| { *e = Effects::default(); e.fail_notify = true; });
}
#[test]
fn multiple_jobs_make_round_robin_progress_and_vm_peers_use_the_original_path() {
    let mut r = setup(); start(&mut r, 1).unwrap().unwrap(); hello(&mut r);
    r.managed.push(Process { pid: 2, pcb: 102, vm_group: 2, mmap_waiting: false, exited: false });
    r.monotonic_ticks = 1000;
    start(&mut r, 2).unwrap().unwrap();
    assert_eq!(r.deferred_mmap.deadline, Some(5010)); // new arrivals cannot postpone health checks
    for _ in 0..4 { work(&mut r); }
    EFFECTS.with_borrow(|e| assert_eq!(e.pieces.iter().map(|p| p.0).collect::<Vec<_>>(), [1, 2, 1, 2]));
    r.managed.push(Process { pid: 3, pcb: 103, vm_group: 2, mmap_waiting: false, exited: false });
    assert_eq!(start(&mut r, 2), None);
}
#[test]
fn foreign_requests_cannot_run_or_replace_the_worker() {
    let mut r = setup(); start(&mut r, 1).unwrap().unwrap();
    assert_eq!(deferred_mmap::request(&mut r, ipc::ServiceRequest { identifier: 22,
        code: deferred_mmap::WORK, arg0: 0, ..Default::default() }), Some(state::ReplyAction::Reply(1, 0, 0)));
    EFFECTS.with_borrow(|e| assert!(e.pieces.is_empty()));
}

#[test]
fn optional_worker_and_dup_failure_fall_back_without_vma_side_effects() {
    let mut r = setup();
    EFFECTS.with_borrow_mut(|e| e.fail_spawn = true);
    assert_eq!(start(&mut r, 1), None);
    assert!(!r.managed[0].mmap_waiting);
    EFFECTS.with_borrow(|e| assert!(e.closed.is_empty() && e.released.is_empty()));
    let mut r = setup();
    EFFECTS.with_borrow_mut(|e| e.fail_dup = true);
    assert_eq!(start(&mut r, 1), None);
    assert!(!r.managed[0].mmap_waiting && r.deferred_mmap.deadline.is_none());
    EFFECTS.with_borrow(|e| assert!(e.closed.is_empty() && e.released.is_empty()));
}

#[test]
fn cached_fixed_shared_anonymous_and_invalid_requests_keep_the_original_path() {
    let original = [0, SIZE, 1, 2, 10, 0];
    for (field, value) in [(0, 4096), (1, 64 * 1024 * 1024), (2, 3),
        (2, 0), (3, 1), (3, 2 | 16), (3, 2 | 32), (5, 1)]
    {
        let mut r = setup();
        let mut args = original;
        args[field] = value;
        assert_eq!(deferred_mmap::start(&mut r, 1, LinuxSyscallContext { number: 9, args }), None);
        assert!(!r.managed[0].mmap_waiting && r.deferred_mmap.deadline.is_none());
        EFFECTS.with_borrow(|e| assert!(e.pieces.is_empty() && e.closed.is_empty()));
    }
}

#[test]
fn busy_dispatch_progress_detects_a_dead_worker_without_waiting_for_an_alarm_event() {
    let mut r = setup(); start(&mut r, 1).unwrap().unwrap(); hello(&mut r);
    deferred_mmap::advance_health(&mut r); // deadline is still in the future
    r.monotonic_ticks = 5010;
    EFFECTS.with_borrow_mut(|e| e.worker_dead = true);
    for _ in 0..64 { deferred_mmap::advance_health(&mut r); }
    assert!(!r.managed[0].mmap_waiting && r.deferred_mmap.deadline.is_none());
    EFFECTS.with_borrow(|e| { assert_eq!(e.returned, [-5]); assert_eq!(e.closed, [11]); });
}

#[test]
fn worker_health_has_no_idle_clock_rpc_and_reuses_the_start_timestamp() {
    let mut r = setup();
    for _ in 0..128 { deferred_mmap::advance_health(&mut r); }
    EFFECTS.with_borrow(|e| assert_eq!(e.clock_requests, 0));
    start(&mut r, 1).unwrap().unwrap();
    for _ in 0..63 { deferred_mmap::advance_health(&mut r); }
    EFFECTS.with_borrow(|e| assert_eq!(e.clock_requests, 1));
    deferred_mmap::advance_health(&mut r);
    EFFECTS.with_borrow(|e| assert_eq!(e.clock_requests, 2));
}

fn source_setup() -> Runtime {
    let mut runtime = setup();
    runtime.file_reader.identity = 1 << 32 | 72;
    EFFECTS.with_borrow_mut(|e| e.source_enabled = true);
    runtime
}

#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn actor_setup() -> Runtime { actor_setup_for(SIZE) }

#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn actor_setup_for(size: Word) -> Runtime {
    let mut runtime = source_setup();
    runtime.file_reader.size = size;
    deferred_mmap::set_read_actor_owner(&mut runtime, 502, 32);
    assert_eq!(deferred_mmap::start(&mut runtime, 1,
        LinuxSyscallContext { number: 9, args: [0, size, 1, 2, 10, 0] }), Some(Ok(())));
    hello(&mut runtime);
    assert_eq!(work(&mut runtime), Some(state::ReplyAction::Reply(OS_RESPONSE_OK, 0, 0)));
    EFFECTS.with_borrow(|e| assert!(e.source_steps.is_empty()));
    assert_eq!(deferred_mmap::request(&mut runtime, ipc::ServiceRequest {
        identifier: ACTOR_PID, code: actor_protocol::HELLO, arg0: CHANNEL_TOKEN,
        arg1: actor_protocol::WINDOW_BYTES, arg2: actor_protocol::WAKE_SLOT, arg3: 0,
    }), Some(state::ReplyAction::Reply(OS_RESPONSE_OK, 0x17000, 2)));
    runtime
}

#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn actor_done(runtime: &mut Runtime, sender: Word, sequence: Word, bytes: Word) -> Option<state::ReplyAction> {
    deferred_mmap::request(runtime, ipc::ServiceRequest {
        identifier: sender, code: actor_protocol::DONE, arg0: sequence,
        arg1: OS_RESPONSE_OK, arg2: bytes, arg3: runtime.file_reader.identity,
    })
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn medium_cold_source_pipelines_the_exact_tail_without_reserving_guest_ram() {
    let piece = actor_protocol::WINDOW_BYTES / 2;
    let mut runtime = actor_setup_for(8 * piece + 17);
    work(&mut runtime);
    for sequence in 1..=8 {
        assert_eq!(actor_done(&mut runtime, ACTOR_PID, sequence, piece), Some(state::ReplyAction::DropReply));
    }
    assert!(runtime.managed[0].mmap_waiting);
    assert_eq!(actor_done(&mut runtime, ACTOR_PID, 9, 17),
        Some(state::ReplyAction::Reply(OS_RESPONSE_OK, 0, 0)));
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.accepted_pieces.last(), Some(&(8 * piece, 17)));
        assert_eq!(e.source_maps, [1]);
        assert_eq!(e.closed, [11]);
        assert_eq!(e.resumed, [101]);
        assert!(e.source_steps.is_empty() && e.reservations.is_empty());
    });
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn smaller_mappings_stay_synchronous_without_a_whole_versioned_source_and_actor() {
    let len = 16 * 1024 * 1024;
    for case in ["partial", "short", "offset", "unversioned", "no grant", "spawn failed"] {
        let mut runtime = source_setup();
        runtime.file_reader.size = len;
        deferred_mmap::set_read_actor_owner(&mut runtime, 502, 32);
        let mut args = [0, len, 5, 2, 10, 0];
        match case {
            "partial" => runtime.file_reader.size += 1,
            "short" => runtime.file_reader.size -= 1,
            "offset" => args[5] = LINUX_PAGE_SIZE,
            "unversioned" => runtime.file_reader.identity = 72,
            "no grant" => EFFECTS.with_borrow_mut(|e| e.no_grant = true),
            _ => EFFECTS.with_borrow_mut(|e| e.fail_actor = true),
        }
        assert_eq!(deferred_mmap::start(&mut runtime, 1, LinuxSyscallContext { number: 9, args }), None, "{case}");
        assert!(!runtime.managed[0].mmap_waiting);
        EFFECTS.with_borrow(|e| {
            assert_eq!(e.pins, usize::from(case == "spawn failed"));
            assert_eq!(e.closed.len(), e.pins);
            assert!(e.reservations.is_empty() && e.accepted_pieces.is_empty());
        });
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn actor_fills_only_on_authenticated_completion_and_maps_once() {
    let mut runtime = actor_setup();
    let mut offset = 0;
    let mut sequence = 1;
    while offset < SIZE {
        let bytes = (SIZE - offset).min(actor_protocol::WINDOW_BYTES / 2);
        assert_eq!(work(&mut runtime), Some(state::ReplyAction::Reply(OS_RESPONSE_OK, 0, 0)));
        assert_eq!(work(&mut runtime), Some(state::ReplyAction::Reply(OS_RESPONSE_OK, 0, 0)));
        assert_eq!(actor_done(&mut runtime, ACTOR_PID + 1, sequence, bytes),
            Some(state::ReplyAction::Reply(OS_RESPONSE_PERMISSION_DENIED, 0, 0)));
        EFFECTS.with_borrow(|e| {
            assert!(e.source_steps.is_empty());
            assert!(e.resumed.is_empty());
            assert_eq!(e.accepted_pieces.len(), sequence - 1);
        });
        let reply = if offset + bytes < SIZE {
            state::ReplyAction::DropReply
        } else {
            state::ReplyAction::Reply(OS_RESPONSE_OK, 0, 0)
        };
        assert_eq!(actor_done(&mut runtime, ACTOR_PID, sequence, bytes), Some(reply));
        offset += bytes;
        sequence += 1;
    }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.accepted_pieces.last(), Some(&(SIZE - 17, 17)));
        assert_eq!(e.source_maps, [1]);
        assert_eq!(e.early_replies.len() + 1, e.accepted_pieces.len());
        assert!(e.early_replies.iter().copied().eq(0..e.accepted_pieces.len() - 1));
        assert!(e.accepted_views.iter().copied().enumerate().all(|(index, view)|
            view == DATA_VIEW + (index % 2) * (actor_protocol::WINDOW_BYTES / 2)));
        assert_eq!(e.resumed, [101]);
        assert_eq!(e.closed, [11]);
    });
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn actor_completion_retires_an_exited_guests_pin_without_copying_into_its_source() {
    let mut runtime = actor_setup();
    work(&mut runtime);
    runtime.managed[0].exited = true;
    work(&mut runtime);
    EFFECTS.with_borrow(|e| assert!(e.closed.is_empty()));
    actor_done(&mut runtime, ACTOR_PID, 1, actor_protocol::WINDOW_BYTES / 2);
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.closed, [11]);
        assert!(e.accepted_pieces.is_empty() && e.resumed.is_empty());
    });
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn actor_completion_leaves_the_fifo_head_ready_to_run() {
    let mut runtime = actor_setup();
    work(&mut runtime);
    runtime.managed.push(Process {
        pid: 2, pcb: 102, vm_group: 2, mmap_waiting: false, exited: false,
    });
    assert_eq!(deferred_mmap::start(&mut runtime, 2, LinuxSyscallContext {
        number: 9, args: [0, SIZE, 1, 2, 10, 4096],
    }), Some(Ok(())));
    assert_eq!(actor_done(&mut runtime, ACTOR_PID, 1, actor_protocol::WINDOW_BYTES / 2),
        Some(state::ReplyAction::Reply(OS_RESPONSE_OK, 0, 0)));
    work(&mut runtime);
    EFFECTS.with_borrow(|e| assert_eq!(e.pieces[0].0, 2));
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn actor_exit_completes_guest_error_and_keeps_the_unfenced_provider_pin() {
    let mut runtime = actor_setup();
    work(&mut runtime);
    EFFECTS.with_borrow_mut(|e| e.actor_dead = true);
    runtime.monotonic_ticks = 10_000;
    deferred_mmap::watchdog(&mut runtime);
    assert_eq!(actor_done(&mut runtime, ACTOR_PID, 1, actor_protocol::WINDOW_BYTES / 2),
        Some(state::ReplyAction::Reply(OS_RESPONSE_FATAL, 0, 0)));
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.returned, [-(EIO as isize)]);
        assert_eq!(e.resumed, [101]);
        assert!(e.closed.is_empty());
        assert!(e.accepted_pieces.is_empty());
    });
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn invalid_actor_completion_cannot_publish_or_reuse_a_provider_window() {
    let mut runtime = actor_setup();
    work(&mut runtime);
    assert_eq!(actor_done(&mut runtime, ACTOR_PID, 1, actor_protocol::WINDOW_BYTES / 2 - 1),
        Some(state::ReplyAction::Reply(OS_RESPONSE_FATAL, 0, 0)));
    assert_eq!(actor_done(&mut runtime, ACTOR_PID, 1, actor_protocol::WINDOW_BYTES / 2),
        Some(state::ReplyAction::Reply(OS_RESPONSE_FATAL, 0, 0)));
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.returned, [-(EIO as isize)]);
        assert!(e.accepted_pieces.is_empty() && e.closed.is_empty());
    });
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn source_fill_parks_only_the_caller_and_does_not_reserve_guest_ram_between_dispatches() {
    let mut r = source_setup();
    r.managed.push(Process { pid: 2, pcb: 102, vm_group: 1, mmap_waiting: false, exited: false });
    assert_eq!(start(&mut r, 1), Some(Ok(())));
    hello(&mut r);
    for _ in 0..48 { work(&mut r); }
    assert!(r.managed[0].mmap_waiting && !r.managed[1].mmap_waiting);
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.source_steps.len(), 48);
        assert!(e.reservations.is_empty() && e.pieces.is_empty() && e.source_maps.is_empty());
        assert!(e.resumed.is_empty() && e.source_retained.is_empty() && e.source_releases.is_empty());
    });
    work(&mut r);
    work(&mut r);
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.source_steps.len(), 49);
        assert_eq!(e.source_maps, [1]);
        assert_eq!(e.returned, [0x100000000]);
        assert_eq!(e.resumed, [101]);
        assert_eq!(e.closed, [11]);
        assert_eq!(e.source_releases, [(0x500000000000, SIZE.next_multiple_of(4096))]);
        assert!(e.rebased.is_empty()); // final VM commit, not a stale saved view
    });
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn source_completion_transfers_ownership_only_after_map_success() {
    for fail in [false, true] {
        let mut r = source_setup();
        EFFECTS.with_borrow_mut(|e| { e.retain_source = true; e.fail_map = fail; });
        start(&mut r, 1).unwrap().unwrap(); hello(&mut r);
        for _ in 0..49 { work(&mut r); }
        EFFECTS.with_borrow(|e| {
            assert_eq!(e.source_retained.len(), usize::from(!fail));
            assert_eq!(e.source_releases.len(), usize::from(fail));
            assert_eq!(e.closed, [11]); assert_eq!(e.resumed, [101]);
            assert!(e.released.is_empty()); // never munmap address 0
        });
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn changed_file_version_or_size_never_publishes_completed_source() {
    for version in [false, true] {
        let mut r = source_setup();
        EFFECTS.with_borrow_mut(|e| e.retain_source = true);
        start(&mut r, 1).unwrap().unwrap(); hello(&mut r);
        for _ in 0..48 { work(&mut r); }
        if version { r.file_reader.identity += 1 << 32; } else { r.file_reader.size -= 1; }
        work(&mut r);
        EFFECTS.with_borrow(|e| {
            assert!(e.source_maps.is_empty() && e.source_retained.is_empty() && e.released.is_empty());
            assert_eq!(e.source_releases.len(), 1);
            assert_eq!(e.returned, [-5]); assert_eq!(e.closed, [11]);
        });
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn source_cancellation_and_worker_failure_release_exact_owner_without_touching_reused_vm() {
    for reason in 0..4 {
        let mut r = source_setup(); start(&mut r, 1).unwrap().unwrap(); hello(&mut r); work(&mut r);
        match reason {
            0 => r.managed[0].pcb = 999,
            1 => r.managed[0].vm_group = 999,
            2 => r.managed[0].exited = true,
            _ => {
                r.monotonic_ticks = 5010;
                EFFECTS.with_borrow_mut(|e| e.worker_dead = true);
                for _ in 0..64 { deferred_mmap::advance_health(&mut r); }
            }
        }
        work(&mut r); work(&mut r);
        EFFECTS.with_borrow(|e| {
            assert!(e.source_maps.is_empty() && e.source_retained.is_empty() && e.released.is_empty());
            assert_eq!(e.source_steps.len(), 1); assert_eq!(e.source_releases.len(), 1); assert_eq!(e.closed, [11]);
            if reason != 3 { assert!(e.resumed.is_empty()); }
        });
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn uncertain_source_release_is_owned_but_never_retried_or_reused() {
    let mut r = source_setup(); start(&mut r, 1).unwrap().unwrap(); hello(&mut r);
    EFFECTS.with_borrow_mut(|e| { e.fail_source = true; e.fail_release = true; });
    work(&mut r);
    for _ in 0..3 { work(&mut r); }
    EFFECTS.with_borrow_mut(|e| { assert_eq!(e.source_releases.len(), 1); e.fail_source = false; e.fail_release = false; });
    start(&mut r, 1).unwrap().unwrap();
    for _ in 0..49 { work(&mut r); }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.source_releases.len(), 1);
        assert_eq!(e.source_owners.len(), 1);
        assert!(e.source_maps.is_empty());
        assert_eq!(e.pieces.len(), 49); // safe fallback, not new uncertain owners
        assert_eq!(e.resumed, [101, 101]);
    });
}

#[test]
fn warm_large_source_does_not_start_or_pin_a_continuation() {
    let mut r = source_setup();
    r.image_cache.insert(0, r.file_reader.identity, 0x500000000000, SIZE, SIZE.next_multiple_of(4096), None);
    assert_eq!(start(&mut r, 1), None);
    EFFECTS.with_borrow(|e| assert!(e.closed.is_empty() && e.reservations.is_empty() && e.source_steps.is_empty()));
    assert!(!r.managed[0].mmap_waiting && r.deferred_mmap.deadline.is_none());
}

#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn cohort(count: Word) -> Runtime {
    let mut r = source_setup();
    EFFECTS.with_borrow_mut(|e| e.unique_fds = true);
    for pid in 2..=count {
        r.managed.push(Process { pid, pcb: 100 + pid, vm_group: pid, mmap_waiting: false, exited: false });
    }
    for pid in 1..=count { assert_eq!(start(&mut r, pid), Some(Ok(()))); }
    hello(&mut r);
    r
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn concurrent_same_file_has_one_fill_and_does_not_publish_into_an_evictable_cache_early() {
    let mut r = cohort(4);
    EFFECTS.with_borrow_mut(|e| e.retain_source = true);
    for _ in 0..48 { work(&mut r); }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.source_owners.len(), 1);
        assert_eq!(e.source_steps.len(), 48);
        assert!(e.source_maps.is_empty() && e.source_retained.is_empty() && e.source_releases.is_empty());
    });
    for count in 1..=4 {
        work(&mut r);
        EFFECTS.with_borrow(|e| {
            assert_eq!(e.source_steps.len(), 49);
            assert_eq!(e.source_maps.len(), count);
            assert_eq!(e.source_retained.len(), usize::from(count == 4));
            assert!(e.source_releases.is_empty());
        });
    }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.closed, [11, 12, 13, 14]);
        assert_eq!(e.resumed, [101, 102, 103, 104]);
        assert!(e.source_map_details.iter().all(|entry| entry.3 == e.source_owners[0]));
    });
    assert!(r.managed.iter().all(|p| !p.mmap_waiting));
    assert!(r.deferred_mmap.deadline.is_none());
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn creator_or_follower_cancellation_preserves_confirmed_progress_for_other_pinned_readers() {
    for cancelled in 1..=3 {
        let mut r = cohort(3);
        work(&mut r);
        r.managed_process_mut(cancelled).unwrap().exited = true;
        for _ in 0..55 { work(&mut r); }
        EFFECTS.with_borrow(|e| {
            assert_eq!(e.source_owners.len(), 1);
            assert_eq!(e.source_steps.len(), 49);
            assert_eq!(e.source_releases.len(), 1);
            assert_eq!(e.source_maps.len(), 2);
            assert!(!e.source_maps.contains(&cancelled));
            assert!(!e.resumed.contains(&(100 + cancelled)));
            let mut closed = e.closed.clone(); closed.sort_unstable();
            assert_eq!(closed, [11, 12, 13]);
            // A surviving reader continues at the confirmed offset; no new
            // source is made and no cancelled native FD is read again.
            assert!(e.source_steps[1..].iter().all(|entry| entry.0 != 10 + cancelled));
        });
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn all_consumers_cancelled_release_once_without_more_reads_or_resuming_any_task() {
    let mut r = cohort(4);
    for _ in 0..3 { work(&mut r); }
    for process in &mut r.managed { process.exited = true; }
    for _ in 0..6 { work(&mut r); }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.source_owners.len(), 1);
        assert_eq!(e.source_steps.len(), 3);
        assert_eq!(e.source_releases.len(), 1);
        assert_eq!(e.closed.len(), 4);
        assert!(e.source_maps.is_empty() && e.resumed.is_empty());
    });
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn failed_append_is_not_replayed_by_followers_and_a_later_request_can_retry_independently() {
    let mut r = cohort(4);
    work(&mut r);
    EFFECTS.with_borrow_mut(|e| e.fail_source = true);
    work(&mut r);
    EFFECTS.with_borrow_mut(|e| e.fail_source = false);
    r.managed.push(Process { pid: 5, pcb: 105, vm_group: 5, mmap_waiting: false, exited: false });
    assert_eq!(start(&mut r, 5), Some(Ok(())));
    for _ in 0..60 { work(&mut r); }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.source_owners.len(), 2);
        assert_eq!(e.source_steps.len(), 2 + 49);
        assert_eq!(e.source_releases.len(), 2);
        assert_eq!(e.source_maps, [5]);
        assert_eq!(e.returned.iter().filter(|&&value| value == -5).count(), 4);
        assert!(e.source_steps[2..].iter().all(|entry| entry.0 == 15));
    });
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn each_consumer_checks_its_own_pinned_file_before_receiving_a_ready_alias() {
    for fail in [false, true] {
        let mut r = cohort(3);
        for _ in 0..48 { work(&mut r); }
        EFFECTS.with_borrow_mut(|e| {
            if fail { e.fail_stat = Some(12); } else {
                e.stat_overrides.iter_mut().find(|entry| entry.0 == 12).unwrap().1 += 1 << 32;
            }
        });
        for _ in 0..6 { work(&mut r); }
        EFFECTS.with_borrow(|e| {
            assert_eq!(e.source_owners.len(), 1);
            assert_eq!(e.source_steps.len(), 49);
            assert_eq!(e.source_maps, [1, 3]);
            assert_eq!(e.returned.iter().filter(|&&value| value == -5).count(), 1);
            assert_eq!(e.source_releases.len(), 1);
        });
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn joining_syscall_rollback_does_not_drop_the_active_source_or_change_its_creator() {
    for timer in [false, true] {
        let mut r = cohort(1);
        work(&mut r);
        r.managed.push(Process { pid: 2, pcb: 102, vm_group: 2, mmap_waiting: false, exited: false });
        EFFECTS.with_borrow_mut(|e| { e.fail_timer = timer; e.fail_notify = !timer; });
        assert_eq!(start(&mut r, 2), Some(Err(EIO)));
        assert!(!r.managed_process(2).unwrap().mmap_waiting);
        EFFECTS.with_borrow_mut(|e| {
            assert_eq!(e.closed, [12]); assert!(e.source_releases.is_empty());
            e.fail_timer = false; e.fail_notify = false;
        });
        for _ in 0..55 { work(&mut r); }
        EFFECTS.with_borrow(|e| {
            assert_eq!(e.source_owners.len(), 1);
            assert_eq!(e.source_steps.len(), 49);
            assert_eq!(e.source_maps, [1]);
            assert_eq!(e.resumed, [101]);
            assert_eq!(e.source_releases.len(), 1);
        });
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn different_versions_sizes_and_protections_keep_their_exact_per_consumer_semantics() {
    let mut r = source_setup();
    EFFECTS.with_borrow_mut(|e| e.unique_fds = true);
    for pid in 2..=4 {
        r.managed.push(Process { pid, pcb: 100 + pid, vm_group: pid, mmap_waiting: false, exited: false });
    }
    assert_eq!(start(&mut r, 1), Some(Ok(())));
    assert_eq!(deferred_mmap::start(&mut r, 2, LinuxSyscallContext {
        number: 9, args: [0, 128 * 1024 * 1024, 5, 2, 10, 0] }), Some(Ok(())));
    r.file_reader.identity += 1 << 32;
    assert_eq!(start(&mut r, 3), Some(Ok(())));
    r.file_reader.size -= 4096;
    assert_eq!(start(&mut r, 4), Some(Ok(())));
    hello(&mut r);
    for _ in 0..160 { work(&mut r); }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.source_owners.len(), 3); // 1+2 share; 3+4 must not
        assert_eq!(e.source_maps.len(), 4);
        let first = e.source_map_details.iter().find(|entry| entry.0 == 1).unwrap();
        let second = e.source_map_details.iter().find(|entry| entry.0 == 2).unwrap();
        assert_eq!((first.1, first.2), (SIZE.next_multiple_of(4096), 1));
        assert_eq!((second.1, second.2), (128 * 1024 * 1024, 5));
        assert_eq!(first.3, second.3);
        assert_eq!(e.source_releases.len(), 3);
        assert!(e.returned.iter().all(|&value| value > 0));
    });
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn worker_failure_releases_shared_sources_once_and_reused_arena_slots_are_fresh() {
    let mut r = cohort(4);
    work(&mut r);
    r.monotonic_ticks = 5010;
    EFFECTS.with_borrow_mut(|e| e.worker_dead = true);
    for _ in 0..64 { deferred_mmap::advance_health(&mut r); }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.source_steps.len(), 1);
        assert_eq!(e.source_releases.len(), 1);
        assert_eq!(e.returned, [-5; 4]); assert_eq!(e.closed.len(), 4);
    });
    // Ordinary completion reuses its empty row without retaining a stale user.
    let mut r = cohort(2);
    for _ in 0..55 { work(&mut r); }
    r.file_reader.identity += 1 << 32;
    assert_eq!(start(&mut r, 1), Some(Ok(())));
    for _ in 0..55 { work(&mut r); }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.source_owners.len(), 2);
        assert_eq!(e.source_steps.len(), 98);
        assert_eq!(e.source_releases.len(), 2);
        assert_eq!(e.source_maps, [1, 2, 1]);
    });
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn remaining_consumers_cancelling_after_the_first_alias_release_ready_ownership_once() {
    let mut r = cohort(3);
    EFFECTS.with_borrow_mut(|e| e.retain_source = true);
    for _ in 0..49 { work(&mut r); }
    for pid in 2..=3 { r.managed_process_mut(pid).unwrap().exited = true; }
    for _ in 0..5 { work(&mut r); }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.source_maps, [1]); assert_eq!(e.resumed, [101]);
        assert_eq!(e.source_steps.len(), 49);
        assert!(e.source_retained.is_empty());
        assert_eq!(e.source_releases.len(), 1); assert_eq!(e.closed.len(), 3);
    });
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn changed_content_for_all_consumers_never_publishes_even_a_completed_source() {
    let mut r = cohort(3);
    for _ in 0..16 { work(&mut r); }
    EFFECTS.with_borrow_mut(|e| {
        e.retain_source = true;
        for entry in &mut e.stat_overrides { entry.1 += 1 << 32; }
    });
    for _ in 0..55 { work(&mut r); }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.source_steps.len(), 49); assert_eq!(e.source_owners.len(), 1);
        assert!(e.source_maps.is_empty() && e.source_retained.is_empty());
        assert_eq!(e.returned, [-5; 3]); assert_eq!(e.source_releases.len(), 1);
    });
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn a_failed_cohort_does_not_poison_another_file_already_in_progress() {
    let mut r = cohort(2);
    r.file_reader.identity += 1 << 32;
    for pid in 3..=4 {
        r.managed.push(Process { pid, pcb: 100 + pid, vm_group: pid, mmap_waiting: false, exited: false });
        assert_eq!(start(&mut r, pid), Some(Ok(())));
    }
    work(&mut r);
    EFFECTS.with_borrow_mut(|e| e.fail_source = true);
    work(&mut r);
    EFFECTS.with_borrow_mut(|e| e.fail_source = false);
    for _ in 0..110 { work(&mut r); }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.source_owners.len(), 2); assert_eq!(e.source_steps.len(), 51);
        assert_eq!(e.source_releases.len(), 2); assert_eq!(e.source_maps, [3, 4]);
        assert_eq!(e.returned.iter().filter(|&&value| value == -5).count(), 2);
    });
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn arena_growth_preserves_indices_and_live_builder_progress_without_raw_pointers() {
    let mut r = cohort(1);
    work(&mut r);
    for pid in 2..=20 {
        r.managed.push(Process { pid, pcb: 100 + pid, vm_group: pid, mmap_waiting: false, exited: false });
        r.file_reader.identity = 1 << 32 | (72 + pid);
        assert_eq!(start(&mut r, pid), Some(Ok(())));
    }
    for _ in 0..1020 { work(&mut r); }
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.source_owners.len(), 20);
        assert_eq!(e.source_steps.len(), 20 * 49);
        assert_eq!(e.source_maps.len(), 20);
        assert_eq!(e.source_releases.len(), 20); assert_eq!(e.closed.len(), 20);
        assert!(e.returned.iter().all(|&value| value > 0));
    });
    assert!(r.managed.iter().all(|p| !p.mmap_waiting));
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn uncertain_early_reply_quarantines_the_next_extent_and_keeps_the_file_pin() {
    let mut runtime = actor_setup();
    work(&mut runtime);
    EFFECTS.with_borrow_mut(|e| e.fail_reply = true);
    let piece = actor_protocol::WINDOW_BYTES / 2;
    assert_eq!(actor_done(&mut runtime, ACTOR_PID, 1, piece), Some(state::ReplyAction::DropReply));
    assert_eq!(actor_done(&mut runtime, ACTOR_PID, 2, piece),
        Some(state::ReplyAction::Reply(OS_RESPONSE_FATAL, 0, 0)));
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.returned, [-(EIO as isize)]);
        assert!(e.closed.is_empty() && e.accepted_pieces.is_empty());
    });
}

#[test]
#[cfg(all(target_arch = "x86_64", feature = "large-readonly-cache"))]
fn failed_publication_waits_for_the_read_ahead_fence_before_closing() {
    let mut runtime = actor_setup();
    work(&mut runtime);
    EFFECTS.with_borrow_mut(|e| e.fail_source = true);
    let piece = actor_protocol::WINDOW_BYTES / 2;
    assert_eq!(actor_done(&mut runtime, ACTOR_PID, 1, piece), Some(state::ReplyAction::DropReply));
    EFFECTS.with_borrow(|e| assert!(e.closed.is_empty() && e.resumed.is_empty()));
    assert_eq!(actor_done(&mut runtime, ACTOR_PID, 2, piece),
        Some(state::ReplyAction::Reply(OS_RESPONSE_OK, 0, 0)));
    EFFECTS.with_borrow(|e| {
        assert_eq!(e.returned, [-(EIO as isize)]);
        assert_eq!(e.closed, [11]);
        assert!(e.source_maps.is_empty());
    });
}
