#![allow(dead_code, private_interfaces)]
extern crate alloc;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/drm/refresh.rs"]
mod drm_refresh;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/record_locks.rs"]
mod record_locks;
#[path = "linux-record-locks.rs"]
mod record_lock_tests;
extern crate self as a9n_abi;
extern crate self as nanami_client;
extern crate self as nanami_runtime;
#[path = "../../nanami/servers/apps/alter/shared/src/common/abi.rs"]
mod abi;

#[test]
fn vm_worker_does_not_replace_a_graphics_endpoint() {
    use abi::*;
    let mut live = std::collections::BTreeSet::new();
    // The VM worker can bind before either DRM node opens. Keep its
    // capability alive through display, render and audio initialization.
    for slot in [
        SLOT_VM_WORKER, SLOT_GPU_RING_WAKE, SLOT_AUDIO_SERVICE,
        SLOT_DISPLAY_SERVICE, SLOT_GPU_SERVICE,
    ].into_iter().chain(SLOT_GRAPHICS_WORKER_BASE..SLOT_GRAPHICS_WORKER_BASE + 4) {
        assert!((8..ALTER_MANAGED_PCB_SLOT_BASE).contains(&slot));
        // 20..=37 belong to service, notification and I/O worker ports.
        assert!(!(SLOT_SERVICE_PORT..=37).contains(&slot));
        assert!(live.insert(slot), "duplicate endpoint slot {slot}");
    }
}

thread_local! {
    static GPU_LAUNCHER: std::cell::Cell<usize> = const { std::cell::Cell::new(42) };
}

fn request_process_alive(pid: usize) -> Result<bool, RequestError> {
    Ok(pid == GPU_LAUNCHER.get())
}

pub const OS_PAGE_VIEW_VECTOR_MAX: usize = 17;
pub const OS_MAPPING_SHARE_PAGES_MAX: usize = nanami_uapi::os::OS_MAPPING_SHARE_PAGES_MAX;
pub const OS_MAPPING_RELEASE_PAGES_MAX: usize = nanami_uapi::os::OS_MAPPING_RELEASE_PAGES_MAX;
mod anonymous_fault {
    pub(super) fn private_range(runtime: &super::Runtime, pid: usize, base: usize, end: usize) -> bool {
        let mut cursor = base;
        while cursor < end {
            let Some(mapping) = runtime.mapping_at(pid, cursor) else { return false; };
            if !mapping.anonymous { return false; }
            cursor = end.min(mapping.base + mapping.size);
        }
        base < end
    }
}
pub fn request_process_mapping_protect_sparse(pid: usize, base: usize, bytes: usize, prot: usize)
    -> Result<(), RequestError> {
    request_process_mapping_protect(pid, base, bytes, prot)
}
thread_local! {
    static FILE_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FILES_GENERATION: std::cell::Cell<Word> = const { std::cell::Cell::new(0) };
    static PROTECT_TRACE: std::cell::RefCell<(Option<Vec<(Word, Word, Word, Word)>>, bool)> = const { std::cell::RefCell::new((None, false)) };
    static PROTECT_FAIL_AT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    static SHARED_CONSTRUCTOR: std::cell::Cell<(usize, bool)> = const { std::cell::Cell::new((0, false)) };
    static PROTECT_PARTIAL_FAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SHARE_TRACE: std::cell::RefCell<Option<(Vec<(Word, Word, Word)>, Option<usize>, bool)>> = const { std::cell::RefCell::new(None) };
    static SHARE_RW_SUPPORT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(Some(false)) };
    static SHARE_RW_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SHARE_RW_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SHARE_PAGES_SUPPORT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(Some(true)) };
    static SHARE_PAGES_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SHARE_SCALAR_RPCS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SHARE_PAGES_CALLS: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
    static SHARE_PAGES_LOST_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    static SHARE_PAGES_MALFORMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static RELEASE_PAGES_SUPPORT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(Some(true)) };
    static RELEASE_PAGES_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RELEASE_SCALAR_RPCS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RELEASE_PAGES_CALLS: std::cell::RefCell<Vec<(Word, Word, usize)>> = const { std::cell::RefCell::new(Vec::new()) };
    static RELEASE_PAGES_LOST_AFTER: std::cell::Cell<Option<(usize, usize)>> = const { std::cell::Cell::new(None) };
    static RELEASE_PAGES_MALFORMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static MEMFD_INIT_TRACE: std::cell::RefCell<Option<(Vec<(Word, Word, Word, Word, Word, Word)>, Option<usize>, bool)>> = const { std::cell::RefCell::new(None) };
    static MEMFD_ANONYMOUS_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MEMFD_RAW_WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static COPYOUT_FAIL_AT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    static COPYOUT_ATTEMPTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RAW_COPYOUT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static OWNED_COPYOUT_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FUTEX_DEADLINE_PROCESS_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FUTEX_ALLOCATIONS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    static MEMFD_CLEANUP_TRACE: std::cell::RefCell<Option<MemfdCleanupTrace>> = const { std::cell::RefCell::new(None) };
    static MEMFD_RETIRE_VECTORS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MEMFD_RETIRE_LOST_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    static MEMFD_RETIRE_BAD_MASK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static VM_GROUP_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MEMFD_SYNCS: std::cell::RefCell<(Vec<Word>, Option<usize>)> = const { std::cell::RefCell::new((Vec::new(), None)) };
    static SPARSE_RELEASE_TRACE: std::cell::RefCell<Option<(Vec<(Word, Word, Word)>, Option<usize>)>> = const { std::cell::RefCell::new(None) };
    static REMAP_FILE_SIZE: std::cell::Cell<Option<Word>> = const { std::cell::Cell::new(None) };
    static FILE_PAGE_READS: std::cell::RefCell<Option<Vec<Word>>> = const { std::cell::RefCell::new(None) };
    static KILLED_FILE_VMS: std::cell::RefCell<Vec<Word>> = const { std::cell::RefCell::new(Vec::new()) };
}
struct MemfdCleanupTrace {
    releases: Vec<Word>,
    unmaps: Vec<(Word, Word)>,
    closes: Vec<Word>,
    fail_release: Option<Word>,
    fail_unmap: Option<Word>,
    fail_close: bool,
}
struct CountedAllocator;
fn count_futex_allocation() {
    let _ = FUTEX_ALLOCATIONS.try_with(|count| {
        if let Some(value) = count.get() { count.set(Some(value + 1)); }
    });
}
unsafe impl std::alloc::GlobalAlloc for CountedAllocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let result = std::alloc::GlobalAlloc::alloc(&std::alloc::System, layout);
        if !result.is_null() { count_futex_allocation(); }
        result
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: std::alloc::Layout, bytes: usize) -> *mut u8 {
        let result = std::alloc::GlobalAlloc::realloc(&std::alloc::System, pointer, layout, bytes);
        if !result.is_null() { count_futex_allocation(); }
        result
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: std::alloc::Layout) {
        std::alloc::GlobalAlloc::dealloc(&std::alloc::System, pointer, layout);
    }
}
#[global_allocator]
static ALLOCATOR: CountedAllocator = CountedAllocator;
// Image selection/serial reporting is cross-built and exercised on KVM.
// This harness isolates wait semantics; the bounded model is tested separately.
#[cfg(feature = "wait-shape")]
mod wait_shape {
    use super::*;
    pub(super) fn note(_: &mut Runtime, _: Word, _: &ReadinessWait, _: u8,
        _: Option<u128>, _: Option<Word>, _: Word, _: bool, _: isize) {}
}
pub mod terminal {
    pub const TERMINAL_NOTIFICATION_INPUT: usize = 1 << 52;
}
pub mod net {
    pub const NET_NOTIFICATION_RX: usize = 1 << 20;
}
pub mod input {
    pub const INPUT_NOTIFICATION_IDENTIFIER: usize = 1 << 19;
}
pub mod vfs {
    pub use nanami_uapi::vfs::{watch, VFS_FLOCK_NOTIFICATION};
}
pub mod posix {
    pub fn posix_fstat(_: &Posix, fd: usize)
        -> Result<(usize, usize, usize, usize, usize), super::RequestError>
    {
        assert_eq!(fd, 77, "use the retained backing descriptor");
        super::REMAP_FILE_SIZE.take().map(|size| (1, size, 1, 0, 0))
            .ok_or(super::RequestError::Transport)
    }
    pub fn posix_fsync(_: &Posix, fd: usize) -> Result<(), super::RequestError> {
        super::MEMFD_SYNCS.with(|trace| {
            let mut trace = trace.borrow_mut();
            trace.0.push(fd);
            if trace.1 == Some(trace.0.len()) { Err(super::RequestError::Transport) } else { Ok(()) }
        })
    }
    #[derive(Default)]
    pub struct Posix;
    impl Posix { pub fn take_lock_change(&self) -> bool { false } }
    pub fn posix_dup(_: &Posix, _: usize) -> Result<usize, super::RequestError> {
        if super::FILE_PAGE_READS.with(|reads| reads.borrow().is_some()) {
            Ok(77)
        } else {
            Err(super::RequestError::Transport)
        }
    }
    pub fn posix_close_description(ctx: &Posix, fd: usize) -> Result<Option<usize>, super::RequestError> {
        posix_close(ctx, fd).map(|_| Some(fd))
    }
    pub fn posix_close(_: &Posix, fd: usize) -> Result<(), super::RequestError> {
        let fail = super::MEMFD_CLEANUP_TRACE.with(|trace| {
            let mut trace = trace.borrow_mut();
            if let Some(trace) = trace.as_mut() { trace.closes.push(fd); trace.fail_close } else { false }
        });
        if fail { Err(super::RequestError::Transport) } else { Ok(()) }
    }
    pub fn posix_map_read_page(_: &Posix, _: usize, offset: usize) -> Result<usize, super::RequestError> {
        super::FILE_PAGE_READS.with(|reads| {
            let mut reads = reads.borrow_mut();
            let reads = reads.as_mut().ok_or(super::RequestError::Transport)?;
            assert!(reads.len() < 16, "mapping must not eagerly load the whole file");
            reads.push(offset);
            super::request_memory_create(super::LINUX_PAGE_SIZE)
        })
    }
    pub fn posix_map_write_page(port: &Posix, fd: usize, offset: usize, _size: usize) -> Result<usize, super::RequestError> {
        posix_map_read_page(port, fd, offset)
    }
    pub fn posix_unmap_read_page(_: &Posix, fd: usize, offset: usize) -> Result<(), super::RequestError> {
        let fail = super::MEMFD_CLEANUP_TRACE.with(|trace| {
            let mut trace = trace.borrow_mut();
            if let Some(trace) = trace.as_mut() { trace.unmaps.push((fd, offset)); trace.fail_unmap == Some(offset) } else { false }
        });
        if fail { Err(super::RequestError::Transport) } else { Ok(()) }
    }
}
const SYS_FLOCK: Word = 73;
const SYS_IO_URING_ENTER: Word = 426;
mod flock {
    use super::*;
    pub(super) fn lock(_: &mut Runtime, _: Word, _: Word, _: Word) -> Result<Word, i32> {
        Err(EAGAIN)
    }
}
// This harness isolates generic readiness. The actual PTY line discipline is
// tested in linux-pty; complete syscall integration runs in the QEMU fixture.
mod pty {
    use super::*;
    pub(super) fn readiness(runtime: &Runtime, _: LinuxFile) -> Result<i16, i32> {
        runtime.pty_observed_deadline.set(
            runtime.managed[0]
                .readiness_wait
                .as_ref()
                .and_then(|wait| wait.deadline),
        );
        Ok(0)
    }
    pub(super) fn update_deadline(runtime: &Runtime, _: Word, wait: &mut ReadinessWait) {
        if let Some(deadline) = runtime.pty_deadline_override {
            wait.deadline = deadline;
        }
    }
    pub(super) fn retry(
        _: &mut Runtime,
        _: Word,
        _: LinuxSyscallContext,
    ) -> Option<Result<Word, i32>> {
        None
    }
}
// The window-local console codecs are tested separately in linux-console.
mod console {
    use super::*;
    pub(super) fn device(_: LinuxFile) -> Option<()> {
        None
    }
    pub(super) fn ready(_: &Runtime, _: LinuxFile) -> bool {
        false
    }
    pub(super) fn writable(_: &Runtime, _: LinuxFile) -> bool {
        false
    }
}
#[path = "linux-uring.rs"]
mod uring_tests;
use uring_tests::*;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/io_uring.rs"]
mod io_uring;
pub use std::println;
type Word = usize;
thread_local! {
    static CLOSE_TERMINAL_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static CLOSE_RIGHTS_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static HELD_UNIX_FILES: std::cell::RefCell<Vec<LinuxFile>> = const { std::cell::RefCell::new(Vec::new()) };
}
struct UnixSocketMock {
    edge_interests: Vec<(Word, u16)>,
}
impl UnixSocketMock {
    fn references(&self, file: LinuxFile) -> bool {
        CLOSE_RIGHTS_LOOKUPS.with(|count| count.set(count.get() + 1));
        HELD_UNIX_FILES.with(|files| files.borrow().iter().any(|held| eventfd::same_file(*held, file)))
    }
}
mod unix {
    use super::*;
    pub(super) fn file(resource: Word, flags: Word) -> LinuxFile {
        LinuxFile { kind: LinuxFileKind::SocketUnix, resource, flags, ..LinuxFile::EMPTY }
    }
    pub(super) fn collect(runtime: &mut Runtime) {
        runtime.unix_collections += 1;
    }
    pub(super) fn retry_file(
        runtime: &mut Runtime, _: Word, _: LinuxSyscallContext, file: LinuxFile,
    ) -> Option<Result<Word, i32>> {
        runtime.unix_retries.push(file.resource);
        Some(runtime.io_result)
    }
    pub(super) fn note_edge_interest(r: &mut Runtime, id: Word, events: u16) {
        r.unix_sockets.edge_interests.push((id, events));
    }
    pub(super) fn supports_edge(_: &Runtime, file: LinuxFile) -> bool {
        file.kind == LinuxFileKind::SocketUnix
    }
    pub(super) fn retry(
        _: &mut Runtime,
        _: Word,
        _: LinuxSyscallContext,
    ) -> Option<Result<Word, i32>> {
        None
    }
    pub(super) fn readiness(runtime: &Runtime, id: Word) -> Result<i16, i32> {
        runtime.unix_queries.set(runtime.unix_queries.get() + 1);
        Ok(runtime.unix_ready_by_id.get(&id).copied().unwrap_or(runtime.unix_ready))
    }
}
const EFAULT: i32 = 14;
const EINVAL: i32 = 22;
const EBADF: i32 = 9;
const ESRCH: i32 = 3;
const EIO: i32 = 5;
const EAGAIN: i32 = 11;
const SYS_READ: usize = 0;
const SYS_WRITE: usize = 1;
const SYS_READV: usize = 19;
const SYS_WRITEV: usize = 20;
const LINUX_O_NONBLOCK: usize = 0x800;
const LINUX_O_APPEND: usize = 0x400;
const LINUX_O_RDWR: usize = 2;
const LINUX_O_ACCMODE: usize = 3;
const LINUX_O_RDONLY: usize = 0;
const EOPNOTSUPP: i32 = 95;
const LINUX_FD_MAX: usize = 256;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/pipe_limits.rs"]
mod pipe_limits;
use pipe_limits::LINUX_PIPE_BYTES;
const LINUX_POLLFD_BYTES: usize = 8;
const LINUX_POLLFD_MAX: usize = 2048;
const LINUX_POLLIN: i16 = 1;
const LINUX_POLLPRI: i16 = 2;
const LINUX_POLLOUT: i16 = 4;
const LINUX_POLLERR: i16 = 8;
const LINUX_POLLHUP: i16 = 16;
const LINUX_POLLNVAL: i16 = 32;
const LINUX_POLLRDNORM: i16 = 64;
const LINUX_POLLWRNORM: i16 = 256;
const LINUX_POLLRDHUP: i16 = 8192;
const SYS_IOCTL: usize = 16;
const ALTER_FB_PRESENT_HZ: usize = 60;
const SYS_POLL: usize = 7;
const SYS_SELECT: usize = 23;
const SYS_PPOLL: usize = 271;
const SYS_PSELECT6: usize = 270;
const SYS_EPOLL_WAIT: usize = 232;
const SYS_EPOLL_PWAIT: usize = 281;
const SYS_EPOLL_CTL: usize = 233;
const TEST_EVENT_BYTES: usize = if cfg!(target_arch = "x86_64") { 12 } else { 16 };
const LINUX_O_CLOEXEC: usize = 0x80000;
const LINUX_FD_CLOEXEC: usize = 1;
const EMFILE: i32 = 24;
const ENOMEM: i32 = 12;
const ENOSPC: i32 = 28;
const ENOENT: i32 = 2;
const EEXIST: i32 = 17;
const EPERM: i32 = 1;
const ENOSYS: i32 = 38;
const ETIMEDOUT: i32 = 110;
const SYS_FUTEX: Word = 202;
const EBUSY: i32 = 16;
const EACCES: i32 = 13;
const LINUX_PAGE_SIZE: Word = 4096;
const LINUX_PROT_NONE: Word = 0;
const LINUX_PROT_READ: Word = 1;
const LINUX_PROT_WRITE: Word = 2;
const LINUX_PROT_EXEC: Word = 4;
const LINUX_MAP_FIXED: Word = 16;
const LINUX_MAP_ANONYMOUS: Word = 32;
const LINUX_MREMAP_MAYMOVE: Word = 1;
const LINUX_MREMAP_FIXED: Word = 2;
const ALTER_PROCESS_MAPPING_MAX: usize = 128;

#[derive(Clone, Copy)]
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
impl Default for MappingTable {
    fn default() -> Self {
        Self::EMPTY
    }
}

#[derive(Default, Clone, Copy)]
struct LinuxSyscallContext {
    number: Word,
    args: [Word; 6],
}
#[derive(Debug, PartialEq, Clone, Copy)]
enum EmulationAction {
    Return(isize),
    Park,
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/readiness.rs"]
pub mod readiness_state;
pub mod state {
    pub(crate) use crate::ManagedProcess;
    pub use crate::poll_objects;
    pub use crate::pipe_limits::pipe_target;
    pub use crate::readiness_state as readiness;
    pub use crate::task_sync;
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/tcp_receive.rs"]
mod tcp_receive;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/id_slots.rs"]
mod id_slots;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/poll_objects.rs"]
pub mod poll_objects;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/process_index.rs"]
mod process_index;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/task_sync.rs"]
pub mod task_sync;
use readiness_state::*;
#[derive(Clone, Copy, PartialEq)]
enum LinuxFileKind {
    Audio,
    PtyMaster,
    PtySlave,
    SocketUnix,
    Terminal,
    Posix,
    PipeRead,
    PipeWrite,
    SocketUdp,
    SocketTcp,
    SocketTcpListener,
    SocketIcmp,
    SocketNetlink,
    VirtualDirectory,
    VirtualFile,
    EvdevKeyboard,
    EvdevMouse,
    Framebuffer,
    Drm,
    DmaBuf,
    DrmSync,
    DrmFence,
    Empty,
    EventFd,
    Inotify,
    PidFd,
    TimerFd,
    SignalFd,
    MemoryFile,
    Epoll,
    IoUring,
}
#[derive(Clone, Copy)]
struct LinuxFile {
    flags: Word,
    kind: LinuxFileKind,
    posix_fd: Word,
    resource: Word,
    peer_port: u16,
}
impl LinuxFile {
    const EMPTY: Self = Self {
        kind: LinuxFileKind::Empty,
        flags: 0,
        posix_fd: 0,
        resource: 0,
        peer_port: 0,
    };
}
#[derive(Default)]
struct Pipe {
    len: usize,
    readers: usize,
    writers: usize,
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/pid_namespace.rs"]
mod pid_model;
#[derive(Default)]
struct Root { pid_namespace: pid_model::PidNamespace }
#[derive(Default)]
struct Process {
    owner_pid: Word,
    rootfs: Root,
    vm_group: Word,
    signal_waiting: bool,
    signal_context: LinuxSyscallContext,
    mappings: MappingTable,
    signals: Option<signal_state::Signals>,
    pid: Word,
    pcb: Word,
    personality: Word,
    exited: bool,
    readiness_wait: Option<ReadinessWait>,
    files: Vec<LinuxFile>,
    terminal_id: Word,
}
type ManagedProcess = Process;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/mappings.rs"]
mod mappings;
#[path = "../../nanami/servers/apps/alter/shared/src/common/signals.rs"]
pub mod signal_state;
mod posix_timers {
    pub fn refresh_pending(_: &mut super::Runtime, _: usize) {}
}
#[cfg(feature = "syscall-scope")]
#[path = "linux-scope-host.rs"]
mod scope_host;
mod common {
    #[cfg(feature = "syscall-scope")]
    pub(crate) use crate::scope_host::{scope_mmap, scope_shared};
    pub use crate::signal_state as signals;
}

#[test]
fn signalfd_encodes_posix_timer_id_overrun_and_full_width_sigval() {
    let mut info = signal_state::Info::new(32, -2, 0);
    info.bytes[16..20].copy_from_slice(&17i32.to_le_bytes());
    info.bytes[20..24].copy_from_slice(&19i32.to_le_bytes());
    info.bytes[24..32].copy_from_slice(&0x1234567887654321u64.to_le_bytes());
    let record = fd_events::signal_record(info);
    assert_eq!(&record[24..28], &17u32.to_le_bytes());
    assert_eq!(&record[32..36], &19u32.to_le_bytes());
    assert_eq!(&record[44..48], &0x87654321u32.to_le_bytes());
    assert_eq!(&record[48..56], &0x1234567887654321u64.to_le_bytes());
    assert_eq!(&record[12..20], &[0; 8]);
}
impl Process {
    fn write_wait_result(&mut self, context: LinuxSyscallContext, value: isize) -> Result<(), ()> {
        process::write_personality_syscall_return(self.pcb, context, value, self.personality)
    }
    fn signals(&self) -> Option<&signal_state::Signals> {
        self.signals.as_ref()
    }
    fn signals_mut(&mut self) -> &mut signal_state::Signals {
        self.signals.get_or_insert_with(signal_state::Signals::new)
    }
    fn signal_stopped(&self) -> bool {
        self.signals().is_some_and(|signals| signals.stopped)
    }
}
struct Runtime {
    #[cfg(feature = "syscall-scope")]
    syscall_scope: scope_host::scope_controller::Controller,
    #[cfg(feature = "syscall-scope")]
    scope_tick: std::cell::Cell<u64>,
    graphics: [TestSession; 1],
    install_wait_on_pump: Option<(Word, ReadinessWait)>,
    mapping_share_pages_supported: std::cell::Cell<Option<bool>>,
    mapping_share_rw_pages_supported: std::cell::Cell<Option<bool>>,
    mapping_release_pages_supported: std::cell::Cell<Option<bool>>,
    tcp_receive: tcp_receive::TcpReceive,
    posix: posix::Posix,
    tasks: task_sync::Tasks,
    unix_sockets: UnixSocketMock,
    io_calls: usize,
    drain_pipe_on_read: bool,
    io_result: Result<Word, i32>,
    posix_scratch: Word,
    scratch: Box<[u8]>,
    files: Vec<LinuxFile>,
    pipe: Pipe,
    pumps: usize,
    reads: usize,
    writes: usize,
    clocks: usize,
    arms: Vec<Option<Word>>,
    clock_deadline: Option<Word>,
    key_ready: bool,
    mouse_ready: bool,
    terminal_ready: bool,
    network_ready: i16,
    network_queries: usize,
    last_network_id: Word,
    managed: Vec<Process>,
    monotonic_ticks: Word,
    monotonic_tick_hz: Word,
    readiness_changes: Word,
    pipe_wake_targets: Word,
    record_locks: record_locks::Table,
    readiness_waiters: readiness_state::WaiterSlots,
    unix_wake_targets: UnixWakeTargets,
    clock_error: bool,
    alarm_error: bool,
    realtime_anchor: Option<(Word, Word)>,
    copy_error: bool,
    posix_scratch_size: Word,
    poll_objects: poll_objects::Objects,
    memfd_batch: std::cell::RefCell<(Result<bool, RequestError>, Vec<usize>)>,
    pty_deadline_override: Option<Option<Word>>,
    pty_observed_deadline: std::cell::Cell<Option<Word>>,
    unix_ready: i16,
    unix_ready_by_id: std::collections::BTreeMap<Word, i16>,
    unix_queries: std::cell::Cell<usize>,
    pipe_queries: std::cell::Cell<usize>,
    unix_retries: Vec<Word>,
    unix_collections: usize,
    futex_handoff: Option<(Word, Word)>,
}
impl Runtime {
    fn resume_guest(&mut self, _: usize, pcb: usize) -> Result<(), ()> {
        a9n_abi::arch::process_control_block::resume(pcb).map_err(|_| ())
    }
    fn resume_guest_by(&mut self, pid: Word, pcb: Word, waker: Option<Word>) -> Result<(), ()> {
        self.resume_guest(pid, pcb)?;
        self.futex_handoff = waker.map(|from| (from, pid));
        Ok(())
    }
    fn file_io_mapping_changed(&mut self, _: Word, _: Word, _: Word, _: Word) {}

    fn create_memfd_pages(&self, pages: &mut [Word]) -> Result<bool, RequestError> {
        let (availability, batches) = &mut *self.memfd_batch.borrow_mut();
        batches.push(pages.len());
        if !(*availability)? {
            return Ok(false);
        }
        for page in pages {
            *page = request_memory_create(LINUX_PAGE_SIZE)?;
        }
        Ok(true)
    }

    fn nofile_limit(&self, _: Word) -> Word { LINUX_POLLFD_MAX }
    fn managed_slot(&self, pid: Word) -> Option<usize> {
        self.managed.iter().position(|process| process.pid == pid)
    }
    fn files_generation(&self, _: Word) -> Word {
        FILES_GENERATION.with(std::cell::Cell::get)
    }
    fn vm_group(&self, pid: Word) -> Word {
        VM_GROUP_QUERIES.with(|count| count.set(count.get() + 1));
        self.managed_process(pid).map_or(pid, |process| {
            if process.vm_group == 0 {
                pid
            } else {
                process.vm_group
            }
        })
    }
    fn park_signal_waiter(&mut self, pid: Word, _: Word, context: LinuxSyscallContext) -> bool {
        let Some(process) = self.managed_process_mut(pid) else {
            return false;
        };
        process.signal_waiting = true;
        process.signal_context = context;
        true
    }
    fn managed_process(&self, pid: Word) -> Option<&Process> {
        FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.set(count.get() + 1));
        self.managed.iter().find(|process| process.pid == pid)
    }
    fn is_signal_stopped(&self, pid: Word) -> bool {
        self.managed_process(pid)
            .is_some_and(Process::signal_stopped)
    }
    fn linux_file(&self, _: Word, fd: Word) -> Option<LinuxFile> {
        FILE_LOOKUPS.with(|count| count.set(count.get() + 1));
        self.files
            .get(fd)
            .copied()
            .filter(|file| file.kind != LinuxFileKind::Empty)
    }
    fn linux_files_at(&self, index: usize) -> Option<(&[LinuxFile], Word)> {
        self.managed.get(index).filter(|process| process.pid != 0)?;
        Some((&self.files, self.files_generation(0)))
    }
    fn terminal_id(&self, pid: Word) -> Option<Word> {
        CLOSE_TERMINAL_LOOKUPS.with(|count| count.set(count.get() + 1));
        self.managed
            .iter()
            .find(|process| process.pid == pid)
            .map(|process| process.terminal_id)
    }
    fn allocate_linux_file(&mut self, pid: Word, file: LinuxFile, _: Word) -> Option<Word> {
        let index = self
            .files
            .iter()
            .position(|file| file.kind == LinuxFileKind::Empty)
            .unwrap_or(self.files.len());
        if index >= LINUX_FD_MAX {
            return None;
        }
        if index >= self.files.len() {
            self.files.resize(index + 1, LinuxFile::EMPTY);
        }
        self.files[index] = file;
        let process = self.managed_process_mut(pid)?;
        if index >= process.files.len() {
            process.files.resize(index + 1, LinuxFile::EMPTY);
        }
        process.files[index] = file;
        Some(index)
    }
    fn pipe(&self, _: Word) -> Option<&Pipe> {
        self.pipe_queries.set(self.pipe_queries.get() + 1);
        Some(&self.pipe)
    }
    fn managed_process_mut(&mut self, pid: Word) -> Option<&mut Process> {
        self.managed.iter_mut().find(|process| process.pid == pid)
    }
}
fn pump_input_events(r: &mut Runtime) {
    r.pumps += 1;
    if let Some((pid, wait)) = r.install_wait_on_pump.take() {
        assert!(r.park_readiness_wait(pid, wait));
    }
}
fn keyboard_event_ready(r: &Runtime, _: Word) -> bool {
    r.key_ready
}
fn mouse_event_ready(r: &Runtime, _: Word) -> bool {
    r.mouse_ready
}
fn terminal_readable(r: &mut Runtime, _: Word) -> Result<bool, i32> {
    r.scratch.fill(0xcd); // Services may overwrite scratch while checking readiness.
    Ok(r.terminal_ready)
}
fn socket_readiness(r: &mut Runtime, _: Word, _: Word, file: LinuxFile) -> Result<i16, i32> {
    r.last_network_id = file.posix_fd;
    r.network_queries += 1;
    Ok(r.network_ready)
}
fn read_target_memory(r: &mut Runtime, pid: Word, ptr: Word, bytes: Word) -> Result<(), i32> {
    if ptr == 0 && bytes != 0 {
        return Err(EFAULT);
    }
    r.reads += usize::from(bytes != 0);
    if bytes != 0 {
        unsafe {
            let source = alias_pointer(pid, ptr, bytes).unwrap_or(ptr);
            std::ptr::copy_nonoverlapping(source as *const u8, r.posix_scratch as *mut u8, bytes);
        }
    }
    Ok(())
}
fn write_target_memory(r: &mut Runtime, _: Word, ptr: Word, bytes: Word) -> Result<(), i32> {
    if r.copy_error || (ptr == 0 && bytes != 0) {
        return Err(EFAULT);
    }
    r.writes += usize::from(bytes != 0);
    if bytes != 0 {
        unsafe {
            std::ptr::copy_nonoverlapping(r.posix_scratch as *const u8, ptr as *mut u8, bytes);
        }
    }
    Ok(())
}
fn copyout_owned(r: &mut Runtime, _: Word, ptr: Word, source: &[u8]) -> Result<(), i32> {
    OWNED_COPYOUT_CALLS.with(|count|count.set(count.get()+1));
    if injected_copyout_failure() { return Err(EFAULT); }
    if r.copy_error || (ptr == 0 && !source.is_empty()) { return Err(EFAULT); }
    r.writes += usize::from(!source.is_empty());
    if !source.is_empty() {
        unsafe { core::ptr::copy_nonoverlapping(source.as_ptr(),ptr as *mut u8,source.len()); }
    }
    Ok(())
}
mod guest_memory {
    use super::*;
    pub(super) fn copyin_owned(r: &mut Runtime, pid: Word, ptr: Word, dst: &mut [core::mem::MaybeUninit<u8>]) -> Result<(), i32> {
        let saved = core::mem::replace(&mut r.posix_scratch, dst.as_mut_ptr() as Word);
        let result = read_target_memory(r, pid, ptr, dst.len());
        r.posix_scratch = saved;
        result
    }
    pub(super) fn copyout_owned_many<const N: usize>(r: &mut Runtime, pid: Word, fields: &[(Word, &[u8]); N]) -> Result<(), i32> {
        SELECT_BATCH_CALLS.with(|n| n.set(n.get() + 1));
        for &(ptr, bytes) in fields { copyout_owned(r, pid, ptr, bytes)?; }
        Ok(())
    }
}
mod private_memory {
    pub(super) fn with_vm_quiescence<T>(_: &super::Runtime, _: usize,
        operation: impl FnOnce() -> Result<T, i32>) -> Result<T, i32> {
        let fail = super::SHARED_CONSTRUCTOR.with(|state| {
            let (calls, fail) = state.get(); state.set((calls + 1, fail)); fail
        });
        if fail { return Err(super::EIO); }
        operation()
    }
    pub(super) fn with_private_write<T>(_: &super::Runtime, _: usize, _: usize, _: usize,
        operation: impl FnOnce() -> Result<T, i32>) -> Result<T, i32> { operation() }
}
thread_local! {
    static SELECT_BATCH_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
unsafe fn write_u64(p: Word, v: Word) {
    (p as *mut u64).write_unaligned(v as u64);
}
fn refresh_clock(r: &mut Runtime) -> Result<(), i32> {
    r.clocks += 1;
    if r.clock_error {
        Err(EIO)
    } else {
        Ok(())
    }
}
fn arm_clock_timer(r: &mut Runtime) -> Result<(), i32> {
    let live = |i: usize| {
        let p = &r.managed[i];
        let end = p.readiness_wait.as_ref()?.deadline?;
        (p.pid != 0 && !p.exited && !p.signal_stopped()).then_some(end)
    };
    let timeout = r.readiness_waiters.next_deadline(r.managed.len(), live);
    assert_eq!(timeout, (0..r.managed.len()).filter_map(live).min());
    r.arms.push(
        timeout.into_iter()
            .chain(r.poll_objects.timer_deadline())
            .chain(r.poll_objects.render_release_deadline)
            .chain(futex::next_deadline(r))
            .min(),
    );
    if r.alarm_error {
        Err(EIO)
    } else {
        r.clock_deadline = *r.arms.last().unwrap();
        Ok(())
    }
}
fn record_syscall_result(_: &mut Runtime, _: Word, _: Word, _: isize) {}
thread_local! { static RETURNS: std::cell::RefCell<Vec<(Word,isize)>> = const { std::cell::RefCell::new(Vec::new()) }; }
mod process {
    use super::*;
    pub type HardwareContext = [usize; 35];
    pub fn write_personality_syscall_return(
        pcb: Word,
        _: LinuxSyscallContext,
        value: isize,
        _: Word,
    ) -> Result<(), ()> {
        RETURNS.with(|values| values.borrow_mut().push((pcb, value)));
        Ok(())
    }
}
pub mod arch {
    pub mod process_control_block {
        pub fn resume(_: usize) -> Result<(), ()> {
            Ok(())
        }
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/readiness.rs"]
mod readiness;
mod alsa {
    use super::*;
    pub(super) fn references_memory(_: &Runtime, _: Word) -> bool { false }
    pub(super) fn readiness(_: &mut Runtime, _: LinuxFile) -> Result<i16, i32> { unreachable!() }
    pub(super) fn retry(_: &mut Runtime, _: Word, _: &ReadinessWait) -> Option<Result<Word, i32>> { None }
}
mod drm {
    pub(super) fn drain_commits(_: &mut super::Runtime) {
        panic!("use the linux-drm suite for the actual display transfer");
    }
    pub(super) fn resume_display(_: &mut super::Runtime, _: usize, _: super::poll_objects::drm::DisplayCommit) -> Result<(), i32> {
        panic!("use the linux-drm suite for the actual display transfer");
    }
    pub(super) fn ready(runtime: &super::Runtime, id: usize) -> bool {
        matches!(runtime.poll_objects.get(id), Some(super::poll_objects::Object::Drm(device)) if !device.events.is_empty())
    }
}
mod inotify {
    use super::*;
    pub(super) fn ready(runtime: &mut Runtime, id: Word) -> bool {
        matches!(runtime.poll_objects.get(id), Some(poll_objects::Object::Inotify(value)) if !value.events.is_empty())
    }
    pub(super) fn drain(_: &mut Runtime) {}
}
mod pidfd {
    use super::*;
    pub(super) fn readiness(runtime: &mut Runtime, file: LinuxFile) -> Result<i16, i32> {
        match runtime.poll_objects.get(file.resource) {
            Some(poll_objects::Object::PidFd(value)) => Ok(if value.exited { LINUX_POLLIN } else { 0 }),
            _ => Err(EBADF),
        }
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/poll_set.rs"]
mod poll_set;
use poll_set::*;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/poll_timeout.rs"]
mod poll_timeout;
use poll_timeout::*;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/poll_wait.rs"]
mod poll_wait;
use poll_wait::*;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/epoll.rs"]
mod epoll;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/eventfd.rs"]
mod eventfd;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/fd_events.rs"]
mod fd_events;
mod realtime {
    use super::*;
    pub(super) fn realtime(runtime: &mut Runtime) -> Result<(Word, Word), i32> {
        Ok(runtime.realtime_anchor.unwrap_or((0, 0)))
    }
}
fn read_shm_u64(runtime: &Runtime, offset: Word) -> Word {
    unsafe { ((runtime.posix_scratch + offset) as *const Word).read_unaligned() }
}
fn write_guest_u64(runtime: &mut Runtime, pid: Word, ptr: Word, value: Word) -> Result<(), i32> {
    unsafe {
        write_u64(runtime.posix_scratch, value);
    }
    write_target_memory(runtime, pid, ptr, 8)
}
fn write_target_memory_from(
    _: &Runtime,
    pid: Word,
    destination: Word,
    source: Word,
    bytes: Word,
) -> Result<(), i32> {
    MEMFD_RAW_WRITES.with(|c| c.set(c.get() + 1));
    if destination == 0 {
        return Err(EFAULT);
    }
    let destination = alias_pointer(pid, destination, bytes).unwrap_or(destination);
    unsafe {
        std::ptr::copy_nonoverlapping(source as *const u8, destination as *mut u8, bytes);
    }
    Ok(())
}
fn copyout_from(
    runtime: &Runtime,
    pid: Word,
    destination: Word,
    source: Word,
    bytes: Word,
) -> Result<(), i32> {
    RAW_COPYOUT_CALLS.with(|count|count.set(count.get()+1));
    if injected_copyout_failure() { return Err(EFAULT); }
    write_target_memory_from(runtime, pid, destination, source, bytes)
}
fn injected_copyout_failure() -> bool {
    let index=COPYOUT_ATTEMPTS.with(|count|count.replace(count.get()+1));
    COPYOUT_FAIL_AT.with(|at|at.get()==Some(index))
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/futex.rs"]
mod futex;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/backend_dup.rs"]
mod descriptors;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/memfd.rs"]
mod memfd;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/dma_buf.rs"]
mod dma_buf;
const ENOTTY: i32 = 25;
fn close_linux_fd(r: &mut Runtime, pid: Word, fd: Word) -> Result<(), i32> {
    let file = r.linux_file(pid, fd).ok_or(EBADF)?;
    r.files[fd] = LinuxFile::EMPTY;
    r.managed[0].files[fd] = LinuxFile::EMPTY;
    eventfd::release(r, file);
    Ok(())
}
fn copyin_bytes(r: &Runtime, _: Word, ptr: Word, dst: &mut [u8]) -> Result<(), i32> {
    if r.copy_error || ptr == 0 { return Err(EFAULT); }
    unsafe { std::ptr::copy_nonoverlapping(ptr as *const u8, dst.as_mut_ptr(), dst.len()); }
    Ok(())
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/drm_sync.rs"]
mod drm_sync;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/memory_sync.rs"]
mod memory_sync;
#[path = "linux-file-page-ranges.rs"]
mod file_page_range_tests;
#[path = "shared-inherit-tests.rs"]
mod shared_inherit_tests;
#[path = "shared-release-tests.rs"]
mod shared_release_tests;
#[path = "baseline-private-protect.rs"]
mod baseline_private_protect;
mod guest_views {
    pub(super) fn invalidate(_: &super::Runtime, _: usize) {}
    pub(super) fn invalidate_range(_: &super::Runtime, _: usize, _: usize, _: usize) {}
}
fn record_action_result(_: &mut Runtime, _: Word, _: Word, _: EmulationAction) {}
fn read_shm_u32(runtime: &Runtime, offset: Word) -> u32 {
    unsafe { ((runtime.posix_scratch + offset) as *const u32).read_unaligned() }
}
fn write_guest_u32(_: &mut Runtime, pid: Word, ptr: Word, value: u32) -> Result<(), i32> {
    let destination = alias_pointer(pid, ptr, 4).unwrap_or(ptr);
    if destination == 0 {
        return Err(EFAULT);
    }
    unsafe {
        (destination as *mut u32).write_unaligned(value);
    }
    Ok(())
}
mod clocks {
    use super::*;
    pub(super) fn sleep_deadline(
        runtime: &mut Runtime,
        pid: Word,
        ptr: Word,
        _: Word,
        absolute: bool,
    ) -> Result<Option<Word>, i32> {
        read_target_memory(runtime, pid, ptr, 16)?;
        let seconds = read_shm_u64(runtime, 0);
        let nanos = read_shm_u64(runtime, 8);
        if nanos >= 1_000_000_000 {
            return Err(EINVAL);
        }
        let ticks = seconds * runtime.monotonic_tick_hz
            + (nanos * runtime.monotonic_tick_hz).div_ceil(1_000_000_000);
        Ok(Some(if absolute {
            ticks
        } else {
            runtime.monotonic_ticks + ticks
        }))
    }
}
fn alias_pointer(pid: Word, pointer: Word, bytes: Word) -> Option<Word> {
    ALIASES.with(|aliases| {
        aliases
            .borrow()
            .iter()
            .find_map(|(&(owner, base), (ram, _))| {
                if owner == pid
                    && pointer >= base
                    && pointer
                        .checked_add(bytes)
                        .is_some_and(|end| end <= base + ram.len())
                {
                    Some(ram.as_ptr() as Word + pointer - base)
                } else {
                    None
                }
            })
    })
}
type Ram = std::rc::Rc<Box<[u8]>>;
thread_local! {
    static MEMORY_CREATE_FAIL_AFTER: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    static OWNED: std::cell::RefCell<std::collections::BTreeMap<Word, Ram>> = const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
    static ALIASES: std::cell::RefCell<std::collections::BTreeMap<(Word, Word), (Ram, Word)>> = const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}
pub use nanami_uapi::RequestError;
pub fn request_process_kill(pid: Word, _: Word) -> Result<(), RequestError> {
    KILLED_FILE_VMS.with(|killed| killed.borrow_mut().push(pid));
    Ok(())
}
fn map_request_error(_: RequestError) -> i32 {
    EIO
}
pub fn request_memory_create(bytes: Word) -> Result<Word, RequestError> {
    let fail = MEMORY_CREATE_FAIL_AFTER.with(|after| match after.get() {
        Some(0) => true,
        Some(remaining) => { after.set(Some(remaining - 1)); false },
        None => false,
    });
    if fail { return Err(RequestError::Transport); }
    let ram = std::rc::Rc::new(vec![0u8; bytes].into_boxed_slice());
    let address = ram.as_ptr() as Word;
    OWNED.with(|owned| owned.borrow_mut().insert(address, ram));
    Ok(address)
}

pub fn request_process_memory_compare_exchange_u32(
    pid: Word,
    address: Word,
    expected: u32,
    desired: u32,
) -> Result<u32, RequestError> {
    use std::sync::atomic::{AtomicU32, Ordering};
    let pointer = alias_pointer(pid, address, 4).unwrap_or(address);
    let atomic = unsafe { &*(pointer as *const AtomicU32) };
    Ok(
        match atomic.compare_exchange(expected, desired, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(previous) | Err(previous) => previous,
        },
    )
}
fn install_shared_alias(
    pid: Word,
    source: Word,
    _: Word,
    target: Word,
    rights: Word,
) -> Result<Word, RequestError> {
    let (fail, after) = SHARE_TRACE.with(|trace| {
        let mut trace = trace.borrow_mut();
        if let Some((calls, fail, after)) = trace.as_mut() {
            calls.push((pid, source, target));
            (*fail == Some(calls.len()), *after)
        } else { (false, false) }
    });
    if fail && !after { return Err(RequestError::Transport); }
    let ram = OWNED.with(|owned| owned.borrow().get(&source).unwrap().clone());
    ALIASES.with(|aliases| {
        assert!(aliases
            .borrow_mut()
            .insert((pid, target), (ram, rights))
            .is_none())
    });
    if fail { Err(RequestError::Transport) } else { Ok(target) }
}
pub fn request_mapping_share_at(pid: Word, source: Word, bytes: Word, target: Word)
    -> Result<Word, RequestError> {
    SHARE_SCALAR_RPCS.with(|calls| calls.set(calls.get() + 1));
    install_shared_alias(pid, source, bytes, target, 7)
}
pub fn request_mapping_share_pages_supported() -> Result<bool, RequestError> {
    SHARE_PAGES_QUERIES.with(|queries| queries.set(queries.get() + 1));
    SHARE_PAGES_SUPPORT.with(|supported| supported.get().ok_or(RequestError::Transport))
}
pub fn request_mapping_share_pages(pid: Word, sources: &[Word], target: Word)
    -> Result<(Word, Word), RequestError> {
    mock_share_pages(pid, sources, target, 7)
}
pub fn request_mapping_share_rw_pages_supported() -> Result<bool, RequestError> {
    SHARE_RW_QUERIES.with(|cell| cell.set(cell.get() + 1));
    SHARE_RW_SUPPORT.with(|cell| cell.get().ok_or(RequestError::Transport))
}
pub fn request_mapping_share_rw_pages(pid: Word, sources: &[Word], target: Word)
    -> Result<(Word, Word), RequestError> {
    SHARE_RW_CALLS.with(|cell| cell.set(cell.get() + 1));
    mock_share_pages(pid, sources, target, 3)
}
fn mock_share_pages(pid: Word, sources: &[Word], target: Word, rights: Word)
    -> Result<(Word, Word), RequestError> {
    SHARE_PAGES_CALLS.with_borrow_mut(|calls| calls.push(sources.len()));
    for (index, &source) in sources.iter().enumerate() {
        if SHARE_PAGES_LOST_AFTER.with(|after| after.get() == Some(index)) {
            return Err(RequestError::Transport);
        }
        if install_shared_alias(pid, source, LINUX_PAGE_SIZE, target + index * LINUX_PAGE_SIZE, rights).is_err() {
            return Ok((index, nanami_uapi::os::OS_RESPONSE_FATAL));
        }
    }
    if SHARE_PAGES_LOST_AFTER.with(|after| after.get() == Some(sources.len())) {
        return Err(RequestError::Transport);
    }
    if SHARE_PAGES_MALFORMED.with(|bad| bad.get()) { return Err(RequestError::Protocol); }
    Ok((sources.len(), 0))
}
pub fn request_mapping_release(address: Word, _: Word) -> Result<(), RequestError> {
    let fail = MEMFD_CLEANUP_TRACE.with(|trace| {
        let mut trace = trace.borrow_mut();
        if let Some(trace) = trace.as_mut() { trace.releases.push(address); trace.fail_release == Some(address) } else { false }
    });
    if fail { return Err(RequestError::Transport); }
    OWNED.with(|owned| {
        owned.borrow_mut().remove(&address);
    });
    Ok(())
}
pub fn vm_worker_bound() -> bool { false }
pub fn request_mapping_release_views(addresses: &[Word]) -> Result<Word, RequestError> {
    assert!(!addresses.is_empty() && addresses.len() <= OS_PAGE_VIEW_VECTOR_MAX);
    MEMFD_RETIRE_VECTORS.with(|calls| calls.set(calls.get() + 1));
    let mut acknowledged = 0;
    for (index, &address) in addresses.iter().enumerate() {
        if MEMFD_RETIRE_LOST_AFTER.with(|at| at.get() == Some(index)) {
            return Err(RequestError::Transport);
        }
        if request_mapping_release(address, LINUX_PAGE_SIZE).is_ok() {
            acknowledged |= 1 << index;
        }
    }
    if MEMFD_RETIRE_LOST_AFTER.with(|at| at.get() == Some(addresses.len())) {
        return Err(RequestError::Transport);
    }
    if MEMFD_RETIRE_BAD_MASK.with(|bad| bad.get()) {
        return Ok(acknowledged | (1 << addresses.len()));
    }
    Ok(acknowledged)
}
pub fn request_process_mapping_release_sparse(
    pid: Word,
    base: Word,
    bytes: Word,
) -> Result<(), RequestError> {
    RELEASE_SCALAR_RPCS.with(|calls| calls.set(calls.get() + 1));
    release_sparse_page(pid, base, bytes)
}
pub fn request_process_mapping_release_pages_supported() -> Result<bool, RequestError> {
    RELEASE_PAGES_QUERIES.with(|queries| queries.set(queries.get() + 1));
    RELEASE_PAGES_SUPPORT.with(|support| support.get().ok_or(RequestError::Transport))
}
pub fn request_process_mapping_release_pages(pid: Word, base: Word, count: usize)
    -> Result<(Word, Word), RequestError>
{
    assert!((1..=OS_MAPPING_RELEASE_PAGES_MAX).contains(&count));
    let call = RELEASE_PAGES_CALLS.with_borrow_mut(|calls| {
        calls.push((pid, base, count));
        calls.len()
    });
    for index in 0..count {
        if RELEASE_PAGES_LOST_AFTER.with(|lost| lost.get() == Some((call, index))) {
            return Err(RequestError::Transport);
        }
        if release_sparse_page(pid, base + index * LINUX_PAGE_SIZE, LINUX_PAGE_SIZE).is_err() {
            return Ok((index, nanami_uapi::os::OS_RESPONSE_FATAL));
        }
    }
    if RELEASE_PAGES_LOST_AFTER.with(|lost| lost.get() == Some((call, count))) {
        return Err(RequestError::Transport);
    }
    if RELEASE_PAGES_MALFORMED.with(|bad| bad.get()) {
        return Err(RequestError::Protocol);
    }
    Ok((count, 0))
}
fn release_sparse_page(pid: Word, base: Word, bytes: Word) -> Result<(), RequestError> {
    let fail = SPARSE_RELEASE_TRACE.with(|trace| {
        let mut trace = trace.borrow_mut();
        if let Some((calls, failure)) = trace.as_mut() {
            calls.push((pid, base, bytes));
            *failure == Some(calls.len())
        } else { false }
    });
    if fail { return Err(RequestError::Transport); }
    ALIASES.with(|aliases| {
        aliases
            .borrow_mut()
            .retain(|&(owner, va), _| owner != pid || va < base || va >= base + bytes);
    });
    Ok(())
}
pub fn request_process_mapping_protect(
    pid: Word,
    base: Word,
    bytes: Word,
    prot: Word,
) -> Result<(), RequestError> {
    let fail = PROTECT_TRACE.with(|trace| {
        let mut trace = trace.borrow_mut();
        if let Some(calls) = &mut trace.0 { calls.push((pid, base, bytes, prot)); }
        trace.1 || PROTECT_FAIL_AT.with(|at| at.get().is_some_and(|at| trace.0.as_ref().is_some_and(|calls| calls.len() == at)))
    });
    if fail {
        if PROTECT_PARTIAL_FAIL.with(|state| state.get()) {
            ALIASES.with_borrow_mut(|aliases| {
                if let Some(alias) = aliases.get_mut(&(pid, base)) { alias.1 = prot; }
            });
        }
        return Err(RequestError::Transport);
    }
    ALIASES.with(|aliases| {
        for va in (base..base + bytes).step_by(LINUX_PAGE_SIZE) {
            aliases
                .borrow_mut()
                .get_mut(&(pid, va))
                .ok_or(RequestError::Transport)?
                .1 = prot;
        }
        Ok(())
    })
}
pub fn request_process_map_anonymous_at(
    pid: Word,
    base: Word,
    bytes: Word,
) -> Result<(Word, Word), RequestError> {
    MEMFD_ANONYMOUS_CALLS.with(|c| c.set(c.get() + 1));
    map_anonymous_pages(pid, base, bytes)
}
fn map_anonymous_pages(pid: Word, base: Word, bytes: Word) -> Result<(Word, Word), RequestError> {
    for va in (base..base + bytes).step_by(LINUX_PAGE_SIZE) {
        let source = request_memory_create(LINUX_PAGE_SIZE)?;
        request_mapping_share_at(pid, source, LINUX_PAGE_SIZE, va)?;
        request_mapping_release(source, LINUX_PAGE_SIZE)?;
    }
    Ok((base, bytes))
}
pub fn request_process_map_initialized_protected_at(
    pid: Word, base: Word, bytes: Word, source: Word, source_bytes: Word, prot: Word,
) -> Result<(), RequestError> {
    assert!(prot != 0 && prot & !7 == 0 && source_bytes <= bytes);
    let (fail, after) = MEMFD_INIT_TRACE.with(|t| {
        let mut t = t.borrow_mut();
        if let Some((calls, fail, after)) = t.as_mut() {
            calls.push((pid, base, bytes, source, source_bytes, prot));
            (*fail == Some(calls.len()), *after)
        } else { (false, false) }
    });
    if fail && !after { return Err(RequestError::Transport); }
    map_anonymous_pages(pid, base, bytes)?;
    for offset in (0..bytes).step_by(LINUX_PAGE_SIZE) {
        let count = source_bytes.saturating_sub(offset).min(LINUX_PAGE_SIZE);
        if count != 0 {
            let target = alias_pointer(pid, base + offset, count).ok_or(RequestError::Transport)?;
            unsafe { std::ptr::copy_nonoverlapping((source + offset) as *const u8, target as *mut u8, count); }
        }
        ALIASES.with_borrow_mut(|a| a.get_mut(&(pid, base + offset)).unwrap().1 = prot);
    }
    if fail { Err(RequestError::Transport) } else { Ok(()) }
}
pub fn request_process_memory_clone(
    parent: Word,
    child: Word,
    base: Word,
    bytes: Word,
) -> Result<(), RequestError> {
    ALIASES.with(|aliases| {
        let aliases = aliases.borrow();
        let source = aliases.get(&(parent, base)).ok_or(RequestError::Transport)?.0.as_ptr();
        let destination = aliases.get(&(child, base)).ok_or(RequestError::Transport)?.0.as_ptr();
        unsafe {
            std::ptr::copy_nonoverlapping(source, destination as *mut u8, bytes);
        }
        Ok(())
    })
}
fn read_c_string(runtime: &mut Runtime, pid: Word, pointer: Word) -> Result<Word, i32> {
    let len = unsafe {
        std::ffi::CStr::from_ptr(pointer as *const std::ffi::c_char)
            .to_bytes()
            .len()
    };
    read_target_memory(runtime, pid, pointer, len)?;
    Ok(len)
}
fn align_up_word(value: Word, alignment: Word) -> Word {
    value.div_ceil(alignment) * alignment
}
fn copy_same_process_range(
    _: &mut Runtime,
    pid: Word,
    source: Word,
    target: Word,
    bytes: Word,
) -> Result<(), i32> {
    for offset in (0..bytes).step_by(LINUX_PAGE_SIZE) {
        let source = alias_pointer(pid, source + offset, LINUX_PAGE_SIZE).ok_or(EFAULT)?;
        let target = alias_pointer(pid, target + offset, LINUX_PAGE_SIZE).ok_or(EFAULT)?;
        unsafe {
            std::ptr::copy_nonoverlapping(source as *const u8, target as *mut u8, LINUX_PAGE_SIZE);
        }
    }
    Ok(())
}
fn reserve_none_mapping(
    runtime: &mut Runtime,
    pid: Word,
    bytes: Word,
    shared: bool,
) -> Result<(Word, Word), i32> {
    let base = runtime
        .managed_process(pid)
        .unwrap()
        .mappings
        .iter()
        .filter(|mapping| mapping.base != 0)
        .map(|mapping| mapping.base + mapping.size)
        .max()
        .unwrap_or(0x80000000);
    assert!(runtime.add_file_mapping(pid, base, bytes, 0, shared));
    Ok((base, bytes))
}
fn sys_mmap(
    runtime: &mut Runtime,
    pid: Word,
    address: Word,
    bytes: Word,
    prot: Word,
    _: Word,
    _: Word,
    _: Word,
) -> Result<Word, i32> {
    assert!(runtime.add_mapping(pid, address, bytes, prot));
    Ok(address)
}
fn sys_munmap(runtime: &mut Runtime, pid: Word, address: Word, bytes: Word) -> Result<Word, i32> {
    memfd::unmap(runtime, pid, address, bytes)?;
    assert!(runtime.remove_mapping(pid, address, bytes));
    Ok(0)
}
fn split_ticks(ticks: Word, hz: Word) -> (Word, Word) {
    (
        ticks / hz,
        ((ticks % hz) as u128 * 1_000_000_000 / hz as u128) as Word,
    )
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/pipe_wait.rs"]
mod pipe_wait;

// Guest-memory I/O is mocked; parking and wake dispatch are production code.
fn simulated_io(runtime: &mut Runtime, _: Word, fd: Word, _: Word, _: Word) -> Result<Word, i32> {
    runtime.io_calls += 1;
    if runtime.drain_pipe_on_read && runtime.files[fd].kind == LinuxFileKind::PipeRead {
        runtime.drain_pipe_on_read = false;
        runtime.pipe.len = 0;
        runtime.readiness_changes |= READY_PIPE;
    }
    runtime.io_result
}
use self::simulated_io as sys_read;
use self::simulated_io as sys_write;
use self::simulated_io as sys_readv;
use self::simulated_io as sys_writev;

#[test]
fn buffered_tcp_select_skips_native_queries_only_for_read_only_interest() {
    let mut r = runtime();
    r.files[6].posix_fd = 77;
    assert!(r.tcp_receive.prepare(77, 16));
    assert!(r.tcp_receive.fill(77, b"buffered"));
    let mut wait = ReadinessWait {
        context: LinuxSyscallContext::default(),
        unix_io_resource: 0,
        entries: [PollFd::EMPTY; PollFd::INLINE], count: 1,
        sources: 0, files_generation: 0, unix_interests: Default::default(), deadline: None, select: true,
    };
    wait.entries[0] = PollFd { fd: 6, events: LINUX_POLLIN, revents: 0 };
    assert_eq!(readiness::scan_readiness(&mut r, 1, &mut wait), Ok(1));
    assert_eq!(wait.entries[0].revents, LINUX_POLLIN);
    assert_eq!(r.network_queries, 0);
    assert_eq!(wait.sources, READY_NETWORK);
    // Poll and write/exception select retain a fresh native status query.
    r.network_ready = LINUX_POLLHUP | LINUX_POLLERR;
    wait.select = false;
    assert_eq!(readiness::scan_readiness(&mut r, 1, &mut wait), Ok(1));
    assert_eq!(wait.entries[0].revents, r.network_ready);
    wait.select = true;
    wait.entries[0].events |= LINUX_POLLOUT;
    assert_eq!(readiness::scan_readiness(&mut r, 1, &mut wait), Ok(1));
    r.tcp_receive.consume(77, 8);
    wait.entries[0].events = LINUX_POLLIN;
    assert_eq!(readiness::scan_readiness(&mut r, 1, &mut wait), Ok(1));
    assert_eq!(r.network_queries, 3);
}

fn runtime() -> Runtime {
    HELD_UNIX_FILES.with(|files| files.borrow_mut().clear());
    FILES_GENERATION.with(|generation| generation.set(0));
    MEMORY_CREATE_FAIL_AFTER.with(|after| after.set(None));
    SHARE_RW_SUPPORT.with(|cell| cell.set(Some(false)));
    SHARE_RW_QUERIES.with(|cell| cell.set(0));
    SHARE_RW_CALLS.with(|cell| cell.set(0));
    SHARE_PAGES_SUPPORT.with(|supported| supported.set(Some(true)));
    SHARE_PAGES_QUERIES.with(|queries| queries.set(0));
    SHARE_SCALAR_RPCS.with(|calls| calls.set(0));
    SHARE_PAGES_CALLS.with_borrow_mut(|calls| calls.clear());
    SHARE_PAGES_LOST_AFTER.with(|after| after.set(None));
    SHARE_PAGES_MALFORMED.with(|bad| bad.set(false));
    RELEASE_PAGES_SUPPORT.with(|support| support.set(Some(true)));
    RELEASE_PAGES_QUERIES.with(|queries| queries.set(0));
    RELEASE_SCALAR_RPCS.with(|calls| calls.set(0));
    RELEASE_PAGES_CALLS.with_borrow_mut(|calls| calls.clear());
    RELEASE_PAGES_LOST_AFTER.with(|lost| lost.set(None));
    RELEASE_PAGES_MALFORMED.with(|bad| bad.set(false));
    MEMFD_RETIRE_VECTORS.with(|calls| calls.set(0));
    MEMFD_RETIRE_LOST_AFTER.with(|after| after.set(None));
    MEMFD_RETIRE_BAD_MASK.with(|bad| bad.set(false));
    PROTECT_PARTIAL_FAIL.with(|state| state.set(false));
    SHARED_CONSTRUCTOR.with(|state| state.set((0, false)));
    SHARE_TRACE.with(|trace| *trace.borrow_mut() = None);
    PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (None, false));
    COPYOUT_FAIL_AT.with(|at|at.set(None));
    COPYOUT_ATTEMPTS.with(|count|count.set(0));
    RAW_COPYOUT_CALLS.with(|count|count.set(0));
    OWNED_COPYOUT_CALLS.with(|count|count.set(0));
    MEMFD_SYNCS.with(|trace| *trace.borrow_mut() = (Vec::new(), None));
    MEMFD_CLEANUP_TRACE.with(|trace| *trace.borrow_mut() = None);
    FILE_PAGE_READS.with(|reads| *reads.borrow_mut() = None);
    RETURNS.with(|v| v.borrow_mut().clear());
    let mut scratch = vec![0; 4096].into_boxed_slice();
    Runtime {
        #[cfg(feature = "syscall-scope")]
        syscall_scope: scope_host::scope_controller::Controller::monotonic(),
        #[cfg(feature = "syscall-scope")]
        scope_tick: std::cell::Cell::new(0),
        graphics: [TestSession { root_pid: 1, native_waiter: false }],
        mapping_share_pages_supported: std::cell::Cell::new(None),
        mapping_share_rw_pages_supported: std::cell::Cell::new(None),
        mapping_release_pages_supported: std::cell::Cell::new(None),
        tcp_receive: tcp_receive::TcpReceive::new(),
        posix: posix::Posix,
        tasks: task_sync::Tasks::new(),
        unix_sockets: UnixSocketMock { edge_interests: Vec::new() },
        io_calls: 0,
        drain_pipe_on_read: false,
        io_result: Ok(0),
        copy_error: false,
        posix_scratch_size: 4096,
        poll_objects: poll_objects::Objects::new(),
        memfd_batch: std::cell::RefCell::new((Ok(false), Vec::new())),
        pty_deadline_override: None,
        pty_observed_deadline: std::cell::Cell::new(None),
        unix_ready: 0,
        unix_ready_by_id: std::collections::BTreeMap::new(),
        unix_queries: std::cell::Cell::new(0),
        pipe_queries: std::cell::Cell::new(0),
        unix_retries: Vec::new(),
        unix_collections: 0,
        futex_handoff: None,
        posix_scratch: scratch.as_mut_ptr() as Word,
        scratch,
        files: [
            LinuxFileKind::EvdevKeyboard,
            LinuxFileKind::EvdevMouse,
            LinuxFileKind::Posix,
            LinuxFileKind::Terminal,
            LinuxFileKind::PipeRead,
            LinuxFileKind::PipeWrite,
            LinuxFileKind::SocketTcp,
            LinuxFileKind::SocketNetlink,
        ]
        .into_iter()
        .map(|kind| LinuxFile {
            flags: 0,
            kind,
            posix_fd: 0,
            resource: 0,
            peer_port: 0,
        })
        .collect(),
        pipe: Pipe {
            len: 0,
            readers: 1,
            writers: 1,
        },
        pumps: 0,
        reads: 0,
        writes: 0,
        clocks: 0,
        arms: Vec::new(),
        clock_deadline: None,
        key_ready: true,
        mouse_ready: false,
        terminal_ready: false,
        network_ready: 0,
        network_queries: 0,
        last_network_id: 0,
        install_wait_on_pump: None,
        record_locks: record_locks::Table::default(),
        readiness_waiters: readiness_state::WaiterSlots::new(),
        managed: vec![
            Process {
                pid: 1,
                pcb: 101,
                ..Process::default()
            },
            Process::default(),
        ],
        monotonic_ticks: 100,
        monotonic_tick_hz: 1000,
        readiness_changes: 0,
        pipe_wake_targets: 0,
        unix_wake_targets: UnixWakeTargets::default(),
        clock_error: false,
        alarm_error: false,
        realtime_anchor: Some((0, 0)),
    }
}

fn private_protect_fixture(pages: usize) -> (Runtime, Word) {
    ALIASES.with_borrow_mut(|aliases| aliases.clear());
    let mut r = runtime();
    let base = 0x8000_0000;
    request_process_map_anonymous_at(1, base, pages * LINUX_PAGE_SIZE).unwrap();
    for page in 0..pages {
        let prot = [1, 3, 5][page % 3];
        assert!(r.add_mapping(1, base + page * LINUX_PAGE_SIZE, LINUX_PAGE_SIZE, prot));
        request_process_mapping_protect(1, base + page * LINUX_PAGE_SIZE, LINUX_PAGE_SIZE, prot).unwrap();
    }
    PROTECT_TRACE.with(|trace| trace.borrow_mut().0 = Some(Vec::new()));
    (r, base)
}

#[test]
fn private_protection_coalesces_fragmented_vmas_with_identical_page_results() {
    for pages in [1, 2, 16, 64] {
        for prot in [0, 1, 3, 5] {
            for old in [true, false] {
                let (r, base) = private_protect_fixture(pages);
                PROTECT_TRACE.with_borrow_mut(|trace| trace.0 = Some(Vec::with_capacity(pages)));
                let apply = if old { baseline_private_protect::previous_protect } else { memfd::protect };
                FUTEX_ALLOCATIONS.with(|count| count.set(Some(0)));
                let result = apply(&r, 1, base, pages * LINUX_PAGE_SIZE, prot);
                let allocations = FUTEX_ALLOCATIONS.with(|count| count.replace(None).unwrap());
                assert_eq!(result, Ok(()));
                if old { assert!(allocations > 0); } else { assert_eq!(allocations, 0); }
                PROTECT_TRACE.with(|trace| {
                    let trace = trace.borrow(); let calls = trace.0.as_ref().unwrap();
                    assert_eq!(calls.len(), if old { pages } else { 1 });
                    if !old { assert_eq!(calls[0], (1, base, pages * LINUX_PAGE_SIZE, prot)); }
                });
                ALIASES.with_borrow(|aliases| {
                    for page in 0..pages {
                        let entry = &aliases[&(1, base + page * LINUX_PAGE_SIZE)];
                        assert_eq!(entry.1, prot);
                        assert!(entry.0.iter().all(|byte| *byte == 0));
                    }
                });
            }
        }
    }
}

#[test]
fn private_protection_holes_and_transport_errors_never_commit_or_retry() {
    for old in [true, false] {
        let (mut r, base) = private_protect_fixture(3);
        assert!(r.remove_mapping(1, base + LINUX_PAGE_SIZE, LINUX_PAGE_SIZE));
        let apply = if old { baseline_private_protect::previous_protect } else { memfd::protect };
        assert_eq!(apply(&r, 1, base, 3 * LINUX_PAGE_SIZE, 1), Err(ENOMEM));
        PROTECT_TRACE.with_borrow(|trace| assert!(trace.0.as_ref().unwrap().is_empty()));
    }
    let (r, base) = private_protect_fixture(16);
    PROTECT_TRACE.with_borrow_mut(|trace| trace.1 = true);
    assert_eq!(memfd::protect(&r, 1, base, 16 * LINUX_PAGE_SIZE, 1), Err(EIO));
    PROTECT_TRACE.with_borrow(|trace| assert_eq!(trace.0.as_ref().unwrap().len(), 1));
    ALIASES.with_borrow(|aliases| {
        for page in 0..16 { assert_eq!(aliases[&(1, base + page * LINUX_PAGE_SIZE)].1, [1, 3, 5][page % 3]); }
    });
}

#[test]
fn shared_eof_holes_keep_previous_plan_and_unrelated_shared_maps_do_not_split_private_ranges() {
    for old in [true, false] {
        ALIASES.with_borrow_mut(|aliases| aliases.clear());
        let mut r = runtime();
        let fd = memfd::create(&mut r, 1, c"protect".as_ptr() as Word, 2).unwrap();
        let file = r.linux_file(1, fd).unwrap();
        memfd::truncate(&mut r, file, LINUX_PAGE_SIZE).unwrap();
        let base = memfd::map(&mut r, 1, 0, 2 * LINUX_PAGE_SIZE, 3, 1, file, 0).unwrap();
        PROTECT_TRACE.with_borrow_mut(|trace| trace.0 = Some(Vec::new()));
        let apply = if old { baseline_private_protect::previous_protect } else { memfd::protect };
        assert_eq!(apply(&r, 1, base, 2 * LINUX_PAGE_SIZE, 1), Ok(()));
        PROTECT_TRACE.with_borrow(|trace| assert_eq!(trace.0.as_ref().unwrap().as_slice(), [(1, base, LINUX_PAGE_SIZE, 1)]));
        assert!(memfd::bus_fault(&r, 1, base + LINUX_PAGE_SIZE));
    }
    let (mut r, base) = private_protect_fixture(16);
    let fd = memfd::create(&mut r, 1, c"elsewhere".as_ptr() as Word, 2).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    memfd::truncate(&mut r, file, LINUX_PAGE_SIZE).unwrap();
    let shared = memfd::map(&mut r, 1, 0, LINUX_PAGE_SIZE, 3, 1, file, 0).unwrap();
    assert!(shared + LINUX_PAGE_SIZE <= base || shared >= base + 16 * LINUX_PAGE_SIZE);
    PROTECT_TRACE.with_borrow_mut(|trace| trace.0 = Some(Vec::new()));
    assert_eq!(memfd::protect(&r, 1, base, 16 * LINUX_PAGE_SIZE, 1), Ok(()));
    PROTECT_TRACE.with_borrow(|trace| assert_eq!(trace.0.as_ref().unwrap().len(), 1));
}

#[test]
fn blocking_pipe_reads_wait_for_data_or_last_writer_close() {
    let mut runtime = runtime();
    let context = LinuxSyscallContext {
        number: SYS_READ,
        args: [4, 4096, 32, 0, 0, 0],
    };
    assert!(pipe_wait::park(&mut runtime, 1, context));
    wake_readiness_waiters(&mut runtime, READY_PIPE);
    assert_eq!(runtime.io_calls, 0, "an empty live pipe is not EOF");
    runtime.pipe.len = 7;
    runtime.io_result = Ok(7);
    wake_readiness_waiters(&mut runtime, READY_PIPE);
    RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 7)]));
    assert!(runtime.managed[0].readiness_wait.is_none());
    assert!(pipe_wait::park(&mut runtime, 1, context));
    runtime.pipe.len = 0;
    runtime.pipe.writers = 0;
    runtime.io_result = Ok(0);
    wake_readiness_waiters(&mut runtime, READY_PIPE);
    RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 7), (101, 0)]));
}

#[test]
fn full_or_atomic_pipe_writes_stay_parked_until_retry_can_commit() {
    let mut runtime = runtime();
    let context = LinuxSyscallContext {
        number: SYS_WRITEV,
        args: [5, 4096, 2, 0, 0, 0],
    };
    runtime.pipe.len = LINUX_PIPE_BYTES;
    assert!(pipe_wait::park(&mut runtime, 1, context));
    assert_eq!(runtime.managed[0].readiness_wait.unwrap().sources, READY_PIPE | READY_PIPE_WRITE);
    wake_readiness_waiters(&mut runtime, READY_PIPE_WRITE);
    assert_eq!(runtime.io_calls, 0);
    runtime.pipe.len -= 1;
    runtime.io_result = Err(EAGAIN);
    wake_readiness_waiters(&mut runtime, READY_PIPE_WRITE);
    assert!(runtime.managed[0].readiness_wait.is_some());
    RETURNS.with(|values| assert!(values.borrow().is_empty()));
    runtime.pipe.len = 0;
    runtime.io_result = Ok(1024);
    wake_readiness_waiters(&mut runtime, READY_PIPE_WRITE);
    RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1024)]));
}

#[test]
fn nonblocking_pipe_io_does_not_install_a_waiter() {
    let mut runtime = runtime();
    runtime.files[4].flags = LINUX_O_NONBLOCK;
    let context = LinuxSyscallContext {
        number: SYS_READV,
        args: [4, 4096, 1, 0, 0, 0],
    };
    assert!(!pipe_wait::park(&mut runtime, 1, context));
    assert!(runtime.managed[0].readiness_wait.is_none());
}
fn fd(fd: i32, events: i16) -> PollFd {
    PollFd {
        fd,
        events,
        revents: -1,
    }
}
fn poll(r: &mut Runtime, fds: &mut [PollFd], timeout: i32) -> EmulationAction {
    sys_poll_action(
        r,
        1,
        LinuxSyscallContext {
            number: SYS_POLL,
            args: [
                fds.as_mut_ptr() as Word,
                fds.len(),
                timeout as Word,
                0,
                0,
                0,
            ],
        },
    )
}
#[test]
fn indefinite_poll_apis_and_epoll_do_not_rearm_unchanged_alarms_on_park_or_completion() {
    for number in [SYS_POLL, SYS_PPOLL, SYS_SELECT, SYS_PSELECT6, SYS_EPOLL_WAIT, SYS_EPOLL_PWAIT] {
        let mut r = runtime();
        let mut fds = [fd(4, LINUX_POLLIN)];
        let mut bits = 1usize << 4;
        let mut output = [0u8; TEST_EVENT_BYTES];
        let context = if epoll::is_wait(number) {
            let ep = epoll::create(&mut r, 1, 0).unwrap();
            watch(&mut r, ep, 4, 1, LINUX_POLLIN as u32, 123).unwrap();
            let mut context = epoll_context(ep, &mut output, -1);
            context.number = number;
            context
        } else {
            LinuxSyscallContext { number, args: match number {
                SYS_POLL => [fds.as_mut_ptr() as Word, 1, Word::MAX, 0, 0, 0],
                SYS_PPOLL => [fds.as_mut_ptr() as Word, 1, 0, 0, 0, 0],
                _ => [5, &mut bits as *mut _ as Word, 0, 0, 0, 0],
            } }
        };
        // No timeout needs the timer service; an unrelated alarm error must
        // neither reject the wait nor force a global deadline collection.
        r.alarm_error = true;
        assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Park);
        assert!(r.arms.is_empty(), "syscall={number}");
        r.pipe.len = 1;
        wake_readiness_waiters(&mut r, READY_PIPE_READ);
        assert!(r.managed[0].readiness_wait.is_none());
        assert!(r.arms.is_empty(), "syscall={number}");
        RETURNS.with(|v| assert_eq!(&*v.borrow(), &[(101, 1)]));
    }
}

#[test]
fn later_poll_park_and_wake_leave_an_earlier_live_alarm_alone() {
    let mut r = runtime();
    r.managed[1].pid = 2;
    r.managed[1].pcb = 102;
    let other = LinuxSyscallContext { number: SYS_POLL, args: [0, 0, 25, 0, 0, 0] };
    assert_eq!(sys_poll_action(&mut r, 2, other), EmulationAction::Park);
    let mut fds = [fd(4, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, 150), EmulationAction::Park);
    assert_eq!(r.managed[0].readiness_wait.unwrap().deadline, Some(250));
    r.pipe.len = 1;
    wake_readiness_waiters(&mut r, READY_PIPE_READ);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!(fds[0].revents, LINUX_POLLIN);
    assert_eq!(r.arms, [Some(125)]);
    assert_eq!(r.managed[1].readiness_wait.unwrap().deadline, Some(125));
}

#[test]
fn later_poll_is_rearmed_after_the_earlier_deadline_expires() {
    let mut r = runtime();
    r.managed[1].pid = 2;
    r.managed[1].pcb = 102;
    let other = LinuxSyscallContext { number: SYS_POLL, args: [0, 0, 25, 0, 0, 0] };
    assert_eq!(sys_poll_action(&mut r, 2, other), EmulationAction::Park);
    let mut fds = [fd(4, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, 150), EmulationAction::Park);
    r.monotonic_ticks = 125;
    r.clock_deadline = None;
    wake_readiness_waiters(&mut r, READY_TIMER);
    // The timer notification handler owns the rearm on this path.
    arm_clock_timer(&mut r).unwrap();
    assert_eq!(r.arms, [Some(125), Some(250)]);
    assert!(r.managed[1].readiness_wait.is_none());
    assert!(r.managed[0].readiness_wait.is_some());
    r.monotonic_ticks = 250;
    wake_readiness_waiters(&mut r, READY_TIMER);
    assert!(r.managed[0].readiness_wait.is_none());
    RETURNS.with(|v| assert_eq!(&*v.borrow(), &[(102, 0), (101, 0)]));
}

#[test]
fn finite_poll_completion_rearms_the_next_tasks_deadline() {
    let mut r = runtime();
    r.managed[1].pid = 2;
    r.managed[1].pcb = 102;
    let other = LinuxSyscallContext { number: SYS_POLL, args: [0, 0, 150, 0, 0, 0] };
    assert_eq!(sys_poll_action(&mut r, 2, other), EmulationAction::Park);
    let mut fds = [fd(4, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, 25), EmulationAction::Park);
    assert_eq!(r.arms, [Some(250), Some(125)]);
    r.pipe.len = 1;
    wake_readiness_waiters(&mut r, READY_PIPE_READ);
    assert_eq!(r.arms, [Some(250), Some(125), Some(250)]);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!(r.managed[1].readiness_wait.unwrap().deadline, Some(250));
}

#[test]
fn replacing_a_finite_wait_with_an_indefinite_wait_cancels_its_alarm() {
    let mut r = runtime();
    let mut fds = [fd(4, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, 25), EmulationAction::Park);
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    assert_eq!(r.arms, [Some(125), None]);
    assert_eq!(r.managed[0].readiness_wait.unwrap().deadline, None);
}

#[test]
fn timerfd_query_publishes_other_expirations_before_the_alarm_can_be_cancelled() {
    let mut r = runtime();
    r.managed.push(Process { pid: 2, pcb: 102, ..Process::default() });
    let timer = fd_events::timer_create(&mut r, 1, 1, LINUX_O_NONBLOCK).unwrap();
    let other = fd_events::timer_create(&mut r, 2, 1, LINUX_O_NONBLOCK).unwrap();
    let input = [0usize, 0, 0, 25_000_000];
    fd_events::timer_set(&mut r, 1, timer, 0, input.as_ptr() as Word, 0).unwrap();
    handle_readiness_changes(&mut r);
    let mut fds = [fd(timer as i32, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);

    // A peer queries its own disarmed FD just as the first timer expires.
    // Another wait can reprogram the shared alarm before its IRQ arrives.
    r.monotonic_ticks = 125;
    let mut output = [Word::MAX; 4];
    fd_events::timer_get(&mut r, 2, other, output.as_mut_ptr() as Word).unwrap();
    assert_eq!(output, [0; 4]);
    arm_clock_timer(&mut r).unwrap();
    assert_eq!(r.clock_deadline, None);
    handle_readiness_changes(&mut r);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!(fds[0].revents, LINUX_POLLIN);
    RETURNS.with(|v| assert_eq!(&*v.borrow(), &[(101, 1)]));
    assert_eq!(r.readiness_changes, 0);
}

#[test]
fn accumulating_more_expirations_does_not_restart_the_object_wake_pass() {
    let mut r = runtime();
    let timer = fd_events::timer_create(&mut r, 1, 1, LINUX_O_NONBLOCK).unwrap();
    let input = [0usize, 1_000_000, 0, 1_000_000];
    fd_events::timer_set(&mut r, 1, timer, 0, input.as_ptr() as Word, 0).unwrap();
    handle_readiness_changes(&mut r);
    let mut output = [0usize; 4];
    for tick in 101..105 {
        r.monotonic_ticks = tick;
        fd_events::timer_get(&mut r, 1, timer, output.as_mut_ptr() as Word).unwrap();
        assert_eq!(r.readiness_changes, if tick == 101 { READY_OBJECT } else { 0 });
        handle_readiness_changes(&mut r);
    }
    let file = r.linux_file(1, timer).unwrap();
    let mut count = 0u64;
    let out = &mut count as *mut u64 as Word;
    assert_eq!(fd_events::read(&mut r, 1, file, out, 8), Ok(8));
    assert_eq!(count, 4);
    handle_readiness_changes(&mut r);
    r.monotonic_ticks = 105;
    fd_events::timer_get(&mut r, 1, timer, output.as_mut_ptr() as Word).unwrap();
    assert_eq!(r.readiness_changes, READY_OBJECT);
}

#[test]
fn timerfd_queries_keep_provider_rearming_even_when_the_wait_stays_pending() {
    let mut r = runtime();
    let timer = fd_events::timer_create(&mut r, 1, 1, LINUX_O_NONBLOCK).unwrap();
    let input = [0usize, 0, 0, 25_000_000];
    fd_events::timer_set(&mut r, 1, timer, 0, input.as_ptr() as Word, 0).unwrap();
    r.arms.clear();
    let mut fds = [fd(timer as i32, 0)];
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    assert_eq!(r.arms, [Some(125)]);
    r.monotonic_ticks = 125;
    wake_readiness_waiters(&mut r, READY_OBJECT);
    assert!(r.managed[0].readiness_wait.is_some());
    assert_eq!(r.arms, [Some(125), None]);
}

#[test]
fn finite_poll_samples_deadline_once_and_ready_wake_needs_no_clock() {
    let mut r = runtime();
    let mut fds = [fd(4, LINUX_POLLIN)];
    r.pipe.len = 1;
    assert_eq!(poll(&mut r, &mut fds, 25), EmulationAction::Return(1));
    assert_eq!(r.clocks, 1);
    assert!(r.arms.is_empty());
    assert_eq!(fds[0].revents, LINUX_POLLIN);
    r.pipe.len = 0;
    assert_eq!(poll(&mut r, &mut fds, 25), EmulationAction::Park);
    assert_eq!(r.clocks, 2);
    r.pipe.len = 1;
    r.clock_error = true;
    wake_readiness_waiters(&mut r, READY_PIPE);
    assert_eq!(r.clocks, 2);
    assert_eq!(fds[0].revents, LINUX_POLLIN);
    RETURNS.with(|v| assert_eq!(&*v.borrow(), &[(101, 1)]));
    assert!(r.managed[0].readiness_wait.is_none());
    // Starting a new finite wait still requires a fresh deadline sample.
    assert_eq!(poll(&mut r, &mut fds, 25), EmulationAction::Return(-5));
    assert_eq!(r.clocks, 3);
}

#[test]
fn remaining_time_waits_keep_completion_clock_on_ready_and_wake() {
    for number in [SYS_PPOLL, SYS_SELECT, SYS_PSELECT6] {
        let mut r = runtime();
        let mut fds = [fd(4, LINUX_POLLIN)];
        let mut bits = 1usize << 4;
        let mut timeout = [0i64, 25_000];
        let ctx = LinuxSyscallContext {
            number,
            args: if number == SYS_PPOLL {
                [fds.as_mut_ptr() as Word, 1, timeout.as_mut_ptr() as Word, 0, 0, 0]
            } else {
                [5, &mut bits as *mut _ as Word, 0, 0, timeout.as_mut_ptr() as Word, 0]
            },
        };
        r.pipe.len = 1;
        assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(1));
        assert_eq!(r.clocks, 2, "syscall {number}");
        r.pipe.len = 0;
        assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);
        assert_eq!(r.clocks, 3);
        r.pipe.len = 1;
        r.clock_error = true;
        wake_readiness_waiters(&mut r, READY_PIPE);
        assert_eq!(r.clocks, 4);
        RETURNS.with(|v| assert_eq!(&*v.borrow(), &[(101, -5)]));
    }
}

#[test]
fn zero_timeout_drains_input_once_without_clock_or_alarm_ipc() {
    let mut r = runtime();
    let mut fds = [
        fd(0, LINUX_POLLIN),
        fd(1, LINUX_POLLIN),
        fd(0, LINUX_POLLIN),
    ];
    assert_eq!(poll(&mut r, &mut fds, 0), EmulationAction::Return(2));
    assert_eq!(
        (r.pumps, r.reads, r.writes, r.clocks, r.arms.len()),
        (1, 1, 1, 0, 0)
    );
    assert_eq!(fds.map(|f| f.revents), [1, 0, 1]);
}
#[test]
fn ignored_negative_fd_regular_file_and_invalid_fd() {
    let mut r = runtime();
    let mut fds = [fd(-1, -1), fd(2, LINUX_POLLIN | LINUX_POLLOUT), fd(999, 0)];
    assert_eq!(poll(&mut r, &mut fds, 0), EmulationAction::Return(2));
    assert_eq!(fds.map(|f| f.revents), [0, 5, LINUX_POLLNVAL]);
    assert_eq!(r.pumps, 0);
}
#[test]
fn pipes_report_hup_and_error_even_without_requested_events() {
    let mut r = runtime();
    r.pipe.writers = 0;
    r.pipe.len = 2;
    let mut fds = [fd(4, LINUX_POLLIN), fd(5, LINUX_POLLOUT)];
    assert_eq!(poll(&mut r, &mut fds, 0), EmulationAction::Return(2));
    assert_eq!(
        fds.map(|f| f.revents),
        [LINUX_POLLIN | LINUX_POLLHUP, LINUX_POLLOUT]
    );
    r.pipe.readers = 0;
    fds = [fd(4, 0), fd(5, 0)];
    assert_eq!(poll(&mut r, &mut fds, 0), EmulationAction::Return(2));
    assert_eq!(fds.map(|f| f.revents), [LINUX_POLLHUP, LINUX_POLLERR]);
}
#[test]
fn empty_terminals_and_sockets_are_not_readable_and_scratch_is_not_retained() {
    let mut r = runtime();
    let mut fds = [
        fd(3, LINUX_POLLIN),
        fd(6, LINUX_POLLIN),
        fd(7, LINUX_POLLIN),
        fd(2, LINUX_POLLOUT),
    ];
    assert_eq!(poll(&mut r, &mut fds, 0), EmulationAction::Return(1));
    assert_eq!(fds.map(|f| f.revents), [0, 0, 0, LINUX_POLLOUT]);
    r.terminal_ready = true;
    r.network_ready = LINUX_POLLIN;
    r.files[7].peer_port = 1;
    assert_eq!(poll(&mut r, &mut fds, 0), EmulationAction::Return(4));
}
#[test]
fn pipe_direction_notifications_filter_interests_and_general_close_still_wakes() {
    for (descriptor, events, matching, unrelated) in [
        (4, LINUX_POLLIN, READY_PIPE_READ, READY_PIPE_WRITE),
        (5, LINUX_POLLOUT, READY_PIPE_WRITE, READY_PIPE_READ),
    ] {
        let mut r = runtime();
        r.pipe.len = if descriptor == 4 { 0 } else { LINUX_PIPE_BYTES };
        let mut fds = [fd(descriptor, events)];
        assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
        assert_eq!(r.managed[0].readiness_wait.unwrap().sources, READY_PIPE | matching);
        r.pipe.len = if descriptor == 4 { 1 } else { LINUX_PIPE_BYTES - 1 };
        wake_readiness_waiters(&mut r, unrelated);
        assert!(r.managed[0].readiness_wait.is_some());
        wake_readiness_waiters(&mut r, matching);
        assert!(r.managed[0].readiness_wait.is_none());
        assert_eq!(fds[0].revents, events);
        RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1)]));
    }
    for (descriptor, expected) in [(4, LINUX_POLLHUP), (5, LINUX_POLLERR)] {
        let mut r = runtime();
        let mut fds = [fd(descriptor, 0)];
        assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
        assert_eq!(r.managed[0].readiness_wait.unwrap().sources, READY_PIPE);
        if descriptor == 4 { r.pipe.writers = 0; } else { r.pipe.readers = 0; }
        wake_readiness_waiters(&mut r, READY_PIPE);
        assert!(r.managed[0].readiness_wait.is_none());
        assert_eq!(fds[0].revents, expected);
    }
}

#[test]
fn pipe_hints_skip_unrelated_stable_descriptions_and_preserve_real_wakes() {
    for (fd_number, events, source) in [
        (4, LINUX_POLLIN, READY_PIPE_READ),
        (5, LINUX_POLLOUT, READY_PIPE_WRITE),
    ] {
        let mut r = runtime();
        FILES_GENERATION.with(|epoch| epoch.set(9));
        r.files[fd_number as usize].posix_fd = 17;
        r.pipe.len = if fd_number == 4 { 0 } else { LINUX_PIPE_BYTES };
        let mut fds = [fd(-1, 0), fd(2, 0), fd(fd_number, events)];
        assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
        r.pipe_queries.set(0);
        r.readiness_changes = source;
        r.pipe_wake_targets = 1 << 7;
        handle_readiness_changes(&mut r);
        assert_eq!(r.pipe_queries.get(), usize::from(option_env!("NANAMI_STABLE_FD_WAKE_FILTER") == Some("0")));
        assert_eq!(r.pipe_wake_targets, 0);
        assert!(r.managed[0].readiness_wait.is_some());

        // Colliding pipe IDs require a provider check. Only real readiness completes the wait.
        r.pipe_queries.set(0);
        r.readiness_changes = source;
        r.pipe_wake_targets = pipe_limits::pipe_target(17 + Word::BITS as Word);
        handle_readiness_changes(&mut r);
        assert_eq!(r.pipe_queries.get(), 1);
        assert!(r.managed[0].readiness_wait.is_some());

        r.pipe.len = 1;
        r.readiness_changes = source;
        r.pipe_wake_targets = pipe_limits::pipe_target(17) | pipe_limits::pipe_target(2);
        handle_readiness_changes(&mut r);
        assert!(r.managed[0].readiness_wait.is_none());
        assert_eq!(fds[2].revents, events);
        RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1)]));
    }
}

#[test]
fn parked_pipe_filters_keep_the_last_interest_across_the_inline_boundary() {
    for count in [PollFd::INLINE, PollFd::INLINE + 1, LINUX_FD_MAX] {
        let mut r = runtime();
        FILES_GENERATION.with(|epoch| epoch.set(9));
        r.files[4].posix_fd = 17;
        let mut fds = vec![fd(-1, 0); count];
        fds[count - 1] = fd(4, LINUX_POLLIN);
        assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
        fds[count - 1] = fd(-1, 0);
        if count > PollFd::INLINE {
            let wait = r.managed[0].readiness_wait.as_ref().unwrap();
            let wide = r.readiness_waiters.take_entries(0);
            assert!(r.readiness_waiters.parked_entries(0, wait).is_none());
            assert_eq!(wide.len(), count);
            assert!(r.readiness_waiters.store_entries(0, wide));
        }
        r.pipe_queries.set(0);
        r.readiness_changes = READY_PIPE_READ;
        r.pipe_wake_targets = pipe_limits::pipe_target(7);
        handle_readiness_changes(&mut r);
        assert_eq!(r.pipe_queries.get(), usize::from(option_env!("NANAMI_STABLE_FD_WAKE_FILTER") == Some("0")));
        assert!(r.managed[0].readiness_wait.is_some());
        r.pipe.len = 1;
        r.readiness_changes = READY_PIPE_READ;
        r.pipe_wake_targets = pipe_limits::pipe_target(17);
        handle_readiness_changes(&mut r);
        assert_eq!(fds[count - 1].revents, LINUX_POLLIN);
        assert!(r.managed[0].readiness_wait.is_none());
        assert!(r.readiness_waiters.take_entries(0).is_empty());
    }
}

#[test]
fn pipe_hints_never_filter_replaced_descriptors_broadcasts_or_close() {
    for (generation, source, targets) in [
        (10, READY_PIPE_READ, 1 << 7),
        (9, READY_PIPE_READ, 0),
        (9, READY_PIPE | READY_PIPE_READ, 1 << 7),
    ] {
        let mut r = runtime();
        FILES_GENERATION.with(|epoch| epoch.set(9));
        r.files[4].posix_fd = 17;
        let mut fds = [fd(4, LINUX_POLLIN)];
        assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
        if generation != 9 {
            FILES_GENERATION.with(|epoch| epoch.set(generation));
            r.files[4].kind = LinuxFileKind::Empty;
        } else if source & READY_PIPE != 0 {
            r.pipe.writers = 0;
        } else {
            r.pipe.len = 1;
        }
        r.readiness_changes = source;
        r.pipe_wake_targets = targets;
        handle_readiness_changes(&mut r);
        assert!(r.managed[0].readiness_wait.is_none());
        assert_eq!(fds[0].revents, if generation != 9 { LINUX_POLLNVAL }
            else if source & READY_PIPE != 0 { LINUX_POLLHUP } else { LINUX_POLLIN });
    }
}

#[test]
fn pipe_hints_follow_live_epoll_watches_across_delete_and_add() {
    let mut r = runtime();
    FILES_GENERATION.with(|epoch| epoch.set(5));
    r.files[4].posix_fd = 9;
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    watch(&mut r, ep, 4, 1, LINUX_POLLIN as u32, 21).unwrap();
    let mut output = [0u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut output, -1);
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);
    epoll::take_watch_queries();
    r.readiness_changes = READY_PIPE_READ;
    r.pipe_wake_targets = 1 << 10;
    handle_readiness_changes(&mut r);
    assert_eq!(epoll::take_watch_queries(), usize::from(option_env!("NANAMI_STABLE_FD_WAKE_FILTER") == Some("0")));
    assert!(r.managed[0].readiness_wait.is_some());
    watch(&mut r, ep, 4, 2, 0, 0).unwrap();
    r.files[4].posix_fd = 10;
    watch(&mut r, ep, 4, 1, LINUX_POLLIN as u32, 22).unwrap();
    handle_readiness_changes(&mut r);
    assert!(r.managed[0].readiness_wait.is_some());
    r.pipe.len = 1;
    r.readiness_changes = READY_PIPE_READ;
    r.pipe_wake_targets = 1 << 10;
    handle_readiness_changes(&mut r);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!(&output[TEST_EVENT_BYTES - 8..], &22u64.to_le_bytes());
}

#[test]
fn pipe_hints_colliding_with_unix_epoll_interests_only_cause_extra_queries() {
    let mut r = runtime();
    FILES_GENERATION.with(|epoch| epoch.set(9));
    let offset = Word::BITS as Word / 2;
    r.files[4].posix_fd = 9;
    let socket = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: 17 + offset, ..LinuxFile::EMPTY
    }, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    watch(&mut r, ep, 4, 1, LINUX_POLLIN as u32, 10).unwrap();
    watch(&mut r, ep, socket, 1, LINUX_POLLIN as u32, 20).unwrap();
    let resource = r.linux_file(1, ep).unwrap().resource;
    let mut output = [0u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut output, -1);
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);

    for id in [9, 17] {
        let mut targets = UnixWakeTargets::EMPTY;
        targets.note_read(id + offset);
        assert!(epoll::unix_targets_match(&r, resource, READY_UNIX_READ, targets));
        assert!(epoll::pipe_targets_match(&r, resource, pipe_limits::pipe_target(id)));
    }
    r.readiness_changes = READY_PIPE_READ;
    r.pipe_wake_targets = pipe_limits::pipe_target(17);
    handle_readiness_changes(&mut r);
    assert!(r.managed[0].readiness_wait.is_some());
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(9 + offset);
    handle_readiness_changes(&mut r);
    assert!(r.managed[0].readiness_wait.is_some());
    r.unix_ready_by_id.insert(17 + offset, LINUX_POLLIN);
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(17 + offset);
    handle_readiness_changes(&mut r);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!(&output[TEST_EVENT_BYTES - 8..], &20u64.to_le_bytes());
}

fn stable_unix_filter_enabled() -> bool {
    option_env!("NANAMI_STABLE_FD_WAKE_FILTER") != Some("0")
        && option_env!("NANAMI_UNIX_ENDPOINT_WAKE") != Some("0")
}

#[test]
fn unix_endpoint_notifications_reduce_32_waiter_scans_to_one_in_both_directions() {
    for (events, source) in [(LINUX_POLLIN, READY_UNIX_READ), (LINUX_POLLOUT, READY_UNIX_WRITE)] {
        let mut r = runtime();
        r.managed.clear();
        let mut outputs = vec![[fd(0, events)]; 32];
        for index in 0..32 {
            let pid = index + 1;
            r.managed.push(Process { pid, pcb: 100 + pid, ..Process::default() });
            let descriptor = r.allocate_linux_file(pid, LinuxFile {
                kind: LinuxFileKind::SocketUnix, resource: pid, ..LinuxFile::EMPTY
            }, 0).unwrap();
            outputs[index][0].fd = descriptor as i32;
            let context = LinuxSyscallContext { number: SYS_POLL,
                args: [outputs[index].as_mut_ptr() as Word, 1, Word::MAX, 0, 0, 0] };
            assert_eq!(sys_poll_action(&mut r, pid, context), EmulationAction::Park);
        }
        r.unix_queries.set(0);
        wake_readiness_waiters(&mut r, source);
        assert_eq!(r.unix_queries.get(), 32);
        r.unix_queries.set(0);
        if source == READY_UNIX_READ { r.unix_wake_targets.note_read(17); }
        else { r.unix_wake_targets.note_write(Some(17)); }
        r.readiness_changes = source;
        handle_readiness_changes(&mut r);
        let scans = if option_env!("NANAMI_UNIX_ENDPOINT_WAKE") == Some("0") { 32 } else { 1 };
        assert_eq!(r.unix_queries.get(), scans);
        assert!(r.managed.iter().all(|p| p.readiness_wait.is_some()));
        assert_eq!(r.readiness_changes, 0);
        assert!(!r.unix_wake_targets.qualified(source));
        // A later independent event must not inherit the preceding filter.
        r.unix_queries.set(0);
        r.readiness_changes = source;
        handle_readiness_changes(&mut r);
        assert_eq!(r.unix_queries.get(), 32);
        println!("UNIX-ENDPOINT-WAKE source={source} provider-scans=32->{scans}");
    }
}

#[test]
fn unix_endpoint_hints_merge_collide_and_keep_unknown_writer_broadcasts() {
    let mut targets = UnixWakeTargets::default();
    targets.note_read(3);
    targets.note_read(19);
    targets.note_write(Some(7));
    assert!(targets.matches(READY_UNIX_READ, 3, true, false));
    assert!(targets.matches(READY_UNIX_READ, 19, true, false));
    assert!(targets.matches(READY_UNIX_READ, 3 + Word::BITS as Word, true, false));
    assert!(!targets.matches(READY_UNIX_READ, 7, true, false));
    assert!(!targets.matches(READY_UNIX_WRITE, 3, false, true));
    assert!(targets.matches(READY_UNIX_WRITE, 7, false, true));
    targets.note_write(None);
    targets.note_write(Some(11));
    for id in 0..256 { assert!(targets.matches(READY_UNIX_WRITE, id, false, true)); }
}

#[test]
fn unchanged_mixed_waitsets_filter_unrelated_unix_endpoints_in_either_entry_order() {
    for provider in 0..4 { // TCP, pipe, evdev and eventfd have independent notifications.
        for unix_first in [false, true] {
            for (events, source) in [(LINUX_POLLIN, READY_UNIX_READ), (LINUX_POLLOUT, READY_UNIX_WRITE)] {
                let mut r = runtime();
                r.key_ready = false;
                let other = match provider {
                    0 => 6,
                    1 => 4,
                    2 => 0,
                    _ => eventfd::create(&mut r, 1, 0, 0).unwrap() as i32,
                };
                let socket = r.allocate_linux_file(1, LinuxFile {
                    kind: LinuxFileKind::SocketUnix, resource: 111, ..LinuxFile::EMPTY
                }, 0).unwrap();
                FILES_GENERATION.with(|epoch| epoch.set(41));
                let mut fds = [fd(other, LINUX_POLLIN), fd(socket as i32, events)];
                if unix_first { fds.swap(0, 1); }
                assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
                assert_eq!(r.managed[0].readiness_wait.unwrap().files_generation, 41);
                r.unix_queries.set(0); r.network_queries = 0;
                let pumps = r.pumps;
                r.readiness_changes = source;
                if source == READY_UNIX_READ { r.unix_wake_targets.note_read(5); }
                else { r.unix_wake_targets.note_write(Some(5)); }
                handle_readiness_changes(&mut r);
                let skipped = stable_unix_filter_enabled();
                assert_eq!(r.unix_queries.get(), usize::from(!skipped));
                if skipped { assert_eq!((r.network_queries, r.pumps), (0, pumps)); }
                assert!(r.managed[0].readiness_wait.is_some());
                r.unix_ready = events;
                r.readiness_changes = source;
                if source == READY_UNIX_READ { r.unix_wake_targets.note_read(111); }
                else { r.unix_wake_targets.note_write(Some(111)); }
                handle_readiness_changes(&mut r);
                assert!(r.managed[0].readiness_wait.is_none());
                let index = usize::from(!unix_first);
                assert_eq!(fds[index].revents, events);
                assert_eq!(fds[1 - index].revents, 0);
            }
        }
    }
}

#[test]
fn a_changed_description_epoch_rescans_and_a_pending_wait_retains_the_new_proof() {
    let mut r = runtime();
    let event = eventfd::create(&mut r, 1, 0, 0).unwrap();
    let socket = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: 111, ..LinuxFile::EMPTY
    }, 0).unwrap();
    FILES_GENERATION.with(|epoch| epoch.set(41));
    let mut fds = [fd(event as i32, LINUX_POLLIN), fd(socket as i32, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    for (epoch, changed) in [(42, true), (42, false), (0, true)] {
        FILES_GENERATION.with(|current| current.set(epoch));
        r.unix_queries.set(0);
        r.readiness_changes = READY_UNIX_READ;
        r.unix_wake_targets.note_read(5);
        handle_readiness_changes(&mut r);
        let rescan = changed || !stable_unix_filter_enabled();
        assert_eq!(r.unix_queries.get(), usize::from(rescan));
        assert_eq!(r.managed[0].readiness_wait.unwrap().files_generation, epoch);
    }
    // A shared FD can change provider. It must complete or discover the new
    // source, not remain parked on the old eventfd's notification mask.
    r.files[event].kind = LinuxFileKind::PipeRead;
    r.pipe.len = 1;
    FILES_GENERATION.with(|epoch| epoch.set(43));
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(5);
    handle_readiness_changes(&mut r);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!(fds[0].revents, LINUX_POLLIN);
}

#[test]
fn unix_interest_snapshot_preserves_both_directions_and_refreshes_on_fd_replacement() {
    let mut r = runtime();
    let mut fds = [(7, LINUX_POLLIN), (11, LINUX_POLLOUT)].map(|(id, events)| {
        let descriptor = r.allocate_linux_file(1, LinuxFile {
            kind: LinuxFileKind::SocketUnix, resource: id, ..LinuxFile::EMPTY
        }, 0).unwrap();
        fd(descriptor as i32, events)
    });
    FILES_GENERATION.with(|epoch| epoch.set(41));
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    let masks = |r: &Runtime| r.managed[0].readiness_wait.as_ref().unwrap().unix_interests.masks();
    assert_eq!(masks(&r), (1 << 7, 1 << 11));
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(7 + Word::BITS as Word);
    handle_readiness_changes(&mut r);
    assert_eq!(masks(&r), (1 << 7, 1 << 11));
    r.files[fds[0].fd as usize].resource = 13;
    FILES_GENERATION.with(|epoch| epoch.set(42));
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(13);
    handle_readiness_changes(&mut r);
    assert_eq!(masks(&r), (1 << 13, 1 << 11));
    r.unix_ready = LINUX_POLLIN;
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(13);
    handle_readiness_changes(&mut r);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!((fds[0].revents, fds[1].revents), (LINUX_POLLIN, 0));
}

#[test]
fn stable_mixed_32_waiters_query_and_retain_only_the_matching_endpoint() {
    let mut r = runtime();
    r.managed.truncate(1);
    let event = eventfd::create(&mut r, 1, 0, 0).unwrap();
    let mut output = vec![[PollFd::EMPTY; 2]; 32];
    for (index, fds) in output.iter_mut().enumerate() {
        let pid = index + 1;
        if index != 0 { r.managed.push(Process { pid, pcb: pid + 100, ..Process::default() }); }
        let socket = r.allocate_linux_file(pid, LinuxFile {
            kind: LinuxFileKind::SocketUnix, resource: pid, ..LinuxFile::EMPTY
        }, 0).unwrap();
        *fds = [fd(event as i32, LINUX_POLLIN), fd(socket as i32, LINUX_POLLIN)];
        FILES_GENERATION.with(|epoch| epoch.set(41));
        let context = LinuxSyscallContext { number: SYS_POLL,
            args: [fds.as_mut_ptr() as Word, 2, Word::MAX, 0, 0, 0] };
        assert_eq!(sys_poll_action(&mut r, pid, context), EmulationAction::Park);
    }
    r.unix_queries.set(0);
    poll_wait::take_pending_wait_bytes();
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(17);
    handle_readiness_changes(&mut r);
    let scans = if stable_unix_filter_enabled() { 1 } else { 32 };
    assert_eq!(r.unix_queries.get(), scans);
    let wait = r.managed[0].readiness_wait.unwrap();
    let bytes = core::mem::size_of_val(&wait.sources) + core::mem::size_of_val(&wait.deadline)
        + core::mem::size_of_val(&wait.files_generation)
        + core::mem::size_of_val(&wait.unix_interests) + 2 * core::mem::size_of::<i16>();
    assert_eq!(poll_wait::take_pending_wait_bytes(), scans * bytes);
    assert!(r.managed.iter().all(|p| p.readiness_wait.is_some()));
}

#[test]
fn stable_mixed_waits_keep_general_timer_close_and_epoll_fallbacks() {
    for mode in 0..4 {
        let mut r = runtime();
        let event = eventfd::create(&mut r, 1, 0, 0).unwrap();
        let socket = r.allocate_linux_file(1, LinuxFile {
            kind: LinuxFileKind::SocketUnix, resource: 111, ..LinuxFile::EMPTY
        }, 0).unwrap();
        FILES_GENERATION.with(|epoch| epoch.set(11));
        let mut fds = [fd(event as i32, LINUX_POLLIN), fd(socket as i32, LINUX_POLLIN)];
        assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
        r.readiness_changes = READY_UNIX_READ;
        r.unix_wake_targets.note_read(5);
        match mode {
            0 => {
                r.files[event] = LinuxFile::EMPTY;
                FILES_GENERATION.with(|epoch| epoch.set(12));
            }
            1 => {
                r.readiness_changes |= READY_UNIX;
                r.unix_ready = LINUX_POLLHUP;
            }
            2 => {
                r.readiness_changes |= READY_TIMER;
                r.managed[0].readiness_wait.as_mut().unwrap().deadline = Some(99);
            }
            _ => {
                let ep = epoll::create(&mut r, 1, 0).unwrap();
                watch(&mut r, ep, socket, 1, LINUX_POLLIN as u32, 123).unwrap();
                r.files[event] = r.files[ep];
                // The production FileTable invalidates its epoch on this
                // replacement. Epoll registration edits alone do not do so.
                FILES_GENERATION.with(|epoch| epoch.set(12));
                r.unix_queries.set(0);
            }
        }
        handle_readiness_changes(&mut r);
        if mode == 3 {
            assert!(r.unix_queries.get() >= 2);
            assert!(r.managed[0].readiness_wait.is_some());
        } else {
            assert!(r.managed[0].readiness_wait.is_none());
            assert_eq!(fds[0].revents, if mode == 0 { LINUX_POLLNVAL } else { 0 });
            assert_eq!(fds[1].revents, if mode == 1 { LINUX_POLLHUP } else { 0 });
        }
    }
}

#[test]
fn unix_endpoint_filter_obeys_current_fds_and_preserves_general_and_timer_wakes() {
    for case in 0..5 {
        let mut r = runtime();
        let descriptor = r.allocate_linux_file(1, LinuxFile {
            kind: LinuxFileKind::SocketUnix, resource: 111, ..LinuxFile::EMPTY
        }, 0).unwrap();
        let mut fds = [fd(descriptor as i32, LINUX_POLLIN)];
        assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
        r.unix_queries.set(0);
        r.unix_wake_targets.note_read(5);
        r.readiness_changes = READY_UNIX_READ;
        match case {
            0 => { // Shared FD replacement: use its current socket identity.
                r.files[descriptor].resource = 5;
                r.unix_ready = LINUX_POLLIN;
            }
            1 => { // Close must still report NVAL even with a stale source mask.
                r.files[descriptor] = LinuxFile::EMPTY;
            }
            2 => { // Another provider replaces the number while it is parked.
                r.files[descriptor].kind = LinuxFileKind::PipeRead;
                r.pipe.len = 1;
            }
            3 => { // A general close/shutdown source overrides endpoint hints.
                r.readiness_changes |= READY_UNIX;
                r.unix_ready = LINUX_POLLHUP;
            }
            _ => {
                r.readiness_changes |= READY_TIMER;
                r.managed[0].readiness_wait.as_mut().unwrap().deadline = Some(99);
            }
        }
        handle_readiness_changes(&mut r);
        assert!(r.managed[0].readiness_wait.is_none(), "case={case}");
        assert_eq!(fds[0].revents, match case {
            1 => LINUX_POLLNVAL, 3 => LINUX_POLLHUP, 4 => 0, _ => LINUX_POLLIN,
        });
    }
}

#[test]
fn unix_read_and_write_notifications_only_scan_matching_interests() {
    for (events, matching, unrelated) in [
        (LINUX_POLLIN, READY_UNIX_READ, READY_UNIX_WRITE),
        (LINUX_POLLOUT, READY_UNIX_WRITE, READY_UNIX_READ),
    ] {
        let mut r = runtime();
        let descriptor = r
            .allocate_linux_file(
                1,
                LinuxFile {
                    kind: LinuxFileKind::SocketUnix,
                    resource: 111,
                    ..LinuxFile::EMPTY
                },
                0,
            )
            .unwrap();
        let mut fds = [fd(descriptor as i32, events)];
        assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
        assert_eq!(
            r.managed[0].readiness_wait.unwrap().sources,
            READY_UNIX | matching
        );
        r.unix_queries.set(0);
        r.unix_ready = events;
        wake_readiness_waiters(&mut r, unrelated);
        assert_eq!(r.unix_queries.get(), 0);
        assert!(r.managed[0].readiness_wait.is_some());
        r.managed[0].signals_mut().stopped = true;
        wake_readiness_waiters(&mut r, matching);
        assert_eq!(r.unix_queries.get(), 0);
        assert!(r.managed[0].readiness_wait.is_some());
        r.managed[0].signals_mut().stopped = false;
        wake_readiness_waiters(&mut r, matching);
        assert!(r.managed[0].readiness_wait.is_none());
        assert_eq!(fds[0].revents, events);
        RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1)]));
    }
}

#[test]
fn unix_status_changes_wake_zero_event_interests_and_report_hup_or_invalid_fd() {
    for closed in [false, true] {
        let mut r = runtime();
        let descriptor = r
            .allocate_linux_file(
                1,
                LinuxFile {
                    kind: LinuxFileKind::SocketUnix,
                    resource: 111,
                    ..LinuxFile::EMPTY
                },
                0,
            )
            .unwrap();
        let mut fds = [fd(descriptor as i32, 0)];
        assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
        assert_eq!(r.managed[0].readiness_wait.unwrap().sources, READY_UNIX);
        r.unix_queries.set(0);
        r.unix_ready = LINUX_POLLHUP;
        if closed {
            r.files[descriptor] = LinuxFile::EMPTY;
        }
        wake_readiness_waiters(&mut r, READY_UNIX_READ | READY_UNIX_WRITE);
        assert_eq!(r.unix_queries.get(), 0);
        assert!(r.managed[0].readiness_wait.is_some());
        wake_readiness_waiters(&mut r, READY_UNIX);
        assert!(r.managed[0].readiness_wait.is_none());
        let expected = if closed {
            LINUX_POLLNVAL
        } else {
            LINUX_POLLHUP
        };
        assert_eq!(fds[0].revents, expected);
        RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1)]));
    }
}

#[test]
fn readiness_cancelled_slot_reuse_never_resumes_the_previous_owner() {
    let mut r = runtime();
    let mut fds = [fd(4, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    // Cancellation/retirement clears the old wait; a new owner may occupy
    // the same physical process-record slot before another notification.
    r.managed[0] = Process { pid: 2, pcb: 102, ..Process::default() };
    wake_readiness_waiters(&mut r, READY_PIPE);
    RETURNS.with(|values| assert!(values.borrow().is_empty()));
    let context = LinuxSyscallContext { number: SYS_POLL,
        args: [fds.as_mut_ptr() as Word, 1, Word::MAX, 0, 0, 0] };
    assert_eq!(sys_poll_action(&mut r, 2, context), EmulationAction::Park);
    r.pipe.len = 1;
    wake_readiness_waiters(&mut r, READY_PIPE);
    RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(102, 1)]));
}

#[test]
fn readiness_wake_preserves_live_slot_order_when_a_query_installs_a_waiter() {
    for later in [false, true] {
        let mut r = runtime();
        if !later { r.managed.swap(0, 1); }
        let new_slot = usize::from(later);
        r.managed[new_slot] = Process { pid: 2, pcb: 102, ..Process::default() };
        let mut input = [fd(1, LINUX_POLLIN)];
        let mut pipe = [fd(4, LINUX_POLLIN)];
        assert_eq!(poll(&mut r, &mut input, -1), EmulationAction::Park);
        let context = LinuxSyscallContext { number: SYS_POLL,
            args: [pipe.as_mut_ptr() as Word, 1, Word::MAX, 0, 0, 0] };
        let mut wait = read_poll_set(&mut r, 2, context, &mut Vec::new()).unwrap();
        wait.sources = READY_PIPE;
        r.install_wait_on_pump = Some((2, wait));
        r.pipe.len = 1;
        r.mouse_ready = true;
        wake_readiness_waiters(&mut r, READY_INPUT | READY_PIPE);
        assert_eq!(input[0].revents, LINUX_POLLIN);
        if later {
            RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1), (102, 1)]));
            assert!(r.managed[new_slot].readiness_wait.is_none());
        } else {
            RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1)]));
            assert!(r.managed[new_slot].readiness_wait.is_some());
            wake_readiness_waiters(&mut r, READY_PIPE);
            RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1), (102, 1)]));
        }
        assert_eq!(pipe[0].revents, LINUX_POLLIN);
    }
}

#[test]
fn readiness_walk_completes_waiters_in_root_directory_and_unindexed_slots() {
  for slot in [131, 192, 255, 256, 447, WaiterSlots::PREFIX, WaiterSlots::PREFIX + 17] {
    let mut r = runtime();
    r.managed.resize_with(slot + 1, Process::default);
    r.managed[slot] = Process { pid: 2, pcb: 102, ..Process::default() };
    let mut fds = [fd(4, LINUX_POLLIN)];
    let context = LinuxSyscallContext { number: SYS_POLL,
        args: [fds.as_mut_ptr() as Word, 1, Word::MAX, 0, 0, 0] };
    assert_eq!(sys_poll_action(&mut r, 2, context), EmulationAction::Park);
    r.pipe.len = 1;
    wake_readiness_waiters(&mut r, READY_PIPE);
    assert_eq!(fds[0].revents, LINUX_POLLIN);
    RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(102, 1)]));
  }
}

#[test]
fn earliest_poll_timeout_matches_live_rows_after_replacement_cancellation_and_stop() {
    let mut slots = WaiterSlots::new();
    let limit = WaiterSlots::PREFIX + 13;
    let mut entries = vec![None; limit];
    let mut stopped = vec![false; limit];
    let mut sequence = 311usize;
    let mut next = || {
        sequence = sequence.wrapping_mul(1664525).wrapping_add(1013904223);
        sequence >> 9
    };
    for step in 0..6000 {
        let slot = next() % limit;
        match next() % 8 {
            0 => stopped[slot] = !stopped[slot],
            1 => entries[slot] = None, // cancellation may leave a stale hint
            2 => {
                entries[slot] = None;
                slots.remove(slot);
            }
            _ => {
                let end = match next() % 6 {
                    0 => None,
                    1 => Some(Word::MAX),
                    _ => Some(next() % 18),
                };
                let source = if next() % 2 != 0 { READY_TIMER } else { READY_PIPE_WRITE };
                slots.insert(slot, source, end);
                entries[slot] = end;
            }
        }
        for len in [next() % limit, WaiterSlots::PREFIX, limit] {
            let live = |index: usize| if stopped[index] { None } else { entries[index] };
            assert_eq!(slots.next_deadline(len, live), (0..len).filter_map(live).min(),
                "step={step} limit={len}");
        }
    }
}

#[test]
fn an_unexpected_timeout_value_falls_back_to_live_timers() {
    let mut slots = WaiterSlots::new();
    slots.insert(2, READY_UNIX, Some(10));
    slots.insert(3, READY_PIPE, Some(20));
    assert_eq!(slots.next_deadline(4, |i| match i {
        2 => Some(30),
        3 => Some(20),
        _ => None,
    }), Some(20));
}

#[test]
fn missing_timeout_order_keeps_existing_and_new_timeouts_eligible() {
    let limit = WaiterSlots::PREFIX + 2;
    let mut slots = WaiterSlots::new();
    slots.insert(12, READY_TIMER, None);
    slots.insert(15, READY_PIPE_READ, Some(172));
    slots.insert(21, READY_UNIX, Some(244));
    slots.drop_timeout_order();
    slots.insert(38, READY_UNIX, Some(8));
    slots.insert(21, READY_UNIX, None);
    slots.insert(limit - 1, READY_PIPE_WRITE, Some(16));
    let mut rows = vec![None; limit];
    rows[15] = Some(172);
    rows[38] = Some(8);
    rows[limit - 1] = Some(16);
    for (remove, earliest) in [(None, Some(8)), (Some(38), Some(16)),
        (Some(limit - 1), Some(172)), (Some(15), None)]
    {
        if let Some(slot) = remove {
            slots.remove(slot);
            rows[slot] = None;
        }
        assert_eq!(slots.next_deadline(limit, |slot| rows[slot]), earliest);
        let mut cursor = 0;
        let mut observed = Vec::new();
        while let Some(i) = slots.next_wake(cursor, limit, READY_TIMER, Word::MAX) {
            assert!(i >= cursor && i < limit);
            if i == 12 || rows[i].is_some() { observed.push(i); }
            cursor = i + 1;
        }
        assert_eq!(observed, (0..limit).filter(|&i| i == 12 || rows[i].is_some()).collect::<Vec<_>>());
    }
}

#[test]
fn earliest_poll_timeout_skips_provider_only_waits_and_checks_ties_live() {
    let mut slots = WaiterSlots::new();
    for slot in 0..200 {
        slots.insert(slot, READY_TIMER, (slot >= 50).then_some(300 - slot / 2));
    }
    let mut visits = Vec::new();
    let end = slots.next_deadline(200, |slot| {
        visits.push(slot);
        (slot >= 50 && slot < 198).then_some(300 - slot / 2)
    });
    assert_eq!(end, Some(202));
    if option_env!("NANAMI_SPARSE_READINESS") != Some("0") {
        assert_eq!(visits.len(), 3);
    }
}

#[test]
fn timer_updates_during_delivery_match_a_live_table_walk() {
    // A retry may move a PTY deadline or repark a later waiter.
    // Cover the indexed prefix, a short table, and the unindexed tail.
    let len = WaiterSlots::PREFIX + 39;
    let mut slots = WaiterSlots::new();
    let mut rows = vec![None; len];
    let mut state = 21u32;
    let mut step = |n: usize| {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        (state as usize >> 4) % n
    };
    let change = |i: usize, x: usize, s: &mut WaiterSlots, rows: &mut [Option<(Word, Option<Word>)>]| {
        if x % 5 == 0 {
            s.remove(i);
            rows[i] = None;
        } else {
            let src = if x % 3 == 0 { READY_TIMER } else { READY_UNIX_READ };
            let end = (x & 1 != 0).then_some(x % 31);
            s.insert(i, src, end);
            rows[i] = Some((src, end));
        }
    };
    for i in 0..len { change(i, step(10000), &mut slots, &mut rows); }
    for pass in 0..160 {
        if pass == 120 { slots.drop_timeout_order(); }
        let limit = step(len + 1);
        let mut now = step(30);
        let mut from = 0;
        while from < limit {
            change(step(len), step(10000), &mut slots, &mut rows);
            let ready = |i: usize| rows[i].is_some_and(|(src, d)|
                src & READY_TIMER != 0 || d.is_some_and(|t| t <= now));
            let candidate = slots.next_wake(from, limit, READY_TIMER, now).unwrap_or(limit);
            assert!((from..=limit).contains(&candidate));
            assert!(!(from..candidate).any(ready));
            from = candidate + 1;
            if step(16) == 0 { now += 1; }
        }
        let live = |i: usize| rows[i].and_then(|(_, end)| end).filter(|_| (i + pass) % 7 != 0);
        assert_eq!(slots.next_deadline(limit, live), (0..limit).filter_map(live).min());
    }
}

#[test]
fn timer_wake_visits_live_providers_and_expired_slots_in_process_order() {
    let prefix = WaiterSlots::PREFIX;
    let limit = prefix + 2;
    let mut slots = WaiterSlots::new();
    let mut rows = vec![None; limit];
    let mut set = |slot: usize, source, deadline| {
        slots.insert(slot, source, deadline);
        rows[slot] = Some((source, deadline));
    };
    for slot in 0..limit {
        set(slot, READY_UNIX, Some(1000 + slot));
    }
    for i in [3, 44, 168, 445] { set(i, READY_TIMER, None); }
    for i in [9, 73, 145] { set(i, READY_OBJECT | READY_TIMER, Some(1300)); }
    for i in [443, 101, 32, 5, 67, 83, 340, 88] { set(i, READY_PTY, Some(32)); }
    let check = |slots: &WaiterSlots, rows: &[Option<(Word, Option<Word>)>], now: Word| {
        let mut seen = Vec::new();
        let mut cursor = 0;
        while let Some(i) = slots.next_wake(cursor, limit, READY_TIMER, now) {
            assert!(i >= cursor && i < limit);
            cursor = i + 1;
            seen.push(i);
        }
        let expected = |i: usize| {
            i >= prefix || rows[i].is_some_and(|(src, deadline)|
                src & READY_TIMER != 0 || deadline.is_some_and(|end| end <= now))
        };
        assert_eq!(seen.iter().copied().filter(|&i| expected(i)).collect::<Vec<_>>(),
            (0..limit).filter(|&i| expected(i)).collect::<Vec<_>>());
        seen.len()
    };
    let dense = option_env!("NANAMI_SPARSE_READINESS") == Some("0");
    assert_eq!(check(&slots, &rows, 31), if dense { limit } else { 9 });
    assert_eq!(check(&slots, &rows, 32), if dense { limit } else { 17 });
    // More than eight simultaneous deadlines fall back to the bitmap.
    check(&slots, &rows, 1100);
    check(&slots, &rows, Word::MAX);
    for i in [44, 145, 443, 340, 5] { slots.remove(i); rows[i] = None; }
    assert_eq!(check(&slots, &rows, 32), if dense { limit } else { 12 });
    // A provider registered during this pass can precede the next timeout.
    assert_eq!(slots.next_wake(0, limit, READY_TIMER, 32), Some(if dense { 0 } else { 3 }));
    slots.insert(4, READY_TIMER, Some(1300));
    assert_eq!(slots.next_wake(4, limit, READY_TIMER, 32), Some(4));
    slots.insert(4, READY_UNIX, Some(1300));
    assert_eq!(slots.next_wake(4, limit, READY_TIMER, 32), Some(if dense { 4 } else { 9 }));
    slots.insert(4, READY_UNIX, Some(31));
    assert_eq!(slots.next_wake(4, limit, READY_TIMER, 32), Some(4));
    for src in [READY_UNIX, READY_TIMER | READY_OBJECT, READY_PIPE_READ] {
        for from in 0..=limit {
            assert_eq!(slots.next_wake(from, limit, src, 32), slots.next_wake(from, limit, src, Word::MAX));
        }
    }
}

#[test]
fn readiness_visits_only_matching_slots_for_indexed_sources() {
    let mut r = runtime();
    let mut fds = [fd(4, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    let seed = r.managed[0].readiness_wait.unwrap();
    let prefix = WaiterSlots::PREFIX;
    r.managed.resize_with(prefix + 2, Process::default);
    let sources = [READY_INPUT, READY_UNIX_READ, READY_TIMER, READY_PIPE_READ,
        READY_PIPE_WRITE, READY_OBJECT, READY_UNIX_READ | READY_TIMER, READY_UNIX_WRITE,
        object_readable(18), READY_OBJECT | object_writable(12), READY_DRM_SYNC, READY_UNIX];
    for slot in 0..prefix + 2 {
        let pid = slot + 10;
        r.managed[slot].pid = pid;
        assert!(r.park_readiness_wait(pid, ReadinessWait {
            sources: sources[slot % sources.len()],
            deadline: (slot % 13 == 5).then_some(350),
            ..seed
        }));
    }
    let check = |r: &Runtime| {
        for source in [READY_PIPE_READ, READY_PIPE_WRITE, READY_UNIX_READ, READY_TIMER,
            READY_UNIX_WRITE, READY_DRM_SYNC, READY_UNIX, READY_OBJECT, object_readable(12),
            object_readable(18) | object_writable(17), READY_OBJECT | object_writable(12),
            READY_PIPE_READ | READY_TIMER, READY_PIPE, READY_UNIX_READ | object_writable(12), 0]
        {
            let limit = r.managed.len();
            let filter = match source {
                READY_PIPE_READ | READY_PIPE_WRITE | READY_UNIX_READ | READY_TIMER => Some(source),
                v if v != 0 && v & !(READY_OBJECT_HINTS | READY_OBJECT) == 0 => {
                    Some(READY_OBJECT_HINTS | READY_OBJECT)
                }
                _ => None,
            };
            let mut cursor = 0;
            loop {
                let expected = (cursor..limit).find(|&slot| {
                    option_env!("NANAMI_SPARSE_READINESS") == Some("0")
                        || slot >= prefix || r.managed[slot].readiness_wait.as_ref().is_some_and(|w| {
                            filter.is_none_or(|mask| w.sources & mask != 0
                                || (mask & READY_TIMER != 0 && w.deadline.is_some()))
                        })
                });
                let next = r.readiness_waiters.next_wake(cursor, limit, source, Word::MAX);
                assert_eq!(next, expected, "source={source:#x} cursor={cursor}");
                let Some(slot) = next else { break; };
                cursor = slot + 1;
            }
        }
    };
    check(&r);
    for slot in (0..prefix).step_by(3) {
        r.clear_readiness_wait_at(slot);
    }
    for slot in (0..prefix).step_by(5) {
        assert!(r.park_readiness_wait(slot + 10, ReadinessWait {
            sources: READY_PIPE_WRITE | READY_UNIX_READ, deadline: Some(72), ..seed
        }));
    }
    check(&r);
}

#[test]
fn readiness_sparse_slots_match_prefix_bits_and_keep_the_unindexed_tail() {
    let mut slots = WaiterSlots::new();
    let word = Word::BITS as usize;
    let prefix = WaiterSlots::PREFIX;
    let indices = [0, word - 1, word, 2 * word - 1, 2 * word, 3 * word, 4 * word, 6 * word,
        prefix - 1, prefix, prefix + 17];
    for index in indices { slots.insert(index, Word::MAX, None); }
    for limit in [0, 1, word, word + 1, 2 * word, 256, 257, 385, prefix - 1, prefix, prefix + 20] {
        for from in 0..=limit + 1 {
            let expected = (from..limit).find(|index| {
                option_env!("NANAMI_SPARSE_READINESS") == Some("0")
                    || *index >= prefix || indices.contains(index)
            });
            assert_eq!(slots.next(from, limit), expected, "from={from} limit={limit}");
        }
    }
    for index in indices { slots.remove(index); }
    let expected = if option_env!("NANAMI_SPARSE_READINESS") == Some("0") {
        Some(0)
    } else { None };
    assert_eq!(slots.next(0, prefix), expected);
    assert_eq!(slots.next(prefix, prefix + 1), Some(prefix));
}

#[test]
fn readiness_sparse_cancellation_is_pruned_and_reparking_registers_again() {
    let mut r = runtime();
    r.managed.resize_with(128, Process::default);
    let mut fds = [fd(4, LINUX_POLLIN)];
    for _ in 0..8 {
        assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
        r.managed[0].readiness_wait = None; // Signal cancellation/exec cleanup.
        wake_readiness_waiters(&mut r, READY_PIPE);
        if option_env!("NANAMI_SPARSE_READINESS") != Some("0") {
            assert_eq!(r.readiness_waiters.next(0, r.managed.len()), None);
        }
        RETURNS.with(|values| assert!(values.borrow().is_empty()));
    }
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    r.pipe.len = 1;
    wake_readiness_waiters(&mut r, READY_PIPE);
    assert_eq!(fds[0].revents, LINUX_POLLIN);
    RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1)]));
}

#[test]
fn readiness_sparse_retired_slots_do_not_resume_but_new_owners_can_park() {
    for retired_pid in [false, true] {
        let mut r = runtime();
        let mut fds = [fd(4, LINUX_POLLIN)];
        assert_eq!(poll(&mut r, &mut fds, 25), EmulationAction::Park);
        if retired_pid { r.managed[0].pid = 0; } else { r.managed[0].exited = true; }
        r.monotonic_ticks = 125;
        wake_readiness_waiters(&mut r, READY_TIMER);
        RETURNS.with(|values| assert!(values.borrow().is_empty()));
        r.managed[0] = Process { pid: 2, pcb: 102, ..Process::default() };
        let context = LinuxSyscallContext { number: SYS_POLL,
            args: [fds.as_mut_ptr() as Word, 1, Word::MAX, 0, 0, 0] };
        assert_eq!(sys_poll_action(&mut r, 2, context), EmulationAction::Park);
        r.pipe.len = 1;
        wake_readiness_waiters(&mut r, READY_PIPE);
        RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(102, 1)]));
    }
}

#[test]
fn stopped_readiness_waiter_only_wakes_after_continue() {
    let mut r = runtime();
    let mut fds = [fd(4, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    r.managed[0].signals_mut().stopped = true;
    r.pipe.len = 1;
    wake_readiness_waiters(&mut r, READY_PIPE);
    assert!(r.managed[0].readiness_wait.is_some());
    RETURNS.with(|values| assert!(values.borrow().is_empty()));
    r.managed[0].signals_mut().stopped = false;
    wake_readiness_waiters(&mut r, READY_PIPE);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!(fds[0].revents, LINUX_POLLIN);
    RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1)]));
}

#[test]
#[ignore = "host timings for poll snapshots"]
fn poll_snapshot_benchmark() {
    use std::{hint::black_box, time::Instant};
    println!("SNAPSHOT bytes={}", std::mem::size_of::<ReadinessWait>());
    for count in [1, 2, 8, 16, 32, 64, 65, 128, 256] {
        let mut r = runtime();
        let mut fds = vec![fd(-1, 0); count];
        fds[count - 1] = fd(4, LINUX_POLLIN);
        let n = 30_000;
        let start = Instant::now();
        for _ in 0..n {
            assert_eq!(poll(black_box(&mut r), &mut fds, -1), EmulationAction::Park);
            wake_readiness_waiters(black_box(&mut r), READY_PIPE);
            r.pipe.len = 1;
            wake_readiness_waiters(black_box(&mut r), READY_PIPE);
            assert!(r.managed[0].readiness_wait.is_none());
            assert_eq!(fds[count - 1].revents, LINUX_POLLIN);
            r.pipe.len = 0;
            RETURNS.with(|v| v.borrow_mut().clear());
        }
        println!("SNAPSHOT n={count} ns={}", start.elapsed().as_nanos() / n);
    }
}

#[test]
fn readiness_snapshot_boundaries_keep_parked_interests_and_completion_counts() {
    for count in [0, 1, 8, 9, 63, 64, 65, LINUX_FD_MAX] {
        let mut r = runtime();
        let mut output = vec![fd(4, LINUX_POLLIN); count];
        assert_eq!(poll(&mut r, &mut output, 25), EmulationAction::Park);
        for entry in &mut output {
            entry.fd = 999;
        }
        for _ in 0..32 {
            wake_readiness_waiters(&mut r, READY_PIPE);
            let wait = r.managed[0].readiness_wait.as_ref().unwrap();
            assert_eq!(wait.count, count);
            let saved = r.readiness_waiters.parked_entries(0, wait).unwrap();
            assert_eq!(saved.len(), count);
            for entry in saved {
                assert_eq!((entry.fd, entry.events, entry.revents), (4, LINUX_POLLIN, 0));
            }
        }
        if count == 0 {
            r.monotonic_ticks = 125;
            wake_readiness_waiters(&mut r, READY_TIMER);
        } else {
            r.pipe.len = 1;
            wake_readiness_waiters(&mut r, READY_PIPE);
        }
        assert!(r.managed[0].readiness_wait.is_none());
        assert_eq!(r.clocks, 1);
        for entry in &output {
            assert_eq!((entry.fd, entry.revents), (4, LINUX_POLLIN));
        }
        RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, count as isize)]));
    }
}

#[test]
fn pending_poll_scans_preserve_interest_tail_and_nonzero_select_error_results() {
    for select in [false, true] {
      for count in [1, 8, 9, PollFd::INLINE] {
        let mut r = runtime();
        let descriptor = if select { 5 } else { 4 };
        if select { r.pipe.readers = 0; }
        let mut entries = [PollFd::EMPTY; PollFd::INLINE];
        entries[0] = fd(descriptor, if select { LINUX_POLLPRI } else { LINUX_POLLIN });
        if count < PollFd::INLINE {
            entries[PollFd::INLINE - 1] = PollFd { fd: 47, events: 0x1234, revents: 0x5678 };
        }
        let mut output = [PollFd::EMPTY; LINUX_FD_MAX];
        output[0] = fd(descriptor, LINUX_POLLIN);
        let context = LinuxSyscallContext {
            number: if select { SYS_SELECT } else { SYS_POLL },
            args: if select { [6, 0, 0, 0, 0, 0] }
                else { [output.as_mut_ptr() as Word, count, Word::MAX, 0, 0, 0] },
        };
        assert!(r.park_readiness_wait(1, ReadinessWait {
            context, unix_io_resource: 0, entries, count, sources: READY_PIPE, files_generation: 0, unix_interests: Default::default(), deadline: None, select,
        }));
        poll_wait::take_pending_wait_bytes();
        for _ in 0..32 {
            wake_readiness_waiters(&mut r, READY_PIPE);
            let wait = r.managed[0].readiness_wait.as_ref().unwrap();
            assert_eq!((wait.context.number, wait.context.args), (context.number, context.args));
            assert_eq!((wait.count, wait.select, wait.deadline), (count, select, None));
            assert_eq!((wait.entries[0].fd, wait.entries[0].events),
                (descriptor, if select { LINUX_POLLPRI } else { LINUX_POLLIN }));
            assert_eq!(wait.entries[0].revents, if select { LINUX_POLLERR } else { 0 });
            assert_eq!(wait.sources, if select { READY_PIPE } else { READY_PIPE | READY_PIPE_READ });
            if count < PollFd::INLINE {
                let tail = &wait.entries[PollFd::INLINE - 1];
                assert_eq!((tail.fd, tail.events, tail.revents), (47, 0x1234, 0x5678));
            }
        }
        let bytes = poll_wait::take_pending_wait_bytes();
        println!("POLL-PENDING-FIELDS select={select} count={count} scans=32 bytes={bytes}");
        RETURNS.with(|v| assert!(v.borrow().is_empty()));
        // Closing the descriptor must still complete the saved wait with its
        // original syscall semantics; no inactive sentinel becomes an interest.
        r.files[descriptor as usize] = LinuxFile::EMPTY;
        wake_readiness_waiters(&mut r, READY_PIPE);
        if select {
            RETURNS.with(|v| assert_eq!(&*v.borrow(), &[(101, -(EBADF as isize))]));
        } else {
            RETURNS.with(|v| assert_eq!(&*v.borrow(), &[(101, 1)]));
            assert_eq!(output[0].revents, LINUX_POLLNVAL);
        }
        assert!(r.managed[0].readiness_wait.is_none());
      }
    }
}

#[test]
fn pty_deadline_is_published_before_scan_and_preserves_the_interest_snapshot() {
    let mut r = runtime();
    let descriptor = r.files.len() as i32;
    r.files.push(LinuxFile {
        kind: LinuxFileKind::PtySlave,
        ..LinuxFile::EMPTY
    });
    let mut entries = [PollFd::EMPTY; PollFd::INLINE];
    entries[0] = fd(descriptor, LINUX_POLLIN);
    let context = LinuxSyscallContext {
        number: SYS_READ,
        args: [descriptor as Word, 17, 29, 0, 0, 0],
    };
    assert!(r.park_readiness_wait(1, ReadinessWait {
        context,
        unix_io_resource: 0,
        entries,
        count: 1,
        sources: READY_PTY,
        files_generation: 0,
        unix_interests: Default::default(),
        deadline: Some(110),
        select: false,
    }));
    r.pty_deadline_override = Some(Some(180));
    wake_readiness_waiters(&mut r, READY_PTY);
    assert_eq!(r.pty_observed_deadline.get(), Some(180));
    let wait = r.managed[0].readiness_wait.as_ref().unwrap();
    assert_eq!(wait.deadline, Some(180));
    assert_eq!(wait.context.args, context.args);
    assert_eq!(wait.entries[0].fd, descriptor);
    assert_eq!(
        (wait.count, wait.sources, wait.select),
        (1, READY_PTY, false)
    );
    assert_eq!(r.arms.last(), Some(&Some(180)));
    for deadline in [None, Some(170)] {
        r.pty_deadline_override = Some(deadline);
        wake_readiness_waiters(&mut r, READY_PTY);
        assert_eq!(r.pty_observed_deadline.get(), deadline);
        assert_eq!(r.readiness_waiters.next_deadline(1,
            |slot| r.managed[slot].readiness_wait.as_ref()?.deadline), deadline);
        if option_env!("NANAMI_SPARSE_READINESS") != Some("0") {
            assert_eq!(r.readiness_waiters.next_wake(0, 1, READY_TIMER, Word::MAX), deadline.map(|_| 0));
        }
    }
}

#[test]
fn infinite_wait_only_rechecks_its_sources_and_snapshots_guest_interest() {
    let mut r = runtime();
    let mut fds = [fd(1, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    assert_eq!(r.clocks, 0);
    let pumps = r.pumps;
    wake_readiness_waiters(&mut r, READY_NETWORK | READY_TIMER);
    assert_eq!(r.pumps, pumps);
    // Guest shared memory changes must not change the already parked interest.
    fds[0].fd = 999;
    r.mouse_ready = true;
    wake_readiness_waiters(&mut r, READY_INPUT);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!(fds[0].revents, LINUX_POLLIN);
    RETURNS.with(|v| assert_eq!(&*v.borrow(), &[(101, 1)]));
}
#[test]
fn wide_poll_owns_its_snapshot_across_rescans_and_discards_it_on_cancel() {
    let mut r = runtime();
    let mut entries = vec![fd(-1, 0); 1100];
    entries[1099] = fd(1, LINUX_POLLIN);
    assert_eq!(poll(&mut r, &mut entries, -1), EmulationAction::Park);
    entries[1099] = fd(999, 0);
    wake_readiness_waiters(&mut r, READY_INPUT);
    assert!(r.managed[0].readiness_wait.is_some());
    r.mouse_ready = true;
    wake_readiness_waiters(&mut r, READY_INPUT);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!(entries[1099].revents, LINUX_POLLIN);
    assert!(r.readiness_waiters.take_entries(0).is_empty());
    r.mouse_ready = false;
    entries[1099] = fd(1, LINUX_POLLIN);
    assert_eq!(poll(&mut r, &mut entries, -1), EmulationAction::Park);
    r.clear_readiness_wait(1);
    assert!(r.readiness_waiters.take_entries(0).is_empty());
    wake_readiness_waiters(&mut r, READY_INPUT);
    RETURNS.with(|v| assert_eq!(&*v.borrow(), &[(101, 1)]));
}

#[test]
fn finite_wait_is_one_shot_and_not_rescanned_by_early_timer() {
    let mut r = runtime();
    let mut fds = [fd(1, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, 25), EmulationAction::Park);
    assert_eq!(r.arms, [Some(125)]);
    r.monotonic_ticks = 124;
    wake_readiness_waiters(&mut r, READY_TIMER);
    assert_eq!(r.pumps, 1);
    r.monotonic_ticks = 125;
    wake_readiness_waiters(&mut r, READY_TIMER);
    assert_eq!(fds[0].revents, 0);
    assert!(r.managed[0].readiness_wait.is_none());
    RETURNS.with(|v| assert_eq!(&*v.borrow(), &[(101, 0)]));
}
#[test]
fn ready_at_park_boundary_and_pipe_changes_wake_once() {
    let mut r = runtime();
    let mut fds = [fd(4, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    r.pipe.len = 1;
    r.readiness_changes = READY_PIPE;
    handle_readiness_changes(&mut r);
    handle_readiness_changes(&mut r);
    RETURNS.with(|v| assert_eq!(&*v.borrow(), &[(101, 1)]));
    assert_eq!(r.readiness_changes, 0);
}
#[test]
fn completion_propagates_to_an_earlier_waiter_before_next_receive() {
    let mut r = runtime();
    r.managed[1].pid = 2;
    r.managed[1].pcb = 102;
    let writer = LinuxSyscallContext {
        number: SYS_WRITE,
        args: [5, 4096, 8, 0, 0, 0],
    };
    let reader = LinuxSyscallContext {
        number: SYS_READ,
        args: [4, 8192, 8, 0, 0, 0],
    };
    assert!(pipe_wait::park(&mut r, 1, writer));
    assert!(pipe_wait::park(&mut r, 2, reader));
    r.pipe.len = LINUX_PIPE_BYTES;
    r.io_result = Ok(8);
    r.drain_pipe_on_read = true;
    r.readiness_changes = READY_PIPE;
    handle_readiness_changes(&mut r);
    assert!(r.managed.iter().all(|p| p.readiness_wait.is_none()));
    RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(102, 8), (101, 8)]));
    assert_eq!(r.readiness_changes, 0);
}
#[test]
fn alarm_failure_rolls_back_wait_and_invalid_arguments_do_not_park() {
    let mut r = runtime();
    r.alarm_error = true;
    assert_eq!(poll(&mut r, &mut [], 1), EmulationAction::Return(-5));
    assert!(r.managed[0].readiness_wait.is_none());
    let mut fds = [fd(-1, 0); LINUX_POLLFD_MAX + 1];
    assert_eq!(poll(&mut r, &mut fds, 0), EmulationAction::Return(-22));
    assert_eq!(
        sys_poll_action(
            &mut r,
            1,
            LinuxSyscallContext {
                number: SYS_POLL,
                args: [0, 1, 0, 0, 0, 0]
            }
        ),
        EmulationAction::Return(-14)
    );
}
#[test]
fn ppoll_timespec_validation_remaining_time_and_temporary_mask() {
    let mut r = runtime();
    let mut ts = [0i64, 25_000_000];
    let mut mask = 0u64;
    let mut ctx = LinuxSyscallContext {
        number: SYS_PPOLL,
        args: [
            0,
            0,
            ts.as_mut_ptr() as Word,
            &mut mask as *mut _ as Word,
            8,
            0,
        ],
    };
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);
    r.monotonic_ticks = 125;
    wake_readiness_waiters(&mut r, READY_TIMER);
    assert_eq!(ts, [0, 0]);
    ts[1] = -1;
    assert_eq!(
        sys_poll_action(&mut r, 1, ctx),
        EmulationAction::Return(-22)
    );
    assert_eq!(ts, [0, -1]);
    ts[1] = 1_000_000_000;
    assert_eq!(
        sys_poll_action(&mut r, 1, ctx),
        EmulationAction::Return(-22)
    );
    assert_eq!(ts, [0, 1_000_000_000]);
    mask = 1;
    ts = [0, 1];
    std::hint::black_box(&mut ts);
    std::hint::black_box(mask);
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);
    assert_eq!(r.managed[0].signals().unwrap().blocked, 1);
    r.monotonic_ticks += 1;
    wake_readiness_waiters(&mut r, READY_TIMER);
    assert_eq!(r.managed[0].signals().unwrap().blocked, 0);
    ctx.args[4] = 16;
    assert_eq!(
        sys_poll_action(&mut r, 1, ctx),
        EmulationAction::Return(-22)
    );
}
#[test]
fn select_counts_ready_bits_masks_nfds_and_checks_exception_set() {
    let mut r = runtime();
    let mut sets = [1usize << 2 | 1 << 50, 1usize << 2, 1usize << 2];
    let mut ts = [0i64; 2];
    let mut ctx = LinuxSyscallContext {
        number: SYS_SELECT,
        args: [
            3,
            sets.as_mut_ptr() as Word,
            unsafe { sets.as_mut_ptr().add(1) } as Word,
            unsafe { sets.as_mut_ptr().add(2) } as Word,
            ts.as_mut_ptr() as Word,
            0,
        ],
    };
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(2));
    assert_eq!(sets, [4, 4, 0]);
    sets[2] = 1 << 30;
    std::hint::black_box(&sets);
    ctx.args[0] = 31;
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(-9));
}

#[test]
fn sparse_select_entries_match_scalar_fd_scan_at_every_nfds_boundary() {
    let mut r = runtime();
    let mut seed = 0x13579bdfusize;
    for number in [SYS_SELECT, SYS_PSELECT6] {
        for nfds in 0..=LINUX_FD_MAX {
            for sample in 0..20 {
                const WORDS: usize = LINUX_FD_MAX.div_ceil(Word::BITS as usize);
                let mut sets = [[0usize; WORDS]; 3];
                for (index, set) in sets.iter_mut().flatten().enumerate() {
                    seed = seed.wrapping_mul(6364136223846793005usize).wrapping_add(1);
                    *set = match sample {
                        0 => 0,
                        1 => usize::MAX,
                        2 => 1usize << 63,
                        3 => 1usize << (nfds.min(63)),
                        4 => (1usize << index) | (1usize << (63 - index)),
                        _ => seed,
                    };
                }
                let mut ctx = LinuxSyscallContext {
                    number,
                    args: [nfds, sets.as_ptr() as Word,
                        unsafe { sets.as_ptr().add(1) } as Word,
                        unsafe { sets.as_ptr().add(2) } as Word, 0, 0],
                };
                // Exercise absent sets as well as overlapping requested bits.
                if sample % 3 == 0 { ctx.args[2] = 0; sets[1].fill(0); }
                let expected: Vec<_> = (0..nfds).filter_map(|fd| {
                    let word = fd / Word::BITS as usize;
                    let bit = 1usize << (fd % Word::BITS as usize);
                    let events = (if sets[0][word] & bit != 0 { LINUX_POLLIN } else { 0 })
                        | (if sets[1][word] & bit != 0 { LINUX_POLLOUT } else { 0 })
                        | (if sets[2][word] & bit != 0 { LINUX_POLLPRI } else { 0 });
                    (events != 0).then_some((fd as i32, events, 0i16))
                }).collect();
                let mut wide = Vec::new();
                let wait = read_poll_set(&mut r, 1, ctx, &mut wide).unwrap();
                let entries = if wide.is_empty() { &wait.entries[..wait.count] } else { &wide[..] };
                assert_eq!(entries.len(), wait.count);
                let actual: Vec<_> = entries.iter()
                    .map(|entry| (entry.fd, entry.events, entry.revents)).collect();
                assert_eq!(actual, expected);
                assert!(wait.select);
            }
        }
    }
    r.copy_error = true;
    let empty = LinuxSyscallContext { number: SYS_SELECT, args: [0, 1, 2, 3, 0, 0] };
    assert_eq!(read_poll_set(&mut r, 1, empty, &mut Vec::new()).unwrap().count, 0);
}
#[test]
fn select_results_batch_present_sets_in_order_and_preserve_aliases() {
    for number in [SYS_SELECT, SYS_PSELECT6] {
        for mask in 0usize..8 {
            for alias in [false, true] {
                let mut r = runtime(); let mut sets = [7usize; 3];
                let base = sets.as_mut_ptr() as Word;
                let pointers = core::array::from_fn::<_, 3, _>(|i| {
                    if mask & (1 << i) == 0 { 0 } else { base + if alias { 0 } else { i * 8 } }
                });
                let ctx = LinuxSyscallContext { number, args: [3, pointers[0], pointers[1], pointers[2], 0, 0] };
                let mut wait = read_poll_set(&mut r, 1, ctx, &mut Vec::new()).unwrap();
                for entry in &mut wait.entries[..wait.count] {
                    entry.revents = [LINUX_POLLIN, LINUX_POLLOUT, LINUX_POLLPRI][entry.fd as usize];
                }
                SELECT_BATCH_CALLS.with(|n| n.set(0));
                assert_eq!(write_poll_set(&mut r, 1, &wait, &[]), Ok(mask.count_ones() as usize));
                let mut expected = [7usize; 3];
                for i in 0..3 {
                    if pointers[i] != 0 { expected[if alias { 0 } else { i }] = 1 << i; }
                }
                assert_eq!(sets, expected);
                SELECT_BATCH_CALLS.with(|n| assert_eq!(n.get(), usize::from(mask.count_ones() >= 2)));
            }
        }
    }
}

#[test]
fn select_outputs_boundary_fds_without_touching_the_tail() {
    for number in [SYS_SELECT, SYS_PSELECT6] {
        for nfds in [1, 31, 63, 64, 65, 127, 128, 129, 193, LINUX_FD_MAX] {
            let mut r = runtime();
            let mut sets = [[usize::MAX; 5]; 3];
            let context = LinuxSyscallContext { number,
                args: [nfds, sets[0].as_mut_ptr() as Word, sets[1].as_mut_ptr() as Word,
                    sets[2].as_mut_ptr() as Word, 0, 0] };
            let mut wide = Vec::new();
            let mut wait = read_poll_set(&mut r, 1, context, &mut wide).unwrap();
            let entries = if wide.is_empty() { &mut wait.entries[..wait.count] } else { &mut wide[..] };
            assert_eq!(entries.len(), nfds);
            for entry in entries {
                if entry.fd as usize == nfds - 1 {
                    entry.revents = LINUX_POLLIN | LINUX_POLLOUT | LINUX_POLLPRI;
                }
            }
            assert_eq!(write_poll_set(&mut r, 1, &wait, &wide), Ok(3));
            for set in sets {
                let words = nfds.div_ceil(64);
                for (index, value) in set.iter().copied().enumerate() {
                    let expected = if index >= words {
                        usize::MAX
                    } else if index == words - 1 {
                        1 << ((nfds - 1) % 64)
                    } else {
                        0
                    };
                    assert_eq!(value, expected, "nfds={nfds} index={index}");
                }
            }
        }
    }
}

#[test]
fn select_result_batch_keeps_fault_prefix_and_skips_zero_nfds_outputs() {
    for fail in 0..3 {
        let mut r = runtime(); let mut sets = [7usize; 3]; let base = sets.as_mut_ptr() as Word;
        let ctx = LinuxSyscallContext { number: SYS_SELECT, args: [3, base, base + 8, base + 16, 0, 0] };
        let mut wait = read_poll_set(&mut r, 1, ctx, &mut Vec::new()).unwrap();
        for entry in &mut wait.entries[..wait.count] { entry.revents = 0; }
        COPYOUT_ATTEMPTS.with(|n| n.set(0)); COPYOUT_FAIL_AT.with(|n| n.set(Some(fail)));
        assert_eq!(write_poll_set(&mut r, 1, &wait, &[]), Err(EFAULT));
        assert_eq!(sets, core::array::from_fn(|i| if i < fail { 0 } else { 7 }));
        COPYOUT_FAIL_AT.with(|n| n.set(None));
        wait.context.args[0] = 0; r.copy_error = true;
        assert_eq!(write_poll_set(&mut r, 1, &wait, &[]), Ok(0));
    }
}

#[test]
fn nanosecond_poll_deadlines_and_remaining_times_match_generic_arithmetic() {
    let mut seed = 0x5931ae87u64;
    for hz in [1usize, 1000, 999_999_999, 1_000_000_000, 1_000_000_001, Word::MAX] {
        for _ in 0..2000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let seconds = seed >> 1;
            let nanos = seconds as u128 * 1_000_000_000 + (seed % 1_000_000_000) as u128;
            let ticks = (nanos / 1_000_000_000 * hz as u128)
                .saturating_add(((nanos % 1_000_000_000) * hz as u128).div_ceil(1_000_000_000));
            assert_eq!(poll_deadline(seed as Word, hz, nanos), (seed as Word).saturating_add(ticks.min(Word::MAX as u128) as Word));
        }
        for number in [SYS_SELECT, SYS_PSELECT6, SYS_PPOLL] {
            for ticks in [0usize, 1, 999_999_999, 1_000_000_000, Word::MAX - 1, Word::MAX] {
                let mut r = runtime(); r.monotonic_ticks = 0; r.monotonic_tick_hz = hz;
                let mut output = [Word::MAX; 2]; let pointer = output.as_mut_ptr() as Word;
                let context = LinuxSyscallContext { number, args: if number == SYS_PPOLL { [0, 0, pointer, 0, 0, 0] } else { [0, 0, 0, 0, pointer, 0] } };
                let mut wait = read_poll_set(&mut r, 1, context, &mut Vec::new()).unwrap(); wait.deadline = Some(ticks);
                write_poll_timeout(&mut r, 1, &wait).unwrap();
                let ns = ((ticks % hz) as u128 * 1_000_000_000 / hz as u128) as Word;
                assert_eq!(output, [ticks / hz, if number == SYS_SELECT { ns / 1000 } else { ns }]);
            }
        }
    }
    for nanos in [0u128, Word::MAX as u128, Word::MAX as u128 + 1, u128::MAX] {
        assert_eq!(poll_deadline(0, 1_000_000_000, nanos), nanos.min(Word::MAX as u128) as Word);
    }
}

#[test]
fn timerfd_nanosecond_conversion_keeps_overflow_errors_and_state() {
    for hz in [1usize, 1000, 999_999_999, 1_000_000_000, 1_000_000_001, Word::MAX] {
        for seconds in [0usize, 1, Word::MAX / 1_000_000_000 - 1, Word::MAX / 1_000_000_000, Word::MAX / 1_000_000_000 + 1, isize::MAX as Word] {
            for nanos in [0usize, 1, 999_999_999] {
                let mut r = runtime(); r.monotonic_tick_hz = hz;
                let fd = fd_events::timer_create(&mut r, 1, 1, 0).unwrap();
                let input = [seconds, nanos, 0, 0];
                let ticks = seconds as u128 * hz as u128 + (nanos as u128 * hz as u128).div_ceil(1_000_000_000);
                assert_eq!(fd_events::timer_set(&mut r, 1, fd, 0, input.as_ptr() as Word, 0), if ticks > Word::MAX as u128 { Err(EINVAL) } else { Ok(0) });
                let file = r.linux_file(1, fd).unwrap();
                let Some(poll_objects::Object::Timer(timer)) = r.poll_objects.get(file.resource) else { panic!() };
                assert_eq!(timer.interval, if ticks > Word::MAX as u128 { 0 } else { ticks as Word });
            }
        }
    }
}

#[test]
fn zero_fds_still_sleeps_and_subtick_timeout_rounds_up() {
    let mut r = runtime();
    let mut ts = [0i64, 1];
    let ctx = LinuxSyscallContext {
        number: SYS_PSELECT6,
        args: [0, 0, 0, 0, ts.as_mut_ptr() as Word, 0],
    };
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);
    assert_eq!(r.arms, [Some(101)]);
    assert_eq!(
        poll_deadline(1, 1_000_000_000, i64::MAX as u128 * 1_000_000_000),
        Word::MAX
    );
}

fn counter_file(r: &Runtime, fd: Word) -> LinuxFile {
    r.linux_file(1, fd).unwrap()
}

fn counter_write(r: &mut Runtime, fd: Word, value: u64) -> Result<Word, i32> {
    eventfd::write(r, 1, counter_file(r, fd), &value as *const _ as Word, 8)
}

fn counter_read(r: &mut Runtime, fd: Word) -> Result<u64, i32> {
    let mut value = 0u64;
    eventfd::read(r, 1, counter_file(r, fd), &mut value as *mut _ as Word, 8)?;
    Ok(value)
}

fn watch(
    r: &mut Runtime,
    epfd: Word,
    fd: Word,
    operation: Word,
    events: u32,
    data: u64,
) -> Result<Word, i32> {
    let mut event = [0u8; TEST_EVENT_BYTES];
    event[..4].copy_from_slice(&events.to_le_bytes());
    event[TEST_EVENT_BYTES - 8..].copy_from_slice(&data.to_le_bytes());
    epoll::control(r, 1, epfd, operation, fd, event.as_ptr() as Word)
}

fn epoll_context(epfd: Word, output: &mut [u8], timeout: i32) -> LinuxSyscallContext {
    LinuxSyscallContext {
        number: SYS_EPOLL_WAIT,
        args: [
            epfd,
            output.as_mut_ptr() as Word,
            output.len() / TEST_EVENT_BYTES,
            timeout as Word,
            0,
            0,
        ],
    }
}

#[test]
fn epoll_tcp_registration_survives_connect_and_removes_the_original_cookie() {
    let mut r = runtime();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let tcp = LinuxFile { kind: LinuxFileKind::SocketTcp, resource: 501, ..LinuxFile::EMPTY };
    let fd = r.allocate_linux_file(1, tcp, 0).unwrap();
    let out = LINUX_POLLOUT as u32;
    watch(&mut r, ep, fd, 1, out, 41).unwrap();
    // Completing a nonblocking connect assigns the backend connection ID.
    let connected = LinuxFile { posix_fd: 77, ..tcp };
    r.files[fd] = connected;
    r.managed[0].files[fd] = connected;
    assert_eq!(watch(&mut r, ep, fd, 1, out, 99), Err(EEXIST));
    r.network_ready = LINUX_POLLOUT;
    let mut bytes = [0; TEST_EVENT_BYTES * 2];
    let ctx = epoll_context(ep, &mut bytes, 0);
    assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(1));
    assert_eq!(r.last_network_id, 77);
    assert_eq!(&bytes[TEST_EVENT_BYTES - 8..TEST_EVENT_BYTES], &41u64.to_le_bytes());
    watch(&mut r, ep, fd, 3, out, 42).unwrap();
    assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(1));
    assert_eq!(&bytes[TEST_EVENT_BYTES - 8..TEST_EVENT_BYTES], &42u64.to_le_bytes());
    watch(&mut r, ep, fd, 2, 0, 0).unwrap();
    assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(0));
}

#[test]
fn epoll_tcp_listener_retains_identity_across_listen() {
    let mut r = runtime();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let tcp = LinuxFile { kind: LinuxFileKind::SocketTcp, resource: 504, ..LinuxFile::EMPTY };
    let fd = r.allocate_linux_file(1, tcp, 0).unwrap();
    watch(&mut r, ep, fd, 1, LINUX_POLLIN as u32, 44).unwrap();
    let listener = LinuxFile { kind: LinuxFileKind::SocketTcpListener, ..tcp };
    r.files[fd] = listener;
    r.managed[0].files[fd] = listener;
    let udp = LinuxFile { kind: LinuxFileKind::SocketUdp, ..tcp };
    assert!(!r.poll_objects.has_file_watch(udp, 0));
    assert!(r.poll_objects.has_file_watch(listener, 0));
    watch(&mut r, ep, fd, 2, 0, 0).unwrap();
    assert!(!r.poll_objects.has_file_watch(tcp, 0));
}

#[test]
fn epoll_tcp_close_keeps_alias_but_does_not_retarget_a_reused_fd() {
    let mut r = runtime();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let tcp = LinuxFile { kind: LinuxFileKind::SocketTcp, resource: 502, ..LinuxFile::EMPTY };
    let fd = r.allocate_linux_file(1, tcp, 0).unwrap();
    watch(&mut r, ep, fd, 1, LINUX_POLLOUT as u32, 43).unwrap();
    let connected = LinuxFile { posix_fd: 78, ..tcp };
    let alias = r.allocate_linux_file(1, connected, 0).unwrap();
    r.files[fd] = LinuxFile::EMPTY;
    r.managed[0].files[fd] = LinuxFile::EMPTY;
    epoll::forget_closed(&mut r, 1, connected);
    let other = LinuxFile { resource: 503, ..tcp };
    assert_eq!(r.allocate_linux_file(1, other, 0), Some(fd));
    assert_eq!(watch(&mut r, ep, fd, 2, 0, 0), Err(ENOENT));
    r.network_ready = LINUX_POLLOUT;
    let mut bytes = [0; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut bytes, 0);
    assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(1));
    assert_eq!(r.last_network_id, 78);
    assert_eq!(&bytes[TEST_EVENT_BYTES - 8..], &43u64.to_le_bytes());
    r.files[alias] = LinuxFile::EMPTY;
    r.managed[0].files[alias] = LinuxFile::EMPTY;
    epoll::forget_closed(&mut r, 1, connected);
    assert!(!r.poll_objects.has_file_watch(tcp, 0));
    assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(0));
}

#[test]
fn epoll_collection_rejects_foreign_fd_kinds_even_when_resource_ids_collide() {
    let mut r = runtime();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let id = r.linux_file(1, ep).unwrap().resource;
    let foreign = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: id, ..LinuxFile::EMPTY
    }, 0).unwrap();
    let mut output = [0; TEST_EVENT_BYTES];
    assert_eq!(epoll::complete(&mut r, 1, epoll_context(foreign, &mut output, 0)), Err(EINVAL));
}

#[test]
fn unix_epoll_readiness_uses_registered_descriptions_without_repeating_fd_lookup() {
    let mut r = runtime();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let mut expected = Vec::new();
    for resource in 100..116 {
        let fd = r.allocate_linux_file(1, LinuxFile {
            kind: LinuxFileKind::SocketUnix, resource, ..LinuxFile::EMPTY
        }, 0).unwrap();
        watch(&mut r, ep, fd, 1, LINUX_POLLIN as u32, resource as u64).unwrap();
        r.unix_ready_by_id.insert(resource, LINUX_POLLIN);
        expected.push(resource as u64);
    }
    let mut output = [0; TEST_EVENT_BYTES * 16];
    let context = epoll_context(ep, &mut output, 0);
    FILE_LOOKUPS.with(|count| count.set(0));
    assert_eq!(epoll::complete(&mut r, 1, context), Ok(16));
    assert_eq!(FILE_LOOKUPS.with(|count| count.get()), 1,
        "only the caller's epoll descriptor needs an FD-table lookup");
    assert_eq!(r.unix_queries.get(), 16);
    let actual: Vec<_> = output.chunks_exact(TEST_EVENT_BYTES).map(|event| {
        assert_eq!(u32::from_le_bytes(event[..4].try_into().unwrap()), LINUX_POLLIN as u32);
        u64::from_le_bytes(event[TEST_EVENT_BYTES - 8..].try_into().unwrap())
    }).collect();
    assert_eq!(actual, expected);
}

#[test]
fn unix_epoll_inflight_description_survives_fd_reuse_and_failed_oneshot_copy() {
    for flags in [0, 1 << 31, (1 << 31) | (1 << 30)] {
        let mut r = runtime();
        let file = LinuxFile { kind: LinuxFileKind::SocketUnix, resource: 111, ..LinuxFile::EMPTY };
        let fd = r.allocate_linux_file(1, file, 0).unwrap();
        let ep = epoll::create(&mut r, 1, 0).unwrap();
        watch(&mut r, ep, fd, 1, flags | LINUX_POLLIN as u32, 99).unwrap();
        // Model SCM_RIGHTS retaining the registered description, not an FD
        // slot. The actual socket collector/ancillary lifecycle is also
        // exercised by the freestanding epoll-unix-description.c fixture.
        HELD_UNIX_FILES.with(|files| files.borrow_mut().push(file));
        r.files[fd] = LinuxFile::EMPTY;
        r.managed[0].files[fd] = LinuxFile::EMPTY;
        epoll::forget_closed(&mut r, 1, file);
        let replacement = eventfd::create(&mut r, 1, 1, 0).unwrap();
        assert_eq!(replacement, fd);
        let mut output = [0; TEST_EVENT_BYTES];
        let context = epoll_context(ep, &mut output, 0);
        assert_eq!(epoll::complete(&mut r, 1, context), Ok(0),
            "the ready replacement must not substitute for the watched UNIX description");
        r.unix_ready_by_id.insert(file.resource, LINUX_POLLIN);
        // The real writer publishes this edge after the initial empty scan.
        r.poll_objects.notify_file(file, LINUX_POLLIN as u32);
        r.copy_error = true;
        assert_eq!(epoll::complete(&mut r, 1, context), Err(EFAULT));
        r.copy_error = false;
        assert_eq!(epoll::complete(&mut r, 1, context), Ok(1));
        assert_eq!(&output[TEST_EVENT_BYTES - 8..], &99u64.to_le_bytes());
        let repeated = Word::from(flags == 0);
        assert_eq!(epoll::complete(&mut r, 1, context), Ok(repeated));
        HELD_UNIX_FILES.with(|files| files.borrow_mut().clear());
        epoll::forget_closed(&mut r, 1, file);
        // A ready, recycled descriptor must never revive the old watch.
        assert_eq!(epoll::complete(&mut r, 1, context), Ok(0));
    }
}

#[test]
fn quiet_edge_watches_skip_provider_queries_until_a_new_matching_notification() {
    for edge in [false, true] {
        let mut r = runtime();
        let file = LinuxFile { kind: LinuxFileKind::SocketUnix, resource: 111, ..LinuxFile::EMPTY };
        let fd = r.allocate_linux_file(1, file, 0).unwrap();
        let ep = epoll::create(&mut r, 1, 0).unwrap();
        let id = r.linux_file(1, ep).unwrap().resource;
        let flags = if edge { 1 << 31 } else { 0 };
        watch(&mut r, ep, fd, 1, flags | LINUX_POLLIN as u32, 91).unwrap();
        assert_eq!(epoll::ready(&mut r, 1, id, &mut false), Ok(false));
        let mut output = [0; TEST_EVENT_BYTES];
        let context = epoll_context(ep, &mut output, 0);
        r.unix_queries.set(0);
        for _ in 0..32 {
            assert_eq!(epoll::ready(&mut r, 1, id, &mut false), Ok(false));
            assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(0));
        }
        let filtered = edge && option_env!("NANAMI_EPOLL_EDGE_QUIET") != Some("0");
        assert_eq!(r.unix_queries.get(), if filtered { 0 } else { 64 });
        assert!(!r.poll_objects.notify_file(LinuxFile { resource: 112, ..file }, 1));
        assert!(!r.poll_objects.notify_file(file, LINUX_POLLOUT as u32));
        assert_eq!(epoll::ready(&mut r, 1, id, &mut false), Ok(false));
        if filtered { assert_eq!(r.unix_queries.get(), 0); }
        r.unix_ready = LINUX_POLLIN;
        if edge { assert!(r.poll_objects.notify_file(file, LINUX_POLLIN as u32)); }
        assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(1));
        assert_eq!(&output[TEST_EVENT_BYTES - 8..], &91u64.to_le_bytes());
        r.unix_queries.set(0);
        let expected = if edge { 0 } else { 1 };
        assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(expected));
        assert_eq!(r.unix_queries.get(), usize::from(!filtered));
        // MOD must query existing readability even without another provider edge.
        watch(&mut r, ep, fd, 3, flags | LINUX_POLLIN as u32, 92).unwrap();
        assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(1));
        assert_eq!(&output[TEST_EVENT_BYTES - 8..], &92u64.to_le_bytes());
    }
}

#[test]
fn quiet_edge_rechecks_stale_notifications_and_preserves_peeks_failed_output_and_hangup() {
    let mut r = runtime();
    let file = LinuxFile { kind: LinuxFileKind::SocketUnix, resource: 111, ..LinuxFile::EMPTY };
    let fd = r.allocate_linux_file(1, file, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let id = r.linux_file(1, ep).unwrap().resource;
    watch(&mut r, ep, fd, 1, (1 << 31) | LINUX_POLLIN as u32, 99).unwrap();
    let mut output = [0; TEST_EVENT_BYTES];
    let context = epoll_context(ep, &mut output, 0);
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(0));
    assert!(r.poll_objects.notify_file(file, LINUX_POLLIN as u32));
    r.unix_queries.set(0);
    // Another consumer drained the queue before this epoll could observe it.
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(0));
    assert_eq!(r.unix_queries.get(), 1);
    r.unix_queries.set(0);
    assert_eq!(epoll::ready(&mut r, 1, id, &mut false), Ok(false));
    assert_eq!(r.unix_queries.get(), usize::from(option_env!("NANAMI_EPOLL_EDGE_QUIET") == Some("0")));
    r.unix_ready = LINUX_POLLIN;
    assert!(r.poll_objects.notify_file(file, LINUX_POLLIN as u32));
    for _ in 0..2 { assert_eq!(epoll::ready(&mut r, 1, id, &mut false), Ok(true)); }
    r.copy_error = true;
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(-(EFAULT as isize)));
    assert_eq!(epoll::ready(&mut r, 1, id, &mut false), Ok(true));
    r.copy_error = false;
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(1));
    assert_eq!(epoll::ready(&mut r, 1, id, &mut false), Ok(false));
    r.unix_ready = LINUX_POLLERR | LINUX_POLLHUP;
    assert!(r.poll_objects.notify_file(file, r.unix_ready as u32));
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(1));
    assert_eq!(u32::from_le_bytes(output[..4].try_into().unwrap()), (LINUX_POLLERR | LINUX_POLLHUP) as u32);
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(0));
}

#[test]
fn only_successful_unix_edge_registrations_publish_interest() {
    let mut r = runtime();
    let file = LinuxFile { kind: LinuxFileKind::SocketUnix, resource: 111, ..LinuxFile::EMPTY };
    let fd = r.allocate_linux_file(1, file, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let edge = 1 << 31;
    watch(&mut r, ep, fd, 1, LINUX_POLLIN as u32, 0).unwrap();
    assert_eq!(watch(&mut r, ep, fd, 1, edge | LINUX_POLLIN as u32, 0), Err(EEXIST));
    assert!(r.unix_sockets.edge_interests.is_empty());
    watch(&mut r, ep, fd, 3, edge | LINUX_POLLWRNORM as u32, 0).unwrap();
    watch(&mut r, ep, fd, 2, 0, 0).unwrap();
    watch(&mut r, ep, fd, 1, edge | LINUX_POLLRDNORM as u32, 0).unwrap();
    assert_eq!(r.unix_sockets.edge_interests, [
        (111, LINUX_POLLWRNORM as u16), (111, LINUX_POLLRDNORM as u16),
    ]);
}

#[test]
fn unix_edge_events_coalesce_preserve_failed_copy_and_rearm_without_level_repeats() {
    let mut r = runtime();
    let file = LinuxFile { kind: LinuxFileKind::SocketUnix, resource: 111, ..LinuxFile::EMPTY };
    let fd = r.allocate_linux_file(1, file, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let edge = 1 << 31;
    watch(&mut r, ep, fd, 1, edge | LINUX_POLLIN as u32, 99).unwrap();
    r.unix_ready = LINUX_POLLIN;
    let mut output = [0; TEST_EVENT_BYTES];
    let context = epoll_context(ep, &mut output, 0);
    let id = r.linux_file(1, ep).unwrap().resource;
    assert_eq!(epoll::ready(&mut r, 1, id, &mut false), Ok(true));
    r.copy_error = true;
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(-(EFAULT as isize)));
    r.copy_error = false;
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(1));
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(0));
    // An unrelated endpoint or a partial read must not re-report this edge.
    assert!(!r.poll_objects.notify_file(LinuxFile { resource: 112, ..file }, 1));
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(0));
    assert!(r.poll_objects.notify_file(file, 1));
    assert!(r.poll_objects.notify_file(file, 1));
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(1));
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(0));
    watch(&mut r, ep, fd, 3, edge | LINUX_POLLIN as u32 | (1 << 30), 100).unwrap();
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(1));
    assert!(!r.poll_objects.notify_file(file, 1));
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(0));
    watch(&mut r, ep, fd, 3, edge | LINUX_POLLIN as u32, 101).unwrap();
    r.unix_ready = LINUX_POLLHUP;
    assert!(r.poll_objects.notify_file(file, LINUX_POLLHUP as u32));
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(1));
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(0));
}
#[test]
fn unix_endpoint_hints_filter_epoll_using_current_open_description_interests() {
    let mut r = runtime();
    let socket = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: 111, ..LinuxFile::EMPTY
    }, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    watch(&mut r, ep, socket, 1, LINUX_POLLIN as u32, 123).unwrap();
    let mut output = [0u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut output, -1);
    FILES_GENERATION.with(|epoch| epoch.set(41));
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);
    assert_eq!(r.managed[0].readiness_wait.unwrap().files_generation, 41);
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(5);
    r.unix_queries.set(0);
    // Cached interests follow registered descriptions, not reused FD numbers.
    handle_readiness_changes(&mut r);
    assert_eq!(r.unix_queries.get(),
        usize::from(!stable_unix_filter_enabled()));
    assert!(r.managed[0].readiness_wait.is_some());
    r.unix_ready = LINUX_POLLIN;
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(111);
    handle_readiness_changes(&mut r);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!(&output[TEST_EVENT_BYTES - 8..], &123u64.to_le_bytes());
}

#[test]
fn unix_interest_masks_match_single_endpoints_in_both_directions_and_keep_broadcasts() {
    for read in [false, true] {
        let source = if read { READY_UNIX_READ } else { READY_UNIX_WRITE };
        for id in 0..2 * Word::BITS as Word {
            let mut interests = UnixWakeTargets::EMPTY;
            if read { interests.note_read(id); } else { interests.note_write(Some(id)); }
            assert!(UnixWakeTargets::EMPTY.intersects(source, interests.masks()));
            for notified in 0..2 * Word::BITS as Word {
                let mut targets = UnixWakeTargets::EMPTY;
                if read { targets.note_read(notified); } else { targets.note_write(Some(notified)); }
                assert_eq!(targets.intersects(source, interests.masks()),
                    targets.matches(source, id, read, !read));
                assert!(!targets.intersects(source, (0, 0)));
            }
        }
    }
    assert_eq!(core::mem::size_of::<poll_objects::EpollSources>(),
        3 * core::mem::size_of::<Word>());
}

#[test]
fn unrelated_unix_wakes_borrow_waiter_files_without_per_fd_pid_lookups() {
    let mut r = runtime();
    let event = eventfd::create(&mut r, 1, 0, 0).unwrap();
    let socket = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: 17, ..LinuxFile::EMPTY
    }, 0).unwrap();
    FILES_GENERATION.with(|epoch| epoch.set(41));
    let mut fds = [fd(event as i32, LINUX_POLLIN), fd(socket as i32, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    FILE_LOOKUPS.with(|count| count.set(0));
    r.unix_queries.set(0);
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(3);
    handle_readiness_changes(&mut r);
    let fallback = !stable_unix_filter_enabled();
    assert_eq!(FILE_LOOKUPS.with(|count| count.get()), if fallback { 2 } else { 0 });
    assert_eq!(r.unix_queries.get(), usize::from(fallback));
    assert!(r.managed[0].readiness_wait.is_some());
}

#[test]
fn wide_unix_poll_skips_unrelated_notifications_but_keeps_the_last_entry() {
    for count in [65, 256, 1100] {
        for (source, events) in [(READY_UNIX_READ, LINUX_POLLIN), (READY_UNIX_WRITE, LINUX_POLLOUT)] {
            let mut r = runtime();
            let mut socket = |resource| r.allocate_linux_file(1, LinuxFile {
                kind: LinuxFileKind::SocketUnix, resource, ..LinuxFile::EMPTY
            }, 0).unwrap() as i32;
            let first = socket(17);
            let last = socket(111);
            FILES_GENERATION.with(|epoch| epoch.set(41));
            let mut fds = vec![fd(first, events); count];
            fds[count - 1] = fd(last, events);
            assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
            fds.fill(fd(-1, 0));
            let wake = |r: &mut Runtime, id| {
                r.unix_queries.set(0);
                r.readiness_changes = source;
                if source == READY_UNIX_READ { r.unix_wake_targets.note_read(id); }
                else { r.unix_wake_targets.note_write(Some(id)); }
                handle_readiness_changes(r);
                r.unix_queries.get()
            };
            assert_eq!(wake(&mut r, 5), if stable_unix_filter_enabled() { 0 } else { count });
            assert!(r.managed[0].readiness_wait.is_some());
            // A hash collision must not exclude a possible match.
            assert_eq!(wake(&mut r, 111 + Word::BITS as Word), count);
            assert!(r.managed[0].readiness_wait.is_some());
            r.unix_ready_by_id.insert(111, events);
            assert_eq!(wake(&mut r, 111), count);
            assert!(r.managed[0].readiness_wait.is_none());
            assert_eq!(fds[count - 1].revents, events);
            assert!(fds[..count - 1].iter().all(|entry| entry.revents == 0));
        }
    }
}

#[test]
fn qualified_unix_wakes_observe_fd_replacement_after_changed_or_unknown_epochs() {
    for count in [1, 65, 1100] {
        for replacement in 0..4 {
            check_unix_fd_replacement(count, replacement);
        }
    }
}

fn check_unix_fd_replacement(count: usize, replacement: usize) {
    let mut r = runtime();
    let descriptor = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: 17, ..LinuxFile::EMPTY
    }, 0).unwrap();
    FILES_GENERATION.with(|epoch| epoch.set(41));
    let mut fds = vec![fd(-1, 0); count];
    fds[count - 1] = fd(descriptor as i32, LINUX_POLLIN);
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    match replacement {
        0 => { r.files[descriptor].resource = 60; r.unix_ready = LINUX_POLLIN; }
        1 => { r.files[descriptor] = LinuxFile::EMPTY; }
        2 => { r.files[descriptor].kind = LinuxFileKind::PipeRead; r.pipe.len = 1; }
        _ => { r.files[descriptor].resource = 60; r.unix_ready = LINUX_POLLHUP; }
    }
    FILES_GENERATION.with(|epoch| epoch.set(if replacement == 3 { 0 } else { 42 }));
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(60);
    handle_readiness_changes(&mut r);
    assert!(r.managed[0].readiness_wait.is_none(), "replacement={replacement}");
    assert_eq!(fds[count - 1].revents, match replacement {
        1 => LINUX_POLLNVAL,
        3 => LINUX_POLLHUP,
        _ => LINUX_POLLIN,
    });
}

#[test]
fn poll_of_epoll_observes_shared_registrations_without_fd_table_mutation() {
    let mut r = runtime();
    let socket = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: 17, ..LinuxFile::EMPTY
    }, 0).unwrap();
    let added = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: 60, ..LinuxFile::EMPTY
    }, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    watch(&mut r, ep, socket, 1, LINUX_POLLIN as u32, 1).unwrap();
    FILES_GENERATION.with(|epoch| epoch.set(41));
    let mut fds = [fd(ep as i32, LINUX_POLLIN), fd(socket as i32, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    watch(&mut r, ep, added, 1, LINUX_POLLIN as u32, 2).unwrap();
    assert_eq!(r.files_generation(1), 41);
    r.unix_ready_by_id.insert(60, LINUX_POLLIN);
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(60);
    handle_readiness_changes(&mut r);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!(fds[0].revents, LINUX_POLLIN);
    assert_eq!(fds[1].revents, 0);
}

#[test]
fn qualified_unix_notifications_keep_live_order_when_a_provider_parks_another_task() {
    for later in [false, true] {
        let mut r = runtime();
        r.managed[1].pid = 2;
        if !later { r.managed.swap(0, 1); }
        let socket = r.allocate_linux_file(1, LinuxFile {
            kind: LinuxFileKind::SocketUnix, resource: 17, ..LinuxFile::EMPTY
        }, 0).unwrap();
        let ep = epoll::create(&mut r, 1, 0).unwrap();
        r.mouse_ready = false;
        watch(&mut r, ep, 1, 1, LINUX_POLLIN as u32, 1).unwrap();
        watch(&mut r, ep, socket, 1, LINUX_POLLIN as u32, 2).unwrap();
        FILES_GENERATION.with(|epoch| epoch.set(41));
        let mut child_output = [fd(socket as i32, LINUX_POLLIN)];
        let child_context = LinuxSyscallContext { number: SYS_POLL,
            args: [child_output.as_mut_ptr() as Word, 1, Word::MAX, 0, 0, 0] };
        let mut child_wait = read_poll_set(&mut r, 2, child_context, &mut Vec::new()).unwrap();
        assert_eq!(readiness::scan_readiness(&mut r, 2, &mut child_wait), Ok(0));
        let mut output = [0u8; TEST_EVENT_BYTES];
        let parent_context = epoll_context(ep, &mut output, -1);
        assert_eq!(sys_poll_action(&mut r, 1, parent_context), EmulationAction::Park);
        r.install_wait_on_pump = Some((2, child_wait));
        r.unix_ready_by_id.insert(17, LINUX_POLLIN);
        r.readiness_changes = READY_UNIX_READ;
        r.unix_wake_targets.note_read(17);
        handle_readiness_changes(&mut r);
        assert!(r.managed_process(1).unwrap().readiness_wait.is_none());
        assert_eq!(r.managed_process(2).unwrap().readiness_wait.is_none(), later);
        if !later {
            wake_readiness_waiters(&mut r, READY_UNIX_READ);
            assert!(r.managed_process(2).unwrap().readiness_wait.is_none());
        }
        assert_eq!(child_output[0].revents, LINUX_POLLIN);
    }
}

#[test]
fn qualified_unix_wakes_revalidate_shared_state_and_reused_slots_after_empty_passes() {
    for mutation in 0..5 {
        let mut r = runtime();
        let old = r.allocate_linux_file(1, LinuxFile {
            kind: LinuxFileKind::SocketUnix, resource: 17, ..LinuxFile::EMPTY
        }, 0).unwrap();
        let added = r.allocate_linux_file(1, LinuxFile {
            kind: LinuxFileKind::SocketUnix, resource: 60, ..LinuxFile::EMPTY
        }, 0).unwrap();
        let ep = epoll::create(&mut r, 1, 0).unwrap();
        watch(&mut r, ep, old, 1, LINUX_POLLIN as u32, 1).unwrap();
        let descriptor = if mutation == 3 { ep } else { old };
        let mut output = [fd(descriptor as i32, LINUX_POLLIN)];
        FILES_GENERATION.with(|epoch| epoch.set(41));
        assert_eq!(poll(&mut r, &mut output, -1), EmulationAction::Park);
        // Exercise empty wake routing before changing shared state.
        for _ in 0..2 {
            r.readiness_changes = READY_UNIX_READ;
            r.unix_wake_targets.note_read(60);
            handle_readiness_changes(&mut r);
            assert!(r.managed[0].readiness_wait.is_some());
        }
        match mutation {
            0 | 1 => {
                r.files[old].resource = 60;
                FILES_GENERATION.with(|epoch| epoch.set(if mutation == 0 { 42 } else { 0 }));
            }
            2 => {
                r.files[old] = LinuxFile::EMPTY;
                FILES_GENERATION.with(|epoch| epoch.set(42));
            }
            3 => { watch(&mut r, ep, added, 1, LINUX_POLLIN as u32, 2).unwrap(); }
            _ => {
                // Cancellation leaves the sparse bit set. A new owner of the
                // same slot must nevertheless replace its old subscriptions.
                r.managed[0].readiness_wait = None;
                r.managed[0].pid = 2;
                output[0].fd = added as i32;
                let context = LinuxSyscallContext { number: SYS_POLL,
                    args: [output.as_mut_ptr() as Word, 1, Word::MAX, 0, 0, 0] };
                assert_eq!(sys_poll_action(&mut r, 2, context), EmulationAction::Park);
            }
        }
        r.unix_ready_by_id.insert(60, LINUX_POLLIN);
        r.readiness_changes = READY_UNIX_READ;
        r.unix_wake_targets.note_read(60);
        handle_readiness_changes(&mut r);
        assert!(r.managed[0].readiness_wait.is_none(), "mutation={mutation}");
        assert_eq!(output[0].revents,
            if mutation == 2 { LINUX_POLLNVAL } else { LINUX_POLLIN });
        RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1)]));
    }
}

#[test]
fn pending_select_error_bits_disable_partial_unix_wake_proofs() {
    let mut r = runtime();
    let socket = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: 17, ..LinuxFile::EMPTY
    }, 0).unwrap();
    FILES_GENERATION.with(|epoch| epoch.set(41));
    let mut reads = 1usize << socket;
    let mut exceptions = 1usize << 5;
    let context = LinuxSyscallContext { number: SYS_SELECT,
        args: [socket + 1, &mut reads as *mut _ as Word, 0,
            &mut exceptions as *mut _ as Word, 0, 0] };
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Park);
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(60);
    handle_readiness_changes(&mut r);
    r.pipe.readers = 0;
    wake_readiness_waiters(&mut r, READY_PIPE);
    let saved = r.managed[0].readiness_wait.as_ref().unwrap();
    assert!(saved.entries[..saved.count].iter().any(|entry| entry.revents == LINUX_POLLERR));
    // On a matching notification, a nonempty snapshot must retain the full
    // provider scan rather than the proved-empty partial-scan shortcut.
    r.unix_ready_by_id.insert(17, LINUX_POLLIN);
    FILE_LOOKUPS.with(|count| count.set(0));
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(17);
    handle_readiness_changes(&mut r);
    assert_eq!(FILE_LOOKUPS.with(|count| count.get()), 2);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!((reads, exceptions), (1 << socket, 0));
    RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1)]));
}

#[test]
fn unrestricted_object_mutation_discards_derived_epoll_subscriptions() {
    let mut r = runtime();
    let socket = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: 17, ..LinuxFile::EMPTY
    }, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    watch(&mut r, ep, socket, 1, LINUX_POLLIN as u32, 1).unwrap();
    let resource = r.linux_file(1, ep).unwrap().resource;
    assert_ne!(epoll::sources(&r, resource) & READY_UNIX_READ, 0);
    let Some(poll_objects::Object::Epoll(object)) = r.poll_objects.get_mut(resource) else {
        panic!("missing epoll object");
    };
    object.watches[0].file.resource = 60;
    assert!(object.source_mask.get().is_none());
    let mut targets = UnixWakeTargets::EMPTY;
    targets.note_read(60);
    assert!(epoll::unix_targets_match(&r, resource, READY_UNIX_READ, targets));
    let mut old = UnixWakeTargets::EMPTY;
    old.note_read(17);
    assert!(!epoll::unix_targets_match(&r, resource, READY_UNIX_READ, old));
}

#[test]
fn matching_unix_notifications_scan_only_changed_entries_in_all_four_poll_apis() {
    for number in [SYS_POLL, SYS_PPOLL, SYS_SELECT, SYS_PSELECT6] {
        for events in [LINUX_POLLIN, LINUX_POLLOUT] {
            let mut r = runtime();
            let mut fds = Vec::new();
            let mut bits = 0usize;
            for id in 1..=32 {
                let socket = r.allocate_linux_file(1, LinuxFile {
                    kind: LinuxFileKind::SocketUnix, resource: id, ..LinuxFile::EMPTY
                }, 0).unwrap();
                fds.push(fd(socket as i32, events));
                bits |= 1 << socket;
            }
            FILES_GENERATION.with(|epoch| epoch.set(41));
            let context = LinuxSyscallContext { number, args: match number {
                SYS_POLL => [fds.as_mut_ptr() as Word, fds.len(), Word::MAX, 0, 0, 0],
                SYS_PPOLL => [fds.as_mut_ptr() as Word, fds.len(), 0, 0, 0, 0],
                _ => {
                    let pointer = &mut bits as *mut _ as Word;
                    if events == LINUX_POLLIN { [40, pointer, 0, 0, 0, 0] }
                    else { [40, 0, pointer, 0, 0, 0] }
                }
            } };
            assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Park);
            r.unix_ready_by_id.insert(17, events);
            r.unix_queries.set(0);
            FILE_LOOKUPS.with(|count| count.set(0));
            let source = if events == LINUX_POLLIN { READY_UNIX_READ } else { READY_UNIX_WRITE };
            r.readiness_changes = source;
            if events == LINUX_POLLIN { r.unix_wake_targets.note_read(17); }
            else { r.unix_wake_targets.note_write(Some(17)); }
            handle_readiness_changes(&mut r);
            let scans = if stable_unix_filter_enabled() { 1 } else { 32 };
            assert_eq!(r.unix_queries.get(), scans, "syscall={number} events={events}");
            assert_eq!(FILE_LOOKUPS.with(|count| count.get()), scans);
            assert!(r.managed[0].readiness_wait.is_none());
            if number == SYS_POLL || number == SYS_PPOLL {
                for (index, file) in fds.iter().enumerate() {
                    assert_eq!(file.revents, if index == 16 { events } else { 0 });
                }
            } else { assert_eq!(bits, 1 << fds[16].fd); }
            RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1)]));
        }
    }
}

#[test]
fn selected_empty_scans_keep_every_independent_provider_subscription() {
    for provider in 0..4 {
        let mut r = runtime();
        r.key_ready = false;
        let event = eventfd::create(&mut r, 1, 0, 0).unwrap();
        let mut fds = vec![fd(6, LINUX_POLLIN), fd(0, LINUX_POLLIN),
            fd(4, LINUX_POLLIN), fd(event as i32, LINUX_POLLIN)];
        for id in [1, 2] {
            let socket = r.allocate_linux_file(1, LinuxFile {
                kind: LinuxFileKind::SocketUnix, resource: id, ..LinuxFile::EMPTY
            }, 0).unwrap();
            fds.push(fd(socket as i32, LINUX_POLLIN));
        }
        FILES_GENERATION.with(|epoch| epoch.set(41));
        assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
        let sources = r.managed[0].readiness_wait.unwrap().sources;
        r.unix_queries.set(0);
        r.network_queries = 0;
        let pumps = r.pumps;
        r.readiness_changes = READY_UNIX_READ;
        r.unix_wake_targets.note_read(1);
        handle_readiness_changes(&mut r);
        let full = !stable_unix_filter_enabled();
        assert_eq!(r.unix_queries.get(), if full { 2 } else { 1 });
        assert_eq!(r.network_queries, usize::from(full));
        assert_eq!(r.pumps, pumps + usize::from(full));
        assert_eq!(r.managed[0].readiness_wait.unwrap().sources, sources);
        let source = match provider {
            0 => { r.network_ready = LINUX_POLLIN; READY_NETWORK }
            1 => { r.key_ready = true; READY_INPUT }
            2 => { r.pipe.len = 1; READY_PIPE_READ }
            _ => { counter_write(&mut r, event, 1).unwrap(); READY_OBJECT }
        };
        wake_readiness_waiters(&mut r, source);
        assert!(r.managed[0].readiness_wait.is_none());
        assert_ne!(fds[provider].revents & LINUX_POLLIN, 0);
    }
}

#[test]
fn selected_unix_scans_fall_back_on_stale_epochs_general_changes_and_nonempty_snapshots() {
    for mode in 0..6 {
        let mut r = runtime();
        let mut fds = Vec::new();
        for id in 1..=3 {
            let socket = r.allocate_linux_file(1, LinuxFile {
                kind: LinuxFileKind::SocketUnix, resource: id, ..LinuxFile::EMPTY
            }, 0).unwrap();
            fds.push(fd(socket as i32, LINUX_POLLIN));
        }
        FILES_GENERATION.with(|epoch| epoch.set(41));
        assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
        r.unix_ready_by_id.insert(3, LINUX_POLLHUP);
        r.readiness_changes = READY_UNIX_READ;
        r.unix_wake_targets.note_read(1);
        match mode {
            0 => { FILES_GENERATION.with(|epoch| epoch.set(42)); }
            1 => { FILES_GENERATION.with(|epoch| epoch.set(0)); }
            2 => { r.readiness_changes |= READY_UNIX; }
            3 => { // An expired timer still performs the complete query.
                r.readiness_changes |= READY_TIMER;
                r.managed[0].readiness_wait.as_mut().unwrap().deadline = Some(99);
            }
            4 => {
                r.managed[0].readiness_wait.as_mut().unwrap().entries[2].revents = LINUX_POLLHUP;
            }
            _ => { // An I/O retry context is not an ordinary poll snapshot.
                r.managed[0].readiness_wait.as_mut().unwrap().context.number = SYS_READ;
            }
        }
        r.unix_queries.set(0);
        handle_readiness_changes(&mut r);
        assert_eq!(r.unix_queries.get(), 3, "mode={mode}");
        assert!(r.managed[0].readiness_wait.is_none());
    }
}

#[test]
fn selected_unix_masks_keep_high_entry_bits_duplicates_and_hash_collisions() {
    let mut r = runtime();
    let first = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: 1, ..LinuxFile::EMPTY
    }, 0).unwrap();
    let collision = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: 1 + Word::BITS as Word, ..LinuxFile::EMPTY
    }, 0).unwrap();
    let mut fds = [PollFd::EMPTY; LINUX_FD_MAX];
    fds[0] = fd(first as i32, LINUX_POLLIN);
    fds[31] = fd(collision as i32, LINUX_POLLIN);
    fds[63] = fd(first as i32, LINUX_POLLIN);
    FILES_GENERATION.with(|epoch| epoch.set(41));
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    r.unix_ready_by_id.insert(1, LINUX_POLLIN);
    r.unix_queries.set(0);
    r.readiness_changes = READY_UNIX_READ;
    r.unix_wake_targets.note_read(1);
    handle_readiness_changes(&mut r);
    assert_eq!(r.unix_queries.get(), 3);
    assert_eq!(fds[0].revents, LINUX_POLLIN);
    assert_eq!(fds[31].revents, 0);
    assert_eq!(fds[63].revents, LINUX_POLLIN);
    RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 2)]));
}

#[test]
fn epoll_interest_cache_tracks_shared_mod_del_and_oneshot_without_fd_epoch_changes() {
    let mut r = runtime();
    let socket = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: 17, ..LinuxFile::EMPTY
    }, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let id = r.linux_file(1, ep).unwrap().resource;
    watch(&mut r, ep, socket, 1, LINUX_POLLIN as u32, 12).unwrap();
    let mut read = UnixWakeTargets::EMPTY;
    read.note_read(17);
    let mut write = UnixWakeTargets::EMPTY;
    write.note_write(Some(17));
    assert!(epoll::unix_targets_match(&r, id, READY_UNIX_READ, read));
    assert!(!epoll::unix_targets_match(&r, id, READY_UNIX_WRITE, write));
    watch(&mut r, ep, socket, 3, LINUX_POLLOUT as u32 | (1 << 30), 13).unwrap();
    assert!(!epoll::unix_targets_match(&r, id, READY_UNIX_READ, read));
    assert!(epoll::unix_targets_match(&r, id, READY_UNIX_WRITE, write));
    r.unix_ready = LINUX_POLLOUT;
    let mut output = [0u8; TEST_EVENT_BYTES];
    let context = epoll_context(ep, &mut output, 0);
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Return(1));
    assert!(!epoll::unix_targets_match(&r, id, READY_UNIX_WRITE, write));
    watch(&mut r, ep, socket, 3, LINUX_POLLIN as u32, 14).unwrap();
    assert!(epoll::unix_targets_match(&r, id, READY_UNIX_READ, read));
    watch(&mut r, ep, socket, 2, 0, 0).unwrap();
    assert!(!epoll::unix_targets_match(&r, id, READY_UNIX_READ, read));
    assert!(epoll::unix_targets_match(&r, Word::MAX, READY_UNIX_READ, read));
}

#[test]
fn parked_epoll_tracks_pipe_notifications_across_registration_changes() {
    let mut r = runtime();
    FILES_GENERATION.with(|epoch| epoch.set(42));
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let mut output = [0u8; TEST_EVENT_BYTES];
    assert_eq!(sys_poll_action(&mut r, 1, epoll_context(ep, &mut output, -1)),
        EmulationAction::Park);
    let dense = option_env!("NANAMI_SPARSE_READINESS") == Some("0");
    for operation in [1, 2, 1] {
        watch(&mut r, ep, 4, operation, LINUX_POLLIN as u32, 79).unwrap();
        handle_readiness_changes(&mut r);
        let wait = r.managed[0].readiness_wait.as_ref().unwrap();
        assert_eq!(wait.sources & READY_PIPE_READ != 0, operation == 1);
        assert_eq!(r.readiness_waiters.next_wake(0, 1, READY_PIPE_READ, Word::MAX),
            (dense || operation == 1).then_some(0));
    }
    r.pipe.len = 1;
    wake_readiness_waiters(&mut r, READY_PIPE_READ);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!(&output[TEST_EVENT_BYTES - 8..], &79u64.to_le_bytes());
    RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1)]));
}

#[test]
fn shared_epoll_registration_of_an_already_ready_other_provider_wakes_a_parked_wait() {
    let mut r = runtime();
    let socket = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: 17, ..LinuxFile::EMPTY
    }, 0).unwrap();
    let event = eventfd::create(&mut r, 1, 0, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    watch(&mut r, ep, socket, 1, LINUX_POLLIN as u32, 12).unwrap();
    FILES_GENERATION.with(|epoch| epoch.set(41));
    let mut output = [0u8; TEST_EVENT_BYTES];
    let context = epoll_context(ep, &mut output, -1);
    assert_eq!(sys_poll_action(&mut r, 1, context), EmulationAction::Park);
    r.readiness_changes = 0;
    counter_write(&mut r, event, 1).unwrap();
    watch(&mut r, ep, event, 1, LINUX_POLLIN as u32, 13).unwrap();
    r.readiness_changes |= READY_UNIX_READ;
    r.unix_wake_targets.note_read(5);
    handle_readiness_changes(&mut r);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!(&output[TEST_EVENT_BYTES - 8..], &13u64.to_le_bytes());
}

#[test]
fn sixteen_parked_epolls_skip_unrelated_unix_scans_and_query_only_matching_watches() {
    let mut r = runtime();
    r.managed.truncate(1);
    let mut epolls = Vec::new();
    // Populate the shared description set completely before any wait parks.
    for index in 0..16 {
        let pid = index + 1;
        if index != 0 { r.managed.push(Process { pid, pcb: pid + 100, ..Process::default() }); }
        let socket = r.allocate_linux_file(pid, LinuxFile {
            kind: LinuxFileKind::SocketUnix, resource: pid, ..LinuxFile::EMPTY
        }, 0).unwrap();
        let ep = epoll::create(&mut r, pid, 0).unwrap();
        watch(&mut r, ep, socket, 1, LINUX_POLLIN as u32, pid as u64).unwrap();
        epolls.push(ep);
    }
    FILES_GENERATION.with(|epoch| epoch.set(41));
    let mut outputs = vec![[0u8; TEST_EVENT_BYTES]; 16];
    for (index, (ep, output)) in epolls.into_iter().zip(&mut outputs).enumerate() {
        assert_eq!(sys_poll_action(&mut r, index + 1, epoll_context(ep, output, -1)),
            EmulationAction::Park);
    }
    let fallback = !stable_unix_filter_enabled();
    for (endpoint, matching) in [(61, false), (7, true)] {
        r.unix_queries.set(0);
        epoll::take_watch_queries();
        FILE_LOOKUPS.with(|count| count.set(0));
        r.readiness_changes = READY_UNIX_READ;
        r.unix_wake_targets.note_read(endpoint);
        handle_readiness_changes(&mut r);
        let scans = if fallback { 16 } else { usize::from(matching) };
        assert_eq!(r.unix_queries.get(), scans);
        assert_eq!(epoll::take_watch_queries(), scans);
        if !fallback && !matching { assert_eq!(FILE_LOOKUPS.with(|count| count.get()), 0); }
        assert!(r.managed.iter().all(|process| process.readiness_wait.is_some()));
    }
}

#[test]
fn finite_epoll_waits_skip_completion_sample_and_restore_pwait_mask() {
    for number in [SYS_EPOLL_WAIT, SYS_EPOLL_PWAIT] {
        let mut r = runtime();
        let fd = eventfd::create(&mut r, 1, 0, 0).unwrap();
        let ep = epoll::create(&mut r, 1, 0).unwrap();
        watch(&mut r, ep, fd, 1, LINUX_POLLIN as u32, 123).unwrap();
        let mut output = [0u8; TEST_EVENT_BYTES];
        let mask = 1u64;
        let mut ctx = epoll_context(ep, &mut output, 25);
        ctx.number = number;
        if number == SYS_EPOLL_PWAIT {
            ctx.args[4] = &mask as *const _ as Word;
            ctx.args[5] = 8;
        }
        counter_write(&mut r, fd, 1).unwrap();
        assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(1));
        assert_eq!(r.clocks, 1);
        assert_eq!(counter_read(&mut r, fd), Ok(1));
        assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);
        assert_eq!(r.clocks, 2);
        counter_write(&mut r, fd, 1).unwrap();
        r.clock_error = true;
        wake_readiness_waiters(&mut r, READY_OBJECT);
        assert_eq!(r.clocks, 2);
        RETURNS.with(|v| assert_eq!(&*v.borrow(), &[(101, 1)]));
        assert_eq!(r.managed[0].signals().map_or(0, |state| state.blocked), 0);
        assert_eq!(&output[TEST_EVENT_BYTES - 8..], &123u64.to_le_bytes());
    }
}

#[test]
fn epoll_wait_collects_ready_events_once_and_keeps_rotation() {
    let mut r = runtime();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    for value in 1..=8 {
        let fd = eventfd::create(&mut r, 1, 1, 0).unwrap();
        watch(&mut r, ep, fd, 1, LINUX_POLLIN as u32, value).unwrap();
    }
    let mut output = [0u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut output, 0);
    for value in 1u64..=16 {
        epoll::take_watch_queries();
        assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(1));
        assert_eq!(epoll::take_watch_queries(), 1);
        assert_eq!(&output[TEST_EVENT_BYTES - 8..], &((value - 1) % 8 + 1).to_le_bytes());
    }
}

#[test]
fn parked_epoll_scans_once_on_empty_change_and_ready_wakeup() {
    let mut r = runtime();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let mut last = 0;
    for value in 1..=8 {
        last = eventfd::create(&mut r, 1, 0, 0).unwrap();
        watch(&mut r, ep, last, 1, LINUX_POLLIN as u32, value).unwrap();
    }
    let mut output = [0xa5u8; TEST_EVENT_BYTES * 8];
    let ctx = epoll_context(ep, &mut output, -1);
    epoll::take_watch_queries();
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);
    assert_eq!(epoll::take_watch_queries(), 8);
    wake_readiness_waiters(&mut r, READY_OBJECT);
    assert_eq!(epoll::take_watch_queries(), 8);
    assert_eq!(output, [0xa5; TEST_EVENT_BYTES * 8]);
    assert!(r.managed[0].readiness_wait.is_some());
    counter_write(&mut r, last, 1).unwrap();
    wake_readiness_waiters(&mut r, READY_OBJECT);
    assert_eq!(epoll::take_watch_queries(), 8);
    assert!(r.managed[0].readiness_wait.is_none());
    RETURNS.with(|v| assert_eq!(&*v.borrow(), &[(101, 1)]));
    assert_eq!(&output[TEST_EVENT_BYTES - 8..TEST_EVENT_BYTES], &8u64.to_le_bytes());
    assert!(output[TEST_EVENT_BYTES..].iter().all(|byte| *byte == 0xa5));
}

#[test]
fn epoll_syscall_drains_input_once_and_does_not_commit_failed_output() {
    let mut r = runtime();
    r.key_ready = true;
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    watch(&mut r, ep, 0, 1, LINUX_POLLIN as u32 | (1 << 30), 71).unwrap();
    let mut output = [0xa5u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut output, 0);
    r.copy_error = true;
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(-(EFAULT as isize)));
    assert_eq!(r.pumps, 1);
    assert_eq!(output, [0xa5; TEST_EVENT_BYTES]);
    r.copy_error = false;
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(1));
    assert_eq!(r.pumps, 2);
    assert_eq!(&output[TEST_EVENT_BYTES - 8..], &71u64.to_le_bytes());
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(0));
    assert_eq!(r.pumps, 2);
}

#[test]
fn eventfd_counter_semaphore_overflow_and_invalid_copy_are_transactional() {
    let mut r = runtime();
    let fd = eventfd::create(&mut r, 1, 2, 0).unwrap();
    assert_eq!(counter_write(&mut r, fd, 3), Ok(8));
    let file = counter_file(&r, fd);
    assert_eq!(eventfd::read(&mut r, 1, file, 0, 8), Err(EFAULT));
    assert_eq!(counter_read(&mut r, fd), Ok(5));
    assert_eq!(counter_read(&mut r, fd), Err(EAGAIN));
    assert_eq!(counter_write(&mut r, fd, u64::MAX), Err(EINVAL));
    assert_eq!(counter_write(&mut r, fd, u64::MAX - 1), Ok(8));
    assert_eq!(counter_write(&mut r, fd, 1), Err(EAGAIN));
    assert_eq!(eventfd::readiness(&r, file) & LINUX_POLLOUT, 0);
    assert_eq!(counter_read(&mut r, fd), Ok(u64::MAX - 1));
    let sem = eventfd::create(&mut r, 1, 2, 1 | LINUX_O_NONBLOCK | LINUX_O_CLOEXEC).unwrap();
    assert!(eventfd::nonblocking(&r, counter_file(&r, sem)));
    assert_eq!(
        counter_file(&r, sem).flags & LINUX_FD_CLOEXEC,
        LINUX_FD_CLOEXEC
    );
    assert_eq!(counter_read(&mut r, sem), Ok(1));
    assert_eq!(counter_read(&mut r, sem), Ok(1));
    assert_eq!(counter_read(&mut r, sem), Err(EAGAIN));
    assert_eq!(eventfd::create(&mut r, 1, 0, 2), Err(EINVAL));
}

#[test]
fn eventfd_edges_match_linux_counter_wakeups_and_recheck_both_directions() {
    // Register an empty semaphore, write twice without draining it,
    // pause, write zero, read twice, pause. Sample once per step.
    for (mask, expected) in [
        (1, [0, 1, 1, 0, 1, 0, 0, 0]),
        (4, [4, 0, 0, 0, 0, 4, 4, 0]),
        (5, [4, 5, 5, 0, 5, 5, 4, 0]),
        (320, [0; 8]),
    ] {
        let mut r = runtime();
        let fd = eventfd::create(&mut r, 1, 0, 1 | LINUX_O_NONBLOCK).unwrap();
        let ep = epoll::create(&mut r, 1, 0).unwrap();
        watch(&mut r, ep, fd, 1, (1 << 31) | mask, 42).unwrap();
        let mut out = [0u8; TEST_EVENT_BYTES];
        let ctx = epoll_context(ep, &mut out, 0);
        for (step, bits) in expected.into_iter().enumerate() {
            match step {
                1 | 2 => assert_eq!(counter_write(&mut r, fd, 1), Ok(8)),
                4 => assert_eq!(counter_write(&mut r, fd, 0), Ok(8)),
                5 | 6 => assert_eq!(counter_read(&mut r, fd), Ok(1)),
                _ => {}
            }
            let result = sys_poll_action(&mut r, 1, ctx);
            assert_eq!(result, EmulationAction::Return(isize::from(bits != 0)), "mask {mask}, step {step}");
            if bits != 0 {
                assert_eq!(&out[..4], &(bits as u32).to_le_bytes());
                assert_eq!(&out[TEST_EVENT_BYTES - 8..], &42u64.to_le_bytes());
            }
            assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(0));
        }
    }
}

#[test]
fn eventfd_edges_retain_failed_copyout_and_oneshot_rearms_after_mod() {
    let mut r = runtime();
    let fd = eventfd::create(&mut r, 1, 0, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let flags = (1 << 31) | (1 << 30) | LINUX_POLLIN as u32;
    watch(&mut r, ep, fd, 1, flags, 4).unwrap();
    let mut out = [0; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut out, 0);
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(0));
    assert_eq!(counter_write(&mut r, fd, 1), Ok(8));
    r.copy_error = true;
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(-(EFAULT as isize)));
    r.copy_error = false;
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(1));
    assert_eq!(counter_write(&mut r, fd, 2), Ok(8));
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(0));
    watch(&mut r, ep, fd, 3, flags, 5).unwrap();
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(1));
    assert_eq!(&out[TEST_EVENT_BYTES - 8..], &5u64.to_le_bytes());
    assert_eq!(counter_read(&mut r, fd), Ok(3));
}

#[test]
fn epoll_delivers_packed_user_data_and_level_triggering_without_consuming_counter() {
    let mut r = runtime();
    let fd = eventfd::create(&mut r, 1, 0, 0).unwrap();
    let ep = epoll::create(&mut r, 1, LINUX_O_CLOEXEC).unwrap();
    assert_eq!(
        watch(&mut r, ep, fd, 1, LINUX_POLLIN as u32, 0xfedcba9876543210),
        Ok(0)
    );
    assert_eq!(watch(&mut r, ep, fd, 1, 1, 1), Err(EEXIST));
    let mut output = [0u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut output, 0);
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(0));
    counter_write(&mut r, fd, 1).unwrap();
    for _ in 0..2 {
        assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(1));
        assert_eq!(&output[..4], &1u32.to_le_bytes());
        assert_eq!(
            &output[TEST_EVENT_BYTES - 8..],
            &0xfedcba9876543210u64.to_le_bytes()
        );
    }
    assert_eq!(counter_read(&mut r, fd), Ok(1));
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(0));
    assert_eq!(epoll::control(&mut r, 1, ep, 2, fd, 0), Ok(0));
    assert_eq!(epoll::control(&mut r, 1, ep, 2, fd, 0), Err(ENOENT));
}

#[test]
fn epoll_cursor_wraps_non_power_of_two_after_deleting_earlier_registrations() {
    let mut r = runtime();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let mut descriptors = Vec::new();
    for data in 0..7 {
        let fd = eventfd::create(&mut r, 1, 1, 0).unwrap();
        watch(&mut r, ep, fd, 1, LINUX_POLLIN as u32, data).unwrap();
        descriptors.push(fd);
    }
    let mut one = [0u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut one, 0);
    for data in 0u64..5 {
        assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(1));
        assert_eq!(&one[TEST_EVENT_BYTES - 8..], &data.to_le_bytes());
    }
    // The cursor is 5; removing earlier slots leaves three watches. The
    // next batch must normalize that stale cursor without changing order.
    for fd in &descriptors[..4] {
        assert_eq!(epoll::control(&mut r, 1, ep, 2, *fd, 0), Ok(0));
    }
    let mut output = [0xabu8; TEST_EVENT_BYTES * 3];
    let ctx = epoll_context(ep, &mut output, 0);
    assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(3));
    for (slot, data) in [6u64, 4, 5].into_iter().enumerate() {
        assert_eq!(&output[(slot + 1) * TEST_EVENT_BYTES - 8..(slot + 1) * TEST_EVENT_BYTES], &data.to_le_bytes());
    }
    for fd in &descriptors[4..] {
        assert_eq!(epoll::control(&mut r, 1, ep, 2, *fd, 0), Ok(0));
    }
    assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(0));
}

#[test]
fn epoll_output_keeps_guest_guards_and_fault_commit_order_without_scratch_dependency() {
    let mut r = runtime();
    let ep = epoll::create(&mut r,1,0).unwrap();
    for i in 0..8 {
        let file = r.files[0];
        let fd = r.allocate_linux_file(1,file,0).unwrap();
        watch(&mut r,ep,fd,1,LINUX_POLLIN as u32 | (1<<30),0x1111_1111_1111_1100+i).unwrap();
    }
    let resource = r.linux_file(1,ep).unwrap().resource;
    let mut output = [0xabu8;TEST_EVENT_BYTES*8+16];
    let ctx = epoll_context(ep,&mut output[8..8+TEST_EVENT_BYTES*8],0);
    r.scratch.fill(0xab);
    r.copy_error=true;
    assert_eq!(epoll::complete(&mut r,1,ctx),Err(EFAULT));
    assert!(output.iter().all(|b|*b==0xab));
    let object = r.poll_objects.epoll_mut(resource).unwrap();
    assert_eq!(object.cursor,0);
    assert!(object.watches.iter().all(|w|w.armed));
    r.copy_error=false;
    r.scratch.fill(0xab);
    assert_eq!(epoll::complete(&mut r,1,ctx),Ok(8));
    let staged = r.scratch.iter().filter(|b|**b!=0xab).count();
    println!("EPOLL-OWNED-OUTPUT staged-changed-bytes={staged}");
    assert!(output[..8].iter().chain(&output[8+TEST_EVENT_BYTES*8..]).all(|b|*b==0xab));
    for i in 0..8 {
        let event=&output[8+i*TEST_EVENT_BYTES..8+(i+1)*TEST_EVENT_BYTES];
        assert_eq!(&event[..4],&(LINUX_POLLIN as u32).to_le_bytes());
        assert_eq!(&event[TEST_EVENT_BYTES-8..],&(0x1111_1111_1111_1100u64+i as u64).to_le_bytes());
    }
    let object = r.poll_objects.epoll_mut(resource).unwrap();
    assert!(object.watches.iter().all(|w|!w.armed));
    assert_eq!(epoll::complete(&mut r,1,ctx),Ok(0));
}

#[test]
fn epoll_input_pump_is_shared_by_watches_and_outer_poll_scan() {
    let mut r = runtime();
    r.key_ready = false;
    r.mouse_ready = false;
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    for i in 0..48 {
        let file = r.files[i % 2];
        let fd = r.allocate_linux_file(1, file, 0).unwrap();
        watch(&mut r, ep, fd, 1, LINUX_POLLIN as u32, i as u64).unwrap();
    }
    let file = r.linux_file(1, ep).unwrap();
    let mut pumped = false;
    assert_eq!(readiness::fd_readiness(&mut r, 1, ep, file, LINUX_POLLIN, &mut pumped), Ok(0));
    let ready_pumps = core::mem::take(&mut r.pumps);
    let mut output = [0u8; TEST_EVENT_BYTES * 48];
    let ctx = epoll_context(ep, &mut output, 0);
    assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(0));
    let complete_pumps = core::mem::take(&mut r.pumps);
    let mut wait = ReadinessWait {
        context: ctx, unix_io_resource: 0, entries: [PollFd::EMPTY; PollFd::INLINE], count: 3,
        sources: 0, files_generation: 0, unix_interests: Default::default(), deadline: None, select: false,
    };
    for (entry, fd) in wait.entries.iter_mut().zip([ep, 0, 1]) {
        *entry = PollFd { fd: fd as i32, events: LINUX_POLLIN, revents: 0 };
    }
    assert_eq!(readiness::scan_readiness(&mut r, 1, &mut wait), Ok(0));
    assert!(wait.entries[..3].iter().all(|entry| entry.revents == 0));
    assert_eq!(wait.sources, READY_OBJECT | READY_INPUT | object_readable(file.resource));
    println!("epoll input pumps ready/complete/mixed-poll: {:?}", [ready_pumps, complete_pumps, r.pumps]);
    assert_eq!([ready_pumps, complete_pumps, r.pumps], [1, 1, 1]);
}

#[test]
fn epoll_input_batch_keeps_payload_order_oneshot_and_copy_failure() {
    for (key, mouse) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut r = runtime();
        r.key_ready = key;
        r.mouse_ready = mouse;
        let ep = epoll::create(&mut r, 1, 0).unwrap();
        for i in 0..8 {
            let file = r.files[i % 2];
            let fd = r.allocate_linux_file(1, file, 0).unwrap();
            watch(&mut r, ep, fd, 1, LINUX_POLLIN as u32 | (1 << 30), i as u64 + 100).unwrap();
        }
        let expected: Vec<_> = (0..8).filter(|i| if i % 2 == 0 { key } else { mouse }).collect();
        let mut output = [0xabu8; TEST_EVENT_BYTES * 8];
        let mut ctx = epoll_context(ep, &mut output, 0);
        ctx.args[1] = 0;
        assert_eq!(epoll::complete(&mut r, 1, ctx), if expected.is_empty() { Ok(0) } else { Err(EFAULT) });
        assert!(output.iter().all(|byte| *byte == 0xab));
        let ctx = epoll_context(ep, &mut output, 0);
        assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(expected.len()));
        for (slot, i) in expected.iter().enumerate() {
            let event = &output[slot * TEST_EVENT_BYTES..(slot + 1) * TEST_EVENT_BYTES];
            assert_eq!(&event[..4], &(LINUX_POLLIN as u32).to_le_bytes());
            assert!(event[4..TEST_EVENT_BYTES - 8].iter().all(|byte| *byte == 0));
            assert_eq!(&event[TEST_EVENT_BYTES - 8..], &(*i as u64 + 100).to_le_bytes());
        }
        assert!(output[expected.len() * TEST_EVENT_BYTES..].iter().all(|byte| *byte == 0xab));
        assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(0));
    }
}

#[test]
fn epoll_input_pump_resets_between_batches_and_skips_disarmed_or_write_only() {
    let mut r = runtime();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    watch(&mut r, ep, 0, 1, LINUX_POLLOUT as u32, 10).unwrap();
    let mut output = [0u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut output, 0);
    assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(0));
    assert_eq!(r.pumps, 0);
    watch(&mut r, ep, 0, 3, LINUX_POLLIN as u32 | (1 << 30), 20).unwrap();
    assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(1));
    assert_eq!(r.pumps, 1);
    assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(0));
    assert_eq!(r.pumps, 1); // Disarmed watches do not drain.
    watch(&mut r, ep, 0, 3, LINUX_POLLIN as u32, 30).unwrap();
    assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(1));
    assert_eq!(r.pumps, 2);
    assert_eq!(epoll::complete(&mut r, 1, ctx), Ok(1));
    assert_eq!(r.pumps, 3); // No state survives a completion batch.
    let second = epoll::create(&mut r, 1, 0).unwrap();
    watch(&mut r, second, 1, 1, LINUX_POLLIN as u32, 40).unwrap();
    r.key_ready = false;
    r.pumps = 0;
    let mut wait = ReadinessWait {
        context: ctx, unix_io_resource: 0, entries: [PollFd::EMPTY; PollFd::INLINE], count: 4,
        sources: 0, files_generation: 0, unix_interests: Default::default(), deadline: None, select: false,
    };
    for (entry, fd) in wait.entries.iter_mut().zip([0, ep, second, 1]) {
        *entry = PollFd { fd: fd as i32, events: LINUX_POLLIN, revents: 0 };
    }
    assert_eq!(readiness::scan_readiness(&mut r, 1, &mut wait), Ok(0));
    assert_eq!(r.pumps, 1); // Direct input before two epolls also shares it.
}

#[test]
fn epoll_control_wakes_empty_sets_and_one_shot_waiters_across_aliases() {
    let mut r = runtime();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let desc = r.linux_file(1, ep).unwrap();
    let alias = r.allocate_linux_file(1, desc, 0).unwrap();
    let counter = eventfd::create(&mut r, 1, 1, 0).unwrap();
    let hint = object_readable(desc.resource);
    assert_ne!(hint, object_readable(r.linux_file(1, counter).unwrap().resource));
    FILES_GENERATION.with(|epoch| epoch.set(73));
    handle_readiness_changes(&mut r);
    for op in [1, 3] {
        let mut output = [0u8; TEST_EVENT_BYTES];
        let ctx = epoll_context(ep, &mut output, -1);
        assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);
        let wait = r.managed[0].readiness_wait.as_ref().unwrap();
        assert_eq!(wait.sources, READY_OBJECT | hint);
        let data = (100 + op) as u64;
        watch(&mut r, alias, counter, op, LINUX_POLLIN as u32 | (1 << 30), data).unwrap();
        assert_eq!(r.readiness_changes, hint);
        handle_readiness_changes(&mut r);
        assert!(r.managed[0].readiness_wait.is_none());
        assert_eq!(&output[TEST_EVENT_BYTES - 8..], &data.to_le_bytes());
    }
}

#[test]
fn epoll_control_skips_unrelated_stable_poll_but_rechecks_replaced_descriptors() {
    for generation in [0, 41] {
        let mut r = runtime();
        let ep = epoll::create(&mut r, 1, 0).unwrap();
        let peer = epoll::create(&mut r, 1, 0).unwrap();
        let event = eventfd::create(&mut r, 1, 1, 0).unwrap();
        let hint = object_readable(r.linux_file(1, peer).unwrap().resource);
        assert_ne!(hint, object_readable(r.linux_file(1, ep).unwrap().resource));
        FILES_GENERATION.with(|epoch| epoch.set(generation));
        handle_readiness_changes(&mut r);
        let mut fds = [fd(ep as i32, LINUX_POLLIN), fd(6, LINUX_POLLIN)];
        assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
        r.network_queries = 0;
        for op in [1, 3, 2] {
            watch(&mut r, peer, event, op, LINUX_POLLIN as u32, 20).unwrap();
            assert_eq!(r.readiness_changes, hint);
            handle_readiness_changes(&mut r);
            assert!(r.managed[0].readiness_wait.is_some());
            assert_eq!(core::mem::take(&mut r.network_queries), usize::from(generation == 0));
        }
        assert_eq!(watch(&mut r, peer, event, 2, 0, 0), Err(ENOENT));
        assert_eq!(r.readiness_changes, 0);
        r.files[ep] = r.files[peer];
        FILES_GENERATION.with(|epoch| epoch.set(42));
        watch(&mut r, peer, event, 1, LINUX_POLLIN as u32, 21).unwrap();
        handle_readiness_changes(&mut r);
        assert!(r.managed[0].readiness_wait.is_none());
        assert_eq!(fds[0].revents, LINUX_POLLIN);
        assert_eq!(r.network_queries, 1);
    }
}

#[test]
fn epoll_source_mask_tracks_registration_disarm_rearm_and_final_close() {
    fn check(r: &Runtime, ep: Word) -> Word {
        let file = r.linux_file(1, ep).unwrap();
        let object = match r.poll_objects.get(file.resource).unwrap() {
            poll_objects::Object::Epoll(object) => object,
            _ => panic!("expected epoll"),
        };
        let expected = object.watches.iter().filter(|w| w.armed)
            .fold(READY_OBJECT | object_readable(file.resource), |mask, w| mask | readiness::file_sources(w.file, w.events as i16));
        for _ in 0..8 {
            assert_eq!(epoll::sources(r, file.resource), expected);
            assert_eq!(object.source_mask.get().map(|cached| cached.sources), Some(expected));
        }
        expected
    }
    let mut r = runtime();
    let fd = r.allocate_linux_file(1, LinuxFile {
        kind: LinuxFileKind::SocketUnix, resource: 111, ..LinuxFile::EMPTY
    }, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let base = READY_OBJECT | object_readable(r.linux_file(1, ep).unwrap().resource);
    assert_eq!(check(&r, ep), base);
    watch(&mut r, ep, fd, 1, LINUX_POLLIN as u32 | (1 << 30), 5).unwrap();
    assert_eq!(check(&r, ep), base | READY_UNIX | READY_UNIX_READ);
    assert_eq!(watch(&mut r, ep, fd, 1, 0, 0), Err(EEXIST));
    assert_eq!(check(&r, ep), base | READY_UNIX | READY_UNIX_READ);
    r.unix_ready = LINUX_POLLIN;
    let mut output = [0u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut output, 0);
    r.copy_error = true;
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(-(EFAULT as isize)));
    assert_eq!(check(&r, ep), base | READY_UNIX | READY_UNIX_READ);
    r.copy_error = false;
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(1));
    assert_eq!(check(&r, ep), base);
    watch(&mut r, ep, fd, 3, LINUX_POLLOUT as u32, 6).unwrap();
    assert_eq!(check(&r, ep), base | READY_UNIX | READY_UNIX_WRITE);
    epoll::control(&mut r, 1, ep, 2, fd, 0).unwrap();
    assert_eq!(check(&r, ep), base);
    watch(&mut r, ep, fd, 1, LINUX_POLLIN as u32, 7).unwrap();
    check(&r, ep);
    let file = r.linux_file(1, fd).unwrap();
    r.poll_objects.forget_file(file, 0);
    assert_eq!(check(&r, ep), base);
    assert_eq!(epoll::sources(&r, usize::MAX), READY_OBJECT);
}

#[test]
fn unix_epoll_one_shot_rearm_retains_direction_and_failed_copy_preserves_event() {
    let mut r = runtime();
    let descriptor = r
        .allocate_linux_file(
            1,
            LinuxFile {
                kind: LinuxFileKind::SocketUnix,
                resource: 111,
                ..LinuxFile::EMPTY
            },
            0,
        )
        .unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    watch(
        &mut r,
        ep,
        descriptor,
        1,
        LINUX_POLLIN as u32 | (1 << 30),
        11,
    )
    .unwrap();
    r.unix_ready = LINUX_POLLIN;
    let mut output = [0u8; TEST_EVENT_BYTES];
    let immediate = epoll_context(ep, &mut output, 0);
    r.copy_error = true;
    assert_eq!(
        sys_poll_action(&mut r, 1, immediate),
        EmulationAction::Return(-(EFAULT as isize))
    );
    r.copy_error = false;
    assert_eq!(
        sys_poll_action(&mut r, 1, immediate),
        EmulationAction::Return(1)
    );
    assert_eq!(
        sys_poll_action(&mut r, 1, immediate),
        EmulationAction::Return(0)
    );
    r.unix_ready = 0;
    let waiting = epoll_context(ep, &mut output, -1);
    assert_eq!(sys_poll_action(&mut r, 1, waiting), EmulationAction::Park);
    watch(
        &mut r,
        ep,
        descriptor,
        3,
        LINUX_POLLIN as u32 | (1 << 30),
        13,
    )
    .unwrap();
    handle_readiness_changes(&mut r);
    assert_eq!(
        r.managed[0].readiness_wait.unwrap().sources,
        READY_OBJECT | object_readable(r.linux_file(1, ep).unwrap().resource) | READY_UNIX | READY_UNIX_READ
    );
    r.unix_queries.set(0);
    r.unix_ready = LINUX_POLLIN;
    wake_readiness_waiters(&mut r, READY_UNIX_WRITE);
    assert_eq!(r.unix_queries.get(), 0);
    assert!(r.managed[0].readiness_wait.is_some());
    wake_readiness_waiters(&mut r, READY_UNIX_READ);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_eq!(&output[TEST_EVENT_BYTES - 8..], &13u64.to_le_bytes());
    assert_eq!(
        sys_poll_action(&mut r, 1, immediate),
        EmulationAction::Return(0)
    );
}

#[test]
fn epoll_one_shot_rearms_and_fault_does_not_consume_the_event() {
    let mut r = runtime();
    let fd = eventfd::create(&mut r, 1, 1, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    watch(&mut r, ep, fd, 1, 1 | (1 << 30), 7).unwrap();
    let bad = LinuxSyscallContext {
        number: SYS_EPOLL_WAIT,
        args: [ep, 0, 1, 0, 0, 0],
    };
    assert_eq!(
        sys_poll_action(&mut r, 1, bad),
        EmulationAction::Return(-(EFAULT as isize))
    );
    let mut output = [0u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut output, 0);
    r.copy_error = true;
    assert_eq!(
        sys_poll_action(&mut r, 1, ctx),
        EmulationAction::Return(-(EFAULT as isize))
    );
    r.copy_error = false;
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(1));
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(0));
    watch(&mut r, ep, fd, 3, 1 | (1 << 30), 8).unwrap();
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(1));
    assert_eq!(&output[TEST_EVENT_BYTES - 8..], &8u64.to_le_bytes());
}

fn drm_poll_file(r: &mut Runtime) -> (Word, Word) {
    let dev = poll_objects::drm::Device::new(1, true);
    let fd = eventfd::allocate(r, 1, LinuxFileKind::Drm, poll_objects::Object::Drm(dev), 0).unwrap();
    (fd, r.linux_file(1, fd).unwrap().resource)
}

fn queue_drm_event(r: &mut Runtime, id: Word) {
    let events = &mut r.poll_objects.drm_mut(id).unwrap().events;
    events.push_back([0; poll_objects::drm::EVENT_BYTES]);
    r.readiness_changes |= object_readable(id);
}

#[test]
fn drm_events_only_rescan_matching_readers_and_keep_aliases() {
    let mut r = runtime();
    let (source, id) = drm_poll_file(&mut r);
    let (other, unrelated) = drm_poll_file(&mut r);
    let alias = r.allocate_linux_file(1, r.files[source], 0).unwrap();
    FILES_GENERATION.with(|epoch| epoch.set(41));
    let mut fds = [fd(alias as i32, LINUX_POLLRDNORM), fd(other as i32, LINUX_POLLOUT),
        fd(6, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    r.network_queries = 0;
    queue_drm_event(&mut r, unrelated);
    handle_readiness_changes(&mut r);
    assert_eq!(r.network_queries, 0);
    assert!(r.managed[0].readiness_wait.is_some());
    queue_drm_event(&mut r, id);
    handle_readiness_changes(&mut r);
    assert_eq!(r.network_queries, 1);
    assert_eq!(fds[0].revents, LINUX_POLLRDNORM);
    assert_eq!(fds[1].revents, 0);
    assert!(r.managed[0].readiness_wait.is_none());
}

#[test]
fn drm_event_wakes_a_replaced_description_even_with_a_mixed_notification() {
    let mut r = runtime();
    let old = eventfd::create(&mut r, 1, 0, 0).unwrap();
    let (new, id) = drm_poll_file(&mut r);
    FILES_GENERATION.with(|epoch| epoch.set(17));
    let mut fds = [fd(old as i32, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    assert_eq!(r.managed[0].readiness_wait.unwrap().sources & object_readable(id), 0);
    r.files[old] = r.files[new];
    FILES_GENERATION.with(|epoch| epoch.set(18));
    queue_drm_event(&mut r, id);
    r.readiness_changes |= READY_UNIX_READ;
    r.unix_wake_targets.note_read(17);
    handle_readiness_changes(&mut r);
    assert_eq!(fds[0].revents, LINUX_POLLIN);
    assert!(r.managed[0].readiness_wait.is_none());
}

#[test]
fn drm_poll_and_epoll_follow_live_registration_changes_and_bucket_collisions() {
    for poll_epoll in [false, true] {
        let mut r = runtime();
        let (first, old) = drm_poll_file(&mut r);
        let (second, new) = drm_poll_file(&mut r);
        let ep = epoll::create(&mut r, 1, 0).unwrap();
        FILES_GENERATION.with(|epoch| epoch.set(42));
        watch(&mut r, ep, first, 1, LINUX_POLLIN as u32, 99).unwrap();
        handle_readiness_changes(&mut r);
        let mut fds = [fd(ep as i32, LINUX_POLLIN)];
        let mut output = [0u8; TEST_EVENT_BYTES];
        let context = epoll_context(ep, &mut output, -1);
        let parked = if poll_epoll {
            poll(&mut r, &mut fds, -1)
        } else {
            sys_poll_action(&mut r, 1, context)
        };
        assert_eq!(parked, EmulationAction::Park);
        watch(&mut r, ep, first, 2, 0, 0).unwrap();
        watch(&mut r, ep, second, 1, LINUX_POLLIN as u32, 1024).unwrap();
        handle_readiness_changes(&mut r);
        epoll::take_watch_queries();
        queue_drm_event(&mut r, old);
        handle_readiness_changes(&mut r);
        assert_eq!(epoll::take_watch_queries(), 0);
        let collision = (new + 1..new + 65)
            .find(|&id| object_readable(id) == object_readable(new)).unwrap();
        r.readiness_changes = object_readable(collision);
        handle_readiness_changes(&mut r);
        assert_eq!(epoll::take_watch_queries(), 1);
        assert!(r.managed[0].readiness_wait.is_some());
        queue_drm_event(&mut r, new);
        handle_readiness_changes(&mut r);
        assert!(r.managed[0].readiness_wait.is_none());
        if poll_epoll {
            assert_eq!(fds[0].revents, LINUX_POLLIN);
        } else {
            assert_eq!(&output[TEST_EVENT_BYTES - 8..], &1024u64.to_le_bytes());
        }
    }
}

#[test]
fn counter_wakes_only_rescan_matching_stable_waits_and_preserve_mixed_notifications() {
    let mut r = runtime();
    let counters = [0; 3].map(|_| eventfd::create(&mut r, 1, 0, 0).unwrap());
    FILES_GENERATION.with(|epoch| epoch.set(41));
    let mut fds = [fd(counters[0] as i32, LINUX_POLLIN), fd(6, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    r.network_queries = 0;
    for &other in &counters[1..] {
        counter_write(&mut r, other, 1).unwrap();
    }
    handle_readiness_changes(&mut r);
    assert_eq!(r.network_queries, 0);
    assert!(r.managed[0].readiness_wait.is_some());
    assert_eq!(counter_read(&mut r, counters[1]), Ok(1));
    handle_readiness_changes(&mut r);
    assert_eq!(r.network_queries, 0);
    // Replace a shared descriptor while parked. The new counter and a
    // disjoint socket notification arrive together before the next pass.
    r.files[counters[0]] = r.files[counters[1]];
    FILES_GENERATION.with(|epoch| epoch.set(42));
    counter_write(&mut r, counters[1], 2).unwrap();
    r.readiness_changes |= READY_UNIX_READ;
    r.unix_wake_targets.note_read(17);
    handle_readiness_changes(&mut r);
    assert_eq!(r.network_queries, 1);
    assert_eq!(fds[0].revents, LINUX_POLLIN);
    assert!(r.managed[0].readiness_wait.is_none());
}

#[test]
fn counter_only_wake_finds_an_object_waiter_after_fd_replacement() {
    let mut r = runtime();
    let old = eventfd::create(&mut r, 1, 0, 0).unwrap();
    let new = eventfd::create(&mut r, 1, 0, 0).unwrap();
    handle_readiness_changes(&mut r);
    let mut fds = [fd(old as i32, LINUX_POLLIN)];
    FILES_GENERATION.with(|epoch| epoch.set(17));
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    let wait = r.managed[0].readiness_wait.unwrap();
    assert_ne!(wait.sources & READY_OBJECT, 0);
    assert_eq!(wait.sources & object_readable(counter_file(&r, new).resource), 0);
    r.files[old] = r.files[new];
    FILES_GENERATION.with(|epoch| epoch.set(18));
    counter_write(&mut r, new, 1).unwrap();
    assert_eq!(r.readiness_changes, object_readable(counter_file(&r, new).resource));
    handle_readiness_changes(&mut r);
    assert_eq!(fds[0].revents, LINUX_POLLIN);
    assert!(r.managed[0].readiness_wait.is_none());
}

#[test]
fn counter_alias_releases_writers_and_coalesces_with_readable_peers() {
    let mut r = runtime();
    let full = eventfd::create(&mut r, 1, 0, 0).unwrap();
    let alias = r.allocate_linux_file(1, counter_file(&r, full), 0).unwrap();
    let other = eventfd::create(&mut r, 1, 0, 0).unwrap();
    counter_write(&mut r, full, u64::MAX - 1).unwrap();
    handle_readiness_changes(&mut r);
    FILES_GENERATION.with(|epoch| epoch.set(5));
    let mut fds = [fd(full as i32, LINUX_POLLOUT), fd(other as i32, LINUX_POLLIN)];
    assert_eq!(poll(&mut r, &mut fds, -1), EmulationAction::Park);
    assert_eq!(counter_read(&mut r, alias), Ok(u64::MAX - 1));
    counter_write(&mut r, other, 2).unwrap();
    handle_readiness_changes(&mut r);
    assert_eq!((fds[0].revents, fds[1].revents), (LINUX_POLLOUT, LINUX_POLLIN));
    assert!(r.managed[0].readiness_wait.is_none());
}

#[test]
fn counter_notification_rechecks_new_epoll_registrations_and_bucket_collisions() {
    let mut r = runtime();
    FILES_GENERATION.with(|epoch| epoch.set(7));
    let counter = eventfd::create(&mut r, 1, 0, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let mut output = [0u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut output, -1);
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);
    watch(&mut r, ep, counter, 1, 1, 9).unwrap();
    handle_readiness_changes(&mut r);
    let id = counter_file(&r, counter).resource;
    let collision = (id + 1..=id + Word::BITS as Word)
        .find(|&other| object_readable(other) == object_readable(id)).unwrap();
    assert_ne!(object_writable(collision), object_readable(id));
    r.readiness_changes = object_readable(collision);
    handle_readiness_changes(&mut r);
    assert!(r.managed[0].readiness_wait.is_some());
    counter_write(&mut r, counter, 1).unwrap();
    handle_readiness_changes(&mut r);
    assert_eq!(&output[TEST_EVENT_BYTES - 8..], &9u64.to_le_bytes());
    assert!(r.managed[0].readiness_wait.is_none());
}

#[test]
fn eventfd_wakes_parked_epoll_and_timer_expiry_returns_zero() {
    let mut r = runtime();
    let fd = eventfd::create(&mut r, 1, 0, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    watch(&mut r, ep, fd, 1, 1, 9).unwrap();
    let mut output = [0u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut output, -1);
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);
    counter_write(&mut r, fd, 1).unwrap();
    handle_readiness_changes(&mut r);
    assert!(r.managed[0].readiness_wait.is_none());
    RETURNS.with(|returns| assert_eq!(*returns.borrow(), [(101, 1)]));
    counter_read(&mut r, fd).unwrap();
    let ctx = epoll_context(ep, &mut output, 10);
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);
    r.monotonic_ticks += 10;
    wake_readiness_waiters(&mut r, READY_TIMER);
    RETURNS.with(|returns| assert_eq!(returns.borrow().last(), Some(&(101, 0))));
}

#[test]
fn changing_a_parked_epoll_interest_set_retains_new_wakeup_sources() {
    let mut r = runtime();
    r.terminal_ready = false;
    let terminal = r
        .allocate_linux_file(
            1,
            LinuxFile {
                kind: LinuxFileKind::Terminal,
                ..LinuxFile::EMPTY
            },
            0,
        )
        .unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let mut output = [0u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut output, -1);
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);
    watch(&mut r, ep, terminal, 1, 1, 13).unwrap();
    handle_readiness_changes(&mut r);
    assert_ne!(
        r.managed[0].readiness_wait.unwrap().sources & READY_TERMINAL,
        0
    );
    r.terminal_ready = true;
    wake_readiness_waiters(&mut r, READY_TERMINAL);
    assert!(r.managed[0].readiness_wait.is_none());
    RETURNS.with(|returns| assert_eq!(*returns.borrow(), [(101, 1)]));
    assert_eq!(&output[TEST_EVENT_BYTES - 8..], &13u64.to_le_bytes());
}

#[test]
fn timer_expiry_bound_skips_repeated_checks_and_keeps_consumed_counts_clear() {
    use poll_objects::{EventCounter, Object, Objects, Timer};
    let mut counts = Vec::new();
    for advance in [false, true] {
        let mut objects = Objects::new();
        let mut timers = Vec::new();
        for slot in 0..256 {
            if slot % 4 == 0 {
                timers.push(objects.insert(Object::Timer(Timer { clock: 1, deadline: Some(50), interval: 10, expirations: 0, nonblocking: false })).unwrap());
            } else {
                objects.insert(Object::Counter(EventCounter { value: 0, semaphore: false, edge_registered: false, nonblocking: false })).unwrap();
            }
        }
        assert_eq!(objects.timer_deadline(), Some(50));
        poll_objects::take_timer_inspections();
        for (step, &id) in timers.iter().enumerate() {
            objects.expire_timers(if advance { 100 + step } else { 100 });
            assert!(objects.clear_timer_expirations(id));
        }
        counts.push(poll_objects::take_timer_inspections());
        for (step, id) in timers.into_iter().enumerate() {
            let Some(Object::Timer(t)) = objects.get(id) else { panic!() };
            assert_eq!((t.deadline, t.expirations), if advance { (Some(170), (6 - (step / 10).min(6)) as u64) } else { (Some(110), 0) });
        }
    }
    println!("timer expiry inspections 64 timers, repeated/progressing time: {counts:?}");
    assert_eq!(counts, [64, 448]);
}

#[test]
fn next_poll_deadline_reuses_expiry_across_clock_checks_and_tracks_display_events() {
    use poll_objects::{drm, Object, Objects, Timer};
    let mut objects = Objects::new();
    let add = |o: &mut Objects, end, interval| {
        o.insert(Object::Timer(Timer {
            clock: 1, deadline: Some(end), interval, expirations: 0, nonblocking: false,
        })).unwrap()
    };
    let display = objects.insert(Object::Drm(drm::Device::new(1, true))).unwrap();
    let first = add(&mut objects, 100, 8);
    let other = add(&mut objects, 100, 0);
    let last = add(&mut objects, 200, 0);
    let check = |o: &mut Objects, end| {
        assert_eq!(o.timer_deadline(), end);
        poll_objects::take_timer_inspections();
        for _ in 0..8 {
            assert_eq!(o.timer_deadline(), end);
        }
        assert_eq!(poll_objects::take_timer_inspections(), 0);
    };
    check(&mut objects, Some(100));
    objects.remove(other);
    check(&mut objects, Some(100));
    let event = [0; drm::EVENT_BYTES];
    objects.schedule_drm_event(display, 120, event).unwrap();
    let rollback = objects.schedule_drm_event(display, 90, event).unwrap();
    check(&mut objects, Some(90));
    objects.cancel_drm_event(display, rollback);
    check(&mut objects, Some(100));
    let fired = objects.expire_timers(101);
    assert!(fired.timerfd && !fired.drm);
    poll_objects::take_timer_inspections();
    assert_eq!(objects.timer_deadline(), Some(108));
    assert_eq!(poll_objects::take_timer_inspections(), 0);
    objects.remove(first);
    check(&mut objects, Some(120));
    let fired = objects.expire_timers(120);
    assert!(fired.drm && !fired.timerfd);
    check(&mut objects, Some(200));
    objects.schedule_drm_event(display, 165, event).unwrap();
    check(&mut objects, Some(165));
    objects.remove(display);
    check(&mut objects, Some(200));
    objects.timer_mut(last).unwrap().deadline = None;
    check(&mut objects, None);
    objects.timer_mut(last).unwrap().deadline = Some(0);
    check(&mut objects, Some(0));
    assert!(objects.expire_timers(0).timerfd);
    check(&mut objects, None);
}

#[test]
fn timer_expiry_bound_matches_linear_scan_across_mutations_and_backwards_time() {
    use poll_objects::{EventCounter, Object, Objects, Timer};
    fn timer(deadline: Word, interval: Word) -> Timer { Timer { clock: 1, deadline: Some(deadline), interval, expirations: 0, nonblocking: false } }
    let mut objects = Objects::new();
    let a = objects.insert(Object::Timer(timer(10, 5))).unwrap();
    let b = objects.insert(Object::Counter(EventCounter { value: 0, semaphore: false, edge_registered: false, nonblocking: false })).unwrap();
    let c = objects.insert(Object::Timer(timer(20, 0))).unwrap();
    let mut rows = vec![(a, Some(timer(10, 5))), (b, None), (c, Some(timer(20, 0)))];
    assert!(!objects.clear_timer_expirations(b));
    assert!(!objects.clear_timer_expirations(Word::MAX));
    for (step, now) in [0, 9, 10, 10, 11, 20, 5, 20, 30, 100, 100, Word::MAX, 5].into_iter().enumerate() {
        match step {
            3 => { *objects.timer_mut(a).unwrap() = timer(0, 3); rows.iter_mut().find(|r| r.0 == a).unwrap().1 = Some(timer(0, 3)); }
            5 | 10 => { let t = timer(now, if step == 5 { 0 } else { 2 }); let id = objects.insert(Object::Timer(t)).unwrap(); rows.push((id, Some(t))); }
            6 => { objects.remove(c); rows.retain(|r| r.0 != c); }
            7 => { let t = timer(19, 1); *objects.get_mut(b).unwrap() = Object::Timer(t); rows.iter_mut().find(|r| r.0 == b).unwrap().1 = Some(t); }
            8 => { *objects.timer_mut(a).unwrap() = timer(30, 0); rows.iter_mut().find(|r| r.0 == a).unwrap().1 = Some(timer(30, 0)); }
            9 => { objects.remove(b); rows.retain(|r| r.0 != b); }
            _ => {},
        }
        for clear in [false, true] {
            if clear {
                assert!(objects.clear_timer_expirations(a));
                rows.iter_mut().find(|r| r.0 == a).unwrap().1.as_mut().unwrap().expirations = 0;
            }
            objects.expire_timers(now);
            for (_, t) in &mut rows { if let Some(t) = t { t.expire(now); } }
            for &(id, expected) in &rows {
                match (objects.get(id).unwrap(), expected) {
                    (Object::Counter(c), None) => assert_eq!(c.value, 0),
                    (Object::Timer(a), Some(b)) => assert_eq!((a.clock, a.deadline, a.interval, a.expirations, a.nonblocking), (b.clock, b.deadline, b.interval, b.expirations, b.nonblocking), "step={step} clear={clear}"),
                    _ => panic!("kind mismatch"),
                }
            }
            assert_eq!(objects.timer_deadline(), rows.iter().filter_map(|(_, t)| t.and_then(|t| t.deadline)).min());
        }
    }
}

#[test]
fn poll_timer_membership_tracks_creation_and_swap_churn_without_rebuilds() {
    use poll_objects::{EventCounter, Object, Objects, Timer, OBJECT_LIMIT};
    fn counter() -> Object { Object::Counter(EventCounter { value: 0, semaphore: false, edge_registered: false, nonblocking: false }) }
    let mut counts = Vec::new();
    let mut objects = Objects::new();
    poll_objects::take_timer_inspections();
    for _ in 0..OBJECT_LIMIT {
        objects.insert(counter()).unwrap();
        assert_eq!(objects.timer_deadline(), None);
    }
    counts.push(poll_objects::take_timer_inspections());
    for has_timer in [false, true] {
        let mut objects = Objects::new();
        let mut counters = Vec::new();
        for slot in 0..OBJECT_LIMIT {
            if has_timer && slot == OBJECT_LIMIT - 1 {
                objects.insert(Object::Timer(Timer { clock: 1, deadline: Some(10000), interval: 0, expirations: 0, nonblocking: false })).unwrap();
            } else { counters.push(objects.insert(counter()).unwrap()); }
        }
        objects.timer_deadline();
        poll_objects::take_timer_inspections();
        for _ in 0..8 {
            objects.remove(counters.swap_remove(0));
            counters.push(objects.insert(counter()).unwrap());
            objects.expire_timers(100);
            assert_eq!(objects.timer_deadline(), if has_timer { Some(10000) } else { None });
        }
        counts.push(poll_objects::take_timer_inspections());
    }
    println!("poll timer inspections creation/churn-no-timer/churn-one-timer: {counts:?}");
    // An insertion examines the new variant. Moving the former tail
    // transfers its existing bit without inspecting that variant again.
    assert_eq!(counts, [OBJECT_LIMIT, 8, 8]);
}

#[test]
fn poll_membership_crosses_word_boundaries_and_rebuilds_after_type_changes() {
    use poll_objects::{Epoll, EventCounter, IoUring, Object, Objects, Timer, Watch, OBJECT_LIMIT};
    let mut objects = Objects::new();
    let none = || Object::Counter(EventCounter {
        value: 0, semaphore: false, edge_registered: false, nonblocking: false,
    });
    let file = LinuxFile { kind: LinuxFileKind::SocketUnix, resource: 77, ..LinuxFile::EMPTY };
    let watch = || Object::Epoll(Epoll {
        watches: vec![Watch {
            fd: 4, file, terminal: 0, events: 1, data: 3, armed: true, pending: 0,
        }],
        cursor: 0, source_mask: Default::default(),
    });
    let timer = |end| Object::Timer(Timer {
        clock: 1, deadline: Some(end), interval: 0, expirations: 0, nonblocking: false,
    });
    let ring = || Object::Ring(IoUring {
        memory: 81, sqes: 82, entries: 1, cq_entries: 1, cq_offset: 0,
        ring_bytes: 4096, sqe_bytes: 4096, array: false, head: 0, tail: 0,
        cancel_next: false, overflow: Default::default(),
    });
    let ids: Vec<_> = (0..OBJECT_LIMIT).map(|i| {
        let object = match i {
            63 => timer(8),
            64 => watch(),
            127 => ring(),
            _ if i == OBJECT_LIMIT - 1 => timer(10),
            _ => none(),
        };
        objects.insert(object).unwrap()
    }).collect();
    let probe = |objects: &Objects, end, epoll, pinned| {
        assert_eq!(objects.timer_deadline(), end);
        assert_eq!(objects.has_file_watch(file, 0), epoll);
        assert_eq!(objects.ring_references_memory(82), pinned);
    };
    probe(&objects, Some(8), true, true);
    objects.remove(ids[63]); // move a timer into the last bit of the first word
    objects.remove(ids[64]); // move a counter into the first bit of the next
    probe(&objects, Some(10), false, true);
    // Move a replacement watch while all three sets are invalid.
    *objects.get_mut(ids[OBJECT_LIMIT - 3]).unwrap() = watch();
    objects.remove(ids[127]);
    probe(&objects, Some(10), true, false);
    // None of the three cleared tail bits may survive a new allocation.
    for _ in 0..3 { objects.insert(none()).unwrap(); }
    for &id in &[ids[OBJECT_LIMIT - 3], ids[OBJECT_LIMIT - 1]] {
        objects.remove(id);
    }
    probe(&objects, None, false, false);
}

#[test]
fn epoll_membership_skips_non_epoll_objects_without_rescanning_on_warm_queries() {
    use std::cell::Cell;
    use poll_objects::{EventCounter, Object, Objects, Epoll, Watch, OBJECT_LIMIT};
    let file = LinuxFile { kind: LinuxFileKind::SocketUnix, resource: 77, ..LinuxFile::EMPTY };
    for epolls in [0usize, 2] {
        let mut objects = Objects::new();
        for _ in 0..OBJECT_LIMIT - epolls { objects.insert(Object::Counter(EventCounter { value: 0, semaphore: false, edge_registered: false, nonblocking: false })).unwrap(); }
        for _ in 0..epolls { objects.insert(Object::Epoll(Epoll { watches: vec![Watch { fd: 4, file, terminal: 0, events: 1, data: 3, armed: false, pending: 0 }], cursor: 0, source_mask: Cell::new(None) })).unwrap(); }
        let absent = LinuxFile { resource: 78, ..file };
        poll_objects::take_epoll_inspections();
        for _ in 0..100 { assert!(!objects.has_file_watch(absent, 0)); }
        let visits = poll_objects::take_epoll_inspections();
        assert_eq!(visits, 100 * epolls);
        println!("EPOLL-MEMBERSHIP epolls={epolls} old_variant_checks={} indexed_checks={visits}", OBJECT_LIMIT * 100);
        if epolls != 0 {
            // Move an epoll from the last bitmap word into slot zero, then
            // remove the other epoll so only the moved bit can prove presence.
            objects.remove(1);
            objects.remove((OBJECT_LIMIT - 1) as Word);
            assert!(objects.has_file_watch(file, 0));
            objects.remove(OBJECT_LIMIT as Word);
            assert!(!objects.has_file_watch(file, 0));
        }
    }
}

#[test]
fn epoll_membership_matches_linear_lookup_after_variant_changes_swaps_and_insertions() {
    use std::cell::Cell;
    use poll_objects::{EventCounter, Object, Objects, Epoll, Watch};
    let file = LinuxFile { kind: LinuxFileKind::Terminal, posix_fd: 11, resource: 77, ..LinuxFile::EMPTY };
    let mut objects = Objects::new(); let mut ids = Vec::new(); let mut seed = 0x59a7e21u64;
    for step in 0..1000 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let make = || if seed & 1 == 0 { Object::Counter(EventCounter { value: 0, semaphore: false, edge_registered: false, nonblocking: false }) }
            else { Object::Epoll(Epoll { watches: vec![Watch { fd: 4, file, terminal: seed as usize % 3, events: 1, data: seed, armed: seed & 2 != 0, pending: 0 }], cursor: 0, source_mask: Cell::new(None) }) };
        if step % 3 == 0 && !ids.is_empty() { let i = seed as usize % ids.len(); objects.remove(ids.swap_remove(i)); }
        else if step % 3 == 1 && !ids.is_empty() { *objects.get_mut(ids[seed as usize % ids.len()]).unwrap() = make(); }
        else if ids.len() < 40 { ids.push(objects.insert(make()).unwrap()); }
        for terminal in 0..4 {
            let expected = objects.iter().any(|(_, object)| match object {
                Object::Epoll(epoll) => epoll.watches.iter().any(|watch| watch.file.kind == file.kind && watch.file.posix_fd == file.posix_fd && watch.file.resource == file.resource && watch.terminal == terminal),
                _ => false,
            });
            assert_eq!(objects.has_file_watch(file, terminal), expected);
        }
    }
}

#[test]
fn indexed_watch_removal_keeps_terminal_identity_disabled_watches_and_source_masks() {
    use std::cell::Cell;
    use poll_objects::{EventCounter, Object, Objects, Epoll, Watch};
    let file = LinuxFile { kind: LinuxFileKind::Terminal, posix_fd: 11, resource: 77, ..LinuxFile::EMPTY };
    let other = LinuxFile { kind: LinuxFileKind::SocketUnix, ..file };
    let mut objects = Objects::new();
    for _ in 0..100 { objects.insert(Object::Counter(EventCounter { value: 0, semaphore: false, edge_registered: false, nonblocking: false })).unwrap(); }
    let mut ids = Vec::new();
    for i in 0..4 {
        let watches = vec![Watch { fd: 4, file, terminal: if i % 2 == 0 { 7 } else { 8 }, events: 1, data: 10, armed: false, pending: 0 },
            Watch { fd: 5, file: other, terminal: 7, events: 1, data: 20, armed: true, pending: 0 }];
        ids.push(objects.insert(Object::Epoll(Epoll { watches, cursor: 7,
            source_mask: Cell::new(Some(poll_objects::EpollSources { sources: 99, endpoints: (0, 0) })) })).unwrap());
    }
    poll_objects::take_epoll_inspections(); objects.forget_file(file, 7);
    assert_eq!(poll_objects::take_epoll_inspections(), 4);
    for (i, id) in ids.into_iter().enumerate() {
        let Some(Object::Epoll(epoll)) = objects.get(id) else { panic!() };
        assert_eq!(epoll.cursor, 7);
        assert_eq!(epoll.watches.iter().map(|watch| (watch.data, watch.armed)).collect::<Vec<_>>(), if i % 2 == 0 { vec![(20, true)] } else { vec![(10, false), (20, true)] });
        assert_eq!(epoll.source_mask.get().map(|cached| cached.sources),
            if i % 2 == 0 { None } else { Some(99) });
    }
    assert!(!objects.has_file_watch(file, 7)); assert!(objects.has_file_watch(file, 8)); assert!(objects.has_file_watch(other, 100));
}

#[test]
fn poll_timer_membership_stays_invalid_across_structural_changes_after_generic_mutation() {
    use poll_objects::{EventCounter, Object, Objects, Timer};
    fn counter() -> Object { Object::Counter(EventCounter { value: 0, semaphore: false, edge_registered: false, nonblocking: false }) }
    fn timer(deadline: Word) -> Object { Object::Timer(Timer { clock: 1, deadline: Some(deadline), interval: 0, expirations: 0, nonblocking: false }) }
    for replace_with_timer in [false, true] {
        let mut objects = Objects::new();
        let first = objects.insert(counter()).unwrap();
        let removed = objects.insert(timer(300)).unwrap();
        let last = objects.insert(counter()).unwrap();
        assert_eq!(objects.timer_deadline(), Some(300));
        *objects.get_mut(first).unwrap() = if replace_with_timer { timer(5) } else { counter() };
        objects.remove(removed);
        let added = objects.insert(timer(1000)).unwrap();
        assert_eq!(objects.timer_deadline(), Some(if replace_with_timer { 5 } else { 1000 }));
        objects.remove(added);
        assert_eq!(objects.timer_deadline(), if replace_with_timer { Some(5) } else { None });
        objects.remove(first);
        assert_eq!(objects.timer_deadline(), None);
        objects.remove(last);
        assert!(objects.is_empty());
        assert_eq!(objects.timer_deadline(), None);
        let id = objects.insert(timer(7)).unwrap();
        assert_eq!(objects.timer_deadline(), Some(7));
        objects.remove(id);
        assert_eq!(objects.timer_deadline(), None);
    }
}

#[test]
fn poll_typed_counter_updates_keep_timer_membership_warm() {
    use poll_objects::{EventCounter, Object, Objects, Timer, OBJECT_LIMIT};
    let mut counts = Vec::new();
    for has_timer in [false, true] {
        let mut objects = Objects::new();
        let mut first = 0;
        for slot in 0..OBJECT_LIMIT {
            let object = if has_timer && slot == OBJECT_LIMIT - 1 {
                Object::Timer(Timer { clock: 1, deadline: Some(10000), interval: 0, expirations: 0, nonblocking: false })
            } else { Object::Counter(EventCounter { value: 0, semaphore: false, edge_registered: false, nonblocking: false }) };
            let id = objects.insert(object).unwrap();
            if slot == 0 { first = id; }
        }
        objects.timer_deadline();
        poll_objects::take_timer_inspections();
        for value in 0..8 {
            objects.counter_mut(first).unwrap().value = value;
            objects.expire_timers(100);
            assert_eq!(objects.timer_deadline(), if has_timer { Some(10000) } else { None });
        }
        counts.push(poll_objects::take_timer_inspections());
        assert!(matches!(objects.get(first), Some(Object::Counter(c)) if c.value == 7));
    }
    println!("poll timer inspections across counter updates no-timer/one-timer: {counts:?}");
    assert_eq!(counts, [0, 0]);
}

#[test]
fn poll_typed_accessors_reject_wrong_kinds_and_keep_live_timer_values() {
    use poll_objects::*;
    let mut objects = Objects::new();
    let variants = [
        Object::Counter(EventCounter { value: 1, semaphore: false, edge_registered: false, nonblocking: false }),
        Object::Timer(Timer { clock: 1, deadline: Some(100), interval: 0, expirations: 0, nonblocking: false }),
        Object::Signals(SignalFd { mask: 0, nonblocking: false }),
        Object::Memory(MemoryFile { sysv: None, anonymous: false, retirement_uncertain: false, backing: None, granted: None, pages: Default::default(), resident: Default::default(), size: 0, offset: 0, status_flags: 0, seals: 0, maps: Vec::new() }),
        Object::Epoll(Epoll { watches: Vec::new(), cursor: 0, source_mask: std::cell::Cell::new(None) }),
        Object::Ring(IoUring { memory: 0, sqes: 0, entries: 0, cq_entries: 0, cq_offset: 0, ring_bytes: 0, sqe_bytes: 0, array: false, head: 0, tail: 0, cancel_next: false, overflow: Default::default() }),
    ];
    let ids: Vec<_> = variants.into_iter().map(|o| objects.insert(o).unwrap()).collect();
    assert_eq!(objects.timer_deadline(), Some(100));
    for (kind, &id) in ids.iter().enumerate() {
        assert_eq!(objects.counter_mut(id).is_some(), kind == 0);
        assert_eq!(objects.timer_mut(id).is_some(), kind == 1);
        assert_eq!(objects.signals_mut(id).is_some(), kind == 2);
        assert_eq!(objects.memory_mut(id).is_some(), kind == 3);
        assert_eq!(objects.epoll_mut(id).is_some(), kind == 4);
        assert_eq!(objects.ring_mut(id).is_some(), kind == 5);
        assert_eq!(objects.set_nonblocking(id, true), kind < 3);
    }
    objects.counter_mut(ids[0]).unwrap().value = 42;
    objects.timer_mut(ids[1]).unwrap().deadline = Some(777);
    objects.signals_mut(ids[2]).unwrap().mask = 64;
    objects.memory_mut(ids[3]).unwrap().size = 123;
    objects.epoll_mut(ids[4]).unwrap().cursor = 3;
    objects.ring_mut(ids[5]).unwrap().head = 4;
    assert_eq!(objects.timer_deadline(), Some(777));
    assert!(matches!(objects.get(ids[0]), Some(Object::Counter(c)) if c.value == 42 && c.nonblocking));
    assert!(objects.timer_mut(ids[1]).unwrap().nonblocking);
    assert_eq!((objects.signals_mut(ids[2]).unwrap().mask, objects.memory_mut(ids[3]).unwrap().size, objects.epoll_mut(ids[4]).unwrap().cursor, objects.ring_mut(ids[5]).unwrap().head), (64, 123, 3, 4));
    *objects.get_mut(ids[0]).unwrap() = Object::Timer(Timer { clock: 1, deadline: Some(1), interval: 0, expirations: 0, nonblocking: false });
    assert!(objects.counter_mut(ids[0]).is_none());
    assert_eq!(objects.timer_deadline(), Some(1));
    objects.remove(ids[0]);
    assert!(objects.timer_mut(ids[0]).is_none());
    assert_eq!(objects.timer_deadline(), Some(777));
    assert!(objects.counter_mut(0).is_none() && objects.timer_mut(Word::MAX).is_none());
    assert!(!objects.set_nonblocking(0, true));
}

#[test]
fn poll_timer_index_skips_non_timer_objects_after_warmup() {
    use poll_objects::{EventCounter, Object, Objects, Timer, OBJECT_LIMIT};
    let mut counts = Vec::new();
    for has_timer in [false, true] {
        let mut objects = Objects::new();
        for slot in 0..OBJECT_LIMIT {
            let object = if has_timer && slot == OBJECT_LIMIT - 1 {
                Object::Timer(Timer { clock: 1, deadline: Some(10000), interval: 0, expirations: 0, nonblocking: false })
            } else { Object::Counter(EventCounter { value: 0, semaphore: false, edge_registered: false, nonblocking: false }) };
            objects.insert(object).unwrap();
        }
        assert_eq!(objects.timer_deadline(), if has_timer { Some(10000) } else { None });
        poll_objects::take_timer_inspections();
        for _ in 0..8 {
            objects.expire_timers(100);
            assert_eq!(objects.timer_deadline(), if has_timer { Some(10000) } else { None });
        }
        counts.push(poll_objects::take_timer_inspections());
    }
    println!("poll timer object inspections no-timer/one-timer: {counts:?}; Objects bytes={}", core::mem::size_of::<Objects>());
    assert_eq!(counts, [0, 0]);
}

#[test]
fn poll_timer_index_matches_linear_state_after_kind_changes_and_swap_removal() {
    use poll_objects::{EventCounter, Object, Objects, Timer, OBJECT_LIMIT};
    #[derive(Clone, Copy)]
    enum Model { Counter(u64), Timer(Timer) }
    fn object(model: Model) -> Object {
        match model {
            Model::Counter(value) => Object::Counter(EventCounter { value, semaphore: false, edge_registered: false, nonblocking: false }),
            Model::Timer(timer) => Object::Timer(timer),
        }
    }
    fn model(step: usize) -> Model {
        if step % 3 == 0 { Model::Counter(step as u64) } else {
            Model::Timer(Timer { clock: step % 3, deadline: if step % 7 == 0 { None } else { Some(step * 11 + 17) }, interval: step % 5, expirations: step as u64, nonblocking: step % 2 == 0 })
        }
    }
    fn deadline(rows: &[(Word, Model)]) -> Option<Word> {
        rows.iter().filter_map(|(_, m)| match m { Model::Timer(t) => t.deadline, _ => None }).min()
    }
    let mut objects = Objects::new();
    let mut rows = Vec::new();
    for i in 0..OBJECT_LIMIT { let m = model(i); rows.push((objects.insert(object(m)).unwrap(), m)); }
    for step in 0..3000 {
        assert_eq!(objects.timer_deadline(), deadline(&rows));
        assert_eq!(objects.timer_deadline(), deadline(&rows));
        let slot = step * 17 % rows.len();
        let m = model(step + 1000);
        *objects.get_mut(rows[slot].0).unwrap() = object(m);
        rows[slot].1 = m;
        assert_eq!(objects.timer_deadline(), deadline(&rows));
        if step % 2 == 0 {
            let slot = step * 31 % rows.len();
            let (id, _) = rows.swap_remove(slot);
            objects.remove(id);
            assert!(objects.get_mut(id).is_none());
            assert_eq!(objects.timer_deadline(), deadline(&rows));
            let m = model(step + 2000);
            rows.push((objects.insert(object(m)).unwrap(), m));
        }
        assert!(objects.insert(object(Model::Counter(0))).is_none());
        let now = step * 7;
        objects.expire_timers(now);
        for (_, m) in &mut rows { if let Model::Timer(t) = m { t.expire(now); } }
        assert_eq!(objects.timer_deadline(), deadline(&rows));
        for &(id, m) in &rows {
            match (objects.get(id).unwrap(), m) {
                (Object::Counter(c), Model::Counter(value)) => assert_eq!((c.value, c.semaphore, c.nonblocking), (value, false, false)),
                (Object::Timer(a), Model::Timer(b)) => assert_eq!((a.clock, a.deadline, a.interval, a.expirations, a.nonblocking), (b.clock, b.deadline, b.interval, b.expirations, b.nonblocking)),
                _ => panic!("object kind differs"),
            }
        }
    }
}

#[test]
fn id_lookup_visits_only_the_matching_bucket_after_swap_removal() {
    struct Sample(usize, u16, std::cell::Cell<usize>);
    impl id_slots::Entry for Sample {
        fn id(&self) -> usize {
            self.2.set(self.2.get() + 1);
            self.0
        }
        fn next(&self) -> u16 { self.1 }
        fn set_next(&mut self, link: u16) { self.1 = link; }
    }

    let mut index = id_slots::IdSlots::<4>::new();
    let mut entries = Vec::new();
    for id in [1, 2, 5, 9] {
        entries.push(Sample(id, 0, std::cell::Cell::new(0)));
        index.register_last(&mut entries);
    }
    assert_eq!(index.swap_remove(&mut entries, 2).0, 5);
    for (id, result, visits) in [
        (1, Some(0), [1, 0, 1]),
        (2, Some(1), [0, 1, 0]),
        (9, Some(2), [0, 0, 1]),
        (5, None, [1, 0, 1]),
        (3, None, [0, 0, 0]),
    ] {
        for entry in &entries { entry.2.set(0); }
        assert_eq!(index.find(&entries, id), result);
        assert_eq!(entries.iter().map(|e| e.2.get()).collect::<Vec<_>>(), visits);
    }
}

#[test]
fn poll_object_slots_preserve_identity_and_order_through_collisions() {
    use poll_objects::{EventCounter, Object, Objects, OBJECT_LIMIT};
    fn counter(value: u64) -> Object {
        Object::Counter(EventCounter { value, semaphore: false, edge_registered: false, nonblocking: false })
    }
    let mut objects = Objects::new();
    let mut oracle = Vec::new();
    // Retain old IDs while creating colliding new generations and repeatedly
    // moving the last entry into a removed slot. The oracle is a plain vector.
    for step in 0..6000usize {
        if oracle.len() == OBJECT_LIMIT || (step % 3 == 0 && !oracle.is_empty()) {
            let slot = (step * 17) % oracle.len();
            let (id, _) = oracle.swap_remove(slot);
            objects.remove(id);
            assert!(objects.get(id).is_none());
            assert!(objects.get_mut(id).is_none());
        }
        let value = step as u64;
        let id = objects.insert(counter(value)).unwrap();
        oracle.push((id, value));
        for &(id, expected) in &oracle {
            match objects.get(id).unwrap() {
                Object::Counter(c) => assert_eq!(c.value, expected),
                _ => panic!("wrong object kind"),
            }
        }
        let slot = step % oracle.len();
        let (id, value) = &mut oracle[slot];
        *value ^= 0x1234;
        match objects.get_mut(*id).unwrap() {
            Object::Counter(c) => c.value ^= 0x1234,
            _ => panic!("wrong object kind"),
        }
        assert_eq!(objects.iter().map(|(id, _)| id).collect::<Vec<_>>(),
                   oracle.iter().map(|(id, _)| *id).collect::<Vec<_>>());
        assert!(objects.get(0).is_none());
        assert!(objects.get(usize::MAX).is_none());
    }
    assert_eq!(oracle.len(), OBJECT_LIMIT);
    assert!(objects.insert(counter(0)).is_none());
}

#[test]
fn final_close_removes_registration_and_ids_cannot_alias_recycled_fds() {
    let mut r = runtime();
    let fd = eventfd::create(&mut r, 1, 1, 0).unwrap();
    let old = counter_file(&r, fd);
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    watch(&mut r, ep, fd, 1, 1, 9).unwrap();
    r.files[fd] = LinuxFile::EMPTY;
    r.managed[0].files[fd] = LinuxFile::EMPTY;
    epoll::forget_closed(&mut r, 1, old);
    eventfd::release(&mut r, old);
    assert!(r.poll_objects.get(old.resource).is_none());
    let replacement = eventfd::create(&mut r, 1, 1, 0).unwrap();
    assert_eq!(replacement, fd);
    assert_ne!(counter_file(&r, replacement).resource, old.resource);
    let mut output = [0u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut output, 0);
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Return(0));
}

fn parked_unix_read(resource: Word, descriptor: Word) -> ReadinessWait {
    let mut entries = [PollFd::EMPTY; PollFd::INLINE];
    entries[0] = fd(descriptor as i32, LINUX_POLLIN);
    ReadinessWait {
        context: LinuxSyscallContext { number: SYS_READ, args: [descriptor, 0, 1, 0, 0, 0] },
        unix_io_resource: resource,
        entries, count: 1, sources: READY_UNIX | READY_UNIX_READ,
        files_generation: 0, unix_interests: Default::default(), deadline: None, select: false,
    }
}

#[test]
fn parked_unix_io_filters_and_retries_its_held_description_not_a_reused_fd() {
    for replacement in [LinuxFileKind::SocketUnix, LinuxFileKind::PipeRead,
        LinuxFileKind::PtySlave, LinuxFileKind::Empty]
    {
        let mut r = runtime();
        let original = 41;
        r.files[2] = LinuxFile { kind: replacement, resource: 42, ..LinuxFile::EMPTY };
        assert!(r.park_readiness_wait(1, parked_unix_read(original, 2)));
        let mut targets = UnixWakeTargets::EMPTY;
        targets.note_read(42);
        r.unix_ready_by_id.insert(42, LINUX_POLLIN);
        r.readiness_changes = READY_UNIX_READ;
        r.unix_wake_targets = targets;
        handle_readiness_changes(&mut r);
        assert!(r.managed[0].readiness_wait.is_some());
        // Without endpoint filtering, scan only the held description.
        let scans = usize::from(option_env!("NANAMI_UNIX_ENDPOINT_WAKE") == Some("0"));
        assert_eq!(r.unix_queries.get(), scans);
        assert!(r.unix_retries.is_empty());
        // Even a matching spurious notification must not marshal guest I/O.
        let mut targets = UnixWakeTargets::EMPTY;
        targets.note_read(original);
        r.readiness_changes = READY_UNIX_READ;
        r.unix_wake_targets = targets;
        handle_readiness_changes(&mut r);
        assert!(r.managed[0].readiness_wait.is_some());
        assert!(r.unix_retries.is_empty());
        r.unix_ready_by_id.insert(original, LINUX_POLLIN);
        r.io_result = Err(EAGAIN);
        r.readiness_changes = READY_UNIX_READ;
        r.unix_wake_targets = targets;
        handle_readiness_changes(&mut r);
        assert!(r.managed[0].readiness_wait.is_some());
        assert_eq!(&r.unix_retries, &[original]);
        r.io_result = Ok(1);
        r.readiness_changes = READY_UNIX_READ;
        r.unix_wake_targets = targets;
        handle_readiness_changes(&mut r);
        assert!(r.managed[0].readiness_wait.is_none());
        assert_eq!(&r.unix_retries, &[original, original]);
        assert_eq!(r.io_calls, 0); // No pipe/PTY handler consumes the replacement.
        RETURNS.with(|values| assert_eq!(&*values.borrow(), &[(101, 1)]));
        assert_eq!(r.unix_collections, 1);
        assert_eq!(r.readiness_changes, 0);
        let dense = option_env!("NANAMI_SPARSE_READINESS") == Some("0");
        assert_eq!(r.readiness_waiters.next(0, 1), dense.then_some(0));
        assert_eq!(r.readiness_waiters.next_wake(0, 1, READY_UNIX_READ, Word::MAX), dense.then_some(0));
    }
}

#[test]
fn epoll_registration_survives_last_fd_close_until_parked_io_releases_it() {
    let mut r = runtime();
    let file = unix::file(41, 0);
    let descriptor = r.allocate_linux_file(1, file, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    watch(&mut r, ep, descriptor, 1, LINUX_POLLIN as u32, 19).unwrap();
    assert!(r.park_readiness_wait(1, parked_unix_read(file.resource, descriptor)));
    r.files[descriptor] = LinuxFile::EMPTY;
    r.managed[0].files[descriptor] = LinuxFile::EMPTY;
    epoll::forget_closed(&mut r, 1, file);
    assert!(r.poll_objects.has_file_watch(file, 0));
    r.clear_readiness_wait(1);
    epoll::forget_closed(&mut r, 1, file);
    assert!(!r.poll_objects.has_file_watch(file, 0));
}

#[test]
fn unwatchable_closes_skip_reference_discovery_but_watched_descriptions_keep_aliases() {
    let mut r = runtime();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let watched = eventfd::create(&mut r, 1, 1, 0).unwrap();
    watch(&mut r, ep, watched, 1, 1, 99).unwrap();
    let epfile = r.linux_file(1, ep).unwrap();
    for kind in [LinuxFileKind::Posix, LinuxFileKind::MemoryFile,
        LinuxFileKind::VirtualFile, LinuxFileKind::VirtualDirectory,
        LinuxFileKind::Framebuffer] {
        let fd = r.allocate_linux_file(1, LinuxFile {
            kind, posix_fd: 123, resource: 456, ..LinuxFile::EMPTY
        }, 0).unwrap();
        assert_eq!(watch(&mut r, ep, fd, 1, 1, 0), Err(EPERM));
        let file = r.linux_file(1, fd).unwrap();
        CLOSE_TERMINAL_LOOKUPS.with(|c| c.set(0));
        CLOSE_RIGHTS_LOOKUPS.with(|c| c.set(0));
        epoll::forget_closed(&mut r, 1, file);
        assert_eq!(CLOSE_TERMINAL_LOOKUPS.with(|c| c.get()), 0);
        assert_eq!(CLOSE_RIGHTS_LOOKUPS.with(|c| c.get()), 0);
    }
    CLOSE_TERMINAL_LOOKUPS.with(|c| c.set(0));
    epoll::forget_closed(&mut r, 1, epfile);
    epoll::forget_closed(&mut r, 1, LinuxFile::EMPTY);
    assert_eq!(CLOSE_TERMINAL_LOOKUPS.with(|c| c.get()), 0);
    let file = r.linux_file(1, watched).unwrap();
    // A live alias must keep the watch, including its one-shot/metadata state.
    CLOSE_TERMINAL_LOOKUPS.with(|c| c.set(0));
    epoll::forget_closed(&mut r, 1, file);
    assert_eq!(CLOSE_TERMINAL_LOOKUPS.with(|c| c.get()), 1);
    let count = |r: &Runtime| match r.poll_objects.get(epfile.resource).unwrap() {
        poll_objects::Object::Epoll(object) => object.watches.len(),
        _ => panic!("expected epoll"),
    };
    assert_eq!(count(&r), 1);
    r.files[watched] = LinuxFile::EMPTY;
    r.managed[0].files[watched] = LinuxFile::EMPTY;
    CLOSE_RIGHTS_LOOKUPS.with(|c| c.set(0));
    epoll::forget_closed(&mut r, 1, file);
    assert_eq!(CLOSE_RIGHTS_LOOKUPS.with(|c| c.get()), 1);
    assert_eq!(count(&r), 0);
}

#[test]
fn unwatched_pollable_closes_preserve_disabled_watches_without_reference_work() {
    let mut r = runtime();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    let watched = eventfd::create(&mut r, 1, 1, 0).unwrap();
    watch(&mut r, ep, watched, 1, (1 << 30) | 1, 99).unwrap();
    let file = r.linux_file(1, watched).unwrap();
    let epfile = r.linux_file(1, ep).unwrap();
    r.poll_objects.epoll_mut(epfile.resource).unwrap().watches[0].armed = false;
    CLOSE_RIGHTS_LOOKUPS.with(|count| count.set(0));
    for candidate in [
        LinuxFile { resource: file.resource + 1000, ..file },
        LinuxFile { posix_fd: file.posix_fd + 1000, ..file },
        LinuxFile { kind: LinuxFileKind::PipeRead, ..file },
        LinuxFile { kind: LinuxFileKind::SocketUnix, ..file },
    ] {
        epoll::forget_closed(&mut r, 1, candidate);
    }
    let lookups = CLOSE_RIGHTS_LOOKUPS.with(|count| count.get());
    let object = r.poll_objects.epoll_mut(epfile.resource).unwrap();
    assert_eq!(object.watches.len(), 1);
    assert!(!object.watches[0].armed);
    assert_eq!(object.watches[0].data, 99);
    assert_eq!(object.watches[0].events, (1 << 30) | 1);
    // Disabled one-shot registrations still require cleanup on final close.
    r.files[watched] = LinuxFile::EMPTY;
    r.managed[0].files[watched] = LinuxFile::EMPTY;
    CLOSE_RIGHTS_LOOKUPS.with(|count| count.set(0));
    epoll::forget_closed(&mut r, 1, file);
    assert_eq!(CLOSE_RIGHTS_LOOKUPS.with(|count| count.get()), 1);
    assert!(r.poll_objects.epoll_mut(epfile.resource).unwrap().watches.is_empty());
    println!("unwatched-close rights-reference-queries={lookups}");
}

#[test]
fn timerfd_periodic_expirations_epoll_and_failed_read_preserve_count() {
    let mut r = runtime();
    let fd = fd_events::timer_create(&mut r, 1, 1, LINUX_O_NONBLOCK).unwrap();
    let input = [0usize, 10_000_000, 0, 20_000_000];
    fd_events::timer_set(&mut r, 1, fd, 0, input.as_ptr() as Word, 0).unwrap();
    let ep = epoll::create(&mut r, 1, 0).unwrap();
    watch(&mut r, ep, fd, 1, 1, 123).unwrap();
    let mut output = [0u8; TEST_EVENT_BYTES];
    let ctx = epoll_context(ep, &mut output, -1);
    assert_eq!(sys_poll_action(&mut r, 1, ctx), EmulationAction::Park);
    r.monotonic_ticks = 145;
    wake_readiness_waiters(&mut r, READY_TIMER);
    assert!(r.managed[0].readiness_wait.is_none());
    let file = r.linux_file(1, fd).unwrap();
    assert_eq!(fd_events::read(&mut r, 1, file, 0, 8), Err(EFAULT));
    let mut count = 0u64;
    assert_eq!(
        fd_events::read(&mut r, 1, file, &mut count as *mut _ as Word, 8),
        Ok(8)
    );
    assert_eq!(count, 3);
    assert_eq!(
        fd_events::read(&mut r, 1, file, &mut count as *mut _ as Word, 8),
        Err(EAGAIN)
    );
    assert_eq!(r.poll_objects.timer_deadline(), Some(150));
}

#[test]
fn signalfd_second_record_fault_keeps_prefix_and_restores_group_membership() {
    let mut r=runtime();
    let mask=1u64<<33;
    let fd=fd_events::signal_create(&mut r,1,Word::MAX,&mask as *const _ as Word,8,0).unwrap();
    let file=r.linux_file(1,fd).unwrap();
    let state=r.managed[0].signals_mut();
    state.blocked=mask;
    state.enqueue(signal_state::Info::new(34,-6,111));
    state.enqueue_group(signal_state::Info::new(34,-6,222));
    let mut output=[0xabu8;272];
    COPYOUT_FAIL_AT.with(|at|at.set(Some(1)));
    assert_eq!(fd_events::read(&mut r,1,file,output.as_mut_ptr() as Word+8,256),Ok(128));
    let mut expected=[0u8;128];
    expected[..4].copy_from_slice(&34u32.to_le_bytes());
    expected[8..12].copy_from_slice(&(-6i32).to_le_bytes());
    expected[12..16].copy_from_slice(&111u32.to_le_bytes());
    assert_eq!(&output[8..136],&expected);
    assert!(output[..8].iter().chain(&output[136..]).all(|b|*b==0xab));
    let state=r.managed[0].signals_mut();
    assert!(state.pending.is_empty());
    assert_eq!(state.pending_mask(),mask);
    let (info,group)=state.take_matching_record(mask).unwrap();
    assert!(group);
    assert_eq!(&info.bytes[16..20],&222u32.to_le_bytes());
    state.restore_pending(info,group);
    COPYOUT_FAIL_AT.with(|at|at.set(None));
    assert_eq!(fd_events::read(&mut r,1,file,output.as_mut_ptr() as Word+136,128),Ok(128));
    expected[12..16].copy_from_slice(&222u32.to_le_bytes());
    assert_eq!(&output[136..264],&expected);
    assert!(output[..8].iter().chain(&output[264..]).all(|b|*b==0xab));
    assert_eq!(r.managed[0].signals().unwrap().pending_mask(),0);
    assert_eq!(r.managed[0].signals().unwrap().blocked,mask);
    assert_eq!(fd_events::read(&mut r,1,file,output.as_mut_ptr() as Word+8,128),Err(EAGAIN));
    println!("SIGNALFD-OWNED raw={} owned={}",RAW_COPYOUT_CALLS.with(|c|c.get()),OWNED_COPYOUT_CALLS.with(|c|c.get()));
}

#[test]
fn signalfd_consumes_pending_records_and_reports_poll_readability() {
    let mut r = runtime();
    let mask = 1u64 << 9;
    let fd =
        fd_events::signal_create(&mut r, 1, Word::MAX, &mask as *const _ as Word, 8, 0).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    let state = r.managed[0].signals_mut();
    state.blocked = mask;
    state.enqueue(signal_state::Info::new(10, -6, 777));
    assert_ne!(
        fd_events::readiness(&mut r, 1, file).unwrap() & LINUX_POLLIN,
        0
    );
    assert_eq!(fd_events::read(&mut r, 1, file, 0, 128), Err(EFAULT));
    let mut record = [0u8; 128];
    assert_eq!(
        fd_events::read(&mut r, 1, file, record.as_mut_ptr() as Word, 128),
        Ok(128)
    );
    assert_eq!(&record[..4], &10u32.to_le_bytes());
    assert_eq!(&record[12..16], &777u32.to_le_bytes());
    assert_eq!(fd_events::readiness(&mut r, 1, file), Ok(0));
    assert_eq!(r.managed[0].signals().unwrap().blocked, mask);
}

#[test]
fn memfd_io_shares_offsets_but_positioned_io_does_not_move_them() {
    let mut r = runtime();
    let fd = memfd::create(&mut r, 1, c"memory".as_ptr() as Word, 3).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    assert_eq!(file.flags & LINUX_FD_CLOEXEC, LINUX_FD_CLOEXEC);
    let data = *b"shared";
    assert_eq!(
        memfd::io(
            &mut r,
            1,
            file,
            data.as_ptr() as Word,
            data.len(),
            None,
            true
        ),
        Ok(6)
    );
    assert_eq!(memfd::size(&r, file), Ok(6));
    assert_eq!(memfd::seek(&mut r, file, 0, 0), Ok(0));
    let duplicate = r.allocate_linux_file(1, file, 0).unwrap();
    let mut output = [0u8; 6];
    assert_eq!(
        memfd::io(&mut r, 1, file, output.as_mut_ptr() as Word, 3, None, false),
        Ok(3)
    );
    let alias = r.linux_file(1, duplicate).unwrap();
    assert_eq!(
        memfd::io(
            &mut r,
            1,
            alias,
            output.as_mut_ptr() as Word + 3,
            3,
            None,
            false
        ),
        Ok(3)
    );
    assert_eq!(&output, b"shared");
    assert_eq!(
        memfd::io(
            &mut r,
            1,
            file,
            output.as_mut_ptr() as Word,
            6,
            Some(0),
            false
        ),
        Ok(6)
    );
    assert_eq!(memfd::seek(&mut r, file, 0, 1), Ok(6));
    memfd::seals(&mut r, file, Some(2 | 4 | 8)).unwrap();
    assert_eq!(memfd::truncate(&mut r, file, 0), Err(EPERM));
    assert_eq!(
        memfd::io(&mut r, 1, file, data.as_ptr() as Word, 1, Some(0), true),
        Err(EPERM)
    );
}

#[test]
fn memfd_shared_aliases_survive_close_protection_and_truncate_then_regrow() {
    let mut r = runtime();
    r.managed[1].pid = 2;
    let fd = memfd::create(&mut r, 1, c"buffer".as_ptr() as Word, 2).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    memfd::truncate(&mut r, file, 8192).unwrap();
    let first = memfd::map(&mut r, 1, 0, 8192, 3, 1, file, 0).unwrap();
    let second = memfd::map(&mut r, 2, 0, 8192, 3, 1, file, 0).unwrap();
    ALIASES.with(|aliases| {
        let aliases = aliases.borrow();
        let a = &aliases[&(1, first)].0;
        let b = &aliases[&(2, second)].0;
        assert!(
            std::rc::Rc::ptr_eq(a, b),
            "MAP_SHARED must reference identical backing"
        );
        unsafe {
            (a.as_ptr() as *mut u8).write(42);
        }
        assert_eq!(b[0], 42);
    });
    memfd::protect(&r, 1, first, 4096, 0).unwrap();
    memfd::protect(&r, 1, first, 4096, 3).unwrap();
    ALIASES.with(|aliases| assert_eq!(aliases.borrow()[&(1, first)].0[0], 42));
    assert_eq!(memfd::seals(&mut r, file, Some(8)), Err(EBUSY));
    memfd::truncate(&mut r, file, 17).unwrap();
    assert!(memfd::bus_fault(&r, 1, first + 4096));
    assert!(memfd::bus_fault(&r, 2, second + 4096));
    memfd::truncate(&mut r, file, 8192).unwrap();
    assert!(!memfd::bus_fault(&r, 1, first + 4096));
    r.files[fd] = LinuxFile::EMPTY;
    r.managed[0].files[fd] = LinuxFile::EMPTY;
    memfd::collect(&mut r, file.resource);
    assert!(r.poll_objects.get(file.resource).is_some());
    sys_munmap(&mut r, 1, first, 8192).unwrap();
    assert!(r.poll_objects.get(file.resource).is_some());
    sys_munmap(&mut r, 2, second, 8192).unwrap();
    assert!(r.poll_objects.get(file.resource).is_none());
}

#[test]
fn final_memfd_constructor_preserves_sparse_data_permissions_and_private_isolation() {
    let mut results = Vec::new();
    for offset in [0, LINUX_PAGE_SIZE] {
        for valid in [0, 3] {
            for mode in 0..3 {
                for prot in [0, 1, 2, 3, 5, 7] {
                    let (mut r, file, expected) = final_memfd_fixture(offset, valid, mode);
                    MEMFD_ANONYMOUS_CALLS.with(|c| c.set(0)); MEMFD_RAW_WRITES.with(|c| c.set(0));
                    MEMFD_INIT_TRACE.with(|t| *t.borrow_mut() = Some((Vec::with_capacity(4), None, false)));
                    PROTECT_TRACE.with(|t| *t.borrow_mut() = (Some(Vec::with_capacity(4)), false));
                    let base = memfd::map(&mut r, 1, 0, 4 * LINUX_PAGE_SIZE, prot, 2, file, offset).unwrap();
                    let anonymous = MEMFD_ANONYMOUS_CALLS.with(|c| c.get());
                    let writes = MEMFD_RAW_WRITES.with(|c| c.get());
                    let protected = PROTECT_TRACE.with(|t| t.borrow_mut().0.take().unwrap().len());
                    let initialized = MEMFD_INIT_TRACE.with(|t| t.borrow_mut().take().unwrap().0.len());
                    results.push((anonymous, writes, protected, initialized));
                    let copies = if mode == 0 { 0 } else if mode == 1 { valid.div_ceil(2) } else { valid };
                    assert_eq!((anonymous, writes, protected, initialized), if prot == 0 { (valid, copies, valid, 0) } else { (0, 0, 0, valid) });
                    ALIASES.with_borrow(|a| {
                        for i in 0..4 {
                            if i < valid { let page = &a[&(1, base + i * LINUX_PAGE_SIZE)]; assert_eq!(page.1, prot); assert_eq!(&page.0[..], expected[i].as_slice()); }
                            else { assert!(!a.contains_key(&(1, base + i * LINUX_PAGE_SIZE))); }
                        }
                    });
                    let sources: Vec<_> = r.poll_objects.memory_mut(file.resource).unwrap().pages.get_mut().iter().map(|(&i, &p)| (i, p)).collect();
                    for (index, source) in sources {
                        let i = index - offset / LINUX_PAGE_SIZE;
                        // The live backing may change after MAP_PRIVATE. The
                        // guest's copy must retain the sampled contents.
                        unsafe { (source as *mut u8).write(0xa5); }
                        ALIASES.with_borrow(|a| assert_eq!(a[&(1, base + i * LINUX_PAGE_SIZE)].0[0], expected[i][0]));
                    }
                    if offset == 0 && valid == 3 && prot == 3 {
                        println!("MEMFD-FINAL mode={mode} map/write/protect/init={:?}", results.last().unwrap());
                    }
                }
            }
        }
    }
    assert_eq!(results.len(), 72);
}

#[cfg(target_arch = "x86_64")]
mod sealed_ram_tests {
    use super::*;
    const PAGE: Word = LINUX_PAGE_SIZE;
    const SIZE: Word = 2 * 1024 * 1024;

    fn fixture() -> (Runtime, LinuxFile, Word) {
        let mut r = runtime();
        let fd = memfd::create(&mut r, 1, c"shared".as_ptr() as Word, 2).unwrap();
        let file = r.linux_file(1, fd).unwrap();
        memfd::truncate(&mut r, file, SIZE + PAGE).unwrap();
        memfd::seals(&mut r, file, Some(7)).unwrap();
        let base = memfd::map(&mut r, 1, 0, SIZE, 3, 1, file, PAGE).unwrap();
        (r, file, base)
    }

    #[test]
    fn untouched_ranges_never_need_an_alias_or_an_owned_page() {
        let (mut r, file, base) = fixture();
        assert!(r.poll_objects.memory_mut(file.resource).unwrap().pages.get_mut().is_empty());
        assert!(alias_pointer(1, base, 1).is_none());
        assert_eq!(SHARED_CONSTRUCTOR.with(|calls| calls.get().0), 0);
        SPARSE_RELEASE_TRACE.with_borrow_mut(|trace| *trace = Some((Vec::new(), None)));
        memfd::unmap(&mut r, 1, base, SIZE).unwrap();
        SPARSE_RELEASE_TRACE.with_borrow_mut(|trace| assert!(trace.take().unwrap().0.is_empty()));
        assert!(r.poll_objects.memory_mut(file.resource).unwrap().maps.is_empty());
    }

    #[test]
    fn cpu_fault_and_checked_copies_observe_the_same_offset_after_a_split() {
        let (mut r, file, base) = fixture();
        let next = base + SIZE / 2;
        let right = next + PAGE;
        let offset = right - base + PAGE;
        let second = memfd::map(&mut r, 1, 0, SIZE, 3, 1, file, 0).unwrap();
        memfd::unmap(&mut r, 1, next, PAGE).unwrap();
        assert_eq!(memfd::try_materialize_file_fault(&r, 1, next, 6), None);
        assert!(memfd::materialize_file_fault(&r, 1, right, 6));
        let addr = alias_pointer(1, right, 1).unwrap();
        assert_eq!(addr, memfd::page(&r, file.resource, offset / PAGE).unwrap());
        unsafe { (addr as *mut u8).write(0xd2); }
        // A second thread can already have queued a missing-page fault.
        assert!(memfd::materialize_file_fault(&r, 1, right, 4));
        assert!(!memfd::materialize_file_fault(&r, 1, right, 7));
        assert_eq!(memfd::prepare_read(&r, 1, second + offset, 1), Ok(true));
        assert_eq!(memfd::prepare_read(&r, 1, second + offset, 1), Ok(false));
        assert_eq!(alias_pointer(1, second + offset, 1), Some(addr));
        assert_eq!(unsafe { (addr as *const u8).read() }, 0xd2);
        assert_eq!(memfd::prepare_write(&r, 1, base + 13, 4), Ok(true));
        assert!(alias_pointer(1, next, 1).is_none());
        assert!(alias_pointer(1, base + SIZE - PAGE, 1).is_none());
        assert!(r.poll_objects.memory_mut(file.resource).unwrap().pages.get_mut().len() < SIZE / PAGE);
        assert_eq!(memfd::truncate(&mut r, file, SIZE), Err(EPERM));
        assert_eq!(memfd::truncate(&mut r, file, SIZE + 2 * PAGE), Err(EPERM));
        memfd::unmap(&mut r, 1, base, SIZE).unwrap();
        assert_eq!(alias_pointer(1, second + offset, 1), Some(addr));
        memfd::unmap(&mut r, 1, second, SIZE).unwrap();
        assert!(r.poll_objects.memory_mut(file.resource).unwrap().resident.get_mut().is_empty());
    }

    #[test]
    fn protect_and_fork_apply_to_resident_pages_and_keep_holes_unmapped() {
        let (mut r, file, base) = fixture();
        let next = base + PAGE;
        memfd::protect(&r, 1, next, PAGE, 1).unwrap();
        assert!(r.protect_mapping(1, next, PAGE, 1));
        assert!(memfd::materialize_file_fault(&r, 1, base, 6));
        assert!(alias_pointer(1, next, 1).is_none());
        assert_eq!(memfd::prepare_write(&r, 1, next, 1), Err(EFAULT));
        assert!(!memfd::materialize_file_fault(&r, 1, next, 6));
        assert!(!memfd::materialize_file_fault(&r, 1, next, 20));
        assert!(memfd::materialize_file_fault(&r, 1, next, 4));
        assert!(alias_pointer(1, next + PAGE, 1).is_none());
        ALIASES.with_borrow(|m| assert_eq!(m[&(1, next)].1, 1));
        r.managed[1].pid = 2;
        assert!(r.add_mapping(2, base, SIZE, 3));
        assert!(r.protect_mapping(2, next, PAGE, 1));
        request_process_map_anonymous_at(2, base, 2 * PAGE).unwrap();
        memfd::inherit(&mut r, 1, 2).unwrap();
        assert_eq!(alias_pointer(1, base, 1), alias_pointer(2, base, 1));
        ALIASES.with_borrow(|m| assert_eq!(m[&(2, next)].1, 1));
        assert!(alias_pointer(2, next + PAGE, 1).is_none());
        assert_eq!(memfd::prepare_write(&r, 2, next + PAGE, 1), Ok(true));
        assert!(alias_pointer(1, next + PAGE, 1).is_none());
        assert_eq!(memfd::protect(&r, 1, base, SIZE, 1), Ok(()));
        memfd::unmap(&mut r, 1, base, SIZE).unwrap();
        memfd::unmap(&mut r, 2, base, SIZE).unwrap();
        assert!(r.poll_objects.memory_mut(file.resource).unwrap().resident.get_mut().is_empty());
    }

    #[test]
    fn sealing_does_not_change_an_existing_mapping_or_include_dma_views() {
        let mut r = runtime();
        let fd = memfd::create(&mut r, 1, c"mixed".as_ptr() as Word, 2).unwrap();
        let file = r.linux_file(1, fd).unwrap();
        let size = 512 * 1024;
        memfd::truncate(&mut r, file, size).unwrap();
        let old = memfd::map(&mut r, 1, 0, size, 3, 1, file, 0).unwrap();
        let first = alias_pointer(1, old, 1).unwrap();
        memfd::seals(&mut r, file, Some(7)).unwrap();
        assert_eq!(memfd::try_materialize_file_fault(&r, 1, old, 4), None);
        let fresh = memfd::map(&mut r, 1, 0, size, 3, 1, file, 0).unwrap();
        assert!(alias_pointer(1, fresh, 1).is_none());
        assert_eq!(memfd::prepare_read(&r, 1, fresh, 1), Ok(true));
        assert_eq!(alias_pointer(1, fresh, 1), Some(first));
        for (kind, len, flags, prot) in [
            (LinuxFileKind::DmaBuf, size, 1, 3),
            (LinuxFileKind::MemoryFile, size, 1 | 0x8000, 3), // MAP_POPULATE
            (LinuxFileKind::MemoryFile, size, 1, 1),
            (LinuxFileKind::MemoryFile, size - PAGE, 1, 3),
            (LinuxFileKind::MemoryFile, size + PAGE, 1, 3),
        ] {
            let addr = memfd::map(&mut r, 1, 0, len, prot, flags, LinuxFile { kind, ..file }, 0).unwrap();
            assert_eq!(alias_pointer(1, addr, 1), Some(first));
            assert_eq!(memfd::try_materialize_file_fault(&r, 1, addr, 4), None);
            memfd::unmap(&mut r, 1, addr, len).unwrap();
        }
        memfd::unmap(&mut r, 1, old, size).unwrap();
        assert!(alias_pointer(1, old, 1).is_none());
        assert_eq!(alias_pointer(1, fresh, 1), Some(first));
        memfd::unmap(&mut r, 1, fresh, size).unwrap();
    }

    #[test]
    fn header_access_needs_a_single_share_batch_then_streaming_faults_read_ahead() {
        let (mut r, file, base) = fixture();
        r.memfd_batch.borrow_mut().0 = Ok(true);
        let batch = OS_MAPPING_SHARE_PAGES_MAX;
        let next = base + batch * PAGE;
        assert!(memfd::materialize_file_fault(&r, 1, base + 12, 6));
        assert_eq!(r.poll_objects.memory_mut(file.resource).unwrap().resident.get_mut().len(), batch);
        assert!(alias_pointer(1, next - PAGE, 1).is_some());
        assert!(alias_pointer(1, next, 1).is_none());
        assert_eq!(memfd::prepare_read(&r, 1, base, (batch + 1) * PAGE), Ok(true));
        assert!(alias_pointer(1, next + 127 * PAGE, 1).is_some());
        assert!(alias_pointer(1, next + 128 * PAGE, 1).is_none());
        assert_eq!(r.poll_objects.memory_mut(file.resource).unwrap().resident.get_mut().len(), batch + 128);
        memfd::unmap(&mut r, 1, base, SIZE).unwrap();
    }

    #[test]
    fn populate_stops_at_existing_aliases_and_uncertain_pages_block_fork() {
        let (mut r, file, base) = fixture();
        r.memfd_batch.borrow_mut().0 = Ok(true);
        let middle = base + PAGE * 10;
        assert!(memfd::materialize_file_fault(&r, 1, middle, 6));
        let prior = alias_pointer(1, middle, 1).unwrap();
        assert_eq!(memfd::prepare_read(&r, 1, base, PAGE * 12), Ok(true));
        assert_eq!(alias_pointer(1, middle, 1), Some(prior));
        assert_eq!(r.poll_objects.memory_mut(file.resource).unwrap().resident.get_mut().len(), 138);
        SPARSE_RELEASE_TRACE.with_borrow_mut(|trace| *trace = Some((Vec::new(), Some(2))));
        assert_eq!(memfd::unmap(&mut r, 1, base, SIZE), Err(EIO));
        SPARSE_RELEASE_TRACE.with_borrow_mut(|trace| *trace = None);
        r.managed[1].pid = 2;
        assert!(r.add_mapping(2, base, SIZE, 3));
        assert_eq!(memfd::inherit(&mut r, 1, 2), Err(EIO));
        assert!(alias_pointer(2, base, 1).is_none());
        memfd::unmap(&mut r, 1, base, SIZE).unwrap();
    }

    #[test]
    fn a_failed_batch_rolls_back_before_retry_and_an_uncertain_release_stays_pending() {
        let (mut r, file, base) = fixture();
        PROTECT_TRACE.with_borrow_mut(|trace| trace.1 = true);
        assert_eq!(memfd::prepare_write(&r, 1, base, 1), Err(EIO));
        assert!(alias_pointer(1, base, 1).is_none());
        assert!(r.poll_objects.memory_mut(file.resource).unwrap().resident.get_mut().is_empty());
        PROTECT_TRACE.with_borrow_mut(|trace| trace.1 = false);
        assert_eq!(memfd::prepare_read(&r, 1, base, 1), Ok(true));
        SPARSE_RELEASE_TRACE.with_borrow_mut(|trace| *trace = Some((Vec::new(), Some(1))));
        assert_eq!(memfd::unmap(&mut r, 1, base, SIZE), Err(EIO));
        assert_eq!(memfd::prepare_read(&r, 1, base, 1), Err(EIO));
        assert_eq!(memfd::protect(&r, 1, base, SIZE, 1), Err(EIO));
        SPARSE_RELEASE_TRACE.with_borrow_mut(|trace| *trace = None);
        memfd::unmap(&mut r, 1, base, SIZE).unwrap();
        assert!(r.poll_objects.memory_mut(file.resource).unwrap().resident.get_mut().is_empty());
    }
}

#[cfg(feature = "syscall-scope")]
#[test]
fn shared_memfd_profile_keeps_batched_work_separate_from_the_outer_map() {
    use scope_host::scope_controller::{MmapPhase, SharedPhase};
    let (mut r, file, _) = final_memfd_fixture(0, 8, 2);
    r.syscall_scope.command(1, b"nscope.time", || Some(0)).unwrap();
    memfd::map(&mut r, 1, 0, 9 * LINUX_PAGE_SIZE, 1, 1, file, 0).unwrap();
    let outer = r.syscall_scope.mmap_totals().unwrap();
    assert_eq!(outer[MmapPhase::SharedConstruct as usize].calls, 1);
    assert_eq!(outer[MmapPhase::MemfdPrivate as usize].calls, 0);
    let inner = r.syscall_scope.shared_totals().unwrap();
    assert_eq!(inner[SharedPhase::SinglePage as usize].calls, 0);
    assert_eq!(inner[SharedPhase::BackingPages as usize].calls, 1);
    assert_eq!(inner[SharedPhase::AliasPages as usize].calls, 1);
    assert_eq!(inner[SharedPhase::PublishRights as usize].calls, 1);
}

#[test]
fn render_directory_shared_mappings_preserve_the_offset_and_never_fill_holes() {
    const PAGE: Word = LINUX_PAGE_SIZE;
    for available in [0, 37, 38] {
        let (mut r, file, expected) = final_memfd_fixture(0, 38, 2);
        let memory = r.poll_objects.memory_mut(file.resource).unwrap();
        let pages = std::mem::take(memory.pages.get_mut());
        memory.granted = Some(pages.into_values().take(available).collect());
        r.memfd_batch.borrow_mut().0 = Ok(true);
        SHARE_PAGES_SUPPORT.with(|supported| supported.set(Some(true)));
        assert_eq!(memfd::allocate(&mut r, file, 0, PAGE, true), Err(EBADF));
        assert_eq!(memfd::truncate(&mut r, file, 0), Err(EBADF));
        let mapping = memfd::map(&mut r, 1, 0, 37 * PAGE, 1, 1, file, PAGE);
        if available == 38 {
            let base = mapping.unwrap();
            ALIASES.with_borrow(|aliases| {
                for i in 1..38 {
                    let alias = &aliases[&(1, base + (i - 1) * PAGE)];
                    assert_eq!(&alias.0[..], expected[i]);
                    assert_eq!(alias.0.as_ptr() as Word, memfd::page(&r, file.resource, i).unwrap());
                }
            });
        } else {
            assert_eq!(mapping, Err(EFAULT));
            ALIASES.with_borrow(|aliases| assert!(aliases.is_empty()));
        }
        assert!(r.poll_objects.memory_mut(file.resource).unwrap().pages.get_mut().is_empty());
        assert!(r.memfd_batch.borrow().1.is_empty());
    }
}

#[test]
fn shared_anonymous_constructor_batches_uniform_rights_without_copying_backing() {
    for offset in [0, LINUX_PAGE_SIZE] {
        for prot in [0, 1, 2, 3, 5, 7] {
            let (mut r, file, expected) = final_memfd_fixture(offset, 8, 2);
            PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (Some(Vec::new()), false));
            SHARE_TRACE.with(|trace| *trace.borrow_mut() = Some((Vec::new(), None, false)));
            let base = memfd::map(&mut r, 1, 0, 9 * LINUX_PAGE_SIZE, prot, 1, file, offset).unwrap();
            assert_eq!(SHARED_CONSTRUCTOR.with(|state| state.get().0), 1);
            PROTECT_TRACE.with_borrow(|trace| assert_eq!(trace.0.as_ref().unwrap(), &[(1, base, 8 * LINUX_PAGE_SIZE, prot)]));
            SHARE_TRACE.with_borrow(|trace| assert_eq!(trace.as_ref().unwrap().0.len(), 8));
            ALIASES.with_borrow(|aliases| {
                for (i, bytes) in expected.iter().enumerate() {
                    let alias = &aliases[&(1, base + i * LINUX_PAGE_SIZE)];
                    assert_eq!(alias.1, prot);
                    assert_eq!(&alias.0[..], bytes);
                    assert_eq!(alias.0.as_ptr() as Word, r.poll_objects.get(file.resource).and_then(|object| match object {
                        poll_objects::Object::Memory(memory) => memory.pages.borrow().get(&(offset / LINUX_PAGE_SIZE + i)).copied(),
                        _ => None,
                    }).unwrap());
                }
                assert!(!aliases.contains_key(&(1, base + 8 * LINUX_PAGE_SIZE)));
            });
        }
    }
}

#[test]
fn sparse_shared_mappings_create_only_missing_pages_and_reuse_them_on_reattach() {
    let offset = LINUX_PAGE_SIZE;
    let (mut r, file, expected) = final_memfd_fixture(offset, 70, 1);
    r.memfd_batch.borrow_mut().0 = Ok(true);
    SHARE_PAGES_SUPPORT.with(|supported| supported.set(Some(true)));
    for _ in 0..2 {
        let base = memfd::map(&mut r, 1, 0, 70 * LINUX_PAGE_SIZE, 3, 1, file, offset).unwrap();
        if option_env!("NANAMI_BATCH_SHARED_RAM") != Some("0") {
            // Four 17-page runs. The last two pages have just one hole.
            assert_eq!(r.memfd_batch.borrow().1, [8, 9, 8, 9]);
        }
        ALIASES.with_borrow(|aliases| {
            for (index, data) in expected.iter().enumerate() {
                let page = &aliases[&(1, base + index * LINUX_PAGE_SIZE)];
                assert_eq!(&page.0[..], data);
                assert_eq!(page.1, 3);
                assert_eq!(page.0.as_ptr() as Word, memfd::page(&r, file.resource, index + 1).unwrap());
            }
        });
    }
}

#[test]
fn shared_constructor_negotiates_once_and_preserves_scalar_fallback_and_permissions() {
    for support in [Some(true), Some(false), None] {
        let (mut r, file, expected) = final_memfd_fixture(0, 37, 2);
        SHARE_PAGES_SUPPORT.with(|supported| supported.set(support));
        let enabled = option_env!("NANAMI_BATCH_SHARED_RAM") != Some("0");
        for _ in 0..2 {
            let result = memfd::map(&mut r, 1, 0, 37 * LINUX_PAGE_SIZE, 1, 1, file, 0);
            if enabled && support.is_none() {
                assert_eq!(result, Err(EIO));
                ALIASES.with_borrow(|aliases| assert!(aliases.is_empty()));
                continue;
            }
            let base = result.unwrap();
            ALIASES.with_borrow(|aliases| {
                for (index, bytes) in expected.iter().enumerate() {
                    let alias = &aliases[&(1, base + index * LINUX_PAGE_SIZE)];
                    assert_eq!(alias.1, 1); assert_eq!(&alias.0[..], bytes);
                }
            });
        }
        let batched = enabled && support == Some(true);
        let failed = enabled && support.is_none();
        assert_eq!(SHARE_SCALAR_RPCS.with(|calls| calls.get()), if batched || failed { 0 } else { 74 });
        SHARE_PAGES_CALLS.with_borrow(|calls| assert_eq!(calls.as_slice(),
            if batched { &[17, 17, 3, 17, 17, 3][..] } else { &[][..] }));
        assert_eq!(SHARE_PAGES_QUERIES.with(|queries| queries.get()), if !enabled { 0 } else if failed { 2 } else { 1 });
    }
}

#[test]
fn shared_constructor_uses_final_rw_rights_only_after_negotiation() {
    let batch = option_env!("NANAMI_BATCH_SHARED_RAM") != Some("0");
    for support in [Some(true), Some(false), None] {
        let (mut r, file, expected) = final_memfd_fixture(0, 37, 2);
        SHARE_RW_SUPPORT.with(|cell| cell.set(support));
        PROTECT_TRACE.with_borrow_mut(|t| t.0 = Some(Vec::new()));
        for _ in 0..2 {
            let result = memfd::map(&mut r, 1, 0, 37 * LINUX_PAGE_SIZE, 3, 1, file, 0);
            if batch && support.is_none() {
                assert_eq!(result, Err(EIO));
                ALIASES.with_borrow(|a| assert!(a.is_empty()));
                continue;
            }
            let base = result.unwrap();
            ALIASES.with_borrow(|aliases| {
                for (i, bytes) in expected.iter().enumerate() {
                    let (data, rights) = &aliases[&(1, base + i * LINUX_PAGE_SIZE)];
                    assert_eq!(*rights, 3);
                    assert_eq!(&data[..], bytes);
                }
            });
        }
        let direct = batch && support == Some(true);
        let rejected = batch && support.is_none();
        assert_eq!(SHARE_RW_QUERIES.with(|c| c.get()), if !batch { 0 } else if rejected { 2 } else { 1 });
        assert_eq!(SHARE_RW_CALLS.with(|c| c.get()), if direct { 6 } else { 0 });
        PROTECT_TRACE.with_borrow(|t| assert_eq!(t.0.as_ref().unwrap().len(), if direct || rejected { 0 } else { 2 }));
        if rejected { SHARE_PAGES_CALLS.with_borrow(|c| assert!(c.is_empty())); }
    }
}

#[test]
fn shared_constructor_keeps_other_rights_and_rolls_back_uncertain_rw_replies() {
    if option_env!("NANAMI_BATCH_SHARED_RAM") == Some("0") { return; }
    for prot in [0, 1, 2, 5, 7] {
        let (mut r, file, _) = final_memfd_fixture(0, 18, 2);
        SHARE_RW_SUPPORT.with(|cell| cell.set(Some(true)));
        let base = memfd::map(&mut r, 1, 0, 18 * LINUX_PAGE_SIZE, prot, 1, file, 0).unwrap();
        assert_eq!(SHARE_RW_QUERIES.with(|c| c.get()), 0);
        ALIASES.with_borrow(|a| assert_eq!(a[&(1, base)].1, prot));
    }
    for (lost, failure) in [(Some(0), None), (Some(7), None), (Some(17), None), (None, Some(19))] {
        let (mut r, file, _) = final_memfd_fixture(0, 37, 2);
        SHARE_RW_SUPPORT.with(|cell| cell.set(Some(true)));
        SHARE_PAGES_LOST_AFTER.with(|at| at.set(lost));
        SHARE_TRACE.with_borrow_mut(|t| *t = Some((Vec::new(), failure, true)));
        assert_eq!(memfd::map(&mut r, 1, 0, 37 * LINUX_PAGE_SIZE, 3, 1, file, 0), Err(EIO));
        ALIASES.with_borrow(|a| assert!(a.is_empty()));
        let batches = if failure.is_some() { 2 } else { 1 };
        assert_eq!(SHARE_RW_CALLS.with(|c| c.get()), batches);
        SHARE_PAGES_CALLS.with_borrow(|c| assert_eq!(c.len(), batches));
        assert_eq!(SHARE_SCALAR_RPCS.with(|c| c.get()), 0);
        assert!(r.poll_objects.memory_mut(file.resource).unwrap().maps.is_empty());
    }
}

#[test]
fn shared_constructor_rolls_back_every_partial_batch_without_scalar_replay() {
    if option_env!("NANAMI_BATCH_SHARED_RAM") == Some("0") { return; }
    for after in [false, true] {
        for fail in [1usize, 17, 18, 34, 37] {
            let (mut r, file, expected) = final_memfd_fixture(0, 37, 2);
            SHARE_TRACE.with(|trace| *trace.borrow_mut() = Some((Vec::new(), Some(fail), after)));
            PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (Some(Vec::new()), false));
            assert_eq!(memfd::map(&mut r, 1, 0, 37 * LINUX_PAGE_SIZE, 1, 1, file, 0), Err(EIO));
            assert_eq!(SHARE_SCALAR_RPCS.with(|calls| calls.get()), 0);
            SHARE_PAGES_CALLS.with_borrow(|calls| assert_eq!(calls.len(), fail.div_ceil(17)));
            ALIASES.with_borrow(|aliases| assert!(aliases.is_empty()));
            PROTECT_TRACE.with_borrow(|trace| assert!(trace.0.as_ref().unwrap().is_empty()));
            let memory = r.poll_objects.memory_mut(file.resource).unwrap();
            assert!(memory.maps.is_empty());
            for (index, bytes) in expected.iter().enumerate() {
                let source = memory.pages.get_mut()[&index];
                assert_eq!(unsafe { core::slice::from_raw_parts(source as *const u8, LINUX_PAGE_SIZE) }, bytes);
            }
        }
    }
}

#[test]
fn shared_constructor_lost_and_malformed_batch_replies_never_publish_temporary_rights() {
    if option_env!("NANAMI_BATCH_SHARED_RAM") == Some("0") { return; }
    for after in 0..=17 {
        let (mut r, file, _) = final_memfd_fixture(0, 37, 2);
        SHARE_PAGES_LOST_AFTER.with(|at| at.set(Some(after)));
        assert_eq!(memfd::map(&mut r, 1, 0, 37 * LINUX_PAGE_SIZE, 1, 1, file, 0), Err(EIO));
        ALIASES.with_borrow(|aliases| assert!(aliases.is_empty()));
        SHARE_PAGES_CALLS.with_borrow(|calls| assert_eq!(calls, &[17]));
        assert_eq!(SHARE_SCALAR_RPCS.with(|calls| calls.get()), 0);
    }
    let (mut r, file, _) = final_memfd_fixture(0, 37, 2);
    SHARE_PAGES_MALFORMED.with(|bad| bad.set(true));
    assert_eq!(memfd::map(&mut r, 1, 0, 37 * LINUX_PAGE_SIZE, 1, 1, file, 0), Err(EIO));
    ALIASES.with_borrow(|aliases| assert!(aliases.is_empty()));
    assert_eq!(SHARE_SCALAR_RPCS.with(|calls| calls.get()), 0);
}

#[test]
fn shared_constructor_source_prefetch_failure_keeps_owners_and_rolls_back_prior_chunks() {
    for fail in [0, 1, 16, 17, 18, 33, 34, 36] {
        ALIASES.with_borrow_mut(|aliases| aliases.clear());
        let mut r = runtime();
        let fd = memfd::create(&mut r, 1, c"source-failure".as_ptr() as Word, 2).unwrap();
        let file = r.linux_file(1, fd).unwrap();
        memfd::truncate(&mut r, file, 37 * LINUX_PAGE_SIZE).unwrap();
        PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (Some(Vec::new()), false));
        MEMORY_CREATE_FAIL_AFTER.with(|after| after.set(Some(fail)));
        assert_eq!(memfd::map(&mut r, 1, 0, 37 * LINUX_PAGE_SIZE, 1, 1, file, 0), Err(EIO));
        MEMORY_CREATE_FAIL_AFTER.with(|after| after.set(None));
        ALIASES.with_borrow(|aliases| assert!(aliases.keys().all(|(pid, _)| *pid != 1)));
        PROTECT_TRACE.with_borrow(|trace| assert!(trace.0.as_ref().unwrap().is_empty()));
        assert!(r.managed[0].mappings.is_empty());
        let memory = r.poll_objects.memory_mut(file.resource).unwrap();
        assert!(memory.maps.is_empty());
        assert_eq!(memory.pages.borrow().len(), fail);
        for &source in memory.pages.borrow().values() {
            OWNED.with_borrow(|owned| assert!(owned.contains_key(&source)));
        }
        if option_env!("NANAMI_BATCH_SHARED_RAM") != Some("0") {
            assert_eq!(SHARE_SCALAR_RPCS.with(|calls| calls.get()), 0);
            SHARE_PAGES_CALLS.with_borrow(|calls| assert_eq!(calls.len(), fail / 17));
        } else {
            assert_eq!(SHARE_SCALAR_RPCS.with(|calls| calls.get()), fail);
        }
    }
}

#[test]
fn shared_constructor_failures_rollback_aliases_and_keep_original_page_owners() {
    for after in [false, true] {
        for fail in 1..=4 {
            let (mut r, file, expected) = final_memfd_fixture(0, 4, 2);
            SHARE_TRACE.with(|trace| *trace.borrow_mut() = Some((Vec::new(), Some(fail), after)));
            PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (Some(Vec::new()), false));
            assert_eq!(memfd::map(&mut r, 1, 0, 4 * LINUX_PAGE_SIZE, 1, 1, file, 0), Err(EIO));
            ALIASES.with_borrow(|aliases| assert!(aliases.is_empty()));
            PROTECT_TRACE.with_borrow(|trace| assert!(trace.0.as_ref().unwrap().is_empty()));
            let poll_objects::Object::Memory(memory) = r.poll_objects.get(file.resource).unwrap() else { panic!() };
            assert!(memory.maps.is_empty());
            for (i, bytes) in expected.iter().enumerate() {
                let address = memory.pages.borrow()[&i];
                assert_eq!(unsafe { core::slice::from_raw_parts(address as *const u8, LINUX_PAGE_SIZE) }, bytes);
            }
        }
    }
    for partial in [false, true] {
        let (mut r, file, _) = final_memfd_fixture(0, 4, 2);
        PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (Some(Vec::new()), true));
        PROTECT_PARTIAL_FAIL.with(|state| state.set(partial));
        assert_eq!(memfd::map(&mut r, 1, 0, 4 * LINUX_PAGE_SIZE, 1, 1, file, 0), Err(EIO));
        ALIASES.with_borrow(|aliases| assert!(aliases.is_empty()));
        PROTECT_TRACE.with_borrow(|trace| assert_eq!(trace.0.as_ref().unwrap().len(), 1));
    }
}

#[test]
fn one_page_shared_constructor_keeps_the_original_path_without_an_extra_barrier() {
    for prot in [0, 1, 2, 3, 5, 7] {
        let (mut r, file, expected) = final_memfd_fixture(0, 1, 2);
        PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (Some(Vec::new()), false));
        let base = memfd::map(&mut r, 1, 0, LINUX_PAGE_SIZE, prot, 1, file, 0).unwrap();
        assert_eq!(SHARED_CONSTRUCTOR.with(|state| state.get().0), 0);
        PROTECT_TRACE.with_borrow(|trace| assert_eq!(trace.0.as_ref().unwrap(), &[(1, base, LINUX_PAGE_SIZE, prot)]));
        ALIASES.with_borrow(|aliases| {
            assert_eq!(aliases[&(1, base)].1, prot);
            assert_eq!(&aliases[&(1, base)].0[..], &expected[0]);
        });
    }
}

#[test]
fn shared_constructor_with_no_in_range_pages_needs_no_stop_or_native_mapping() {
    let (mut r, file, _) = final_memfd_fixture(0, 0, 0);
    PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (Some(Vec::new()), false));
    SHARE_TRACE.with(|trace| *trace.borrow_mut() = Some((Vec::new(), None, false)));
    memfd::map(&mut r, 1, 0, 4096, 3, 1, file, 0).unwrap();
    assert_eq!(SHARED_CONSTRUCTOR.with(|state| state.get().0), 0);
    PROTECT_TRACE.with_borrow(|trace| assert!(trace.0.as_ref().unwrap().is_empty()));
    SHARE_TRACE.with_borrow(|trace| assert!(trace.as_ref().unwrap().0.is_empty()));
}

#[test]
fn shared_constructor_never_exposes_temporary_rights_after_stop_or_rollback_failure() {
    let (mut r, file, _) = final_memfd_fixture(0, 4, 2);
    SHARED_CONSTRUCTOR.with(|state| state.set((0, true)));
    SHARE_TRACE.with(|trace| *trace.borrow_mut() = Some((Vec::new(), None, false)));
    assert_eq!(memfd::map(&mut r, 1, 0, 4 * LINUX_PAGE_SIZE, 1, 1, file, 0), Err(EIO));
    SHARE_TRACE.with_borrow(|trace| assert!(trace.as_ref().unwrap().0.is_empty()));
    ALIASES.with_borrow(|aliases| assert!(aliases.is_empty()));

    let (mut r, file, _) = final_memfd_fixture(0, 4, 2);
    r.managed[0].vm_group = 7;
    r.managed[1].pid = 2; r.managed[1].vm_group = 7;
    KILLED_FILE_VMS.with(|killed| killed.borrow_mut().clear());
    SHARE_TRACE.with(|trace| *trace.borrow_mut() = Some((Vec::new(), Some(3), true)));
    SPARSE_RELEASE_TRACE.with(|trace| *trace.borrow_mut() = Some((Vec::new(), Some(1))));
    assert_eq!(memfd::map(&mut r, 1, 0, 4 * LINUX_PAGE_SIZE, 1, 1, file, 0), Err(EIO));
    KILLED_FILE_VMS.with_borrow(|killed| assert_eq!(killed, &[1, 2]));
    SPARSE_RELEASE_TRACE.with(|trace| *trace.borrow_mut() = None);
}

fn final_memfd_fixture(offset: Word, valid: usize, mode: usize) -> (Runtime, LinuxFile, Vec<Vec<u8>>) {
    ALIASES.with_borrow_mut(|a| a.clear());
    MEMFD_INIT_TRACE.with(|t| *t.borrow_mut() = None);
    PROTECT_FAIL_AT.with(|at| at.set(None));
    let mut r = runtime();
    let fd = memfd::create(&mut r, 1, c"final".as_ptr() as Word, 2).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    let mut expected = Vec::new();
    for i in 0..valid {
        let mut page = vec![0; LINUX_PAGE_SIZE];
        if mode == 2 || mode == 1 && i % 2 == 0 {
            let bytes = if i + 1 == valid { 17 } else { LINUX_PAGE_SIZE };
            page[..bytes].fill((i + 1) as u8);
            let source = request_memory_create(LINUX_PAGE_SIZE).unwrap();
            unsafe { std::ptr::copy_nonoverlapping(page.as_ptr(), source as *mut u8, LINUX_PAGE_SIZE); }
            r.poll_objects.memory_mut(file.resource).unwrap().pages.get_mut().insert(offset / LINUX_PAGE_SIZE + i, source);
        }
        expected.push(page);
    }
    r.poll_objects.memory_mut(file.resource).unwrap().size = if valid == 0 { 0 } else { offset + (valid - 1) * LINUX_PAGE_SIZE + 17 };
    (r, file, expected)
}

#[test]
fn final_memfd_constructor_failure_cleans_whole_range_without_fallback_or_source_changes() {
    for after in [false, true] {
        for fail in 1..=3 {
            let (mut r, file, expected) = final_memfd_fixture(0, 3, 2);
            MEMFD_INIT_TRACE.with(|t| *t.borrow_mut() = Some((Vec::with_capacity(3), Some(fail), after)));
            MEMFD_ANONYMOUS_CALLS.with(|c| c.set(0)); MEMFD_RAW_WRITES.with(|c| c.set(0));
            PROTECT_TRACE.with(|t| *t.borrow_mut() = (Some(Vec::with_capacity(4)), false));
            assert_eq!(memfd::map(&mut r, 1, 0, 4 * LINUX_PAGE_SIZE, 3, 2, file, 0), Err(EIO));
            assert_eq!(MEMFD_INIT_TRACE.with(|t| t.borrow_mut().take().unwrap().0.len()), fail);
            assert_eq!(MEMFD_ANONYMOUS_CALLS.with(|c| c.get()), 0);
            assert_eq!(MEMFD_RAW_WRITES.with(|c| c.get()), 0);
            assert!(PROTECT_TRACE.with(|t| t.borrow_mut().0.take().unwrap().is_empty()));
            assert!(ALIASES.with_borrow(|a| a.keys().all(|(pid, _)| *pid != 1)));
            assert!(r.managed[0].mappings.is_empty());
            let memory = r.poll_objects.memory_mut(file.resource).unwrap();
            assert!(memory.maps.is_empty());
            for (&index, &source) in memory.pages.borrow().iter() {
                let bytes = unsafe { std::slice::from_raw_parts(source as *const u8, LINUX_PAGE_SIZE) };
                assert_eq!(bytes, expected[index]);
            }
        }
    }
}

#[test]
fn memfd_protection_snapshot_allocations_and_rollback_plan_boundaries() {
    let mut counts = Vec::new();
    for pages in [1, 4, 5, 16] {
        let (r, _, base, rights) = inherit_memfd_fixture(pages, pages, true, 2);
        PROTECT_TRACE.with(|t| *t.borrow_mut() = (Some(Vec::with_capacity(pages)), false));
        FUTEX_ALLOCATIONS.with(|c| c.set(Some(0)));
        let result = memfd::protect(&r, 1, base, pages * LINUX_PAGE_SIZE, 1);
        counts.push(FUTEX_ALLOCATIONS.with(|c| c.replace(None).unwrap()));
        assert_eq!(result, Ok(()));
        let calls = PROTECT_TRACE.with(|t| t.borrow_mut().0.take().unwrap());
        assert_eq!(calls, (0..pages).map(|i| (1, base + i * LINUX_PAGE_SIZE, LINUX_PAGE_SIZE, 1)).collect::<Vec<_>>());
        ALIASES.with_borrow(|a| {
            for i in 0..pages {
                assert_eq!(a[&(1, base + i * LINUX_PAGE_SIZE)].1, 1);
                assert_eq!(a[&(2, base + i * LINUX_PAGE_SIZE)].1, 7);
                assert_eq!(r.mapping_at(1, base + i * LINUX_PAGE_SIZE).unwrap().prot, rights[i]);
            }
        });
        for fail in 1..=pages {
            let (r, _, base, rights) = inherit_memfd_fixture(pages, pages, true, 2);
            PROTECT_TRACE.with(|t| *t.borrow_mut() = (Some(Vec::with_capacity(2 * pages)), false));
            PROTECT_FAIL_AT.with(|at| at.set(Some(fail)));
            let result = memfd::protect(&r, 1, base, pages * LINUX_PAGE_SIZE, 1);
            PROTECT_FAIL_AT.with(|at| at.set(None));
            assert_eq!(result, Err(EIO));
            let calls = PROTECT_TRACE.with(|t| t.borrow_mut().0.take().unwrap());
            let mut expected: Vec<_> = (0..fail).map(|i| (1, base + i * LINUX_PAGE_SIZE, LINUX_PAGE_SIZE, 1)).collect();
            expected.extend((0..fail - 1).rev().map(|i| (1, base + i * LINUX_PAGE_SIZE, LINUX_PAGE_SIZE, rights[i])));
            assert_eq!(calls, expected);
            ALIASES.with_borrow(|a| {
                for i in 0..pages { assert_eq!(a[&(1, base + i * LINUX_PAGE_SIZE)].1, rights[i]); }
            });
        }
    }
    println!("MEMFD-SNAPSHOT protect plan1/4/5/16 allocations={counts:?}");
    assert_eq!(counts, [0, 0, 1, 2]);
}

#[test]
fn memfd_inherit_snapshot_keeps_all_ids_and_order_across_inline_boundary() {
    use poll_objects::{MemoryFile, Object};
    let mut counts = Vec::new();
    for objects in [0, 1, 4, 5, 16] {
        ALIASES.with_borrow_mut(|a| a.clear());
        let mut r = runtime(); r.managed[1].pid = 2;
        let base = 0x8000_0000;
        request_process_map_anonymous_at(1, base, objects * LINUX_PAGE_SIZE).unwrap();
        request_process_map_anonymous_at(2, base, objects * LINUX_PAGE_SIZE).unwrap();
        let mut ids = Vec::new();
        for i in 0..objects {
            let va = base + i * LINUX_PAGE_SIZE;
            assert!(r.add_mapping(1, va, LINUX_PAGE_SIZE, 3));
            let mut maps = Vec::with_capacity(2);
            maps.push(poll_objects::MemoryMapping { offset: 0, shared: false, ..lookup_mapping(1, va) });
            ids.push(r.poll_objects.insert(Object::Memory(MemoryFile {
                sysv: None, anonymous: false, retirement_uncertain: false, backing: None, granted: None, pages: Default::default(), resident: Default::default(),
                size: LINUX_PAGE_SIZE, offset: 0, status_flags: 0, seals: 0, maps,
            })).unwrap());
        }
        PROTECT_TRACE.with(|t| *t.borrow_mut() = (Some(Vec::with_capacity(objects)), false));
        FUTEX_ALLOCATIONS.with(|c| c.set(Some(0)));
        let result = memfd::inherit(&mut r, 1, 2);
        counts.push(FUTEX_ALLOCATIONS.with(|c| c.replace(None).unwrap()));
        assert_eq!(result, Ok(()));
        assert_eq!(PROTECT_TRACE.with(|t| t.borrow_mut().0.take().unwrap()),
            (0..objects).map(|i| (2, base + i * LINUX_PAGE_SIZE, LINUX_PAGE_SIZE, 3)).collect::<Vec<_>>());
        for (i, id) in ids.into_iter().enumerate() {
            let maps = &r.poll_objects.memory_mut(id).unwrap().maps;
            assert_eq!(maps.len(), 2);
            assert_eq!((maps[0].pid, maps[1].pid, maps[0].base, maps[1].base), (1, 2, base + i * LINUX_PAGE_SIZE, base + i * LINUX_PAGE_SIZE));
        }
    }
    println!("MEMFD-SNAPSHOT inherit0/1/4/5/16 allocations={counts:?}");
    assert_eq!(counts, [0, 0, 0, 1, 2]);
}

#[test]
fn memfd_private_inherit_coalesces_equal_rights_and_preserves_shared_and_eof_pages() {
    for shared in [false, true] {
        for pages in [1usize, 4, 16, 64] {
            for valid in [0, pages / 2, pages] {
                for mode in 0..3 {
                    let (mut r, id, base, rights) = inherit_memfd_fixture(pages, valid, shared, mode);
                    PROTECT_TRACE.with(|t| *t.borrow_mut() = (Some(Vec::with_capacity(pages)), false));
                    SPARSE_RELEASE_TRACE.with(|t| *t.borrow_mut() = Some((Vec::with_capacity(pages), None)));
                    SHARE_SCALAR_RPCS.with(|calls| calls.set(0));
                    assert_eq!(memfd::inherit(&mut r, 1, 2), Ok(()));
                    let calls = PROTECT_TRACE.with(|t| t.borrow_mut().0.take().unwrap());
                    let releases = SPARSE_RELEASE_TRACE.with(|t| t.borrow_mut().take().unwrap().0);
                    let flattened: Vec<_> = calls.iter().flat_map(|&(pid, start, bytes, prot)|
                        (0..bytes).step_by(LINUX_PAGE_SIZE).map(move |off| (pid, start + off, prot))).collect();
                    assert_eq!(flattened, (0..valid).map(|i| (2, base + i * LINUX_PAGE_SIZE, rights[i])).collect::<Vec<_>>());
                    assert_eq!(releases, (if shared { 0 } else { valid }..pages).map(|i| (2, base + i * LINUX_PAGE_SIZE, LINUX_PAGE_SIZE)).collect::<Vec<_>>());
                    if shared {
                        let optimized = valid > 1 && option_env!("NANAMI_BATCH_SHARED_INHERIT") != Some("0");
                        let runs = usize::from(valid != 0) + rights[..valid].windows(2).filter(|pair| pair[0] != pair[1]).count();
                        assert_eq!(calls.len(), if optimized { runs } else { valid });
                        let batched = optimized && option_env!("NANAMI_BATCH_SHARED_RAM") != Some("0");
                        assert_eq!(SHARE_SCALAR_RPCS.with(|calls| calls.get()), if batched { 0 } else { valid });
                        SHARE_PAGES_CALLS.with_borrow(|calls| assert_eq!(calls.len(), if batched { valid.div_ceil(17) } else { 0 }));
                    }
                    else if mode == 0 { assert_eq!(calls.len(), usize::from(valid != 0)); }
                    ALIASES.with_borrow(|aliases| {
                        for i in 0..pages {
                            let parent = &aliases[&(1, base + i * LINUX_PAGE_SIZE)];
                            assert_eq!(parent.1, rights[i]); assert!(parent.0.iter().all(|b| *b == 0));
                            if i < valid {
                                let child = &aliases[&(2, base + i * LINUX_PAGE_SIZE)];
                                assert_eq!(child.1, rights[i]); assert_eq!(&*child.0, &*parent.0);
                                assert_eq!(std::rc::Rc::ptr_eq(&child.0, &parent.0), shared);
                            } else { assert!(!aliases.contains_key(&(2, base + i * LINUX_PAGE_SIZE))); }
                        }
                    });
                    let maps = &r.poll_objects.memory_mut(id).unwrap().maps;
                    assert_eq!(maps.len(), 2);
                    assert_eq!((maps[0].pid, maps[1].pid, maps[1].base, maps[1].bytes), (1, 2, base, pages * LINUX_PAGE_SIZE));
                    if !shared && pages == 64 && valid == pages && mode == 0 {
                        println!("MEMFD-INHERIT-PROTECT requests_before={pages} after={}", calls.len());
                    }
                }
            }
        }
    }
}

fn inherit_memfd_fixture(pages: usize, valid: usize, shared: bool, mode: usize) -> (Runtime, Word, Word, Vec<Word>) {
    ALIASES.with_borrow_mut(|aliases| aliases.clear());
    PROTECT_FAIL_AT.with(|at| at.set(None));
    let (mut r, id, _) = collectible_memfd(0);
    r.managed[1].pid = 2;
    let base = 0x8000_0000;
    let rights: Vec<_> = (0..pages).map(|i| match mode { 0 => 3, 1 => [1, 3, 5][i / 4 % 3], _ => [0, 1, 3, 5][i % 4] }).collect();
    request_process_map_anonymous_at(2, base, pages * LINUX_PAGE_SIZE).unwrap();
    if !shared { request_process_map_anonymous_at(1, base, pages * LINUX_PAGE_SIZE).unwrap(); }
    for (i, &prot) in rights.iter().enumerate() {
        let va = base + i * LINUX_PAGE_SIZE;
        if shared {
            let source = request_memory_create(LINUX_PAGE_SIZE).unwrap();
            r.poll_objects.memory_mut(id).unwrap().pages.get_mut().insert(i, source);
            request_mapping_share_at(1, source, LINUX_PAGE_SIZE, va).unwrap();
        }
        ALIASES.with_borrow_mut(|a| a.get_mut(&(1, va)).unwrap().1 = prot);
        assert!(r.add_mapping(1, va, LINUX_PAGE_SIZE, prot));
        assert!(r.add_mapping(2, va, LINUX_PAGE_SIZE, prot));
    }
    let memory = r.poll_objects.memory_mut(id).unwrap();
    memory.backing = None;
    // A partial final file page still contributes one whole valid page.
    memory.size = if valid == 0 { 0 } else { (valid - 1) * LINUX_PAGE_SIZE + 17 };
    memory.maps.push(poll_objects::MemoryMapping { bytes: pages * LINUX_PAGE_SIZE, offset: 0, shared, ..lookup_mapping(1, base) });
    (r, id, base, rights)
}

#[test]
fn memfd_private_inherit_stops_on_failure_without_releasing_eof_or_changing_parent() {
    for fail in 1..=3 {
        let (mut r, id, base, _) = inherit_memfd_fixture(8, 6, false, 0);
        for i in 0..6 { assert!(r.remove_mapping(1, base + i * LINUX_PAGE_SIZE, LINUX_PAGE_SIZE)); assert!(r.add_mapping(1, base + i * LINUX_PAGE_SIZE, LINUX_PAGE_SIZE, [1, 3, 5][i / 2])); }
        PROTECT_TRACE.with(|t| *t.borrow_mut() = (Some(Vec::with_capacity(3)), false));
        SPARSE_RELEASE_TRACE.with(|t| *t.borrow_mut() = Some((Vec::with_capacity(8), None)));
        PROTECT_FAIL_AT.with(|at| at.set(Some(fail)));
        assert_eq!(memfd::inherit(&mut r, 1, 2), Err(EIO));
        PROTECT_FAIL_AT.with(|at| at.set(None));
        let calls = PROTECT_TRACE.with(|t| t.borrow_mut().0.take().unwrap());
        assert_eq!(calls, (0..fail).map(|i| (2, base + i * 2 * LINUX_PAGE_SIZE, 2 * LINUX_PAGE_SIZE, [1, 3, 5][i])).collect::<Vec<_>>());
        assert!(SPARSE_RELEASE_TRACE.with(|t| t.borrow_mut().take().unwrap().0.is_empty()));
        ALIASES.with_borrow(|a| { for i in 0..8 { assert_eq!(a[&(1, base + i * LINUX_PAGE_SIZE)].1, 3); } });
        assert_eq!(r.poll_objects.memory_mut(id).unwrap().maps.len(), 2);
    }
}

#[test]
fn memfd_unmap_range_snapshot_allocations_and_untouched_records() {
    let mut counts = Vec::new();
    for count in [0, 1, 8, 128, 1024] {
        for shared_owner in [false, true] {
            let (mut r, id, _) = collectible_memfd(0);
            r.managed[0].vm_group = 7;
            r.managed[1].pid = 2; r.managed[1].vm_group = 7;
            let memory = r.poll_objects.memory_mut(id).unwrap();
            memory.maps = (0..count).map(|i| lookup_mapping(if shared_owner { 2 } else { 1 }, 0x10000 + i * 8192)).collect();
            let signature = |r: &Runtime| r.poll_objects.get(id).map(|object| match object {
                poll_objects::Object::Memory(m) => m.maps.iter().map(|m| (m.pid, m.base, m.bytes, m.offset, m.prot, m.shared, m.attachment, m.readonly_attachment)).collect::<Vec<_>>(),
                _ => panic!(),
            });
            let before = signature(&r);
            for (base, bytes, expected) in [(0, 4096, Ok(())), (0x10800, 0, Ok(())), (Word::MAX, 1, Err(EINVAL))] {
                FUTEX_ALLOCATIONS.with(|c| c.set(Some(0)));
                let result = memfd::unmap(&mut r, 1, base, bytes);
                let allocations = FUTEX_ALLOCATIONS.with(|c| c.replace(None).unwrap());
                assert_eq!(result, expected);
                assert_eq!(signature(&r), before);
                counts.push(allocations);
            }
        }
    }
    println!("UNMAP-RANGE-SNAPSHOT allocations count0/1/8/128/1024 own/shared x disjoint/zero/overflow: {counts:?}");
    assert_eq!(counts, [0; 30]);
}

#[test]
fn memfd_unmap_range_snapshot_keeps_split_order_shared_owner_and_failure_prefix() {
    for shared_owner in [false, true] {
        for fail in [None, Some(1), Some(2), Some(3)] {
            ALIASES.with_borrow_mut(|aliases| aliases.clear());
            let (mut r, id, _) = collectible_memfd(0);
            r.managed[0].vm_group = 7;
            r.managed[1].pid = 2; r.managed[1].vm_group = 7;
            let owner = if shared_owner { 2 } else { 1 };
            let first = lookup_mapping(owner, 0x10000);
            let middle = poll_objects::MemoryMapping { bytes: 5 * LINUX_PAGE_SIZE, offset: 3 * LINUX_PAGE_SIZE, attachment: Some(0x20000), readonly_attachment: true, ..lookup_mapping(owner, 0x20000) };
            let last = lookup_mapping(owner, 0x40000);
            r.poll_objects.memory_mut(id).unwrap().maps = vec![first, middle, last];
            r.poll_objects.memory_mut(id).unwrap().backing = None;
            request_process_map_anonymous_at(1, middle.base, middle.bytes).unwrap();
            let start = middle.base + LINUX_PAGE_SIZE;
            SPARSE_RELEASE_TRACE.with(|t| *t.borrow_mut() = Some((Vec::with_capacity(3), fail)));
            let result = memfd::unmap(&mut r, 1, start, 3 * LINUX_PAGE_SIZE);
            let calls = SPARSE_RELEASE_TRACE.with(|t| t.borrow_mut().take().unwrap().0);
            assert_eq!(result, if fail.is_some() { Err(EIO) } else { Ok(()) });
            assert_eq!(calls, (0..fail.unwrap_or(3)).map(|i| (1, start + i * LINUX_PAGE_SIZE, LINUX_PAGE_SIZE)).collect::<Vec<_>>());
            let sig = |m: &poll_objects::MemoryMapping| (m.pid, m.base, m.bytes, m.offset, m.prot, m.shared, m.attachment, m.readonly_attachment);
            let actual: Vec<_> = r.poll_objects.memory_mut(id).unwrap().maps.iter().map(sig).collect();
            let expected = if fail.is_some() { vec![first, middle, last] } else {
                vec![first, last,
                    poll_objects::MemoryMapping { pid: 1, bytes: LINUX_PAGE_SIZE, ..middle },
                    poll_objects::MemoryMapping { pid: 1, base: start + 3 * LINUX_PAGE_SIZE, bytes: LINUX_PAGE_SIZE, offset: middle.offset + 4 * LINUX_PAGE_SIZE, ..middle }]
            };
            assert_eq!(actual, expected.iter().map(sig).collect::<Vec<_>>());
        }
    }
}

#[test]
fn memfd_truncate_keeps_mapping_records_without_snapshot_allocation() {
    let mut counts = Vec::new();
    for count in [0, 1, 8, 128, 1024] {
        let (mut r, id, _) = collectible_memfd(0);
        let Some(poll_objects::Object::Memory(memory)) = r.poll_objects.get_mut(id) else { panic!() };
        memory.size = LINUX_PAGE_SIZE;
        memory.maps = (0..count).map(|i| lookup_mapping(1 + i % 2, 0x10000 + i * 8192)).collect();
        let signature = |r: &Runtime| match r.poll_objects.get(id).unwrap() {
            poll_objects::Object::Memory(memory) => memory.maps.iter().map(|m| (m.pid, m.base, m.bytes, m.offset, m.prot, m.shared, m.attachment, m.readonly_attachment)).collect::<Vec<_>>(),
            _ => panic!(),
        };
        let before = signature(&r);
        let file = LinuxFile { kind: LinuxFileKind::MemoryFile, resource: id, posix_fd: id, ..LinuxFile::EMPTY };
        FUTEX_ALLOCATIONS.with(|count| count.set(Some(0)));
        let result = memfd::truncate(&mut r, file, LINUX_PAGE_SIZE);
        counts.push(FUTEX_ALLOCATIONS.with(|count| count.replace(None).unwrap()));
        assert_eq!(result, Ok(0));
        assert_eq!(signature(&r), before);
    }
    println!("memfd truncate mapping counts 0/1/8/128/1024 allocations: {counts:?}");
    assert_eq!(counts, [0; 5]);
}

#[test]
fn memfd_truncate_sparse_pages_matches_byte_reference_and_regrowth() {
    for length in [0, 1, 4095, 4096, 4097, 3 * 4096, 3 * 4096 + 13, 21 * 4096 + 31, 24 * 4096] {
        let (mut r, id, addresses) = collectible_memfd(8);
        let old = 24 * LINUX_PAGE_SIZE;
        let file = LinuxFile { kind: LinuxFileKind::MemoryFile, resource: id, posix_fd: id, ..LinuxFile::EMPTY };
        let mut expected = Vec::new();
        for (i, &address) in addresses.iter().enumerate() {
            let page = unsafe { core::slice::from_raw_parts_mut(address as *mut u8, LINUX_PAGE_SIZE) };
            for (offset, byte) in page.iter_mut().enumerate() { *byte = ((i * 17 + offset) % 251 + 1) as u8; }
            expected.push(page.iter().enumerate().map(|(offset, &byte)| if i * 3 * LINUX_PAGE_SIZE + offset < length { byte } else { 0 }).collect::<Vec<_>>());
        }
        assert_eq!(memfd::truncate(&mut r, file, length), Ok(0));
        assert_eq!(memfd::size(&r, file), Ok(length));
        for (&address, expected) in addresses.iter().zip(&expected) {
            assert_eq!(unsafe { core::slice::from_raw_parts(address as *const u8, LINUX_PAGE_SIZE) }, expected);
        }
        assert_eq!(memfd::truncate(&mut r, file, old), Ok(0));
        for (&address, expected) in addresses.iter().zip(&expected) {
            assert_eq!(unsafe { core::slice::from_raw_parts(address as *const u8, LINUX_PAGE_SIZE) }, expected);
        }
    }
}

#[test]
fn msync_validates_before_contacting_the_provider_and_only_waits_for_shared_sync() {
    let (mut r, id, _) = collectible_memfd(0);
    let base = 0x500000;
    let page = LINUX_PAGE_SIZE;
    assert!(r.add_mapping(1, base, page, 3));
    assert!(r.add_mapping(1, base + 2 * page, page, 1));
    let memory = r.poll_objects.memory_mut(id).unwrap();
    memory.maps.push(lookup_mapping(1, base));
    memory.maps.push(poll_objects::MemoryMapping {
        shared: false, ..lookup_mapping(1, base + 2 * page)
    });
    let sync = |r: &Runtime, start, len, flags| {
        memory_sync::Request::new(start, len, flags)?.apply(r, 1)
    };
    for flags in [0, 1, 2, 3] {
        assert_eq!(sync(&r, base, page - 1, flags), Ok(()));
        assert_eq!(sync(&r, base, page + 1, flags), Err(ENOMEM));
    }
    for flags in [5, 7, 8, u32::MAX] {
        assert_eq!(sync(&r, base, page, flags), Err(EINVAL));
    }
    assert_eq!(sync(&r, base + 1, 1, 4), Err(EINVAL));
    assert_eq!(sync(&r, base, Word::MAX - page, 4), Err(ENOMEM));
    assert_eq!(sync(&r, base + page, 0, 4), Ok(()));
    assert_eq!(sync(&r, base + 2 * page, page, 4), Ok(()));
    assert!(r.managed[0].mappings.set_page_lock(base, base + page, true));
    assert_eq!(sync(&r, base, 1, 6), Err(EBUSY));
    assert_eq!(sync(&r, base, page, 3), Err(EBUSY));
    MEMFD_SYNCS.with(|trace| assert!(trace.borrow().0.is_empty()));
    assert_eq!(sync(&r, base, 1, 4), Ok(()));
    assert_eq!(sync(&r, base, 3 * page, 4), Err(ENOMEM));
    MEMFD_SYNCS.with(|trace| {
        assert_eq!(trace.borrow().0, [77, 77]);
        trace.borrow_mut().1 = Some(3);
    });
    assert_eq!(sync(&r, base, 1, 4), Err(EIO));
}

#[test]
fn memfd_sync_stream_allocation_and_group_queries() {
    let mut results = Vec::new();
    for owner in [1, 2] {
        let (mut r, id, _) = collectible_memfd(0);
        r.managed[0].vm_group = 7;
        r.managed[1].pid = 2;
        r.managed[1].vm_group = 7;
        let Some(poll_objects::Object::Memory(memory)) = r.poll_objects.get_mut(id) else { panic!() };
        memory.maps = (0..1024).map(|i| lookup_mapping(owner, 0x10000 + i * 8192)).collect();
        MEMFD_SYNCS.with(|trace| trace.borrow_mut().0.reserve(1024));
        VM_GROUP_QUERIES.with(|count| count.set(0));
        FUTEX_ALLOCATIONS.with(|count| count.set(Some(0)));
        let result = memfd::sync_files(&r, 1, 0x10000, 1024 * 8192);
        let allocations = FUTEX_ALLOCATIONS.with(|count| count.replace(None).unwrap());
        let groups = VM_GROUP_QUERIES.with(|count| count.get());
        assert_eq!(result, Ok(()));
        MEMFD_SYNCS.with(|trace| assert_eq!(trace.borrow().0, vec![77; 1024]));
        results.push((allocations, groups));
    }
    println!("memfd sync own/shared-owner (allocations,group-queries): {results:?}");
    assert_eq!(results, [(0, 0), (0, 1025)]);
}

#[test]
fn memfd_sync_keeps_reference_order_boundaries_and_first_failure() {
    let (mut r, first, _) = collectible_memfd(0);
    r.managed[0].vm_group = 7;
    r.managed[1].pid = 2;
    let mut ids = vec![first];
    for i in 0..3 {
        let fd = memfd::create(&mut r, 1, c"sync".as_ptr() as Word, 2).unwrap();
        let id = r.linux_file(1, fd).unwrap().resource;
        let Some(poll_objects::Object::Memory(memory)) = r.poll_objects.get_mut(id) else { panic!() };
        memory.backing = if i == 1 { None } else { Some(80 + i) };
        ids.push(id);
    }
    for (n, id) in ids.into_iter().enumerate() {
        let Some(poll_objects::Object::Memory(memory)) = r.poll_objects.get_mut(id) else { panic!() };
        for (i, owner) in [2, 1, 99, 1].into_iter().enumerate() {
            memory.maps.push(lookup_mapping(owner, 0x10000 + i * 4096 + n * 1024));
        }
    }
    for shared in [false, true] {
        r.managed[1].vm_group = if shared { 7 } else { 9 };
        for pid in [1, 2, 99, 123] {
            for (base, bytes) in [(0, 1), (0x10000, 0), (0x10800, 0), (0x10000, 4096), (0x11000, 12288), (0, 0x20000), (Word::MAX, 1)] {
                let mut expected = Vec::new();
                let overflow = base.checked_add(bytes).is_none();
                if let Some(end) = base.checked_add(bytes) {
                    for (_, object) in r.poll_objects.iter() {
                        if let poll_objects::Object::Memory(memory) = object {
                            for m in &memory.maps {
                                if r.vm_group(m.pid) == r.vm_group(pid) && m.base < end && base < m.base + m.bytes {
                                    if let Some(fd) = memory.backing { expected.push(fd); }
                                }
                            }
                        }
                    }
                }
                for failure in 0..=expected.len() {
                    MEMFD_SYNCS.with(|trace| *trace.borrow_mut() = (Vec::new(), if failure == 0 { None } else { Some(failure) }));
                    let result = memfd::sync_files(&r, pid, base, bytes);
                    assert_eq!(result, if overflow { Err(EINVAL) } else if failure != 0 { Err(map_request_error(RequestError::Transport)) } else { Ok(()) });
                    let count = if failure == 0 { expected.len() } else { failure };
                    MEMFD_SYNCS.with(|trace| assert_eq!(trace.borrow().0, expected[..count]));
                }
            }
        }
    }
}

fn lookup_mapping(pid: Word, base: Word) -> poll_objects::MemoryMapping {
    poll_objects::MemoryMapping {
        pid, base, bytes: LINUX_PAGE_SIZE, offset: base / 2, prot: 3, shared: true, on_demand: false,
        attachment: Some(base), readonly_attachment: false,
    }
}

#[test]
fn memfd_lookup_filters_unrelated_ranges_before_vm_group_queries() {
    let (mut r, id, _) = collectible_memfd(0);
    let Some(poll_objects::Object::Memory(memory)) = r.poll_objects.get_mut(id) else { panic!() };
    memory.maps = (0..1024).map(|i| lookup_mapping(1, 0x10000 + i * 8192)).collect();
    let mut counts = Vec::new();
    for (address, expected) in [(0x10000 + 1023 * 8192, true), (Word::MAX, false)] {
        VM_GROUP_QUERIES.with(|count| count.set(0));
        assert_eq!(memfd::mapping_at(&r, 1, address).is_some(), expected);
        counts.push(VM_GROUP_QUERIES.with(|count| count.get()));
    }
    println!("memfd lookup VM-group queries late-hit/miss: {counts:?}");
    assert_eq!(counts, [0, 0]);
    r.managed[0].vm_group = 7;
    r.managed[1].pid = 2;
    r.managed[1].vm_group = 7;
    VM_GROUP_QUERIES.with(|count| count.set(0));
    let (_, mapping) = memfd::mapping_at(&r, 2, 0x10000 + 1023 * 8192).unwrap();
    assert_eq!(mapping.pid, 2);
    assert_eq!(VM_GROUP_QUERIES.with(|count| count.get()), 2);
}

#[test]
fn memfd_lookup_matches_group_first_reference_with_overlapping_address_spaces() {
    fn signature(result: Option<(Word, poll_objects::MemoryMapping)>) -> Option<(Word, Word, Word, Word, Word, Word, bool, Option<Word>, bool)> {
        result.map(|(id, m)| (id, m.pid, m.base, m.bytes, m.offset, m.prot, m.shared, m.attachment, m.readonly_attachment))
    }
    fn reference(r: &Runtime, pid: Word, address: Word) -> Option<(Word, poll_objects::MemoryMapping)> {
        r.poll_objects.iter().find_map(|(id, object)| match object {
            poll_objects::Object::Memory(memory) => memory.maps.iter().copied().find(|m| {
                r.vm_group(m.pid) == r.vm_group(pid) && address >= m.base && address - m.base < m.bytes
            }).map(|mut m| { m.pid = pid; (id, m) }),
            _ => None,
        })
    }
    let (mut r, first, _) = collectible_memfd(0);
    r.managed[1].pid = 2;
    let fd = memfd::create(&mut r, 1, c"lookup".as_ptr() as Word, 2).unwrap();
    let second = r.linux_file(1, fd).unwrap().resource;
    for id in [first, second] {
        let Some(poll_objects::Object::Memory(memory)) = r.poll_objects.get_mut(id) else { panic!() };
        for i in 0..64 {
            for owner in [2, 99, 1] {
                let mut m = lookup_mapping(owner, 0x10000 + i * 8192);
                m.offset += id + owner;
                m.shared = owner != 99;
                m.readonly_attachment = owner == 2;
                memory.maps.push(m);
            }
        }
        memory.maps.push(lookup_mapping(1, Word::MAX - LINUX_PAGE_SIZE + 1));
    }
    for shared in [false, true] {
        r.managed[0].vm_group = 7;
        r.managed[1].vm_group = if shared { 7 } else { 9 };
        for pid in [1, 2, 99, 123] {
            for i in 0..64 {
                let base = 0x10000 + i * 8192;
                for address in [base - 1, base, base + 4095, base + 4096, Word::MAX] {
                    assert_eq!(signature(memfd::mapping_at(&r, pid, address)), signature(reference(&r, pid, address)), "shared={shared} pid={pid} address={address:#x}");
                }
            }
        }
    }
}

fn collectible_memfd(pages: usize) -> (Runtime, Word, Vec<Word>) {
    let mut r = runtime();
    let fd = memfd::create(&mut r, 1, c"cleanup".as_ptr() as Word, 2).unwrap();
    let id = r.linux_file(1, fd).unwrap().resource;
    let addresses: Vec<_> = (0..pages).map(|_| request_memory_create(LINUX_PAGE_SIZE).unwrap()).collect();
    let Some(poll_objects::Object::Memory(memory)) = r.poll_objects.get_mut(id) else { panic!() };
    memory.backing = Some(77);
    memory.size = pages * 3 * LINUX_PAGE_SIZE;
    for (i, &address) in addresses.iter().enumerate() { memory.pages.get_mut().insert(i * 3, address); }
    r.files[fd] = LinuxFile::EMPTY;
    r.managed[0].files[fd] = LinuxFile::EMPTY;
    MEMFD_CLEANUP_TRACE.with(|trace| *trace.borrow_mut() = Some(MemfdCleanupTrace {
        releases: Vec::with_capacity(pages + 4), unmaps: Vec::with_capacity(pages + 4),
        closes: Vec::with_capacity(4), fail_release: None, fail_unmap: None, fail_close: false,
    }));
    (r, id, addresses)
}

#[test]
fn memfd_forget_process_only_queries_vm_group_for_memory_cleanup() {
    let mut counts = Vec::new();
    for mode in 0..3 {
        let mut r = runtime();
        r.managed[0].vm_group = 7;
        r.managed.truncate(1);
        for pid in 2..=256 { r.managed.push(Process { pid, vm_group: 9, ..Process::default() }); }
        if mode == 1 {
            r.poll_objects.insert(poll_objects::Object::Counter(poll_objects::EventCounter {
                value: 0, semaphore: false, edge_registered: false, nonblocking: false,
            })).unwrap();
        }
        let id = if mode == 2 {
            let fd = memfd::create(&mut r, 1, c"exit".as_ptr() as Word, 0).unwrap();
            let id = r.linux_file(1, fd).unwrap().resource;
            r.poll_objects.memory_mut(id).unwrap().maps.push(lookup_mapping(1, 0x10000));
            Some(id)
        } else { None };
        VM_GROUP_QUERIES.with(|count| count.set(0));
        memfd::forget_process(&mut r, 1);
        counts.push(VM_GROUP_QUERIES.with(|count| count.get()));
        if let Some(id) = id { assert!(r.poll_objects.memory_mut(id).unwrap().maps.is_empty()); }
    }
    println!("memfd forget VM group queries empty/counter-only/memory with255 peers: {counts:?}");
    assert_eq!(counts, [0, 0, 1]);
}

#[test]
fn render_exit_releases_final_vm_views_but_never_a_survivor_or_new_exec_image() {
    struct RenderLease;
    impl poll_objects::virtgpu::Lease for RenderLease {
        fn resource(&self) -> u32 { 9 }
    }
    for (exec, peer) in [(false, false), (true, false), (false, true)] {
        let mut r = runtime();
        r.managed.truncate(1);
        r.managed[0].vm_group = 7;
        if peer { r.managed.push(Process { pid: 2, vm_group: 7, ..Process::default() }); }
        let fd = memfd::create(&mut r, 1, c"render".as_ptr() as Word, 0).unwrap();
        let id = r.linux_file(1, fd).unwrap().resource;
        let maps = &mut r.poll_objects.memory_mut(id).unwrap().maps;
        maps.extend([lookup_mapping(1, 0x10000), lookup_mapping(3, 0x20000),
            lookup_mapping(1, 0x30000)]);
        r.poll_objects.render_leases.insert(id, std::rc::Rc::new(RenderLease));
        SPARSE_RELEASE_TRACE.with_borrow_mut(|trace| *trace = Some((vec![], None)));
        if exec { memfd::forget_replaced_vm(&mut r, 1); }
        else { memfd::forget_process(&mut r, 1); }
        let released = SPARSE_RELEASE_TRACE.with_borrow_mut(|trace| trace.take().unwrap().0);
        let maps = &r.poll_objects.memory_mut(id).unwrap().maps;
        if peer {
            assert_eq!(maps.iter().map(|m| m.pid).collect::<Vec<_>>(), [2, 3, 2]);
        } else {
            assert_eq!(maps.iter().map(|m| m.pid).collect::<Vec<_>>(), [3]);
        }
        if exec || peer { assert!(released.is_empty()); }
        else { assert_eq!(released, [(1, 0x10000, LINUX_PAGE_SIZE), (1, 0x30000, LINUX_PAGE_SIZE)]); }
    }
}

#[test]
fn memfd_forget_process_keeps_first_live_replacement_and_mapping_order() {
    for replacement in [None, Some(2), Some(9)] {
        let mut r = runtime();
        r.managed = vec![Process { pid: 1, vm_group: 7, ..Process::default() }];
        for pid in 2..=9 {
            r.managed.push(Process { pid, vm_group: if Some(pid) == replacement { 7 } else { 9 }, ..Process::default() });
        }
        // Empty and exited slots must not become replacements even with matching group.
        r.managed.insert(1, Process { pid: 20, vm_group: 7, exited: true, ..Process::default() });
        r.managed.insert(1, Process { pid: 0, vm_group: 7, ..Process::default() });
        if replacement == Some(2) { r.managed.push(Process { pid: 21, vm_group: 7, ..Process::default() }); }
        let fd = memfd::create(&mut r, 1, c"exit".as_ptr() as Word, 0).unwrap();
        let id = r.linux_file(1, fd).unwrap().resource;
        let original = [lookup_mapping(1, 0x10000), lookup_mapping(30, 0x20000), lookup_mapping(1, 0x30000)];
        r.poll_objects.memory_mut(id).unwrap().maps.extend(original);
        let signature = |m: &poll_objects::MemoryMapping| (m.pid, m.base, m.bytes, m.offset, m.prot, m.shared, m.attachment, m.readonly_attachment);
        let expected: Vec<_> = original.into_iter().filter_map(|mut m| {
            if m.pid == 1 { m.pid = replacement?; }
            Some(signature(&m))
        }).collect();
        memfd::forget_process(&mut r, 1);
        assert_eq!(r.poll_objects.memory_mut(id).unwrap().maps.iter().map(signature).collect::<Vec<_>>(), expected);
    }
}


#[test]
fn typed_drm_inotify_and_pidfd_updates_keep_all_membership_and_timer_bounds_warm() {
    use poll_objects::{Object, Objects, Timer, Epoll, IoUring, Inotify, PidFd};
    let mut objects = Objects::new();
    let drm = objects.insert(Object::Drm(poll_objects::drm::Device::new(7, true))).unwrap();
    let notify = objects.insert(Object::Inotify(Inotify {
        nonblocking: false, next_watch: 1, watches: Default::default(), events: Default::default(),
    })).unwrap();
    let pid = objects.insert(Object::PidFd(PidFd {
        pid: 77, exited: false, reaped: false, nonblocking: false,
    })).unwrap();
    let timer = objects.insert(Object::Timer(Timer {
        clock: 1, deadline: Some(100), interval: 10, expirations: 0, nonblocking: false,
    })).unwrap();
    objects.insert(Object::Epoll(Epoll { watches: Vec::new(), cursor: 0, source_mask: Default::default() })).unwrap();
    objects.insert(Object::Ring(IoUring {
        memory: 11, sqes: 12, entries: 1, cq_entries: 1, cq_offset: 0, ring_bytes: 4096,
        sqe_bytes: 4096, array: false, head: 0, tail: 0, cancel_next: false, overflow: Default::default(),
    })).unwrap();
    for _ in 6..poll_objects::OBJECT_LIMIT {
        objects.insert(Object::Counter(poll_objects::EventCounter {
            value: 0, semaphore: false, edge_registered: false, nonblocking: false,
        })).unwrap();
    }
    let query = |objects: &mut Objects, now| {
        objects.expire_timers(now);
        assert_eq!(objects.timer_deadline(), Some(100));
        assert!(!objects.has_file_watch(LinuxFile::EMPTY, 0));
        assert!(!objects.ring_references_memory(13));
    };
    query(&mut objects, 0);
    poll_objects::take_timer_inspections();
    poll_objects::take_epoll_inspections();
    poll_objects::take_ring_inspections();
    for step in 0..100 {
        objects.drm_mut(drm).unwrap().next_framebuffer = step;
        objects.inotify_by_id_mut(notify).unwrap().next_watch = step + 1;
        objects.pidfd_mut(pid).unwrap().exited = step & 1 != 0;
        assert!(objects.drm_mut(notify).is_none());
        assert!(objects.inotify_by_id_mut(timer).is_none());
        assert!(objects.pidfd_mut(Word::MAX).is_none());
        query(&mut objects, step as Word);
    }
    // The timer minimum is unchanged. Only epoll and ring members
    // need to be inspected again for each query.
    assert_eq!(poll_objects::take_timer_inspections(), 0);
    assert_eq!(poll_objects::take_epoll_inspections(), 100);
    assert_eq!(poll_objects::take_ring_inspections(), 100);
    objects.expire_timers(100);
    assert_eq!(objects.timer_deadline(), Some(110));
    assert_eq!(objects.timer_mut(timer).unwrap().expirations, 1);
}

#[test]
fn ring_membership_skips_unrelated_objects_and_tracks_moved_and_mutated_pins() {
    use poll_objects::{EventCounter, Object, Objects, IoUring, OBJECT_LIMIT};
    fn counter() -> Object { Object::Counter(EventCounter { value: 0, semaphore: false, edge_registered: false, nonblocking: false }) }
    fn ring(memory: Word, sqes: Word) -> Object { Object::Ring(IoUring {
        memory, sqes, entries: 1, cq_entries: 1, cq_offset: 0, ring_bytes: 4096,
        sqe_bytes: 4096, array: false, head: 0, tail: 0, cancel_next: false,
        overflow: Default::default(),
    }) }
    for rings in [0usize, 2] {
        let mut objects = Objects::new();
        for _ in 0..OBJECT_LIMIT - rings { objects.insert(counter()).unwrap(); }
        for _ in 0..rings { objects.insert(ring(7, 8)).unwrap(); }
        poll_objects::take_ring_inspections();
        for _ in 0..100 { assert!(!objects.ring_references_memory(9)); }
        let visits = poll_objects::take_ring_inspections();
        assert_eq!(visits, rings * 100);
        println!("RING-MEMBERSHIP rings={rings} old_checks={} indexed_checks={visits}", OBJECT_LIMIT * 100);
        if rings == 0 { continue; }
        objects.remove(1); // Move the last word's ring into slot zero.
        objects.remove((OBJECT_LIMIT - 1) as Word);
        let id = OBJECT_LIMIT as Word;
        assert!(objects.ring_references_memory(7));
        assert!(objects.ring_references_memory(8));
        objects.ring_mut(id).unwrap().memory = 9;
        assert!(!objects.ring_references_memory(7));
        assert!(objects.ring_references_memory(9));
        objects.remove(id);
        assert!(!objects.ring_references_memory(8));
    }
    // Generic replacement invalidates membership. Structural changes while
    // invalid must preserve that state until the authoritative rebuild.
    let mut objects = Objects::new(); let mut ids = Vec::new(); let mut seed = 17u64;
    for step in 0..2000 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let make = || if seed & 4 == 0 { counter() } else { ring(seed as Word % 11, seed as Word % 13) };
        if step % 4 == 0 && !ids.is_empty() { objects.remove(ids.swap_remove(seed as usize % ids.len())); }
        else if step % 4 == 1 && !ids.is_empty() { *objects.get_mut(ids[seed as usize % ids.len()]).unwrap() = make(); }
        else if ids.len() < 200 { ids.push(objects.insert(make()).unwrap()); }
        if step % 3 == 0 { continue; }
        for target in 0..15 {
            let expected = objects.iter().any(|(_, object)| matches!(object, Object::Ring(r) if r.memory == target || r.sqes == target));
            assert_eq!(objects.ring_references_memory(target), expected, "step={step} target={target}");
        }
    }
}

#[test]
fn drm_buffers_pin_real_memfd_backing_until_the_description_is_released() {
    let (mut runtime, memory, _) = collectible_memfd(0);
    let mut device = poll_objects::drm::Device::new(1, true);
    device.buffers.insert(1, poll_objects::drm::Buffer {
        view: poll_objects::DmaBuf { memory, offset: 0, bytes: 12288, writable: true }, open: true,
    });
    let description = runtime.poll_objects.insert(poll_objects::Object::Drm(device)).unwrap();
    memfd::collect(&mut runtime, memory);
    assert!(runtime.poll_objects.get(memory).is_some());
    runtime.poll_objects.remove(description);
    memfd::collect(&mut runtime, memory);
    assert!(runtime.poll_objects.get(memory).is_none());
}

#[test]
fn drm_event_readiness_uses_the_existing_blocking_io_wait() {
    let mut runtime = runtime();
    let id = runtime.poll_objects.insert(poll_objects::Object::Drm(poll_objects::drm::Device::new(1, true))).unwrap();
    let file = LinuxFile { kind: LinuxFileKind::Drm, posix_fd: id, resource: id, ..LinuxFile::EMPTY };
    runtime.files.push(file);
    let fd = runtime.files.len() - 1;
    let mut pumped = false;
    let sources = READY_OBJECT | object_readable(id);
    assert_eq!(readiness::file_sources(file, LINUX_POLLIN), sources);
    assert_eq!(readiness::file_sources(file, LINUX_POLLOUT), READY_OBJECT);
    assert_eq!(readiness::fd_readiness(&mut runtime, 1, fd, file, LINUX_POLLIN, &mut pumped), Ok(0));
    let context = LinuxSyscallContext { number: SYS_READ, args: [fd, 1, 32, 0, 0, 0] };
    assert!(pipe_wait::park(&mut runtime, 1, context));
    assert_eq!(runtime.managed[0].readiness_wait.unwrap().sources, sources);
    if let Some(poll_objects::Object::Drm(device)) = runtime.poll_objects.get_mut(id) {
        device.events.push_back([0; poll_objects::drm::EVENT_BYTES]);
    }
    assert_eq!(readiness::fd_readiness(&mut runtime, 1, fd, file, LINUX_POLLIN, &mut pumped), Ok(LINUX_POLLIN | LINUX_POLLRDNORM));
}

#[test]
fn memfd_collection_without_rings_does_not_scan_other_objects() {
    let (mut r, id, _) = collectible_memfd(0);
    for _ in 1..poll_objects::OBJECT_LIMIT {
        r.poll_objects.insert(poll_objects::Object::Counter(poll_objects::EventCounter {
            value: 0, semaphore: false, edge_registered: false, nonblocking: false,
        })).unwrap();
    }
    // The fixture initializes memory via generic get_mut, so the first
    // membership query must rebuild; later typed accesses preserve it.
    memfd::take_collect_ring_inspections();
    assert!(!r.poll_objects.ring_references_memory(id));
    assert_eq!(memfd::take_collect_ring_inspections(), poll_objects::OBJECT_LIMIT);
    memfd::collect(&mut r, id);
    assert_eq!(memfd::take_collect_ring_inspections(), 0);
    assert!(r.poll_objects.get(id).is_none());
    MEMFD_CLEANUP_TRACE.with(|trace| assert_eq!(trace.borrow().as_ref().unwrap().closes, [77]));
}

#[test]
fn memfd_collection_skips_global_ring_scan_for_retained_or_missing_memory() {
    let mut counts = Vec::new();
    for mode in 0..3 {
        let (mut r, id, _) = collectible_memfd(0);
        let memory = r.poll_objects.memory_mut(id).unwrap();
        if mode == 0 { memory.maps.push(lookup_mapping(1, 0x10000)); }
        if mode == 1 {
            memory.sysv = Some(poll_objects::SysvSegment {
                scope: 1, key: 7, mode: 0o600, uid: 0, gid: 0, creator: 1, last_pid: 1,
                created: 0, attached: 0, detached: 0, removed: false,
            });
        }
        for _ in 1..poll_objects::OBJECT_LIMIT {
            r.poll_objects.insert(poll_objects::Object::Counter(poll_objects::EventCounter {
                value: 0, semaphore: false, edge_registered: false, nonblocking: false,
            })).unwrap();
        }
        memfd::take_collect_ring_inspections();
        for _ in 0..64 { memfd::collect(&mut r, if mode == 2 { Word::MAX } else { id }); }
        counts.push(memfd::take_collect_ring_inspections());
        assert!(r.poll_objects.get(id).is_some());
        let memory = r.poll_objects.memory_mut(id).unwrap();
        assert_eq!(memory.maps.len(), usize::from(mode == 0));
        assert_eq!(memory.sysv.as_ref().map(|s| s.removed), (mode == 1).then_some(false));
        MEMFD_CLEANUP_TRACE.with(|trace| {
            let trace = trace.borrow(); let trace = trace.as_ref().unwrap();
            assert!(trace.releases.is_empty() && trace.unmaps.is_empty() && trace.closes.is_empty());
        });
    }
    println!("memfd collect ring inspections mapped/live-sysv/missing x64: {counts:?}");
    assert_eq!(counts, [0, 0, 0]);
}

#[test]
fn memfd_collection_keeps_ring_pins_after_mapping_and_sysv_guards_clear() {
    for sqes in [false, true] {
        let (mut r, id, _) = collectible_memfd(0);
        let memory = r.poll_objects.memory_mut(id).unwrap();
        memory.maps.push(lookup_mapping(1, 0x10000));
        memory.sysv = Some(poll_objects::SysvSegment {
            scope: 1, key: 7, mode: 0o600, uid: 0, gid: 0, creator: 1, last_pid: 1,
            created: 0, attached: 0, detached: 0, removed: false,
        });
        let ring = r.poll_objects.insert(poll_objects::Object::Ring(poll_objects::IoUring {
            memory: if sqes { Word::MAX } else { id }, sqes: if sqes { id } else { Word::MAX },
            entries: 1, cq_entries: 1, cq_offset: 0, ring_bytes: 4096, sqe_bytes: 4096,
            array: false, head: 0, tail: 0, cancel_next: false, overflow: alloc::collections::VecDeque::new(),
        })).unwrap();
        memfd::collect(&mut r, id);
        r.poll_objects.memory_mut(id).unwrap().maps.clear();
        memfd::collect(&mut r, id); // Live SysV segment still retains it.
        r.poll_objects.memory_mut(id).unwrap().sysv.as_mut().unwrap().removed = true;
        memfd::collect(&mut r, id); // Ring memory/SQE pin now retains it.
        assert!(r.poll_objects.get(id).is_some());
        MEMFD_CLEANUP_TRACE.with(|trace| assert!(trace.borrow().as_ref().unwrap().closes.is_empty()));
        let pin = r.poll_objects.ring_mut(ring).unwrap();
        pin.memory = Word::MAX; pin.sqes = Word::MAX;
        memfd::collect(&mut r, id);
        assert!(r.poll_objects.get(id).is_none());
        assert!(r.poll_objects.ring_mut(ring).is_some());
        MEMFD_CLEANUP_TRACE.with(|trace| assert_eq!(trace.borrow().as_ref().unwrap().closes, [77]));
    }
}

#[test]
fn memfd_collection_allocation_and_release_order() {
    let mut counts = Vec::new();
    for pages in [0, 1, 8, 128, 1024] {
        let (mut r, id, addresses) = collectible_memfd(pages);
        // The historical counter name also covers this isolated collector scope.
        FUTEX_ALLOCATIONS.with(|count| count.set(Some(0)));
        memfd::collect(&mut r, id);
        counts.push(FUTEX_ALLOCATIONS.with(|count| count.replace(None).unwrap()));
        assert!(r.poll_objects.get(id).is_none());
        MEMFD_CLEANUP_TRACE.with(|trace| {
            let trace = trace.borrow(); let trace = trace.as_ref().unwrap();
            assert_eq!(trace.releases, addresses);
            assert_eq!(trace.unmaps, (0..pages).map(|i| (77, i * 3 * LINUX_PAGE_SIZE)).collect::<Vec<_>>());
            assert_eq!(trace.closes, [77]);
        });
        OWNED.with(|owned| assert!(addresses.iter().all(|a| !owned.borrow().contains_key(a))));
    }
    println!("memfd collector allocation counts: {counts:?}");
    assert_eq!(counts, [0; 5]);
}

#[test]
fn native_owned_collection_batches_acknowledgements_without_allocating_or_copying_payload() {
    let mut counts = Vec::new();
    for pages in [0usize, 1, 2, 17, 18, 128, 1024] {
        let (mut r, id, addresses) = collectible_memfd(pages);
        r.poll_objects.memory_mut(id).unwrap().backing = None;
        FUTEX_ALLOCATIONS.with(|count| count.set(Some(0)));
        memfd::collect(&mut r, id);
        counts.push(FUTEX_ALLOCATIONS.with(|count| count.replace(None).unwrap()));
        assert!(r.poll_objects.get(id).is_none());
        let expected = if option_env!("NANAMI_MEMFD_PAGE_RETIRE") == Some("0") { 0 }
            else { pages.div_ceil(OS_PAGE_VIEW_VECTOR_MAX) };
        assert_eq!(MEMFD_RETIRE_VECTORS.with(|calls| calls.get()), expected);
        MEMFD_CLEANUP_TRACE.with_borrow(|trace| {
            let trace = trace.as_ref().unwrap();
            assert_eq!(trace.releases, addresses);
            assert!(trace.unmaps.is_empty() && trace.closes.is_empty());
        });
        OWNED.with_borrow(|owned| assert!(addresses.iter().all(|address| !owned.contains_key(address))));
    }
    assert_eq!(counts, [0; 7]);
}

#[test]
fn native_owned_partial_ack_retries_only_failed_and_unattempted_owners() {
    if option_env!("NANAMI_MEMFD_PAGE_RETIRE") == Some("0") { return; }
    for failed in 0..17 {
        let (mut r, id, addresses) = collectible_memfd(37);
        r.poll_objects.memory_mut(id).unwrap().backing = None;
        MEMFD_CLEANUP_TRACE.with_borrow_mut(|trace| trace.as_mut().unwrap().fail_release = Some(addresses[failed]));
        memfd::collect(&mut r, id);
        let memory = r.poll_objects.memory_mut(id).unwrap();
        assert!(!memory.retirement_uncertain);
        let retained: Vec<_> = memory.pages.get_mut().iter().map(|(&i, &a)| (i, a)).collect();
        let expected: Vec<_> = core::iter::once(failed).chain(17..37).map(|i| (i * 3, addresses[i])).collect();
        assert_eq!(retained, expected);
        assert_eq!(MEMFD_RETIRE_VECTORS.with(|calls| calls.get()), 1);
        MEMFD_CLEANUP_TRACE.with_borrow_mut(|trace| trace.as_mut().unwrap().fail_release = None);
        memfd::collect(&mut r, id);
        assert!(r.poll_objects.get(id).is_none());
        assert_eq!(MEMFD_RETIRE_VECTORS.with(|calls| calls.get()), 3);
        MEMFD_CLEANUP_TRACE.with_borrow(|trace| {
            let releases = &trace.as_ref().unwrap().releases;
            assert_eq!(&releases[..17], &addresses[..17]);
            assert_eq!(&releases[17..], expected.iter().map(|&(_, a)| a).collect::<Vec<_>>());
        });
    }
}

#[test]
fn unacknowledged_owned_release_never_replays_a_recycled_virtual_address() {
    if option_env!("NANAMI_MEMFD_PAGE_RETIRE") == Some("0") { return; }
    for pages in [1, 17] {
        for after in 0..=pages {
            let (mut r, id, addresses) = collectible_memfd(pages);
            r.poll_objects.memory_mut(id).unwrap().backing = None;
            MEMFD_RETIRE_LOST_AFTER.with(|at| at.set(Some(after)));
            memfd::collect(&mut r, id);
            let memory = r.poll_objects.memory_mut(id).unwrap();
            assert!(memory.retirement_uncertain);
            assert_eq!(memory.pages.get_mut().len(), pages);
            // Model Alpha recycling an already-released VA to another owner.
            let replacement = request_memory_create(LINUX_PAGE_SIZE).unwrap();
            let fresh = OWNED.with_borrow(|owned| owned[&replacement].clone());
            if after != 0 { OWNED.with_borrow_mut(|owned| { owned.insert(addresses[0], fresh.clone()); }); }
            MEMFD_RETIRE_LOST_AFTER.with(|at| at.set(None));
            for _ in 0..3 { memfd::collect(&mut r, id); }
            assert_eq!(MEMFD_RETIRE_VECTORS.with(|calls| calls.get()), 1);
            if after != 0 {
                OWNED.with_borrow(|owned| assert!(std::rc::Rc::ptr_eq(&owned[&addresses[0]], &fresh)));
            }
            assert!(r.poll_objects.memory_mut(id).unwrap().retirement_uncertain);
        }
    }
}

#[test]
fn malformed_owned_ack_and_legacy_zero_sentinels_do_not_guess_retirement() {
    if option_env!("NANAMI_MEMFD_PAGE_RETIRE") == Some("0") { return; }
    let (mut r, id, _) = collectible_memfd(17);
    r.poll_objects.memory_mut(id).unwrap().backing = None;
    MEMFD_RETIRE_BAD_MASK.with(|bad| bad.set(true));
    memfd::collect(&mut r, id);
    assert!(r.poll_objects.memory_mut(id).unwrap().retirement_uncertain);
    MEMFD_RETIRE_BAD_MASK.with(|bad| bad.set(false));
    memfd::collect(&mut r, id);
    assert_eq!(MEMFD_RETIRE_VECTORS.with(|calls| calls.get()), 1);

    let (mut r, id, addresses) = collectible_memfd(4);
    request_mapping_release(addresses[1], LINUX_PAGE_SIZE).unwrap();
    r.poll_objects.memory_mut(id).unwrap().backing = None;
    r.poll_objects.memory_mut(id).unwrap().pages.get_mut().insert(3, 0);
    MEMFD_CLEANUP_TRACE.with_borrow_mut(|trace| trace.as_mut().unwrap().releases.clear());
    memfd::collect(&mut r, id);
    assert!(r.poll_objects.get(id).is_none());
    assert_eq!(MEMFD_RETIRE_VECTORS.with(|calls| calls.get()), 1);
    MEMFD_CLEANUP_TRACE.with_borrow(|trace| assert_eq!(trace.as_ref().unwrap().releases,
        [addresses[0], addresses[2], addresses[3]]));
}

#[test]
fn memfd_collection_retries_local_release_lease_release_and_close() {
    let (mut r, id, a) = collectible_memfd(3);
    let pages = |r: &Runtime| match r.poll_objects.get(id).unwrap() {
        poll_objects::Object::Memory(memory) => memory.pages.borrow().iter().map(|(&i, &a)| (i, a)).collect::<Vec<_>>(),
        _ => panic!(),
    };
    MEMFD_CLEANUP_TRACE.with(|t| t.borrow_mut().as_mut().unwrap().fail_release = Some(a[1]));
    memfd::collect(&mut r, id);
    assert_eq!(pages(&r), [(3, a[1]), (6, a[2])]);
    OWNED.with(|o| { let o = o.borrow(); assert!(!o.contains_key(&a[0])); assert!(o.contains_key(&a[1]) && o.contains_key(&a[2])); });
    MEMFD_CLEANUP_TRACE.with(|t| { let mut t = t.borrow_mut(); let t = t.as_mut().unwrap(); t.fail_release = None; t.fail_unmap = Some(3 * LINUX_PAGE_SIZE); });
    memfd::collect(&mut r, id);
    assert_eq!(pages(&r), [(3, 0), (6, a[2])]);
    OWNED.with(|o| { let o = o.borrow(); assert!(!o.contains_key(&a[1])); assert!(o.contains_key(&a[2])); });
    MEMFD_CLEANUP_TRACE.with(|t| { let mut t = t.borrow_mut(); let t = t.as_mut().unwrap(); t.fail_unmap = None; t.fail_close = true; });
    memfd::collect(&mut r, id);
    assert!(pages(&r).is_empty());
    MEMFD_CLEANUP_TRACE.with(|t| t.borrow_mut().as_mut().unwrap().fail_close = false);
    memfd::collect(&mut r, id);
    assert!(r.poll_objects.get(id).is_none());
    MEMFD_CLEANUP_TRACE.with(|t| {
        let t = t.borrow(); let t = t.as_ref().unwrap();
        assert_eq!(t.releases, [a[0], a[1], a[1], a[2]]);
        assert_eq!(t.unmaps, [(77, 0), (77, 3 * LINUX_PAGE_SIZE), (77, 3 * LINUX_PAGE_SIZE), (77, 6 * LINUX_PAGE_SIZE)]);
        assert_eq!(t.closes, [77, 77]);
    });
}

#[test]
fn a_read_only_shared_memfd_mapping_still_prevents_a_new_write_seal() {
    let mut r = runtime();
    let fd = memfd::create(&mut r, 1, c"sealed".as_ptr() as Word, 2).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    memfd::truncate(&mut r, file, 4096).unwrap();
    let base = memfd::map(&mut r, 1, 0, 4096, 1, 1, file, 0).unwrap();
    assert_eq!(memfd::seals(&mut r, file, Some(8)), Err(EBUSY));
    sys_munmap(&mut r, 1, base, 4096).unwrap();
    memfd::seals(&mut r, file, Some(8)).unwrap();
    let base = memfd::map(&mut r, 1, 0, 4096, 1, 1, file, 0).unwrap();
    assert_eq!(memfd::seals(&mut r, file, Some(8)), Ok(0));
    assert_eq!(memfd::protect(&r, 1, base, 4096, 3), Err(EACCES));
}

fn shared_file_fixture() -> (Runtime, Word, Word) {
    ALIASES.with_borrow_mut(|aliases| aliases.clear());
    let mut r = runtime();
    FILE_PAGE_READS.with(|reads| *reads.borrow_mut() = Some(Vec::new()));
    let size = 128 * 1024 * 1024;
    let base = memfd::map_shared_file(&mut r, 1, 0, size, 1, 1,
        LinuxFile { kind: LinuxFileKind::Posix, posix_fd: 3, ..LinuxFile::EMPTY },
        size, 0).unwrap();
    let id = memfd::mapping_at(&r, 1, base).unwrap().0;
    assert!(r.poll_objects.memory_mut(id).unwrap().pages.get_mut().is_empty());
    FILE_PAGE_READS.with(|reads| assert!(reads.borrow().as_ref().unwrap().is_empty()));
    (r, id, base)
}

fn check_first_shared_file_read(r: &Runtime, address: Word) {
    // Only x86_64 decodes a not-present user read (fault code 4).
    // Checked copy-in must acquire the page on other architectures and
    // reuse the existing lease if the CPU fault already supplied it.
    let cpu_repaired = memfd::materialize_file_fault(r, 1, address, 4);
    assert_eq!(cpu_repaired, cfg!(target_arch = "x86_64"));
    assert_eq!(memfd::prepare_read(r, 1, address, 1), Ok(!cpu_repaired));
}

#[test]
fn shared_file_remap_rechecks_growth_before_first_fault_and_preserves_eof() {
    let mut r = runtime();
    FILE_PAGE_READS.with(|reads| *reads.borrow_mut() = Some(Vec::new()));
    let page = LINUX_PAGE_SIZE;
    let file = LinuxFile { kind: LinuxFileKind::Posix, posix_fd: 3, ..LinuxFile::EMPTY };
    let base = memfd::map_shared_file(&mut r, 1, 0, page, 1, 1, file, 2 * page, page).unwrap();
    // Two growths before the first page lease, as in Chromium's SQLite pager.
    REMAP_FILE_SIZE.set(Some(2 * page + 36));
    let first = memfd::remap(&mut r, 1, base, page, 2 * page, LINUX_MREMAP_MAYMOVE, 0, 1)
        .unwrap().unwrap();
    assert!(!memfd::bus_fault(&r, 1, first + page + 35));
    assert!(!memfd::bus_fault(&r, 1, first + 2 * page - 1));
    REMAP_FILE_SIZE.set(Some(4 * page));
    let next = memfd::remap(&mut r, 1, first, 2 * page, 4 * page, LINUX_MREMAP_MAYMOVE, 0, 1)
        .unwrap().unwrap();
    FILE_PAGE_READS.with(|reads| assert!(reads.borrow().as_ref().unwrap().is_empty()));
    assert!(!memfd::bus_fault(&r, 1, next + 2 * page));
    assert!(memfd::bus_fault(&r, 1, next + 3 * page));
    check_first_shared_file_read(&r, next + 2 * page);
    assert!(!memfd::materialize_file_fault(&r, 1, next + 3 * page, 4));
    assert_eq!(memfd::prepare_read(&r, 1, next + 3 * page, 1), Err(EFAULT));
    FILE_PAGE_READS.with(|reads| assert_eq!(reads.borrow().as_ref().unwrap(), &[3 * page]));
    sys_munmap(&mut r, 1, next, 4 * page).unwrap();
}

#[test]
fn shared_file_remap_stat_failure_keeps_the_source_mapping() {
    let (mut r, id, base) = shared_file_fixture();
    let old = 128 * 1024 * 1024;
    REMAP_FILE_SIZE.set(None);
    assert_eq!(memfd::remap(&mut r, 1, base, old, old + LINUX_PAGE_SIZE,
        LINUX_MREMAP_MAYMOVE, 0, 1), Err(EIO));
    assert_eq!(memfd::mapping_at(&r, 1, base).unwrap().0, id);
    check_first_shared_file_read(&r, base + old - 1);
    sys_munmap(&mut r, 1, base, old).unwrap();
}

#[test]
fn shared_file_maps_large_dsos_without_loading_unused_pages() {
    let (mut r, id, base) = shared_file_fixture();
    let last = 128 * 1024 * 1024 - LINUX_PAGE_SIZE;
    assert_eq!(memfd::prepare_read(&r, 1, base + 5, 20), Ok(true));
    assert_eq!(memfd::prepare_read(&r, 1, base + last, 1), Ok(true));
    assert_eq!(memfd::prepare_read(&r, 1, base, 40), Ok(false));
    FILE_PAGE_READS.with(|reads| assert_eq!(reads.borrow().as_ref().unwrap(), &[0, last]));
    assert_eq!(r.poll_objects.memory_mut(id).unwrap().resident.get_mut().len(), 2);
    let source = *r.poll_objects.memory_mut(id).unwrap().pages.get_mut().get(&0).unwrap();
    unsafe { *(source as *mut u8) = 91; }
    assert_eq!(unsafe { *(alias_pointer(1, base, 1).unwrap() as *const u8) }, 91);
    assert!(!memfd::materialize_file_fault(&r, 1, base, 7));
    assert_eq!(memfd::protect(&r, 1, base, 128 * 1024 * 1024, 3), Err(EACCES));
    memfd::unmap(&mut r, 1, base, 128 * 1024 * 1024).unwrap();
    assert!(r.poll_objects.get(id).is_none());
    ALIASES.with_borrow(|aliases| assert!(aliases.is_empty()));
    assert!(!OWNED.with_borrow(|owned| owned.contains_key(&source)));
}

#[test]
fn shared_file_protects_holes_and_forks_only_resident_aliases() {
    let (mut r, id, base) = shared_file_fixture();
    assert_eq!(memfd::protect(&r, 1, base, LINUX_PAGE_SIZE, 0), Ok(()));
    assert!(r.protect_mapping(1, base, LINUX_PAGE_SIZE, 0));
    assert_eq!(memfd::prepare_read(&r, 1, base, 1), Err(EFAULT));
    assert!(r.protect_mapping(1, base, LINUX_PAGE_SIZE, 1));
    assert_eq!(memfd::prepare_read(&r, 1, base, 1), Ok(true));
    r.managed[1].pid = 2;
    assert!(r.add_mapping(2, base, 128 * 1024 * 1024, 1));
    // Alpha's child copy contains only the parent's resident page.
    request_process_map_anonymous_at(2, base, LINUX_PAGE_SIZE).unwrap();
    memfd::inherit(&mut r, 1, 2).unwrap();
    assert_eq!(r.poll_objects.memory_mut(id).unwrap().resident.get_mut().len(), 2);
    assert_eq!(memfd::prepare_read(&r, 2, base + 8 * LINUX_PAGE_SIZE, 1), Ok(true));
    assert!(alias_pointer(1, base + 8 * LINUX_PAGE_SIZE, 1).is_none());
    FILE_PAGE_READS.with(|reads| assert_eq!(reads.borrow().as_ref().unwrap(), &[0, 8 * LINUX_PAGE_SIZE]));
    memfd::unmap(&mut r, 1, base, 128 * 1024 * 1024).unwrap();
    assert!(r.poll_objects.get(id).is_some());
    memfd::unmap(&mut r, 2, base, 128 * 1024 * 1024).unwrap();
    assert!(r.poll_objects.get(id).is_none());
}

#[test]
fn shared_file_failed_page_protection_rolls_back_before_retry() {
    let (mut r, id, base) = shared_file_fixture();
    PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (None, true));
    assert_eq!(memfd::prepare_read(&r, 1, base, 1), Err(EIO));
    assert!(alias_pointer(1, base, 1).is_none());
    assert!(r.poll_objects.memory_mut(id).unwrap().resident.get_mut().is_empty());
    PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (None, false));
    assert_eq!(memfd::prepare_read(&r, 1, base, 1), Ok(true));
    FILE_PAGE_READS.with(|reads| assert_eq!(reads.borrow().as_ref().unwrap(), &[0]));
    memfd::unmap(&mut r, 1, base, 128 * 1024 * 1024).unwrap();
    assert!(r.poll_objects.get(id).is_none());
}

#[test]
fn shared_file_double_failure_does_not_resume_a_writable_alias() {
    let (mut r, id, base) = shared_file_fixture();
    r.managed[0].vm_group = 7;
    r.managed[1].pid = 2;
    r.managed[1].vm_group = 7;
    KILLED_FILE_VMS.with(|killed| killed.borrow_mut().clear());
    SPARSE_RELEASE_TRACE.with(|trace| *trace.borrow_mut() = Some((Vec::new(), Some(1))));
    PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (None, true));
    assert_eq!(memfd::prepare_read(&r, 1, base, 1), Err(EIO));
    KILLED_FILE_VMS.with(|killed| assert_eq!(*killed.borrow(), [1, 2]));
    assert_eq!(r.poll_objects.memory_mut(id).unwrap().resident.get_mut().len(), 1);
    SPARSE_RELEASE_TRACE.with(|trace| *trace.borrow_mut() = None);
    PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (None, false));
    memfd::unmap(&mut r, 1, base, 128 * 1024 * 1024).unwrap();
    assert!(r.poll_objects.get(id).is_none());
}

#[test]
fn memory_fallocate_reserves_zero_pages_and_honors_size_cursor_and_grow_seals() {
    let mut r = runtime();
    let fd = memfd::create(&mut r, 1, c"allocation".as_ptr() as Word, 2).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    memfd::allocate(&mut r, file, 4096, 8192, true).unwrap();
    assert_eq!(memfd::size(&r, file), Ok(0));
    let address = memfd::page(&mut r, file.resource, 1).unwrap();
    assert!(unsafe { core::slice::from_raw_parts(address as *const u8, 4096) }.iter().all(|byte| *byte == 0));
    memfd::allocate(&mut r, file, 4096, 8192, false).unwrap();
    assert_eq!(memfd::size(&r, file), Ok(8192));
    assert_eq!(memfd::page(&mut r, file.resource, 1), Ok(address));
    memfd::seals(&mut r, file, Some(8)).unwrap();
    assert_eq!(memfd::allocate(&mut r, file, 0, 4096, true), Ok(0));
    memfd::seals(&mut r, file, Some(4)).unwrap();
    assert_eq!(memfd::allocate(&mut r, file, 8192, 12288, true), Err(EPERM));
    assert_eq!(memfd::allocate(&mut r, file, 8192, 12288, false), Err(EPERM));
}

#[test]
fn memory_fallocate_batches_independent_pages_and_does_not_replace_resident_pages() {
    let mut r = runtime();
    let fd = memfd::create(&mut r, 1, c"batched-allocation".as_ptr() as Word, 0).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    let existing = memfd::page(&r, file.resource, 3).unwrap();
    unsafe { *(existing as *mut u8) = 0x39; }

    r.memfd_batch.borrow_mut().0 = Ok(true);
    let pages = nanami_uapi::os::OS_MEMORY_PAGES_MAX;
    let bytes = (pages + 5) * LINUX_PAGE_SIZE;
    assert_eq!(memfd::allocate(&mut r, file, 0, bytes, false), Ok(0));
    assert_eq!(memfd::size(&r, file), Ok(bytes));
    assert_eq!(&r.memfd_batch.borrow().1[..], &[pages - 1, 5]);
    let mut distinct = std::collections::BTreeSet::new();
    for index in 0..pages + 5 {
        let address = memfd::page(&r, file.resource, index).unwrap();
        assert!(distinct.insert(address));
        if index == 3 {
            assert_eq!(address, existing);
            assert_eq!(unsafe { *(address as *const u8) }, 0x39);
        } else {
            assert_eq!(unsafe { *(address as *const u8) }, 0);
        }
    }
}

#[test]
fn uncertain_memory_batch_failure_does_not_retry_scalar_creation() {
    let mut r = runtime();
    let fd = memfd::create(&mut r, 1, c"failed-allocation".as_ptr() as Word, 0).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    r.memfd_batch.borrow_mut().0 = Err(RequestError::Transport);
    assert_eq!(memfd::allocate(&mut r, file, 0, 3 * LINUX_PAGE_SIZE, false), Err(EIO));
    assert_eq!(&r.memfd_batch.borrow().1[..], &[3]);
    assert_eq!(memfd::size(&r, file), Ok(0));
    assert!(r.poll_objects.memory_mut(file.resource).unwrap().pages.get_mut().is_empty());
}

#[test]
fn futex_shared_alias_keys_wake_the_waiter_not_just_the_same_virtual_address() {
    let mut r = runtime();
    r.managed[1].pid = 2;
    r.managed[1].pcb = 102;
    let fd = memfd::create(&mut r, 1, c"futex".as_ptr() as Word, 0).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    memfd::truncate(&mut r, file, 4096).unwrap();
    let first = memfd::map(&mut r, 1, 0, 4096, 3, 1, file, 0).unwrap();
    let second = memfd::map(&mut r, 2, 0x80010000, 4096, 3, 1 | LINUX_MAP_FIXED, file, 0).unwrap();
    write_guest_u32(&mut r, 1, first, 42).unwrap();
    let wait = LinuxSyscallContext {
        number: SYS_FUTEX,
        args: [first, 0, 41, 0, 0, 0],
    };
    assert_eq!(
        futex::dispatch(&mut r, 1, wait),
        EmulationAction::Return(-(EAGAIN as isize))
    );
    let wait = LinuxSyscallContext {
        args: [first, 0, 42, 0, 0, 0],
        ..wait
    };
    assert_eq!(futex::dispatch(&mut r, 1, wait), EmulationAction::Park);
    let wake = LinuxSyscallContext {
        number: SYS_FUTEX,
        args: [second, 1 | 128, 1, 0, 0, 0],
    };
    assert_eq!(futex::dispatch(&mut r, 2, wake), EmulationAction::Return(0));
    assert!(r.managed[0].signal_waiting);
    let wake = LinuxSyscallContext {
        args: [second, 1, 1, 0, 0, 0],
        ..wake
    };
    assert_eq!(futex::dispatch(&mut r, 2, wake), EmulationAction::Return(1));
    assert!(!r.managed[0].signal_waiting);
    RETURNS.with(|returns| assert_eq!(*returns.borrow(), [(101, 0)]));
}

#[test]
fn anonymous_futex_wakes_use_the_matching_domain_and_signed_linux_limit() {
    for flag in [0, 128] {
        for (count, expected) in [(0, 1), (Word::MAX, 1), (1 << 32 | 1, 1), (2, 2)] {
            let mut r = runtime();
            r.managed = (1..=3).map(|pid| Process {
                pid, pcb: 100 + pid, vm_group: 1, ..Process::default()
            }).collect();
            let word = 42u32;
            let address = &word as *const _ as Word;
            let wait = LinuxSyscallContext { number: SYS_FUTEX, args: [address, flag, 42, 0, 0, 0] };
            for pid in [1, 2] {
                assert_eq!(futex::dispatch(&mut r, pid, wait), EmulationAction::Park);
            }
            let other = LinuxSyscallContext { args: [address, 1 | (flag ^ 128), 2, 0, 0, 0], ..wait };
            assert_eq!(futex::dispatch(&mut r, 3, other), EmulationAction::Return(0));
            assert_eq!(r.tasks.waiters().count(), 2);
            let wake = LinuxSyscallContext { args: [address, 1 | flag, count, 0, 0, 0], ..wait };
            assert_eq!(futex::dispatch(&mut r, 3, wake), EmulationAction::Return(expected));
            assert_eq!(r.tasks.waiters().count(), 2 - expected as usize);
            assert_eq!(r.futex_handoff, (flag == 128 && expected == 1).then_some((3, 1)));
            let rest = LinuxSyscallContext { args: [address, 10 | flag, 0, 0, 0, 1], ..wait };
            assert_eq!(futex::dispatch(&mut r, 3, rest), EmulationAction::Return(2 - expected));
            assert!(r.tasks.waiters().next().is_none());
            assert_eq!(futex::dispatch(&mut r, 3, wake), EmulationAction::Return(0));
        }
    }
}

#[test]
fn futex_deadline_ignores_untimed_completed_stale_and_nonfutex_waits() {
    let mut r = runtime();
    r.managed = (1..=64).map(|pid| Process {
        pid, signal_waiting: true,
        signal_context: LinuxSyscallContext { number: SYS_FUTEX, args: [0; 6] },
        ..Process::default()
    }).collect();
    for pid in 1..=64 {
        r.tasks.replace_wait(pid, Some(task_sync::FutexWait {
            timeout_errno: ETIMEDOUT,
            key: task_sync::FutexKey { queue: task_sync::WaitQueue::Address, scope: 1, address: pid * 4096, domain: task_sync::FutexDomain::Private },
            bitset: u32::MAX, deadline: None, result: None,
        })).unwrap();
    }
    FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.set(0));
    assert_eq!(futex::next_deadline(&r), None);
    let untimed = FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.replace(0));
    for (pid, deadline) in [(2, 110), (3, 90), (4, 80), (5, 70), (6, 60)] {
        let wait = r.tasks.get(pid).unwrap().wait().unwrap();
        r.tasks.replace_wait(pid, Some(task_sync::FutexWait { deadline: Some(deadline), ..wait })).unwrap();
    }
    r.managed[2].exited = true;
    r.managed[3].signal_context.number = SYS_READ;
    r.managed[4].signal_waiting = false;
    let wait = r.tasks.get(6).unwrap().wait().unwrap();
    r.tasks.replace_wait(6, Some(task_sync::FutexWait { result: Some(0), ..wait })).unwrap();
    r.tasks.replace_wait(99, Some(task_sync::FutexWait {
        timeout_errno: ETIMEDOUT,
        key: task_sync::FutexKey { queue: task_sync::WaitQueue::Address, scope: 1, address: 0, domain: task_sync::FutexDomain::Private },
        bitset: 1, deadline: Some(50), result: None,
    })).unwrap();
    // Only pid 2 is both timed and currently blocked in this syscall.
    assert_eq!(futex::next_deadline(&r), Some(110));
    let mixed = FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.replace(0));
    println!("FUTEX-DEADLINE-GATE process-lookups untimed={untimed} mixed={mixed}");
    let wait = r.tasks.get(2).unwrap().wait().unwrap();
    r.tasks.replace_wait(2, Some(task_sync::FutexWait { deadline: Some(Word::MAX), ..wait })).unwrap();
    assert_eq!(futex::next_deadline(&r), Some(Word::MAX));
    let wait = r.tasks.get(2).unwrap().wait().unwrap();
    r.tasks.replace_wait(2, Some(task_sync::FutexWait { result: Some(-(ETIMEDOUT as isize)), ..wait })).unwrap();
    assert_eq!(futex::next_deadline(&r), None);
}

#[test]
fn futex_pump_reuses_walk_slots_when_clearing_stale_waiters() {
    for rows in [1usize, 2, 8, 64] {
        let mut r = runtime();
        for index in 0..rows {
            let pid = index + 100;
            let task = r.tasks.ensure(pid).unwrap();
            task.clear_tid = pid * 8;
            task.robust_list = pid * 16;
            r.tasks.replace_wait(pid, Some(task_sync::FutexWait {
                timeout_errno: ETIMEDOUT,
                key: task_sync::FutexKey { queue: task_sync::WaitQueue::Address, scope: pid, address: pid * 4096, domain: task_sync::FutexDomain::Private },
                bitset: u32::MAX, deadline: None, result: None,
            })).unwrap();
        }
        r.tasks.take_pid_checks();
        futex::pump(&mut r);
        let checks = r.tasks.take_pid_checks();
        for index in 0..rows {
            let pid = index + 100;
            let task = r.tasks.get(pid).unwrap();
            assert!(task.wait().is_none());
            assert_eq!((task.clear_tid, task.robust_list), (pid * 8, pid * 16));
        }
        RETURNS.with(|values| assert!(values.borrow().is_empty()));
        println!("FUTEX-TASK-SLOT rows={rows} pid-checks={checks}");
        assert_eq!(checks, rows);
    }
}

#[test]
fn futex_pump_and_wake_keep_wait_state_without_temporary_allocations() {
    fn allocations<T>(operation: impl FnOnce() -> T) -> (T, usize) {
        FUTEX_ALLOCATIONS.with(|count| count.set(Some(0)));
        let result = operation();
        let count = FUTEX_ALLOCATIONS.with(|count| count.replace(None).unwrap());
        (result, count)
    }
    let mut r = runtime();
    r.managed[1].pid = 2;
    r.managed[1].pcb = 202;
    r.managed[1].vm_group = 1;
    r.arms.reserve(16);
    RETURNS.with(|values| values.borrow_mut().reserve(16));
    let value = 42u32;
    let context = LinuxSyscallContext { number: SYS_FUTEX,
        args: [&value as *const _ as Word, 128, 42, 0, 0, 0] };
    let stale = r.tasks.ensure(99).unwrap();
    stale.clear_tid = 1234;
    r.tasks.replace_wait(99, Some(task_sync::FutexWait {
        timeout_errno: ETIMEDOUT,
        key: task_sync::FutexKey { queue: task_sync::WaitQueue::Address, scope: 1, address: &value as *const _ as Word, domain: task_sync::FutexDomain::Private },
        bitset: u32::MAX, deadline: None, result: None,
    })).unwrap();
    assert_eq!(futex::dispatch(&mut r, 1, context), EmulationAction::Park);
    let (_, pump) = allocations(|| futex::pump(&mut r));
    assert!(r.tasks.get(99).unwrap().wait().is_none());
    assert_eq!(r.tasks.get(99).unwrap().clear_tid, 1234);
    assert!(r.managed[0].signal_waiting);
    let wake = LinuxSyscallContext { number: SYS_FUTEX,
        args: [context.args[0] + 4, 1 | 128, 0, 0, 0, 0] };
    let (result, zero) = allocations(|| futex::dispatch(&mut r, 2, wake));
    assert_eq!(result, EmulationAction::Return(0));
    assert!(r.managed[0].signal_waiting);
    let wake = LinuxSyscallContext { args: [context.args[0], wake.args[1], 1, 0, 0, 0], ..wake };
    let (result, woken) = allocations(|| futex::dispatch(&mut r, 2, wake));
    assert_eq!(result, EmulationAction::Return(1));
    assert!(!r.managed[0].signal_waiting);
    assert!(r.tasks.get(1).unwrap().wait().is_none());
    RETURNS.with(|values| assert_eq!(*values.borrow(), [(101, 0)]));
    assert_eq!(futex::dispatch(&mut r, 1, context), EmulationAction::Park);
    r.managed[0].signals_mut().stopped = true;
    let (result, stopped) = allocations(|| futex::dispatch(&mut r, 2, wake));
    assert_eq!(result, EmulationAction::Return(1));
    assert_eq!(r.tasks.get(1).unwrap().wait().unwrap().result, Some(0));
    assert!(r.managed[0].signal_waiting);
    RETURNS.with(|values| assert_eq!(values.borrow().len(), 1));
    r.managed[0].signals_mut().stopped = false;
    let (_, continued) = allocations(|| futex::pump(&mut r));
    assert!(!r.managed[0].signal_waiting);
    assert!(r.tasks.get(1).unwrap().wait().is_none());
    RETURNS.with(|values| assert_eq!(*values.borrow(), [(101, 0), (101, 0)]));
    println!("FUTEX-WAITER-CURSOR pump={pump} wake-zero={zero} wake={woken} stopped-wake={stopped} continue={continued}");
    assert_eq!([pump, zero, woken, stopped, continued], [0; 5]);
}

#[test]
fn futex_timeout_and_exit_clear_tid_use_real_wait_queue() {
    let mut r = runtime();
    let value = 7u32;
    let timeout = [0usize, 1_000_000];
    let context = LinuxSyscallContext {
        number: SYS_FUTEX,
        args: [
            &value as *const _ as Word,
            128,
            7,
            timeout.as_ptr() as Word,
            0,
            0,
        ],
    };
    assert_eq!(futex::dispatch(&mut r, 1, context), EmulationAction::Park);
    assert_eq!(futex::next_deadline(&r), Some(101));
    r.monotonic_ticks = 101;
    futex::pump(&mut r);
    assert!(!r.managed[0].signal_waiting);
    RETURNS.with(|returns| assert_eq!(*returns.borrow(), [(101, -(ETIMEDOUT as isize))]));
    let mut tid = 1u32;
    assert_eq!(futex::set_tid(&mut r, 1, &mut tid as *mut _ as Word), Ok(1));
    futex::exit(&mut r, 1);
    assert_eq!(tid, 0);
    assert!(r.tasks.get(1).is_none());
}

#[test]
fn untimed_futex_registration_and_noop_or_untimed_wake_preserve_other_deadlines() {
    let mut r = runtime();
    r.managed[1].pid = 2;
    r.managed[1].vm_group = 1;
    r.poll_objects.insert(poll_objects::Object::Timer(poll_objects::Timer {
        clock: 1, deadline: Some(250), interval: 0, expirations: 0, nonblocking: false,
    })).unwrap();
    arm_clock_timer(&mut r).unwrap();
    let word = 42u32;
    let wait = LinuxSyscallContext { number: SYS_FUTEX,
        args: [&word as *const _ as Word, 128, 42, 0, 0, 0] };
    assert_eq!(futex::dispatch(&mut r, 1, wait), EmulationAction::Park);
    let wake = LinuxSyscallContext { number: SYS_FUTEX,
        args: [wait.args[0] + 4, 129, 0, 0, 0, 0] };
    assert_eq!(futex::dispatch(&mut r, 2, wake), EmulationAction::Return(0));
    assert!(r.managed[0].signal_waiting);
    let wake = LinuxSyscallContext { args: [wait.args[0], 129, 1, 0, 0, 0], ..wake };
    assert_eq!(futex::dispatch(&mut r, 2, wake), EmulationAction::Return(1));
    assert!(!r.managed[0].signal_waiting);
    assert_eq!(r.arms, [Some(250)]);
    assert_eq!(r.clock_deadline, Some(250));
}

fn futex_waiters_for_wake(deadline: impl Fn(Word) -> Option<Word>) -> Runtime {
    let mut r = runtime();
    let wait = LinuxSyscallContext { number: SYS_FUTEX, args: [0; 6] };
    r.managed = (1..=65).map(|pid| Process {
        pid, pcb: 100 + pid, vm_group: 1, signal_waiting: pid != 65,
        signal_context: wait, ..Process::default()
    }).collect();
    for pid in 1..=64 {
        r.tasks.replace_wait(pid, Some(task_sync::FutexWait {
            key: task_sync::FutexKey {
                queue: task_sync::WaitQueue::Address, scope: 1, address: pid * 4096, domain: task_sync::FutexDomain::Private,
            },
            bitset: 1, timeout_errno: ETIMEDOUT, deadline: deadline(pid), result: None,
        })).unwrap();
    }
    r
}

#[test]
fn single_futex_wake_removes_the_selected_wait_once() {
    for pid in [1, 32, 64] {
        for end in [None, Some(100), Some(125), Some(150)] {
            let mut r = futex_waiters_for_wake(|row| if row == pid { end } else { None });
            r.monotonic_ticks = 100;
            r.clock_deadline = Some(125);
            let wake = LinuxSyscallContext { number: SYS_FUTEX, args: [pid * 4096, 129, 1, 0, 0, 0] };
            r.tasks.take_pid_checks();
            assert_eq!(futex::dispatch(&mut r, 65, wake), EmulationAction::Return(1));
            assert_eq!(r.tasks.take_pid_checks(), 1);
            assert!(r.tasks.get(pid).unwrap().wait().is_none());
            assert_eq!(r.tasks.waiters().count(), 63);
            assert_eq!(r.futex_handoff, Some((65, pid)));
            RETURNS.with(|values| assert_eq!(*values.borrow(), [(100 + pid, 0)]));
            if end.is_some_and(|deadline| deadline <= 125) {
                assert_eq!(r.arms, [None]);
            } else {
                assert!(r.arms.is_empty());
            }
        }
    }
}

#[test]
fn single_futex_wake_merges_other_groups_before_and_after_the_target() {
    let mut r = futex_waiters_for_wake(|pid| (pid == 64).then_some(100));
    r.clock_deadline = Some(100);
    let first = r.tasks.get(1).unwrap().wait().unwrap();
    for pid in 66..=130 {
        r.managed.push(Process {
            pid, pcb: 100 + pid, vm_group: 1, signal_waiting: true,
            signal_context: LinuxSyscallContext { number: SYS_FUTEX, args: [0; 6] },
            ..Process::default()
        });
        let wait = task_sync::FutexWait {
            key: task_sync::FutexKey { address: pid * 4096, ..first.key },
            deadline: (pid == 66).then_some(100), result: (pid == 130).then_some(7), ..first
        };
        r.tasks.replace_wait(pid, Some(wait)).unwrap();
    }
    let wake = LinuxSyscallContext { number: SYS_FUTEX, args: [66 * 4096, 129, 1, 0, 0, 0] };
    assert_eq!(futex::dispatch(&mut r, 65, wake), EmulationAction::Return(1));
    RETURNS.with(|values| assert_eq!(*values.borrow(), [
        (164, -(ETIMEDOUT as isize)), (166, 0), (230, 7),
    ]));
    assert_eq!(r.tasks.waiters().count(), 126);
    assert_eq!(r.arms, [None]);
}

#[test]
fn single_condition_wake_leaves_the_remaining_waiter_flag_intact() {
    let mut r = futex_waiters_for_wake(|_| None);
    let mut flag = 1u32;
    let address = &mut flag as *mut _ as Word;
    let first = r.tasks.get(1).unwrap().wait().unwrap();
    let key = task_sync::FutexKey { queue: task_sync::WaitQueue::Condition, address, ..first.key };
    for pid in 1..=2 {
        r.managed[pid - 1].signal_context.args[0] = address;
        let wait = task_sync::FutexWait { key, deadline: Some(99 + pid), ..first };
        r.tasks.replace_wait(pid, Some(wait)).unwrap();
    }
    r.clock_deadline = Some(100);
    futex::wake_waiters(&mut r, key, 1).unwrap();
    assert_eq!(flag, 1);
    assert_eq!(r.futex_handoff, None);
    assert_eq!(r.arms, [Some(101)]);
    r.monotonic_ticks = 101;
    futex::pump_deadlines(&mut r);
    assert_eq!(flag, 0);
    RETURNS.with(|values| assert_eq!(*values.borrow(), [(101, 0), (102, -(ETIMEDOUT as isize))]));
}

#[test]
fn wake_filters_hash_collisions_without_reordering_other_groups() {
    let mut r = futex_waiters_for_wake(|_| None);
    let first = r.tasks.get(1).unwrap().wait().unwrap();
    // A non-matching word in the same bucket must not consume the limit.
    let alias = task_sync::FutexKey { address: 4096 + (1 << 24), ..first.key };
    r.tasks.replace_wait(1, Some(task_sync::FutexWait { key: alias, ..first })).unwrap();
    r.tasks.replace_wait(2, Some(task_sync::FutexWait { bitset: 2, ..first })).unwrap();
    r.tasks.replace_wait(3, Some(first)).unwrap();
    r.tasks.replace_wait(64, Some(first)).unwrap();
    let wake = LinuxSyscallContext { number: SYS_FUTEX, args: [4096, 10 | 128, 1, 0, 0, 1] };
    assert_eq!(futex::dispatch(&mut r, 65, wake), EmulationAction::Return(1));
    RETURNS.with(|returns| assert_eq!(*returns.borrow(), [(103, 0)]));
    assert_eq!(futex::dispatch(&mut r, 65, wake), EmulationAction::Return(1));
    RETURNS.with(|returns| assert_eq!(*returns.borrow(), [(103, 0), (164, 0)]));
    assert_eq!(futex::dispatch(&mut r, 65, wake), EmulationAction::Return(0));
    assert!(r.tasks.get(1).unwrap().wait().is_some());
    assert!(r.tasks.get(2).unwrap().wait().is_some());
    assert!(r.arms.is_empty());
}

#[test]
fn an_earlier_alarm_covers_each_group_only_until_its_first_deadline() {
    let mut r = futex_waiters_for_wake(|pid| Some(400 + pid));
    let rows = |r: &Runtime, through| r.tasks
        .candidates(task_sync::WaitSet::Completions { through })
        .map(|(pid, _)| pid).collect::<Vec<_>>();
    let first = r.tasks.get(1).unwrap().wait().unwrap();
    let second = r.tasks.get(2).unwrap().wait().unwrap();
    assert!(rows(&r, 400).is_empty());
    assert_eq!(rows(&r, 401), [1]);
    let equal = task_sync::FutexWait { deadline: first.deadline, ..second };
    r.tasks.replace_wait(2, Some(equal)).unwrap();
    assert_eq!(rows(&r, 401), [1, 2]);
    r.tasks.replace_wait(1, None).unwrap();
    assert_eq!(rows(&r, 401), [2]);
    r.tasks.replace_wait(2, Some(task_sync::FutexWait { result: Some(0), ..equal })).unwrap();
    assert_eq!(rows(&r, 402), [2]);
    assert_eq!(rows(&r, 403), [2, 3]);
    assert_eq!(rows(&r, 404).len(), 63);
    r.tasks.replace_wait(1, Some(task_sync::FutexWait { deadline: Some(0), ..first })).unwrap();
    assert_eq!(rows(&r, 0), [1, 2]);
    r.tasks.remove(1);
    assert_eq!(rows(&r, 402), [2]);
}

#[test]
#[ignore = "measure futex wake misses with parked threads"]
fn futex_wake_miss_benchmark() {
    for (n, timed) in [8, 64, 256, 1024].into_iter().flat_map(|n| [(n, false), (n, true)]) {
        let mut r = runtime();
        r.clock_deadline = timed.then_some(101);
        let wait = LinuxSyscallContext { number: SYS_FUTEX, args: [0; 6] };
        r.managed = (1..=n).map(|pid| Process {
            pid, pcb: pid + 100, vm_group: 1, signal_waiting: pid != 1,
            signal_context: wait, ..Process::default()
        }).collect();
        for pid in 2..=n {
            r.tasks.replace_wait(pid, Some(task_sync::FutexWait {
                key: task_sync::FutexKey {
                    queue: task_sync::WaitQueue::Address, scope: 1, address: pid * 4096,
                    domain: task_sync::FutexDomain::Private,
                },
                bitset: u32::MAX, timeout_errno: ETIMEDOUT,
                deadline: (timed && pid % 4 == 0).then_some(200 + pid), result: None,
            })).unwrap();
        }
        const TRIALS: u128 = 20_000;
        let start = std::time::Instant::now();
        for i in 0..TRIALS as Word {
            let address = (i + n + 1) * 4096;
            let wake = LinuxSyscallContext { args: [address, 1 | 128, 1, 0, 0, 0], ..wait };
            let result = futex::dispatch(std::hint::black_box(&mut r), 1, wake);
            assert_eq!(result, EmulationAction::Return(0));
        }
        println!("futex wake miss tasks={n} timed={timed} ns={}", start.elapsed().as_nanos() / TRIALS);
        assert_eq!(r.tasks.waiters().count(), n - 1);
        assert!(r.arms.is_empty());
    }
}

#[test]
#[ignore = "host timing for repeated waits by existing tasks"]
fn futex_registration_benchmark() {
    use std::{hint::black_box, time::Instant};
    for count in [4, 64, 256, 1024] {
        let mut tasks = task_sync::Tasks::new();
        let wait = task_sync::FutexWait {
            key: task_sync::FutexKey {
                queue: task_sync::WaitQueue::Address, scope: 1, address: 4096, domain: task_sync::FutexDomain::Private,
            },
            bitset: 1, timeout_errno: ETIMEDOUT, deadline: None, result: None,
        };
        for pid in 1..=count {
            tasks.ensure(pid).unwrap().robust_list = pid;
        }
        for _ in 0..2 {
            for pid in 1..=count {
                tasks.replace_wait(pid, Some(wait)).unwrap();
            }
        }
        let samples = 131072;
        let start = Instant::now();
        for i in 0..samples {
            let pid = black_box((i * 107) % count + 1);
            black_box(tasks.replace_wait(pid, Some(wait)).unwrap());
        }
        println!("futex registrations tasks={count} ns={:.2}", start.elapsed().as_nanos() as f64 / samples as f64);
    }
}

#[test]
fn first_live_futex_deadline_does_not_resolve_every_waiter() {
    let mut r = futex_waiters_for_wake(|pid| Some(500 - pid));
    FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.set(0));
    assert_eq!(futex::next_deadline(&r), Some(436));
    assert_eq!(FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.get()), 1);

    // Interrupted, exited and repurposed signal slots can keep a stale
    // Task.wait. They must not obscure a later live deadline.
    r.managed[63].signal_waiting = false;
    r.managed[62].exited = true;
    r.managed[61].signal_context.number = 0;
    assert_eq!(futex::next_deadline(&r), Some(439));
    r.managed[63].signal_waiting = true;
    assert_eq!(futex::next_deadline(&r), Some(436));
    for p in &mut r.managed { p.signal_waiting = false; }
    assert_eq!(futex::next_deadline(&r), None);
}

#[test]
fn interrupted_futex_deadline_does_not_hide_a_tie_in_another_group() {
    let mut r = futex_waiters_for_wake(|pid| Some(400 + pid));
    let first = r.tasks.get(1).unwrap().wait();
    r.tasks.replace_wait(65, first).unwrap();
    r.managed[64].signal_waiting = true;
    r.managed[0].signal_waiting = false;
    assert_eq!(futex::next_deadline(&r), Some(401));
    r.managed[64].signal_waiting = false;
    assert_eq!(futex::next_deadline(&r), Some(402));
    r.tasks.remove(1);
    r.managed[64].signal_waiting = true;
    assert_eq!(futex::next_deadline(&r), Some(401));
}

#[test]
fn timer_ticks_only_check_due_or_completed_futex_waiters() {
    let mut r = futex_waiters_for_wake(|pid| match pid {
        3 => Some(100),
        4..=32 => Some(200),
        _ => None,
    });
    let ready = r.tasks.get(57).unwrap().wait().unwrap();
    r.tasks.replace_wait(57, Some(task_sync::FutexWait { result: Some(0), ..ready })).unwrap();
    FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.set(0));
    futex::pump_deadlines(&mut r);
    RETURNS.with(|returns| assert_eq!(*returns.borrow(), [(103, -(ETIMEDOUT as isize)), (157, 0)]));
    let lookups = FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.get());
    assert!(lookups <= 8, "{lookups} process lookups for two completions");
    assert_eq!(r.tasks.waiters().count(), 62);

    // Neither a future timeout in the same mask nor an untimed task
    // needs a process lookup on the following empty clock tick.
    FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.set(0));
    r.monotonic_ticks = 199;
    futex::pump_deadlines(&mut r);
    assert_eq!(FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.get()), 0);
    r.monotonic_ticks = 200;
    futex::pump_deadlines(&mut r);
    assert_eq!(r.tasks.waiters().count(), 33);
    assert_eq!(futex::next_deadline(&r), None);
    RETURNS.with(|returns| assert_eq!(returns.borrow().len(), 31));
}

#[test]
fn unrelated_untimed_futex_wakes_skip_task_lookups_but_drain_stopped_results() {
    let mut r = futex_waiters_for_wake(|_| None);
    let wake = LinuxSyscallContext { number: SYS_FUTEX, args: [4096, 10 | 128, 1, 0, 0, 2] };
    FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.set(0));
    assert_eq!(futex::dispatch(&mut r, 65, wake), EmulationAction::Return(0));
    // The caller's VM group is the only required process lookup.
    assert_eq!(FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.get()), 1);
    assert!(r.arms.is_empty());
    assert_eq!(r.tasks.waiters().count(), 64);

    // A wake on another key must still deliver pending results on resume.
    let wait = r.tasks.get(57).unwrap().wait().unwrap();
    r.tasks.replace_wait(57, Some(task_sync::FutexWait { result: Some(0), ..wait })).unwrap();
    assert_eq!(futex::dispatch(&mut r, 65, wake), EmulationAction::Return(0));
    assert_eq!(r.tasks.waiters().count(), 63);
    RETURNS.with(|returns| assert_eq!(*returns.borrow(), [(157, 0)]));
    let matching = LinuxSyscallContext { args: [4096, 10 | 128, 1, 0, 0, 1], ..wake };
    // A hit at the beginning must also skip the unrelated suffix.
    FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.set(0));
    assert_eq!(futex::dispatch(&mut r, 65, matching), EmulationAction::Return(1));
    let lookups = FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.get());
    assert!(lookups <= 5, "{lookups} lookups for a single wake");
    assert_eq!(r.tasks.waiters().count(), 62);
    // A hit at the end should not look up every earlier sleeping task.
    let last = LinuxSyscallContext { args: [64 * 4096, 10 | 128, 1, 0, 0, 1], ..wake };
    FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.set(0));
    assert_eq!(futex::dispatch(&mut r, 65, last), EmulationAction::Return(1));
    assert!(FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.get()) <= 5);
    assert_eq!(r.tasks.waiters().count(), 61);
    RETURNS.with(|returns| assert_eq!(*returns.borrow(), [(157, 0), (101, 0), (164, 0)]));
    assert!(r.arms.is_empty());

    // A deadline before the matching row must still be delivered in slot order.
    let wait = r.tasks.get(3).unwrap().wait().unwrap();
    r.tasks.replace_wait(3, Some(task_sync::FutexWait { deadline: Some(r.monotonic_ticks), ..wait })).unwrap();
    let later = LinuxSyscallContext { args: [63 * 4096, 10 | 128, 1, 0, 0, 1], ..wake };
    assert_eq!(futex::dispatch(&mut r, 65, later), EmulationAction::Return(1));
    assert_eq!(r.tasks.waiters().count(), 59);
    RETURNS.with(|returns| assert_eq!(&returns.borrow()[3..], &[(103, -(ETIMEDOUT as isize)), (163, 0)]));
    assert_eq!(r.arms, [None]);
}

#[test]
fn unrelated_futex_wakes_skip_waiters_covered_by_an_earlier_alarm() {
    let mut r = futex_waiters_for_wake(|pid| Some(200 + pid));
    r.clock_deadline = Some(101);
    // The intervening alarm covers both earlier and later queue slots.
    for (address, result) in [(0, 0), (4096, 1), (64 * 4096, 1)] {
        let wake = LinuxSyscallContext { number: SYS_FUTEX, args: [address, 129, 1, 0, 0, 0] };
        FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.set(0));
        assert_eq!(futex::dispatch(&mut r, 65, wake), EmulationAction::Return(result));
        let lookups = FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.get());
        assert!(lookups <= 5, "{lookups} lookups for a targeted wake");
    }
    assert!(r.arms.is_empty());
    // A full pass must still clean up stale waiters and deliver timeouts.
    r.managed[1].signal_waiting = false;
    r.monotonic_ticks = 203;
    futex::pump(&mut r);
    assert!(r.tasks.get(2).unwrap().wait().is_none());
    assert_eq!(futex::next_deadline(&r), Some(204));
    RETURNS.with(|returns| assert_eq!(*returns.borrow(), [(101, 0), (164, 0), (103, -(ETIMEDOUT as isize))]));
}

#[test]
fn futex_wake_after_an_elapsed_alarm_checks_due_ties_and_pending_results_only() {
    let mut r = futex_waiters_for_wake(|pid| Some(match pid {
        1 => 99,
        3 | 62 => 100,
        _ => 101,
    }));
    r.clock_deadline = Some(99);
    r.monotonic_ticks = 100;
    let ready = r.tasks.get(4).unwrap().wait().unwrap();
    r.tasks.replace_wait(4, Some(task_sync::FutexWait { result: Some(0), ..ready })).unwrap();
    let wake = LinuxSyscallContext { number: SYS_FUTEX, args: [2 * 4096, 129, 1, 0, 0, 0] };

    FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.set(0));
    assert_eq!(futex::dispatch(&mut r, 65, wake), EmulationAction::Return(1));
    let lookups = FUTEX_DEADLINE_PROCESS_LOOKUPS.with(|count| count.get());
    let timeout = -(ETIMEDOUT as isize);
    RETURNS.with(|returns| assert_eq!(*returns.borrow(), [
        (101, timeout), (102, 0), (103, timeout), (104, 0), (162, timeout),
    ]));
    assert_eq!(r.arms, [Some(101)]);
    assert_eq!(r.tasks.waiters().count(), 59);
    assert!(lookups < 20, "{lookups} lookups for five completions");
}

#[test]
fn futex_timer_work_skips_only_deadlines_covered_by_an_earlier_live_alarm() {
    for (armed, scans) in [(100, 2), (101, 0), (102, 2), (103, 2)] {
        let mut r = runtime();
        r.managed[1].pid = 2;
        r.managed[1].vm_group = 1;
        r.poll_objects.insert(poll_objects::Object::Timer(poll_objects::Timer {
            clock: 1, deadline: Some(armed), interval: 0, expirations: 0, nonblocking: false,
        })).unwrap();
        arm_clock_timer(&mut r).unwrap();
        let word = 42u32;
        let timeout = [0usize, 2_000_000];
        let wait = LinuxSyscallContext { number: SYS_FUTEX,
            args: [&word as *const _ as Word, 128, 42, timeout.as_ptr() as Word, 0, 0] };
        assert_eq!(futex::dispatch(&mut r, 1, wait), EmulationAction::Park);
        assert_eq!(futex::next_deadline(&r), Some(102));
        assert_eq!(r.clock_deadline, Some(armed.min(102)));
        let wake = LinuxSyscallContext { args: [wait.args[0], 129, 1, 0, 0, 0], ..wait };
        assert_eq!(futex::dispatch(&mut r, 2, wake), EmulationAction::Return(1));
        assert_eq!(r.clock_deadline, Some(armed));
        assert_eq!(r.arms.len(), scans + 1, "other alarm {armed}");
    }
}

#[test]
fn futex_rechecks_the_alarm_when_discarding_a_stale_timed_wait() {
    for replace in [false, true] {
        let mut r = runtime();
        r.managed[1].pid = 2;
        r.managed[1].vm_group = 1;
        let word = 42u32;
        let timeout = [0usize, 1_000_000];
        let wait = LinuxSyscallContext { number: SYS_FUTEX,
            args: [&word as *const _ as Word, 128, 42, timeout.as_ptr() as Word, 0, 0] };
        assert_eq!(futex::dispatch(&mut r, 1, wait), EmulationAction::Park);
        // A signal interrupted the old wait, but the task row still holds it.
        r.managed[0].signal_waiting = false;
        if replace {
            let next = LinuxSyscallContext { args: [wait.args[0], 128, 42, 0, 0, 0], ..wait };
            assert_eq!(futex::dispatch(&mut r, 1, next), EmulationAction::Park);
            assert!(r.managed[0].signal_waiting);
        } else {
            let other = LinuxSyscallContext { args: [wait.args[0] + 4, 129, 1, 0, 0, 0], ..wait };
            assert_eq!(futex::dispatch(&mut r, 2, other), EmulationAction::Return(0));
            assert!(r.tasks.get(1).unwrap().wait().is_none());
        }
        assert_eq!(r.arms, [Some(101), None]);
        assert_eq!(r.clock_deadline, None);
    }
}

#[test]
fn timed_futex_wake_cancels_deadlines_including_stopped_and_expired_other_keys() {
    for mode in 0..3 {
        let mut r = runtime();
        r.managed[1].pid = 2;
        r.managed[1].vm_group = 1;
        let word = 42u32;
        let timeout = [0usize, 1_000_000];
        let wait = LinuxSyscallContext { number: SYS_FUTEX,
            args: [&word as *const _ as Word, 128, 42, timeout.as_ptr() as Word, 0, 0] };
        assert_eq!(futex::dispatch(&mut r, 1, wait), EmulationAction::Park);
        assert_eq!(r.arms, [Some(101)]);
        let wake = LinuxSyscallContext { number: SYS_FUTEX,
            args: [wait.args[0] + 4, 129, 0, 0, 0, 0] };
        assert_eq!(futex::dispatch(&mut r, 2, wake), EmulationAction::Return(0));
        assert_eq!(r.arms, [Some(101)]);
        if mode == 1 { r.managed[0].signals_mut().stopped = true; }
        let count = if mode == 2 {
            r.monotonic_ticks = 101;
            0 // A zero-count wake still pumps an independently expired waiter.
        } else { 1 };
        let address = if mode == 2 { wake.args[0] } else { wait.args[0] };
        let wake = LinuxSyscallContext { args: [address, 129, count, 0, 0, 0], ..wake };
        assert_eq!(futex::dispatch(&mut r, 2, wake), EmulationAction::Return(count as isize));
        assert_eq!(r.arms, [Some(101), None]);
        assert_eq!(futex::next_deadline(&r), None);
        if mode == 1 {
            assert!(r.managed[0].signal_waiting);
            assert_eq!(r.tasks.get(1).unwrap().wait().unwrap().result, Some(0));
            r.managed[0].signals_mut().stopped = false;
            futex::pump(&mut r);
        }
        assert_eq!(r.futex_handoff, (mode == 0).then_some((2, 1)));
        assert!(!r.managed[0].signal_waiting);
    }
}

#[test]
fn timed_futex_alarm_failure_rolls_back_the_new_waiter() {
    let mut r = runtime();
    r.alarm_error = true;
    let word = 42u32;
    let timeout = [0usize, 1_000_000];
    let wait = LinuxSyscallContext { number: SYS_FUTEX,
        args: [&word as *const _ as Word, 128, 42, timeout.as_ptr() as Word, 0, 0] };
    assert_eq!(futex::dispatch(&mut r, 1, wait), EmulationAction::Return(-(EIO as isize)));
    assert!(r.tasks.get(1).unwrap().wait().is_none());
    assert!(!r.managed[0].signal_waiting);
}

#[test]
fn robust_mutex_owner_death_is_atomic_and_does_not_overwrite_other_owners() {
    let mut r = runtime();
    let mut head = [0usize; 3];
    let mut node = [head.as_mut_ptr() as Word, (1u32 | (1 << 31)) as Word];
    head[0] = node.as_mut_ptr() as Word;
    head[1] = 8;
    assert_eq!(
        futex::set_robust(&mut r, 1, head.as_mut_ptr() as Word, 23),
        Err(EINVAL)
    );
    assert_eq!(
        futex::set_robust(&mut r, 1, head.as_mut_ptr() as Word, 24),
        Ok(0)
    );
    let (mut pointer, mut length) = (0usize, 0usize);
    futex::get_robust(
        &mut r,
        1,
        0,
        &mut pointer as *mut _ as Word,
        &mut length as *mut _ as Word,
    )
    .unwrap();
    assert_eq!((pointer, length), (head.as_ptr() as Word, 24));
    futex::exit(&mut r, 1);
    assert_eq!(node[1], (1u32 << 30 | 1u32 << 31) as Word);
    node[1] = 2;
    futex::set_robust(&mut r, 1, head.as_mut_ptr() as Word, 24).unwrap();
    futex::exit(&mut r, 1);
    assert_eq!(node[1], 2);
}

#[test]
fn writable_file_mapping_requires_read_write_and_installs_all_copyout_aliases() {
    ALIASES.with_borrow_mut(|aliases| aliases.clear());
    let mut r = runtime();
    FILE_PAGE_READS.with(|reads| *reads.borrow_mut() = Some(Vec::new()));
    let mut file = LinuxFile { kind: LinuxFileKind::Posix, posix_fd: 3, ..LinuxFile::EMPTY };
    let size = 4096 + 17;
    assert_eq!(memfd::map_shared_file(&mut r, 1, 0, size, 3, 1, file, size, 0), Err(EACCES));
    file.resource = LINUX_O_RDWR;
    assert_eq!(memfd::map_shared_file(&mut r, 1, 0, size + 1, 3, 1, file, size, 0), Err(EOPNOTSUPP));
    let base = memfd::map_shared_file(&mut r, 1, 0, size, 3, 1, file, size, 0).unwrap();
    FILE_PAGE_READS.with(|reads| assert_eq!(reads.borrow().as_ref().unwrap(), &[0, 4096]));
    assert!(alias_pointer(1, base, 1).is_some());
    assert!(alias_pointer(1, base+4096, 1).is_some());
    sys_munmap(&mut r, 1, base, 8192).unwrap();
}

#[cfg(target_arch = "x86_64")]
#[test]
fn writable_file_pins_size_first_and_installs_only_touched_aliases() {
    ALIASES.with_borrow_mut(|aliases| aliases.clear());
    let mut r = runtime();
    FILE_PAGE_READS.with(|reads| *reads.borrow_mut() = Some(Vec::new()));
    let file = LinuxFile { kind: LinuxFileKind::Posix, resource: LINUX_O_RDWR,
        posix_fd: 3, ..LinuxFile::EMPTY };
    let size = 0x1400008;
    let base = memfd::map_shared_file(&mut r, 1, 0, size, 3, 1, file, size, 0).unwrap();
    FILE_PAGE_READS.with(|reads| assert_eq!(reads.borrow().as_ref().unwrap(), &[0]));
    assert!(alias_pointer(1, base, 1).is_none());
    assert!(!memfd::materialize_file_fault(&r, 1, base, 7));
    assert!(memfd::materialize_file_fault(&r, 1, base + size - 1, 6));
    assert_eq!(memfd::prepare_write(&r, 1, base + 4095, 2), Ok(true));
    assert_eq!(memfd::prepare_read(&r, 1, base + 4095, 2), Ok(false));
    FILE_PAGE_READS.with(|reads| assert_eq!(reads.borrow().as_ref().unwrap(), &[0, 0x1400000, 4096]));
    sys_munmap(&mut r, 1, base, 0x1401000).unwrap();
    ALIASES.with_borrow(|aliases| assert!(aliases.is_empty()));
}

#[test]
fn missing_write_fault_does_not_upgrade_read_only_file_grant() {
    let (mut r, _, base) = shared_file_fixture();
    assert!(!memfd::materialize_file_fault(&r, 1, base, 6));
    assert!(memfd::prepare_write(&r, 1, base, 1).is_err());
    FILE_PAGE_READS.with(|reads| assert!(reads.borrow().as_ref().unwrap().is_empty()));
    memfd::unmap(&mut r, 1, base, 128 * 1024 * 1024).unwrap();
}

#[path = "guest-record-transport.rs"]
mod guest_records;
use guest_records::*;

#[test]
fn unix_poll_placement_hint_excludes_timeouts_and_fires_once_per_task() {
    let mut task = PollLocality::new();
    for _ in 0..64 {
        assert!(!task.note(READY_UNIX_WRITE, false, 1));
        assert!(!task.note(READY_UNIX_READ, true, 1));
        assert!(!task.note(READY_UNIX_READ, false, 0));
        assert!(!task.note(READY_UNIX_READ, false, -4));
        assert!(!task.note(READY_UNIX_READ, false, 2));
    }
    for _ in 0..15 {
        assert!(!task.note(READY_UNIX_READ, false, 1));
    }
    assert!(task.note(READY_UNIX_READ, false, 1));
    for _ in 0..512 {
        assert!(!task.note(READY_UNIX_READ, false, 1));
    }
    assert!(!PollLocality::new().note(READY_UNIX_READ, false, 1));
}

#[path = "linux-dma-buf.rs"]
mod dma_buf_tests;

#[path = "linux-drm-sync.rs"]
mod drm_sync_tests;

const ENODEV: i32 = 19;
#[derive(Clone, Copy)]
struct TestSession {
    root_pid: Word,
    native_waiter: bool,
}
impl Runtime {
    fn client_memory(&self, pid: Word) -> Option<(Word, Word)> {
        (pid == 42).then_some((self.scratch.as_ptr() as usize, self.scratch.len()))
    }
}
thread_local! {
    static REJECT_GPU_PAGE: std::cell::Cell<Word> = const { std::cell::Cell::new(0) };
    static REVOKED_GPU_PAGE: std::cell::Cell<Word> = const { std::cell::Cell::new(0) };
}
fn request_process_mapping_release(pid: Word, address: Word, bytes: Word) -> Result<(), RequestError> {
    REVOKED_GPU_PAGE.set(address);
    assert_eq!((pid, bytes), (42, 4096));
    assert_ne!(address, 0);
    Ok(())
}
fn request_mapping_share(pid: Word, address: Word, bytes: Word) -> Result<Word, RequestError> {
    assert_eq!((pid, bytes), (42, 4096));
    if REJECT_GPU_PAGE.get() == address {
        return Err(RequestError::Transport);
    }
    Ok(address)
}
fn request_notification_port_copy(
    pid: Word,
    from: Word,
    to: Word,
    badge: Word,
) -> Result<(), RequestError> {
    if pid == 43 {
        assert_eq!((from, to, badge), (21, 14, nanami_uapi::gpu::venus::render::RING_EVENT));
        return gpu::TRACE.with_borrow(|trace| {
            assert!(trace.rings);
            if trace.deny_rings { Err(RequestError::Unsupported) } else { Ok(()) }
        });
    }
    assert_eq!((pid, from, to, badge), (42, 31, 16, 1));
    Ok(())
}
mod ipc {
    pub fn process_slot_descriptor(slot: usize) -> usize {
        slot
    }
    pub fn notification_notify(slot: usize) -> Result<(), super::RequestError> {
        if slot == 14 {
            return super::gpu::TRACE.with_borrow_mut(|trace| {
                assert!(trace.rings && !trace.deny_rings);
                trace.wakes += 1;
                if trace.fail_wake { Err(super::RequestError::Transport) } else { Ok(()) }
            });
        }
        assert_eq!(slot, 16);
        Ok(())
    }
}
fn ensure_graphics_session(_: &mut Runtime, _: Word) -> Result<Word, i32> {
    Ok(1)
}
fn ensure_render_session(_: &mut Runtime, pid: Word) -> Result<Word, i32> {
    // Each fixture PID represents a different process tree.
    Ok(pid)
}
fn graphics_session(r: &Runtime, _: Word) -> Result<TestSession, i32> {
    Ok(r.graphics[0])
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/virtgpu.rs"]
mod virtgpu;
#[path = "linux-virtgpu.rs"]
mod virtgpu_tests;

#[test]
fn blocking_vblank_only_resumes_on_its_deadline_and_reports_clock_at_wake() {
    let mut r = runtime();
    let mut reply = [0u8; 24];
    let context = LinuxSyscallContext {
        number: SYS_IOCTL,
        args: [4, drm_refresh::WAIT_VBLANK as Word, reply.as_mut_ptr() as Word, 0, 0, 0],
    };
    poll_wait::park_vblank(&mut r, 1, context, 117).unwrap();
    assert_eq!(r.clock_deadline, Some(117));
    r.monotonic_ticks = 116;
    wake_readiness_waiters(&mut r, READY_TIMER | READY_OBJECT);
    assert!(r.managed[0].readiness_wait.is_some());
    assert_eq!(reply, [0; 24]);
    r.monotonic_ticks = 135;
    wake_readiness_waiters(&mut r, READY_TIMER);
    assert!(r.managed[0].readiness_wait.is_none());
    RETURNS.with(|v| assert_eq!(&*v.borrow(), &[(101, 0)]));
    assert_eq!(u32::from_le_bytes(reply[4..8].try_into().unwrap()), 8);
    assert_eq!(u64::from_le_bytes(reply[16..24].try_into().unwrap()), 133333);
    r.alarm_error = true;
    r.clock_deadline = None;
    assert_eq!(poll_wait::park_vblank(&mut r, 1, context, 150), Err(EIO));
    assert!(r.managed[0].readiness_wait.is_none());
}

#[path = "linux-render.rs"]
mod gpu;
const PROCESS_SLOT_NOTIFICATION: Word = 21;
fn connect_service_by_name_with_pid(name: &str, slot: Word) -> Result<Word, RequestError> {
    assert_eq!((name, slot), (gpu::GPU_SERVICE, 39));
    Ok(43)
}
