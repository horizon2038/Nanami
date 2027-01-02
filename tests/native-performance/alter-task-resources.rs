//! Real suspended installer, FileTable and resource sharing; other services modeled.
#![allow(dead_code, private_interfaces)]
extern crate alloc;
extern crate self as nanami_runtime;
extern crate self as nanami_client;
use std::{alloc::{GlobalAlloc, Layout, System}, cell::Cell};
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/syscall_filters.rs"]
mod syscall_filters;
type Word = usize;
const ALTER_IMAGE_NAME_MAX: usize = 24;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/image_name.rs"]
mod image_name;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/vm_member_set.rs"]
mod vm_member_set;
use vm_member_set::VmMembers;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/fault_route.rs"]
mod fault_route;
use fault_route::FaultRoute;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/vm_members.rs"]
mod vm_members;

#[test]
fn executable_names_truncate_only_display_metadata_and_clear_old_suffixes() {
    let mut process = ManagedProcess::EMPTY;
    for bytes in [1, 15, 16, 23, 24, 25, 255, 4096] {
        let name: Vec<u8> = (0..bytes).map(|index| b'a' + (index % 26) as u8).collect();
        process.image_name.fill(0xff);
        process.comm.fill(0xff);
        assert!(process.set_image_name(&name));
        assert_eq!(process.image_name_len, bytes.min(24));
        assert_eq!(&process.image_name[..process.image_name_len], &name[..bytes.min(24)]);
        assert!(process.image_name[process.image_name_len..].iter().all(|byte| *byte == 0));
        assert_eq!(&process.comm[..bytes.min(15)], &name[..bytes.min(15)]);
        assert!(process.comm[bytes.min(15)..].iter().all(|byte| *byte == 0));
    }
    let previous = (process.image_name, process.image_name_len, process.comm);
    assert!(!process.set_image_name(b""));
    assert_eq!((process.image_name, process.image_name_len, process.comm), previous);
    assert!(process.set_image_name(b"sh"));
    assert_eq!(process.image_name_len, 2);
    assert_eq!(&process.image_name[..2], b"sh");
    assert!(process.image_name[2..].iter().all(|byte| *byte == 0));
}
const LINUX_CWD_MAX: usize = 128;
const LINUX_TERMINAL_LINE_MAX: usize = 256;
const LINUX_FD_MAX: usize = 65_536;
const LINUX_FD_DEFAULT: usize = 1024;
mod abi { pub const ALTER_PATH_MAX: usize = 256; pub const SLOT_TIMER_SERVICE: usize = 31; }
mod vfs { pub use nanami_uapi::vfs::PathCredentials; }
#[path = "../../nanami/servers/apps/alter/shared/src/common/context.rs"]
mod context;
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum LinuxFileKind { Empty, Terminal, Posix }
#[derive(Clone, Copy)]
pub struct LinuxFile {
    kind: LinuxFileKind, posix_fd: Word, flags: Word,
    local_port: u16, peer_port: u16, peer_ip: u32, offset: Word, resource: Word,
}
impl LinuxFile {
    fn is_open(self) -> bool { self.kind != LinuxFileKind::Empty }
    const EMPTY: Self = Self { kind: LinuxFileKind::Empty, posix_fd: 0, flags: 0,
        local_port: 0, peer_port: 0, peer_ip: 0, offset: 0, resource: 0 };
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/file_table.rs"]
mod file_table;
use file_table::FileTable;
#[derive(Clone, Copy)]
struct MappingTable { address: usize, fail: bool }
impl MappingTable {
    const EMPTY: Self = Self { address: 0, fail: false };
    fn ensure(&mut self) -> bool { if self.fail { false } else { self.address = 1; true } }
    fn release(&mut self) { self.address = 0; }
}
#[derive(Clone, Copy)]
struct ProcessJobControl { session: Word, group: Word, controlling_terminal: Word, executed: bool }
impl ProcessJobControl {
    const EMPTY: Self = Self { session: 0, group: 0, controlling_terminal: 0, executed: false };
}
#[derive(Clone, Copy)]
struct FramebufferSize;
impl FramebufferSize { const DEFAULT: Self = Self; }
#[derive(Clone, Copy)]
struct LinuxSyscallContext;
impl LinuxSyscallContext { const EMPTY: Self = Self; }
#[derive(Clone, Copy)]
enum OsPersonality { Linux }
mod readiness { #[derive(Clone, Copy)] pub struct ReadinessWait; }
mod cpu_time {
    #[derive(Clone, Copy)]
    pub struct ThreadTime;
    impl ThreadTime { pub const EMPTY: Self = Self; }
}
thread_local! {
    static TRACK: Cell<bool> = const { Cell::new(false) };
    static COUNTS: Cell<(usize, usize, usize, usize)> = const { Cell::new((0,0,0,0)) };
    static CLOCK_CALLS: Cell<usize> = const { Cell::new(0) };
}
struct Allocator;
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        TRACK.with(|t| if t.get() { COUNTS.with(|c| {
            let (a,b,d,e) = c.get(); c.set((a+1,b+layout.size(),d,e));
        }); });
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        TRACK.with(|t| if t.get() { COUNTS.with(|c| {
            let (a,b,d,e) = c.get(); c.set((a,b,d+1,e+layout.size()));
        }); });
        System.dealloc(pointer, layout)
    }
}
#[global_allocator] static ALLOCATOR: Allocator = Allocator;
fn measured(f: impl FnOnce()) -> (usize,usize,usize,usize) {
    COUNTS.with(|c| c.set((0,0,0,0))); TRACK.with(|t| t.set(true));
    f(); TRACK.with(|t| t.set(false)); COUNTS.with(Cell::get)
}
pub mod registry { pub fn connect_timer_service(_: usize) -> Result<(), ()> { Ok(()) } }
pub mod ipc { pub fn process_slot_descriptor(slot: usize) -> usize { slot + 100 } }
pub mod timer {
    #[derive(Default)]
    pub struct MonotonicReader {
        pub local: Option<(usize, usize)>,
    }
    impl MonotonicReader {
        pub fn sample_query(&mut self, port: usize) -> Result<(usize, usize), ()> {
            if let Some(sample) = self.local {
                return Ok(sample);
            }
            timer_service_monotonic_ticks(port)
        }
    }
    pub fn timer_service_monotonic_ticks(_: usize) -> Result<(usize,usize), ()> {
        super::CLOCK_CALLS.with(|c| c.set(c.get()+1)); Ok((1234,1000))
    }
}
#[derive(Clone, Copy)]
pub struct ManagedProcess {
    pub pid: Word,
    pub tgid: Word,
    pub vm_group: Word,
    pub vm_members: VmMembers,
    pub dumpable: bool,
    pub vm_private_shared: bool,
    pub vm_writable_private_shared: bool,
    pub fs_group: Word,
    pub umask: Word,
    pub nofile: [Word; 2],
    pub data_limit: [Word; 2],
    pub core_limit: [Word; 2],
    pub mode: nanami_uapi::alter::ExecutionMode,
    pub parent_pid: Word,
    pub child_subreaper: bool,
    pub orphaned: bool,
    pub children_may_exist: bool,
    // Linux per-task flag. Every clone starts with it clear, including CLONE_THREAD.
    pub reset_on_fork: bool,
    // Guest argv table survives fork; exec replaces it. No copied command-line buffer.
    pub argument_bounds: [Word; 2],
    // Linux USER_HZ (100), measured from the timer service's monotonic epoch.
    pub started_at: Word,
    pub cpu_time: cpu_time::ThreadTime,
    pub cpu_mask: Word,
    pub job: ProcessJobControl,
    pub owner_pid: Word,
    pub rootfs: context::RootfsContext,
    pub pcb: Word,
    pub program_break: Word,
    pub mapped_break: Word,
    pub fs_base: Word,
    pub terminal_id: Word,
    pub trace_enabled: bool,
    pub diagnostics_enabled: bool,
    pub graphics_enabled: bool,
    pub render_only: bool,
    pub window_cursor: bool,
    pub framebuffer_size: FramebufferSize,
    pub graphics_session: Word,
    pub exited: bool,
    pub exit_status: Word,
    // Owned by Runtime. ManagedProcess copies only borrow this lazy signal state.
    pub signal_state: Word,
    pub signal_waiting: bool,
    pub signal_wait_target: Word,
    pub signal_context: LinuxSyscallContext,
    pub last_syscall: Word,
    pub last_syscall_return: isize,
    pub personality: OsPersonality,
    pub image_name: [u8; ALTER_IMAGE_NAME_MAX],
    pub image_name_len: usize,
    /// Linux task name, independent of the executable used by fork/exec.
    pub comm: [u8; 16],
    pub no_new_privs: bool,
    pub keep_capabilities: bool,
    pub cwd: [u8; LINUX_CWD_MAX],
    pub cwd_len: usize,
    pub files: FileTable,
    pub terminal_line: [u8; LINUX_TERMINAL_LINE_MAX],
    pub terminal_line_read: usize,
    pub terminal_line_len: usize,
    pub terminal_line_ready: bool,
    pub terminal_canonical: bool,
    pub terminal_echo: bool,
    pub terminal_termios: Option<[u8; 36]>,
    pub terminal_read_waiting: bool,
    pub terminal_read_buffer: Word,
    pub terminal_read_len: Word,
    pub terminal_read_context: LinuxSyscallContext,
    pub network_waiting: bool,
    pub network_wait_context: LinuxSyscallContext,
    pub device_read_waiting: bool,
    pub device_read_fd: Word,
    pub device_read_buffer: Word,
    pub device_read_len: Word,
    pub device_read_context: LinuxSyscallContext,
    pub sleep_waiting: bool,
    pub mmap_waiting: bool,
    pub file_io_waiting: bool,
    pub sleep_deadline: Word,
    pub sleep_context: LinuxSyscallContext,
    pub readiness_wait: Option<readiness::ReadinessWait>,
    pub mappings: MappingTable,
}

impl ManagedProcess {
    pub const EMPTY: Self = Self {
        pid: 0,
        tgid: 0,
        vm_group: 0,
        vm_members: VmMembers::EMPTY,
        dumpable: false,
        vm_private_shared: false,
        vm_writable_private_shared: false,
        fs_group: 0,
        umask: 0o022,
        nofile: [LINUX_FD_DEFAULT, LINUX_FD_MAX],
        data_limit: [Word::MAX; 2],
        core_limit: [0, Word::MAX],
        mode: nanami_uapi::alter::ExecutionMode::Isolated,
        parent_pid: 0,
        child_subreaper: false,
        orphaned: false,
        children_may_exist: false,
        reset_on_fork: false,
        argument_bounds: [0; 2],
        started_at: 0,
        cpu_time: cpu_time::ThreadTime::EMPTY,
        cpu_mask: 0,
        job: ProcessJobControl::EMPTY,
        owner_pid: 0,
        rootfs: context::RootfsContext::DEFAULT,
        pcb: 0,
        program_break: 0,
        mapped_break: 0,
        fs_base: 0,
        terminal_id: 0,
        trace_enabled: false,
        diagnostics_enabled: false,
        graphics_enabled: false,
        render_only: false,
        window_cursor: false,
        framebuffer_size: FramebufferSize::DEFAULT,
        graphics_session: 0,
        exited: false,
        exit_status: 0,
        signal_state: 0,
        signal_waiting: false,
        signal_wait_target: 0,
        signal_context: LinuxSyscallContext::EMPTY,
        last_syscall: 0,
        last_syscall_return: 0,
        personality: OsPersonality::Linux,
        image_name: [0; ALTER_IMAGE_NAME_MAX],
        image_name_len: 0,
        comm: [0; 16],
        no_new_privs: false,
        keep_capabilities: false,
        cwd: [0; LINUX_CWD_MAX],
        cwd_len: 0,
        files: FileTable::EMPTY,
        terminal_line: [0; LINUX_TERMINAL_LINE_MAX],
        terminal_line_read: 0,
        terminal_line_len: 0,
        terminal_line_ready: false,
        terminal_canonical: true,
        terminal_echo: true,
        terminal_termios: None,
        terminal_read_waiting: false,
        terminal_read_buffer: 0,
        terminal_read_len: 0,
        terminal_read_context: LinuxSyscallContext::EMPTY,
        network_waiting: false,
        network_wait_context: LinuxSyscallContext::EMPTY,
        device_read_waiting: false,
        device_read_fd: 0,
        device_read_buffer: 0,
        device_read_len: 0,
        device_read_context: LinuxSyscallContext::EMPTY,
        sleep_waiting: false,
        mmap_waiting: false,
        file_io_waiting: false,
        sleep_deadline: 0,
        sleep_context: LinuxSyscallContext::EMPTY,
        readiness_wait: None,
        mappings: MappingTable::EMPTY,
    };
}


struct Runtime { fault_routes: [core::cell::Cell<FaultRoute>; 16], syscall_filters: syscall_filters::Filters, managed: [ManagedProcess;16], timer_port: Word, clock_reader: timer::MonotonicReader }
impl Runtime {
    fn new() -> Self { Self { fault_routes: [const { core::cell::Cell::new(FaultRoute::Central) }; 16], syscall_filters: syscall_filters::Filters::new(), managed: [ManagedProcess::EMPTY;16], timer_port: 0, clock_reader: Default::default() } }
    fn managed_process(&self, pid: Word) -> Option<&ManagedProcess> {
        self.managed.iter().find(|p| pid != 0 && p.pid == pid)
    }
    fn managed_process_mut(&mut self, pid: Word) -> Option<&mut ManagedProcess> {
        self.managed.iter_mut().find(|p| pid != 0 && p.pid == pid)
    }
    fn managed_slot(&self, pid: Word) -> Option<usize> {
        self.managed.iter().position(|p| pid != 0 && p.pid == pid)
    }
    // Job-control dependency is modeled; its production implementation does
    // not inspect or mutate descriptors during installation.
    fn initialize_job_control(&mut self, pid: Word, parent: Word) {
        let job = self.managed_process(parent).map_or(ProcessJobControl::EMPTY, |p| p.job);
        self.managed_process_mut(pid).unwrap().job = job;
    }
    // Model only the unchanged last-record release rule from remove_process.
    fn remove(&mut self, pid: Word) {
        let index = self.managed.iter().position(|p| p.pid == pid).unwrap();
        let files = self.managed[index].files;
        if !self.managed.iter().any(|p| p.pid != pid && p.files.same_storage(files)) {
            self.managed[index].files.release();
        }
        self.forget_vm_member(index);
        self.managed[index] = ManagedProcess::EMPTY;
    }
}
fn root_cwd() -> [u8;LINUX_CWD_MAX] { let mut a=[0;LINUX_CWD_MAX]; a[0]=b'/'; a }
fn default_files(terminal: Word) -> [LinuxFile;16] {
    let mut files = [LinuxFile::EMPTY;16];
    if terminal != 0 { for f in &mut files[..3] { f.kind = LinuxFileKind::Terminal; } }
    files
}
mod bridge {
    use super::*;
    mod install { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../nanami/servers/apps/alter/shared/src/common/state/process_install.rs")); }
    mod groups { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../nanami/servers/apps/alter/shared/src/common/state/task_groups.rs")); }
}
fn parent(r: &mut Runtime) {
    assert!(r.install_managed_process(1,9,11,7,b"parent"));
    let p = r.managed_process_mut(1).unwrap();
    p.files[9] = LinuxFile { kind:LinuxFileKind::Posix,posix_fd:123,..LinuxFile::EMPTY };
    p.umask=0o077; p.comm=*b"parent-name\0\0\0\0\0"; p.no_new_privs=true; p.keep_capabilities=true;
    p.argument_bounds=[0x7710, 0x7720];
    p.terminal_canonical=false; p.terminal_echo=false; p.terminal_termios=Some([0x72;36]);
    p.program_break=0x9000; p.mapped_break=0xa000; p.vm_private_shared=true;
    p.vm_writable_private_shared=true;
}

#[test]
fn installed_children_copy_the_creating_threads_cpu_set_independently_of_shared_files() {
    let mut r = Runtime::new();
    parent(&mut r);
    r.managed_process_mut(1).unwrap().cpu_mask = 0b1101;
    assert!(r.install_managed_child_process(2, 1, 9, 12, 7, b"child"));
    assert_eq!(r.managed_process(2).unwrap().cpu_mask, 0b1101);
    r.managed_process_mut(2).unwrap().tgid = 1;
    r.managed_process_mut(2).unwrap().cpu_mask = 0b0100;
    assert!(r.install_managed_child_task(3, 2, 9, 13, 7, b"thread", true));
    r.managed_process_mut(2).unwrap().cpu_mask = 1;
    assert_eq!(r.managed_process(3).unwrap().cpu_mask, 0b0100);
    assert!(r.install_managed_process(4, 9, 14, 7, b"new"));
    assert_eq!(r.managed_process(4).unwrap().cpu_mask, 0);
}

#[test]
fn installed_children_inherit_the_callers_filter_even_with_shared_descriptors() {
    use syscall_filters::{Instruction, ALLOW, ERRNO};
    let mut r = Runtime::new();
    parent(&mut r);
    let code = vec![Instruction { code: 6, k: ERRNO | 13, ..Instruction::default() }];
    r.syscall_filters.install(1, code).unwrap();
    for (pid, shared) in [(2, false), (3, true)] {
        assert!(r.install_managed_child_task(pid, 1, 9, pid + 10, 7, b"child", shared));
        assert!(r.managed_process(pid).unwrap().no_new_privs);
        assert_eq!(r.syscall_filters.evaluate(pid, 39, 0, &[0; 6]), ERRNO | 13);
    }
    assert!(r.install_managed_process(4, 9, 14, 7, b"unrelated"));
    assert_eq!(r.syscall_filters.evaluate(4, 39, 0, &[0; 6]), ALLOW);
}

#[test]
fn execution_mode_is_per_launch_and_inherited_by_fork_and_vm_peers() {
    use nanami_uapi::alter::ExecutionMode;
    let mut runtime = Runtime::new();
    parent(&mut runtime);
    assert_eq!(runtime.managed_process(1).unwrap().mode, ExecutionMode::Isolated);
    runtime.managed_process_mut(1).unwrap().mode = ExecutionMode::UnderTheDesk;
    for pid in [2, 3] {
        assert!(runtime.install_managed_child_process(pid, 1, 9, pid + 10, 7, b"child"));
        if pid == 3 {
            assert!(runtime.share_task_resources(1, pid, false, false, false));
        }
        assert_eq!(runtime.managed_process(pid).unwrap().mode, ExecutionMode::UnderTheDesk);
    }
    assert!(runtime.install_managed_process(4, 9, 14, 7, b"other"));
    assert_eq!(runtime.managed_process(4).unwrap().mode, ExecutionMode::Isolated);
}

fn assert_vm_members(runtime: &Runtime) {
    for process in &runtime.managed {
        if process.pid == 0 { continue; }
        let expected: Vec<_> = runtime.managed.iter().enumerate().filter_map(|(index, peer)|
            (peer.pid != 0 && peer.vm_group == process.vm_group).then_some(index)).collect();
        assert_eq!(runtime.vm_member_indices(process.pid).collect::<Vec<_>>(), expected);
    }
}

#[test]
fn actual_install_clone_exec_exit_and_reap_keep_membership_exact_across_leader_loss_and_slot_reuse() {
    let mut runtime = Runtime::new();
    parent(&mut runtime);
    for pid in [129, 257, 385] {
        assert!(runtime.install_managed_child_process(pid, 1, 9, pid + 10, 7, b"peer"));
        assert!(runtime.share_task_resources(1, pid, false, false, false));
        assert_vm_members(&runtime);
    }
    runtime.managed_process_mut(129).unwrap().exited = true;
    assert_vm_members(&runtime); // Exited but unreaped members still own resources.
    runtime.remove(1);
    assert_vm_members(&runtime);
    assert!(runtime.install_managed_process(513, 9, 523, 7, b"independent"));
    assert_vm_members(&runtime);
    assert!(runtime.detach_exec_mappings(257));
    assert_vm_members(&runtime);
    for pid in [129, 385, 513, 257] { runtime.remove(pid); assert_vm_members(&runtime); }
}

#[test]
fn clone_cannot_share_a_process_with_itself_or_modify_parent_for_a_missing_child() {
    let mut runtime = Runtime::new();
    parent(&mut runtime);
    let original = runtime.managed_process(1).unwrap().mappings.address;
    assert!(!runtime.share_task_resources(1, 1, false, false, false));
    assert!(!runtime.share_task_resources(1, 999, false, false, false));
    assert_eq!(runtime.managed_process(1).unwrap().mappings.address, original);
    assert_vm_members(&runtime);
    runtime.remove(1);
}

#[test]
fn thread_liveness_does_not_assume_that_tgid_members_still_share_one_vm_after_exec() {
    let mut runtime = Runtime::new();
    parent(&mut runtime);
    assert!(runtime.install_managed_child_process(2, 1, 9, 12, 7, b"thread"));
    assert!(runtime.share_task_resources(1, 2, false, false, true));
    runtime.managed_process_mut(1).unwrap().exited = true;
    // Existing nonleader exec retains TGID. Its detached VM must not make the
    // still-live group disappear from the exited leader's liveness query.
    assert!(runtime.detach_exec_mappings(2));
    assert_eq!(runtime.vm_group(1), 1);
    assert_eq!(runtime.vm_group(2), 2);
    assert!(runtime.has_live_threads(1));
    assert!(!runtime.has_live_threads(2));
    assert_vm_members(&runtime);
    runtime.remove(1);
    runtime.remove(2);
}

#[test]
fn terminal_exit_only_wakes_the_native_launcher_after_the_last_thread() {
    let mut r = Runtime::new();
    parent(&mut r);
    assert_eq!(r.terminal_exit_target(99), None);
    assert!(r.install_managed_child_process(2, 1, 9, 12, 7, b"child"));
    assert_eq!(r.terminal_exit_target(2), None);
    let child = r.managed_process_mut(2).unwrap();
    child.parent_pid = 0;
    child.orphaned = true;
    assert_eq!(r.terminal_exit_target(2), None);
    assert!(r.install_managed_child_process(3, 1, 9, 13, 7, b"thread"));
    assert!(r.share_task_resources(1, 3, false, false, true));
    r.managed_process_mut(1).unwrap().exited = true;
    assert_eq!(r.terminal_exit_target(1), None);
    assert_eq!(r.terminal_exit_target(3), None);
    r.managed_process_mut(3).unwrap().exited = true;
    assert_eq!(r.terminal_exit_target(1), Some(7));
    r.managed_process_mut(1).unwrap().terminal_id = 0;
    assert_eq!(r.terminal_exit_target(1), None);
}

#[test]
fn fork_does_not_inherit_subreaper_or_implicit_init_adoption_flags() {
    let mut r = Runtime::new();
    parent(&mut r);
    let p = r.managed_process_mut(1).unwrap();
    p.child_subreaper = true;
    p.orphaned = true;
    assert!(r.install_managed_child_process(2, 1, 9, 12, 7, b"child"));
    let child = r.managed_process(2).unwrap();
    assert_eq!(child.parent_pid, 1);
    assert!(!child.child_subreaper && !child.orphaned);
    assert!(!child.children_may_exist);
    assert!(r.managed_process(1).unwrap().children_may_exist);
    assert!(r.managed_process(1).unwrap().child_subreaper);
}

#[test]
fn installation_by_a_worker_marks_its_group_not_the_worker_as_a_parent() {
    let mut r = Runtime::new();
    parent(&mut r);
    assert!(r.install_managed_child_task(2, 1, 9, 12, 7, b"worker", true));
    assert!(r.share_task_resources(1, 2, true, false, true));
    // No separate process child exists yet, so resetting this conservative
    // hint models the valid leaf proof for a group containing only workers.
    r.managed_process_mut(1).unwrap().children_may_exist = false;
    assert!(r.install_managed_child_process(3, 2, 9, 13, 7, b"child"));
    assert!(r.managed_process(1).unwrap().children_may_exist);
    assert!(!r.managed_process(2).unwrap().children_may_exist);
    assert!(!r.managed_process(3).unwrap().children_may_exist);
}

#[test]
fn child_install_samples_the_existing_local_clock_without_a_timer_rpc() {
    let mut runtime = Runtime::new();
    parent(&mut runtime);
    CLOCK_CALLS.with(|calls| calls.set(0));
    runtime.clock_reader.local = Some((2_345_678_900, 1_000_000_000));
    assert!(runtime.install_managed_child_task(2, 1, 9, 12, 7, b"child", false));
    assert_eq!(runtime.managed_process(2).unwrap().started_at, 234);
    runtime.clock_reader.local = Some((3_456_789_000, 1_000_000_000));
    assert!(runtime.install_managed_child_task(3, 1, 9, 13, 7, b"child", true));
    assert_eq!(runtime.managed_process(3).unwrap().started_at, 345);
    CLOCK_CALLS.with(|calls| assert_eq!(calls.get(), 0));
}
#[test]
fn shared_vm_inherits_both_readonly_and_writable_private_sharing_state() {
    for writable in [false, true] {
        let mut r = Runtime::new(); parent(&mut r);
        r.managed_process_mut(1).unwrap().vm_writable_private_shared = writable;
        assert!(r.install_managed_child_task(2, 1, 9, 12, 7, b"child", false));
        assert!(r.share_task_resources(1, 2, false, false, false));
        let child = r.managed_process(2).unwrap();
        assert!(child.vm_private_shared);
        assert_eq!(child.vm_writable_private_shared, writable);
    }
}
#[test]
fn exec_drops_only_the_child_borrowed_mapping_handle_including_exited_peers() {
    for exited in [false, true] {
        let mut r = Runtime::new(); parent(&mut r);
        assert!(r.install_managed_child_task(2, 1, 9, 12, 7, b"child", false));
        assert!(r.share_task_resources(1, 2, false, true, false));
        let storage = r.managed_process(1).unwrap().mappings.address;
        r.managed_process_mut(1).unwrap().exited = exited;
        assert!(r.detach_exec_mappings(2));
        assert_eq!(r.managed_process(1).unwrap().mappings.address, storage);
        let child = r.managed_process(2).unwrap();
        assert_eq!((child.mappings.address, child.vm_group, child.fs_group), (0, 2, 1));
        assert!(r.set_umask(2, 0o077).is_some());
        assert_eq!(r.managed_process(1).unwrap().umask, 0o077);
    }
}
#[test]
fn clone_files_installer_avoids_temporary_allocation_and_keeps_parent_table_alive() {
    let mut r=Runtime::new(); parent(&mut r);
    let size=FileTable::allocation_bytes() + 16 * core::mem::size_of::<LinuxFile>();
    let control=measured(|| {
        assert!(r.install_managed_child_process(2,1,9,12,7,b"child"));
        assert!(r.share_task_resources(1,2,true,true,true));
    });
    assert_eq!(control,(2,size,2,size)); r.remove(2);
    let shared=measured(|| {
        for _ in 0..128 {
            assert!(r.install_managed_child_task(2,1,9,12,7,b"child",true));
            assert!(r.files_shared_with_live_task(2));
            assert!(r.share_task_resources(1,2,true,true,true));
            let p=r.managed_process(2).unwrap();
            assert_eq!(p.files[9].posix_fd,123); assert_eq!(p.tgid,1);
            assert_eq!((p.program_break,p.mapped_break),(0x9000,0xa000));
            assert!(p.vm_private_shared);
            assert!(p.vm_writable_private_shared);
            r.remove(2);
            assert_eq!(r.managed_process(1).unwrap().files[9].posix_fd,123);
        }
    });
    assert_eq!(shared,(0,0,0,0));
    println!("CLONE-FILES-TABLE control={control:?} shared128={shared:?}");
    assert_eq!(measured(||r.remove(1)),(0,0,2,size));
}
#[test]
fn rollback_before_and_after_resource_sharing_preserves_parent_and_last_owner_release() {
    let mut r=Runtime::new(); parent(&mut r);
    assert!(r.install_managed_child_task(2,1,9,12,7,b"child",true));
    r.managed_process_mut(1).unwrap().mappings.fail=true;
    assert!(!r.share_task_resources(1,2,true,false,false));
    assert!(r.files_shared_with_live_task(2));
    assert_eq!(measured(||r.remove(2)),(0,0,0,0));
    r.managed_process_mut(1).unwrap().mappings.fail=false;
    assert!(r.install_managed_child_task(2,1,9,12,7,b"child",true));
    assert!(r.share_task_resources(1,2,true,false,false));
    r.managed_process_mut(2).unwrap().files[9].flags=0x81;
    assert_eq!(r.managed_process(1).unwrap().files[9].flags,0x81);
    assert_eq!(measured(||r.remove(1)),(0,0,0,0));
    assert!(!r.files_shared_with_live_task(2));
    assert_eq!(r.managed_process(2).unwrap().files[9].posix_fd,123);
    let size=FileTable::allocation_bytes() + 16 * core::mem::size_of::<LinuxFile>();
    assert_eq!(measured(||r.remove(2)),(0,0,2,size));
}
#[test]
fn private_child_retains_default_stdio_and_installer_metadata() {
    let mut r=Runtime::new(); parent(&mut r);
    assert!(r.install_managed_child_task(2,1,9,12,7,b"child",false));
    let p=r.managed_process(2).unwrap();
    assert!(!p.files.same_storage(r.managed_process(1).unwrap().files));
    assert!(p.files[..3].iter().all(|f|f.kind==LinuxFileKind::Terminal));
    assert!(p.files[3..].iter().all(|f|f.kind==LinuxFileKind::Empty));
    assert_eq!(p.umask,0o077); assert_eq!(p.comm,*b"parent-name\0\0\0\0\0"); assert!(p.no_new_privs); assert!(p.keep_capabilities);
    assert_eq!((p.argument_bounds,p.started_at),([0x7710, 0x7720],123));
    assert!(!p.terminal_canonical && !p.terminal_echo); assert_eq!(p.terminal_termios,Some([0x72;36]));
    assert!(r.share_task_resources(1,2,false,false,false));
    r.managed_process_mut(2).unwrap().files[9].posix_fd=456;
    assert_eq!(r.managed_process(1).unwrap().files[9].posix_fd,123);
    r.remove(2);r.remove(1);
}
#[test]
fn invalid_name_missing_shared_parent_and_full_table_do_not_allocate() {
    let mut r=Runtime::new(); parent(&mut r);
    CLOCK_CALLS.with(|c|c.set(0));
    assert_eq!(measured(|| {
        assert!(!r.install_managed_child_task(2,99,9,12,7,b"child",true));
        assert!(!r.install_managed_child_task(2,1,9,12,7,b"",true));
    }),(0,0,0,0));
    CLOCK_CALLS.with(|c|assert_eq!(c.get(),0));
    for i in 1..16 {r.managed[i].pid=i+1;}
    assert_eq!(measured(||assert!(!r.install_managed_child_task(99,1,9,12,7,b"child",true))),(0,0,0,0));
    assert_eq!(r.managed_process(1).unwrap().files[9].posix_fd,123);
    r.remove(1);
}


#[test]
fn shared_table_grows_at_the_requested_limit_and_reuses_the_lowest_hole() {
    let mut table = FileTable::new([LinuxFile::EMPTY; 16]);
    let mut alias = table;
    let identity = table.lock_owner();
    let file = LinuxFile { kind: LinuxFileKind::Posix, ..LinuxFile::EMPTY };
    for fd in 0..1024 {
        assert_eq!(alias.allocate(file, 0, 1024), Some(fd));
    }
    assert!(table.allocate(file, 0, 1024).is_none());
    let generation = table.generation();
    assert_eq!(table.allocate(file, 65535, 65536), Some(65535));
    assert_ne!(generation, alias.generation());
    assert_eq!(alias.lock_owner(), identity);
    assert!(alias[65535].is_open());
    assert!(alias.clear(65535).is_some());
    assert_eq!(table.len(), 1024);
    assert!(table.clear(3).is_some());
    assert!(alias.allocate(file, 4, 1024).is_none());
    assert_eq!(table.allocate(file, 0, 16), Some(3));
    alias[0] = LinuxFile::EMPTY;
    assert_eq!(table.allocate(file, 0, 1), Some(0));
    assert!(!table.ensure_len(65537));
    table.release();
}

#[test]
fn fault_peer_waits_for_a_local_run_and_never_rearms_a_disabled_receiver() {
    let mut route = FaultRoute::Central;
    for _ in 0..7 { assert!(!route.observe(true, false)); }
    assert!(!route.observe(false, false));
    for _ in 0..7 { assert!(!route.observe(true, false)); }
    assert!(route.observe(true, false));
    for mut fixed in [FaultRoute::Disabled, FaultRoute::Local] {
        let original = fixed;
        for _ in 0..32 {
            assert!(!fixed.observe(true, false));
            assert!(!fixed.observe(false, false));
        }
        assert!(original == fixed);
    }
}

#[test]
fn data_and_core_limits_are_inherited_but_not_shared_by_fork() {
    let mut runtime = Runtime::new();
    parent(&mut runtime);
    assert_eq!(runtime.managed_process(1).unwrap().data_limit, [Word::MAX; 2]);
    runtime.managed_process_mut(1).unwrap().data_limit = [4096, 8192];
    runtime.managed_process_mut(1).unwrap().core_limit = [4096, 65536];
    assert!(runtime.install_managed_child_process(2, 1, 9, 12, 7, b"child"));
    runtime.managed_process_mut(1).unwrap().data_limit = [4096, 4096];
    runtime.managed_process_mut(1).unwrap().core_limit = [0; 2];
    assert_eq!(runtime.managed_process(2).unwrap().core_limit, [4096, 65536]);
    assert_eq!(runtime.managed_process(2).unwrap().data_limit, [4096, 8192]);
    assert!(runtime.install_managed_process(3, 9, 13, 7, b"other"));
    assert_eq!(runtime.managed_process(3).unwrap().data_limit, [Word::MAX; 2]);
}

#[test]
fn a_new_guest_cannot_inherit_a_reused_pcb_slots_local_route() {
    let mut r = Runtime::new();
    r.fault_routes[0].set(FaultRoute::Local);
    assert!(r.install_managed_process(4, 9, 14, 7, b"fresh"));
    assert!(r.fault_routes[0].get() == FaultRoute::Central);
}

#[test]
fn untouched_reservation_is_valid_only_for_the_next_controller_event() {
    let mut record = fault_route::Reservation::default();
    assert!(!record.cheap());
    for len in [4096, 2 << 20] {
        record.reserved(42, 0x400000, len, 8, 9);
        assert!(record.cheap());
        assert!(!record.take_release(42, 0x400000, len, 9)); // nested operation
        record.begin_event();
        assert!(!record.cheap());
        assert!(record.take_release(42, 0x400000, len, 9));
        assert!(record.cheap());
        record.begin_event();
        assert!(!record.take_release(42, 0x400000, len, 9));
        record.reserved(42, 0x400000, len, 9, 10);
        record.begin_event(); // page fault, signal, fork, copyout or another client
        record.begin_event();
        assert!(!record.take_release(42, 0x400000, len, 10));
    }
}

#[test]
fn release_needs_the_original_task_range_and_nonzero_backing_generation() {
    for (pid, base, bytes, generation) in [
        (43, 0x400000, 8192, 9),
        (42, 0x401000, 8192, 9),
        (42, 0x400000, 4096, 9),
        (42, 0x400000, 12288, 9),
        (42, 0x400000, 8192, 0),
        (42, 0x400000, 8192, 10),
    ] {
        let mut record = fault_route::Reservation::default();
        record.reserved(42, 0x400000, 8192, 8, 9);
        record.begin_event();
        assert!(!record.take_release(pid, base, bytes, generation));
        assert!(!record.cheap());
        assert!(!record.take_release(42, 0x400000, 8192, 9));
    }
    let mut shared = fault_route::Reservation::default();
    shared.reserved(42, 0x400000, 8192, 8, 0);
    assert!(shared.cheap());
    shared.begin_event();
    assert!(!shared.take_release(42, 0x400000, 8192, 0));
}

#[test]
fn disjoint_reservations_survive_only_a_contiguous_chain_of_logical_edits() {
    let mut r = fault_route::Reservation::default();
    for tid in 1..=8 {
        r.begin_event();
        r.reserved(tid, tid * 4096, 4096, tid, tid + 1);
    }
    let mut generation = 9;
    for tid in [4, 2, 7, 6, 8, 1, 3, 5] {
        r.begin_event();
        assert!(r.take_release(tid, tid * 4096, 4096, generation));
        generation += 1;
        r.released(generation);
    }
    r.begin_event();
    assert!(!r.take_release(4, 4 * 4096, 4096, generation));
}

#[test]
fn backing_changes_interrupted_edits_and_slot_collisions_force_a_normal_release() {
    for reason in 0..6 {
        let mut r = fault_route::Reservation::default();
        r.reserved(1, 4096, 4096, 5, 6);
        r.begin_event();
        match reason {
            0 => r.reserved(2, 8192, 4096, 11, 12), // another VM or a backing change
            1 => r.reserved(9, 8192, 4096, 6, 12), // same slot
            2 => r.interrupt(), // signal or pending I/O
            3 => r.reserved(2, 8192, 4096, 0, 12), // unknown prior generation
            4 => {
                r.reserved(2, 8192, 4096, 6, 12);
                r.begin_event();
                assert!(r.take_release(2, 8192, 4096, 12));
                // Partial failure, no successful completion.
            }
            _ => {
                r.reserved(2, 8192, 4096, 6, 12);
                r.interrupt();
                r.begin_event();
                r.reserved(3, 12288, 4096, 12, 13);
            }
        }
        r.begin_event();
        let generation = match reason { 2 => 6, 5 => 13, _ => 12 };
        assert!(!r.take_release(1, 4096, 4096, generation), "reason {reason}");
    }
}

#[test]
fn placement_requires_a_run_and_releases_on_a_gap_or_different_call() {
    let mut run = fault_route::Burst::new();
    let mut hints = Vec::new();
    let mut observe = |stamp| run.observe(stamp, false, |local| { hints.push(local); Some(local) });
    for n in 0..7 { observe(Some(n)); }
    observe(None);
    for n in 10..17 { observe(Some(n)); }
    for n in 0..16 { observe(Some((1 << 30) + n)); }
    observe(None);
    observe(None);
    for n in 0..8 { observe(Some(n)); }
    observe(Some(1 << 30));
    observe(Some(0));
    assert_eq!(hints, [true, false, true, false]);
}

#[test]
fn shared_workers_repay_a_bounded_pause_with_dense_replies_only() {
    use fault_route::Burst;
    const GAP: u64 = 1 << 23;
    let mut run = Burst::new();
    for tick in 1..=8 {
        run.observe_syscall(Some(tick), false, || unreachable!(), |local| Some(local));
    }
    let mut short = run;
    short.observe_syscall(None, false, || Some(GAP + 8), |local| Some(local));
    assert!(matches!(short, Burst::Idle));
    // Neither the fallback clock nor a failed move can lose a home CPU.
    let mut private = run;
    private.observe_syscall(None, false, || None, |local| Some(local));
    assert!(matches!(private, Burst::Idle));
    run.observe_syscall(None, false, || unreachable!(), |_| None);
    assert!(matches!(run, Burst::Local { .. }));
    run.observe_syscall(None, false, || Some(100 * GAP), |local| Some(local));
    let debt = |r| match r {
        Burst::Recover { ticks, .. } => u64::from(ticks),
        _ => panic!("early placement"),
    };
    assert_eq!(debt(run), 8 * GAP);
    // A gap, interrupted run and backwards sample do not count.
    for stamp in [Some(101 * GAP), Some(103 * GAP), None, Some(103 * GAP + 1), Some(102 * GAP)] {
        run.observe_syscall(stamp, false, || unreachable!(), |_| unreachable!());
        assert_eq!(debt(run), 8 * GAP);
    }
    for i in 1..=8 {
        run.observe_syscall(Some((102 + i) * GAP), false, || unreachable!(), |_| unreachable!());
        if i < 8 { assert_eq!(debt(run), (8 - i) * GAP); }
    }
    for i in 1..=7 {
        run.observe_syscall(Some(110 * GAP + i), false, || unreachable!(), |local| {
            assert_eq!((i, local), (7, true));
            Some(local)
        });
    }
    assert!(matches!(run, Burst::Local { .. }));
}

#[test]
fn placement_backoff_yields_to_exec_affinity_faults_and_private_setup() {
    use fault_route::Burst;
    let recovery = Burst::Recover { ticks: 4096, last: 1 };
    let mut run = recovery;
    run.after_vfork_exec();
    assert!(run.awaiting_parent());
    run = recovery;
    run.affinity_changed();
    assert!(matches!(run, Burst::Idle));
    run = recovery;
    run.observe_fault(Some(2), |_| unreachable!());
    assert!(matches!(run, Burst::FaultSample { count: 1, .. }));
    run = recovery;
    run.observe_syscall(Some(2), true, || unreachable!(), |_| unreachable!());
    assert!(matches!(run, Burst::Counting { count: 1, .. }));
}

#[test]
fn a_mask_request_does_not_lose_an_outstanding_placement_return() {
    let mut run = fault_route::Burst::new();
    let mut hints = Vec::new();
    for n in 0..8 {
        run.observe(Some(n), false, |local| { hints.push(local); Some(local) });
    }
    run.affinity_changed();
    run.observe(None, false, |local| { hints.push(local); None });
    run.affinity_changed();
    run.observe(None, false, |local| { hints.push(local); Some(false) });
    run.observe(None, false, |_| unreachable!());
    assert_eq!(hints, [true, false, false]);
}

#[test]
fn a_private_placement_requires_an_exact_maintained_vm_mask() {
    let enabled = option_env!("NANAMI_VM_MEMBER_INDEX") != Some("0");
    for slot in [0, 63, 64, 127, 128, 191, 192, 255, 256, VmMembers::CAPACITY - 1] {
        let mask = VmMembers::singleton(slot);
        let len = VmMembers::CAPACITY;
        assert_eq!(mask.confirms_private(slot, len), enabled);
        assert!(!mask.confirms_private(slot, slot));
        assert!(!mask.confirms_private(slot, len + 1));
        assert!(!mask.confirms_private(slot ^ 1, len));
        assert!(!mask.with(slot ^ 1).confirms_private(slot, len));
        assert!(!mask.with((slot + 64) % len).confirms_private(slot, len));
        assert!(!VmMembers::EMPTY.confirms_private(slot, len));
    }
    assert!(!VmMembers::EMPTY.confirms_private(VmMembers::CAPACITY, VmMembers::CAPACITY + 1));
}

#[test]
fn only_an_accepted_hint_can_survive_short_interruptions() {
    let mut run = fault_route::Burst::new();
    for n in 0..8 {
        assert!(!run.retain_local(|| unreachable!()));
        run.observe(Some(n), false, |local| { assert!(local); Some(true) });
    }
    for n in 8..12 {
        assert!(run.retain_local(|| Some(n)));
    }
    assert!(!run.retain_local(|| unreachable!()));
    // A failed return leaves the original destination and budget intact.
    run.observe(None, false, |local| { assert!(!local); None });
    assert!(!run.retain_local(|| unreachable!()));
    run.observe(None, false, |local| { assert!(!local); Some(false) });
    assert!(!run.retain_local(|| unreachable!()));
    for n in 12..20 {
        run.observe(Some(n), false, |local| { assert!(local); Some(false) });
    }
    assert!(!run.retain_local(|| unreachable!()));
    assert!(run.unavailable());
}

#[test]
fn a_qualifying_reply_alone_restarts_the_interruption_budget() {
    let mut run = fault_route::Burst::new();
    for n in 0..8 {
        run.observe(Some(u64::MAX - 7 + n), false, |local| Some(local));
    }
    assert!(run.retain_local(|| Some(5)));
    assert!(run.retain_local(|| Some((1 << 20) - 1)));
    assert!(!run.retain_local(|| Some(1 << 20)));
    run.observe(None, false, |local| { assert!(!local); Some(false) });
    for n in 0..8 {
        run.observe(Some(n), false, |local| Some(local));
    }
    for n in 8..12 { assert!(run.retain_local(|| Some(n))); }
    run.observe(Some(12), false, |_| unreachable!());
    for n in 13..17 { assert!(run.retain_local(|| Some(n))); }
    run.observe(Some(17), false, |_| unreachable!());
    assert!(!run.retain_local(|| None));
    run.observe(None, false, |local| { assert!(!local); Some(false) });
    run.after_vfork_exec();
    run.startup_reply(Some(18), true, |local| Some(local));
    assert!(!run.retain_local(|| unreachable!()));
}

#[test]
fn serial_exec_waits_for_a_blocked_parent_and_stops_at_the_first_unrelated_call() {
    let mut run = fault_route::Burst::new();
    run.after_vfork_exec();
    assert!(run.awaiting_parent());
    for n in 1..5 {
        run.startup_reply(Some(n), false, |_| unreachable!());
    }
    run.startup_reply(Some(5), true, |local| { assert!(local); Some(true) });
    assert!(run.starting() && !run.awaiting_parent());
    for n in 6..20 {
        run.startup_reply(Some(n), true, |_| unreachable!());
    }
    run.startup_reply(None, true, |local| { assert!(!local); None });
    assert!(run.starting());
    run.startup_reply(None, true, |local| { assert!(!local); Some(false) });
    assert!(!run.starting());
}

#[test]
fn serial_exec_never_moves_an_unwaited_child_or_overwrites_a_local_burst() {
    let mut run = fault_route::Burst::new();
    run.after_vfork_exec();
    for n in 0..8 {
        run.startup_reply(Some(n), false, |_| unreachable!());
    }
    assert!(!run.starting());
    for n in 0..8 {
        run.observe(Some(n), false, |local| { assert!(local); Some(true) });
    }
    run.after_vfork_exec();
    assert!(!run.starting());
    run.observe(None, false, |local| { assert!(!local); Some(false) });
    run.after_vfork_exec();
    run.startup_reply(Some(1), true, |local| { assert!(local); Some(false) });
    assert!(run.unavailable());
}

#[test]
fn serial_exec_caps_the_number_of_replies_and_releases_on_wakeup_or_gap() {
    for end in [0, 1, 2] {
        let mut run = fault_route::Burst::new();
        run.after_vfork_exec();
        let mut moves = Vec::new();
        let mut record = |local| { moves.push(local); Some(local) };
        run.startup_reply(Some(0), true, &mut record);
        match end {
            0 => run.startup_reply(Some(1), false, &mut record),
            1 => run.startup_reply(Some(1 << 30), true, &mut record),
            _ => for n in 1..=32 {
                assert!(run.starting());
                run.startup_reply(Some(n), true, &mut record);
            },
        }
        assert!(!run.starting());
        assert_eq!(moves, [true, false]);
    }
}

#[test]
fn failed_transfer_does_not_forget_the_return_destination() {
    let mut run = fault_route::Burst::new();
    for n in 0..7 { run.observe(Some(n), false, |_| unreachable!()); }
    run.observe(Some(7), false, |local| { assert!(local); Some(true) });
    run.observe(None, false, |local| { assert!(!local); None });
    let mut restored = false;
    run.observe(None, false, |local| { assert!(!local); restored = true; Some(false) });
    assert!(restored);
    run.observe(None, false, |_| unreachable!());
}

#[test]
fn unavailable_placement_is_not_polled_on_every_batch() {
    let mut run = fault_route::Burst::new();
    let mut requested = 0;
    for n in 0..1024 {
        run.observe(Some(n), false, |local| { assert!(local); requested += 1; Some(false) });
    }
    assert_eq!(requested, 1);
    assert!(run.unavailable());
    run.observe(None, false, |_| unreachable!());
    run.peer_created();
    for n in 0..8 {
        run.observe(Some(n), false, |local| { assert!(local); requested += 1; Some(true) });
    }
    assert_eq!(requested, 2);
    run.peer_created();
    run.observe(None, false, |local| { assert!(!local); Some(false) });
}

#[cfg(target_arch = "x86_64")]
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/arch/x86_64.rs"]
mod arch_syscalls;
#[cfg(target_arch = "x86_64")]
mod linux_file_burst {
    use super::arch_syscalls::*;
    use super::file_burst::{setup_reply, short_file_reply};

    #[test]
    fn alternating_file_and_vm_replies_keep_the_same_sampling_window() {
        let mut burst = super::fault_route::Burst::new();
        let mut moves = Vec::new();
        let mut request = |local| { moves.push(local); Some(local) };
        let calls = [SYS_OPENAT, SYS_FSTAT, SYS_MMAP, SYS_CLOSE, SYS_MPROTECT,
                     SYS_RT_SIGACTION, SYS_RT_SIGPROCMASK, SYS_PRLIMIT64];
        for (i, nr) in calls.into_iter().enumerate() {
            let hit = setup_reply(nr, 0, false) || short_file_reply(nr, 0, || unreachable!());
            burst.observe(hit.then_some(i as u64), false, &mut request);
            assert!(!setup_reply(nr, -9, false));
        }
        burst.observe(None, false, &mut request);
        assert_eq!(moves, [true, false]);
        assert!(!setup_reply(SYS_MMAP, 0x10000, true));
        for nr in [SYS_CLONE, SYS_EXECVE, SYS_WAIT4, SYS_FUTEX, SYS_WRITE] {
            assert!(!setup_reply(nr, 0, false));
        }
    }

    #[test]
    fn mixed_cursor_traffic_keeps_the_hint_until_a_break() {
        for write in [SYS_WRITE, SYS_PWRITE64] {
            for bytes in [-1, 0, 4097] {
                assert!(!short_file_reply(write, bytes, || unreachable!()));
            }
            for bytes in [1, 4096] {
                assert!(!short_file_reply(write, bytes, || false));
                assert!(short_file_reply(write, bytes, || true));
            }
            let mut burst = super::fault_route::Burst::new();
            let mut moves = Vec::new();
            let mut request = |local| { moves.push(local); Some(local) };
            for (i, nr) in [SYS_LSEEK, SYS_READ, write].into_iter().cycle().take(15).enumerate() {
                let hit = short_file_reply(nr, 64, || true);
                burst.observe(hit.then_some(i as u64), false, &mut request);
            }
            assert_eq!(moves, [true]);
            let non_file = short_file_reply(write, 1, || false);
            burst.observe(non_file.then_some(15), false, |local| { moves.push(local); Some(local) });
            assert_eq!(moves, [true, false]);
        }
    }

    #[test]
    fn completed_seek_and_small_file_reads_preserve_locality() {
        for n in [SYS_LSEEK, SYS_FSTAT, SYS_CLOSE, SYS_GETCWD, SYS_OPENAT, SYS_OPEN] {
            assert!(short_file_reply(n, 0, || unreachable!()));
            assert!(!short_file_reply(n, -9, || unreachable!()));
        }
        assert!(short_file_reply(SYS_OPENAT, -2, || unreachable!()));
        for n in [SYS_READ, SYS_PREAD64] {
            for bytes in [0, 1, 4096] {
                assert!(short_file_reply(n, bytes, || true));
                assert!(!short_file_reply(n, bytes, || false));
            }
            for bytes in [-1, 4097] {
                assert!(!short_file_reply(n, bytes, || unreachable!()));
            }
        }
        for n in [SYS_WRITE, SYS_CLONE, SYS_EXECVE, SYS_WAIT4, SYS_FUTEX] {
            assert!(!short_file_reply(n, 0, || unreachable!()));
        }
    }
}

const ENOENT: usize = 2;
const ENOTDIR: usize = 20;
const LINUX_PAGE_SIZE: usize = 4096;
#[test]
fn dense_fault_placement_is_bounded_and_does_not_merge_syscall_samples() {
    let mut run = fault_route::Burst::new();
    let mut moves = Vec::new();
    let mut request = |local| { moves.push(local); Some(local) };
    for t in 0..7 { run.observe(Some(t), false, &mut request); }
    for t in 7..14 { run.observe_fault(Some(t), &mut request); }
    assert!(!run.fault_local());
    run.observe_fault(Some(1 << 24), &mut request);
    assert!(!run.fault_local());
    for t in 1..8 { run.observe_fault(Some((1 << 24) + t), &mut request); }
    assert!(run.fault_local());
    for t in 8..71 { run.observe_fault(Some((1 << 24) + t), &mut request); }
    assert!(run.fault_local());
    run.observe_fault(Some((1 << 24) + 71), &mut request);
    assert!(!run.fault_local());
    assert_eq!(moves, [true, false]);
}

#[test]
fn fault_lease_survives_uncertain_return_and_yields_on_next_syscall() {
    for reply in [None, Some(true)] {
        let mut run = fault_route::Burst::new();
        for t in 0..8 { run.observe_fault(Some(t), Some); }
        run.observe_fault(None, |local| { assert!(!local); reply });
        assert!(run.fault_local());
        run.observe(Some(20), false, |local| { assert!(!local); Some(false) });
        assert!(!run.fault_local());
    }
}

#[test]
fn busy_or_unavailable_fault_placement_does_not_assume_a_transfer() {
    for reply in [None, Some(false)] {
        let mut run = fault_route::Burst::new();
        for t in 0..8 { run.observe_fault(Some(t), |local| { assert!(local); reply }); }
        assert_eq!(run.unavailable(), reply == Some(false));
        assert!(!run.fault_local());
        run.observe_fault(None, |_| panic!("no CPU to return"));
    }
    let mut run = fault_route::Burst::new();
    run.after_vfork_exec();
    for t in 0..24 { run.observe_fault(Some(t), |_| panic!("loader still owns placement")); }
    assert!(run.awaiting_parent());
}

#[cfg(target_arch = "x86_64")]
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/file_burst.rs"]
mod file_burst;

#[test]
fn private_segment_setup_can_admit_a_dense_third_reply_but_never_a_pair() {
    for private in [false, true] {
        for gap in [1, 1 << 20, (1 << 20) + 1, (1 << 23) + 1] {
            let mut burst = fault_route::Burst::new();
            let mut moves = Vec::new();
            let mut request = |local| { moves.push(local); Some(local) };
            burst.observe(Some(u64::MAX - 1), private, |_| unreachable!());
            burst.observe(Some(u64::MAX), private, |_| unreachable!());
            burst.observe(Some(gap - 1), private, &mut request);
            burst.observe(None, private, &mut request);
            if private && gap <= 1 << 20 {
                assert_eq!(moves, [true, false]);
            } else {
                assert!(moves.is_empty());
            }
        }
    }
}

#[test]
fn early_placement_does_not_replay_ambiguous_admission_or_forget_a_failed_return() {
    let mut run = fault_route::Burst::new();
    for i in 0..2 { run.observe(Some(i), true, |_| unreachable!()); }
    run.observe(Some(2), true, |local| { assert!(local); None });
    for i in 3..5 { run.observe(Some(i), true, |_| unreachable!()); }
    run.observe(Some(5), true, |local| { assert!(local); Some(true) });
    run.observe(None, false, |local| { assert!(!local); None });
    run.observe(None, false, |local| { assert!(!local); Some(false) });
    run.observe(None, false, |_| unreachable!());
}

#[test]
fn cloned_tasks_inherit_filesystem_ids_without_changing_session_defaults() {
    let mut r = Runtime::new();
    parent(&mut r);
    let caller = vfs::PathCredentials { uid: 70_001, gid: 70_002 };
    r.managed_process_mut(1).unwrap().rootfs.credentials = caller;
    for (pid, share_files) in [(2, false), (3, true)] {
        assert!(r.install_managed_child_task(pid, 1, 9, 12, 7, b"child", share_files));
        assert_eq!(r.managed_process(pid).unwrap().rootfs.credentials, caller);
        r.remove(pid);
    }
    assert_eq!(context::RootfsContext::DEFAULT.credentials, vfs::PathCredentials::default());
    r.remove(1);
}

#[test]
fn dumpability_follows_the_vm_instead_of_thread_or_fs_groups() {
    let mut r = Runtime::new();
    parent(&mut r);
    assert!(r.managed_process(1).unwrap().dumpable);
    assert_eq!(r.set_dumpable(1, false), Some(()));
    for pid in [2, 3] {
        assert!(r.install_managed_child_process(pid, 1, 9, pid + 10, 7, b"child"));
        assert!(!r.managed_process(pid).unwrap().dumpable);
    }
    assert!(r.share_task_resources(1, 2, false, false, false));
    assert_eq!(r.set_dumpable(2, true), Some(()));
    assert!(r.managed_process(1).unwrap().dumpable);
    assert!(!r.managed_process(3).unwrap().dumpable);
    assert_eq!(r.set_dumpable(1, false), Some(()));
    assert!(!r.managed_process(2).unwrap().dumpable);
    assert!(r.detach_exec_mappings(2));
    assert!(r.managed_process(2).unwrap().dumpable);
    assert!(!r.managed_process(1).unwrap().dumpable);
}

#[test]
fn unsharing_fs_keeps_surviving_members_together_even_when_the_naming_task_leaves() {
    for departing in [1, 2, 3] {
        let mut r = Runtime::new();
        parent(&mut r);
        for pid in 2..=3 {
            assert!(r.install_managed_child_task(pid, 1, 9, 12, 7, b"child", false));
            assert!(r.share_task_resources(1, pid, false, true, false));
        }
        r.unshare_fs(departing);
        r.unshare_fs(departing);
        let remaining = if departing == 1 { 2 } else { 1 };
        assert_eq!(r.set_umask(remaining, 0o022), Some(0o077));
        for pid in 1..=3 {
            let task = r.managed_process(pid).unwrap();
            assert_eq!(task.umask, if pid == departing { 0o077 } else { 0o022 });
            assert_eq!(task.vm_group, 1);
        }
    }
}

#[test]
fn fault_peer_prefers_a_verifiable_page_without_starving_scalar_calls() {
    for first in [true, false] {
        let mut route = FaultRoute::Central;
        for i in 0..7 { assert!(!route.observe(true, (i % 2 == 0) == first)); }
        if first { assert!(!route.observe(true, false)); }
        assert!(route.observe(true, true));
    }
    let mut route = FaultRoute::Central;
    for _ in 0..7 { assert!(!route.observe(true, true)); }
    for _ in 0..7 { assert!(!route.observe(true, false)); }
    assert!(route.observe(true, false));
    let mut route = FaultRoute::handed_back(0);
    for i in 0..64 { assert!(!route.observe(i % 2 == 0, false)); }
    assert!(route == FaultRoute::Central);
    for _ in 0..7 { assert!(!route.observe(true, false)); }
    assert!(route.observe(true, true));
    assert!(FaultRoute::handed_back(4096) == FaultRoute::Central);
}
