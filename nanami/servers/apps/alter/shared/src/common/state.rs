#[path = "state/guest_clock.rs"]
mod guest_clock;
#[path = "state/clients.rs"]
mod clients;
#[path = "state/cpu_time.rs"]
mod cpu_time;
pub(crate) use cpu_time::native_priority;
#[path = "state/write_streams.rs"]
mod write_streams;
#[path = "state/descriptors.rs"]
mod descriptors;
#[path = "state/pipe.rs"]
mod pipe;
pub use pipe::LinuxPipe;
#[path = "state/pipe_limits.rs"]
mod pipe_limits;
pub use pipe_limits::{pipe_target, LINUX_PIPE_BUF, LINUX_PIPE_BYTES};
#[path = "state/tcp_receive.rs"]
pub mod tcp_receive;
#[path = "state/syscall_filters.rs"]
pub mod syscall_filters;
#[path = "state/record_locks.rs"]
pub mod record_locks;
#[path = "state/file_table.rs"]
mod file_table;
pub use file_table::FileTable;
#[path = "state/events.rs"]
mod events;
#[path = "state/identity_cache.rs"]
mod identity_cache;
#[path = "state/io.rs"]
mod io;
#[path = "state/file_reader.rs"]
mod file_reader;
#[path = "state/read_grant.rs"]
mod read_grant;
pub use identity_cache::{IdentityCache, IdentityField};
#[path = "state/job_control.rs"]
pub mod job_control;
pub use job_control::{JobControlError, ProcessJobControl, TerminalControl};
#[path = "state/mapping_table.rs"]
mod mapping_table;
#[path = "state/mappings.rs"]
mod mappings;
#[path = "state/page_window.rs"]
pub mod page_window;
pub use mapping_table::MappingTable;
#[path = "state/readonly_mapping.rs"]
mod readonly_mapping;
pub use readonly_mapping::{ReadonlyMapping, ReadonlyOrigins};
#[path = "state/id_slots.rs"]
mod id_slots;
#[path = "state/poll_objects.rs"]
pub mod poll_objects;
pub use poll_objects::drm::CursorMode;
#[path = "state/process_index.rs"]
mod process_index;
#[path = "state/fault_route.rs"]
mod fault_route;
pub use fault_route::FaultRoute;
#[path = "state/vm_member_set.rs"]
pub mod vm_member_set;
pub use vm_member_set::VmMembers;
#[path = "state/vm_members.rs"]
mod vm_members;
#[path = "state/task_slots.rs"]
mod task_slots;
const _: () = assert!(crate::abi::ALTER_MANAGED_PROCESS_MAX <= VmMembers::CAPACITY);
const _: () = assert!(crate::abi::ALTER_MANAGED_PROCESS_MAX <= readiness::WaiterSlots::PREFIX);
#[path = "state/processes.rs"]
mod processes;
#[path = "state/image_name.rs"]
mod image_name;
#[path = "state/process_install.rs"]
mod process_install;
#[path = "state/process_tree.rs"]
mod process_tree;
#[path = "state/child_wait.rs"]
mod child_wait;
#[path = "state/pty.rs"]
pub mod pty;
#[path = "state/readiness.rs"]
pub mod readiness;
#[path = "state/signals.rs"]
mod signals;
#[path = "state/task_groups.rs"]
mod task_groups;
#[path = "state/task_sync.rs"]
pub mod task_sync;
#[path = "state/unix_sockets.rs"]
pub mod unix_sockets;
#[path = "state/waiters.rs"]
mod waiters;

use nanami_runtime::{RequestError, Word};

use super::framebuffer_size::FramebufferSize;
use crate::abi::{ALTER_IMAGE_NAME_MAX, ALTER_CONTROL_CLIENT_MAX};
use crate::process::LinuxSyscallContext;

// This is an FD number bound, never an allocation size.
pub const LINUX_FD_MAX: usize = 65_536;
pub const LINUX_FD_DEFAULT: usize = 1024;
pub const LINUX_CWD_MAX: usize = 4096;
pub const LINUX_TERMINAL_LINE_MAX: usize = 256;
pub const LINUX_PIPE_MAX: usize = 1024;
pub const ALTER_GRAPHICS_SESSION_MAX: usize = 4;
pub const ALTER_EVDEV_QUEUE_CAPACITY: usize = 128;
pub const ALTER_EVDEV_KEY_BYTES: usize = (0x2ff + 1) / 8; // Linux KEY_MAX

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OsPersonality {
    Linux,
    FreeBsd,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LinuxFileKind {
    Empty,
    Posix,
    Terminal,
    PtyMaster,
    PtySlave,
    PipeRead,
    PipeWrite,
    SocketUdp,
    SocketTcp,
    SocketTcpListener,
    SocketIcmp,
    SocketNetlink,
    SocketUnix,
    VirtualDirectory,
    VirtualFile,
    EvdevKeyboard,
    EvdevMouse,
    Audio,
    Framebuffer,
    Drm,
    DmaBuf,
    DrmSync,
    DrmFence,
    EventFd,
    TimerFd,
    SignalFd,
    Inotify,
    PidFd,
    MemoryFile,
    Epoll,
    IoUring,
}

#[derive(Clone, Copy)]
pub struct LinuxFile {
    pub kind: LinuxFileKind,
    pub posix_fd: Word,
    pub flags: Word,
    pub local_port: u16,
    pub peer_port: u16,
    pub peer_ip: u32,
    pub offset: Word,
    pub resource: Word,
}

impl LinuxFile {
    pub fn is_root_directory(self) -> bool {
        self.kind == LinuxFileKind::VirtualDirectory
            && self.resource == super::virtual_fs::VirtualNode::Root.id()
    }

    pub fn has_posix_backend(self) -> bool {
        self.kind == LinuxFileKind::Posix || self.is_root_directory()
    }

    pub const EMPTY: Self = Self {
        kind: LinuxFileKind::Empty,
        posix_fd: 0,
        flags: 0,
        local_port: 0,
        peer_port: 0,
        peer_ip: 0,
        offset: 0,
        resource: 0,
    };

    pub const fn posix(posix_fd: Word, flags: Word, status_flags: Word) -> Self {
        Self {
            kind: LinuxFileKind::Posix,
            posix_fd,
            flags,
            local_port: 0,
            peer_port: 0,
            peer_ip: 0,
            offset: 0,
            // Posix descriptors use resource for immutable Linux open flags;
            // descriptor flags (CLOEXEC) remain separate in flags.
            resource: status_flags,
        }
    }

    pub const fn terminal() -> Self {
        Self {
            kind: LinuxFileKind::Terminal,
            posix_fd: 0,
            flags: 0,
            local_port: 0,
            peer_port: 0,
            peer_ip: 0,
            offset: 0,
            resource: 0,
        }
    }

    pub const fn pipe_read(pipe_id: Word, flags: Word) -> Self {
        Self {
            kind: LinuxFileKind::PipeRead,
            posix_fd: pipe_id,
            flags,
            local_port: 0,
            peer_port: 0,
            peer_ip: 0,
            offset: 0,
            resource: 0,
        }
    }

    pub const fn pipe_write(pipe_id: Word, flags: Word) -> Self {
        Self {
            kind: LinuxFileKind::PipeWrite,
            posix_fd: pipe_id,
            flags,
            local_port: 0,
            peer_port: 0,
            peer_ip: 0,
            offset: 0,
            resource: 0,
        }
    }

    pub const fn socket_udp(flags: Word) -> Self {
        Self {
            kind: LinuxFileKind::SocketUdp,
            posix_fd: 0,
            flags,
            local_port: 0,
            peer_port: 0,
            peer_ip: 0,
            offset: 0,
            resource: 0,
        }
    }

    pub const fn socket_tcp(flags: Word) -> Self {
        Self {
            kind: LinuxFileKind::SocketTcp,
            posix_fd: 0,
            flags,
            local_port: 0,
            peer_port: 0,
            peer_ip: 0,
            offset: 0,
            resource: 0,
        }
    }

    pub const fn socket_icmp(flags: Word) -> Self {
        Self {
            kind: LinuxFileKind::SocketIcmp,
            posix_fd: 0,
            flags,
            local_port: 0,
            peer_port: 0,
            peer_ip: 0,
            offset: 0,
            resource: 0,
        }
    }

    pub const fn socket_netlink(flags: Word) -> Self {
        Self {
            kind: LinuxFileKind::SocketNetlink,
            posix_fd: 0,
            flags,
            local_port: 0,
            peer_port: 0,
            peer_ip: 0,
            offset: 0,
            resource: 0,
        }
    }

    pub const fn virtual_node(kind: LinuxFileKind, node: Word, flags: Word) -> Self {
        Self {
            kind,
            posix_fd: 0,
            flags,
            local_port: 0,
            peer_port: 0,
            peer_ip: 0,
            offset: 0,
            resource: node,
        }
    }

    pub fn is_open(self) -> bool {
        self.kind != LinuxFileKind::Empty
    }
}

#[derive(Clone, Copy)]
pub struct ProcessMapping {
    pub base: Word,
    pub size: Word,
    pub prot: Word,
    /// Proven private anonymous backing, not a file, shared mapping or device.
    pub anonymous: bool,
    /// Initial stack and shared VMAs never contribute to RLIMIT_DATA,
    /// including after a split or a change of permissions.
    pub data_exempt: bool,
}

impl ProcessMapping {
    pub const EMPTY: Self = Self {
        base: 0,
        size: 0,
        prot: 0,
        anonymous: false,
        data_exempt: false,
    };
}

#[derive(Clone, Copy)]
pub struct ManagedProcess {
    pub pid: Word,
    pub tgid: Word,
    pub vm_group: Word,
    pub vm_members: VmMembers,
    pub dumpable: bool,
    pub vm_private_shared: bool,
    // Readonly snapshots alone cannot alias a logically writable destination.
    // A private COW fork sets this conservatively for every VM peer.
    pub vm_writable_private_shared: bool,
    pub fs_group: Word,
    pub umask: Word,
    pub nofile: [Word; 2],
    pub data_limit: [Word; 2],
    pub core_limit: [Word; 2],
    pub mode: nanami_uapi::alter::ExecutionMode,
    pub parent_pid: Word,
    // Guest process-tree policy belongs to Alter, never the native Kernel.
    // Subreaper state is per thread group and is not inherited by fork.
    pub child_subreaper: bool,
    // Parent 0 alone also identifies externally supervised roots. Only an
    // explicitly adopted orphan belongs to Alter's implicit init/reaper.
    pub orphaned: bool,
    // Conservative leaf proof: installation/adoption sets this on the parent
    // group. It may stay true after the children leave, never false while
    // children exist. Ordinary leaf exits need no process-table adoption scan.
    pub children_may_exist: bool,
    // Linux per-task flag. Every clone starts with it clear, including CLONE_THREAD.
    pub reset_on_fork: bool,
    // Half-open range of the initial Linux argument strings. Fork inherits
    // it and exec replaces it. The guest may subsequently reorder argv.
    pub argument_bounds: [Word; 2],
    // Linux USER_HZ (100), measured from the timer service's monotonic epoch.
    pub started_at: Word,
    cpu_time: cpu_time::ThreadTime,
    /// Zero until Alpha reports this task's effective CPU set.
    pub cpu_mask: Word,
    pub job: ProcessJobControl,
    pub owner_pid: Word,
    pub rootfs: super::context::RootfsContext,
    pub pcb: Word,
    // Updated on supervisor traps. Keep next to the PCB read at fault entry.
    pub last_syscall: Word,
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
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    pub(crate) parked_reply: Option<crate::process::ParkedReply>,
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
    /// Accepted private mmap; saved registers and pinned FD live in its job.
    pub mmap_waiting: bool,
    /// Only the queued I/O controller may complete and resume this task.
    pub file_io_waiting: bool,
    pub sleep_deadline: Word,
    pub sleep_context: LinuxSyscallContext,
    pub readiness_wait: Option<readiness::ReadinessWait>,
    #[cfg(all(target_os = "none", target_arch = "x86_64"))]
    pub poll_locality: readiness::PollLocality,
    #[cfg(all(target_os = "none", target_arch = "x86_64"))]
    pub deferred_leaf: Word,
    #[cfg(all(target_os = "none", target_arch = "x86_64"))]
    pub burst: fault_route::Burst,
    pub mappings: MappingTable,
}

#[derive(Clone, Copy)]
pub struct FaultProcess {
    pub mode: nanami_uapi::alter::ExecutionMode,
    pub fault_route: FaultRoute,
    pub slot: usize,
    pub pid: Word,
    pub pcb: Word,
    pub personality: OsPersonality,
}

impl ManagedProcess {
    // Consume at most once. Signals that cancel a wait discard its saved
    // continuation. All other kinds of reply keep the existing PCB path.
    pub(crate) fn write_wait_result(
        &mut self, context: LinuxSyscallContext, value: isize,
    ) -> Result<(), ()> {
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        if let Some(words) = self.parked_reply.take()
            .and_then(|saved| saved.prefix(context, value, self.personality))
        {
            return crate::process::write_parked_prefix(self.pcb, words);
        }
        crate::process::write_personality_syscall_return(self.pcb, context, value, self.personality)
    }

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
        rootfs: super::context::RootfsContext::DEFAULT,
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
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        parked_reply: None,
        last_syscall: Word::MAX,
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
        #[cfg(all(target_os = "none", target_arch = "x86_64"))]
        poll_locality: readiness::PollLocality::new(),
        #[cfg(all(target_os = "none", target_arch = "x86_64"))]
        deferred_leaf: 0,
        #[cfg(all(target_os = "none", target_arch = "x86_64"))]
        burst: fault_route::Burst::new(),
        mappings: MappingTable::EMPTY,
    };
}

#[derive(Clone, Copy)]
pub struct GraphicsSession {
    pub native_waiter: bool,
    pub console: super::console::Console,
    pub active: bool,
    pub root_pid: Word,
    pub honoka_port: Word,
    pub present_notification: Word,
    pub window_id: Word,
    pub width: Word,
    pub height: Word,
    pub damage_queue: Word,
    pub framebuffer: Word,
    pub framebuffer_bytes: Word,
    pub input_queue: Word,
    pub cursor: CursorMode,
    pub input_keys: [u8; ALTER_EVDEV_KEY_BYTES],
    pub keyboard_events: [Word; ALTER_EVDEV_QUEUE_CAPACITY],
    pub keyboard_head: usize,
    pub keyboard_tail: usize,
    pub mouse_events: [Word; ALTER_EVDEV_QUEUE_CAPACITY],
    pub mouse_head: usize,
    pub mouse_tail: usize,
    pub mouse_x: i32,
    pub mouse_y: i32,
    pub mouse_position_valid: bool,
    pub guest_pid: Word,
    pub guest_framebuffer: Word,
    pub guest_framebuffer_bytes: Word,
    pub honoka_polls_framebuffer: bool,
}

impl GraphicsSession {
    pub const EMPTY: Self = Self {
        native_waiter: false,
        console: super::console::Console::EMPTY,
        active: false,
        root_pid: 0,
        honoka_port: 0,
        present_notification: 0,
        window_id: 0,
        width: 0,
        height: 0,
        damage_queue: 0,
        framebuffer: 0,
        framebuffer_bytes: 0,
        input_queue: 0,
        cursor: CursorMode::Framebuffer,
        input_keys: [0; ALTER_EVDEV_KEY_BYTES],
        keyboard_events: [0; ALTER_EVDEV_QUEUE_CAPACITY],
        keyboard_head: 0,
        keyboard_tail: 0,
        mouse_events: [0; ALTER_EVDEV_QUEUE_CAPACITY],
        mouse_head: 0,
        mouse_tail: 0,
        mouse_x: 0,
        mouse_y: 0,
        mouse_position_valid: false,
        guest_pid: 0,
        guest_framebuffer: 0,
        guest_framebuffer_bytes: 0,
        honoka_polls_framebuffer: false,
    };
}

pub struct Runtime {
    #[cfg(target_os = "none")]
    pub queued_file_io: crate::personality::linux::queued_io::Controller,
    pub deferred_mmap: crate::personality::linux::deferred_mmap::Controller,
    pub random: super::random::Generator,
    #[cfg(feature = "syscall-scope")]
    pub(crate) syscall_scope: super::scope_controller::Controller,
    #[cfg(feature = "wait-shape")]
    pub(crate) wait_shape: super::wait_shape::Trace,
    pub read_window: page_window::ReadWindow,
    pub write_window: page_window::WriteWindow,
    /// Accepted fault whose reply has not yet been sent. Not a runnable task.
    pub current_fault_pid: Word,
    #[cfg(target_arch = "x86_64")]
    pub reservation: fault_route::Reservation,
    pub ptys: pty::Ptys,
    pub terminal_controls: [TerminalControl; ALTER_CONTROL_CLIENT_MAX],
    pub clients: [clients::ClientMemory; ALTER_CONTROL_CLIENT_MAX],
    pub internal_shm: Word,
    pub internal_shm_size: Word,
    pub posix_port: Word,
    pub file_reader: super::file_reader::Reader,
    /// 2: cursor grants, 1: positioned grants, 0: legacy rooted open.
    pub rooted_grants: u8,
    pub rooted_channel: super::rooted_channel::Channel,
    pub vfs_watch_queue: Word,
    pub identity_cache: IdentityCache,
    pub posix_shm: Word,
    pub posix_shm_size: Word,
    pub posix_direct_shm: Word,
    pub posix_direct_shm_size: Word,
    pub terminal_port: Word,
    pub terminal_shm: Word,
    pub terminal_shm_size: Word,
    pub terminal_input_notification_id: Word,
    pub timer_port: Word,
    pub clock_reader: guest_clock::GuestClock,
    cpu_accounting: cpu_time::Accounting,
    pub vdso_supported: Option<bool>,
    pub mapping_share_pages_supported: core::cell::Cell<Option<bool>>,
    pub mapping_share_rw_pages_supported: core::cell::Cell<Option<bool>>,
    pub mapping_release_pages_supported: core::cell::Cell<Option<bool>>,
    pub clock_deadline: Option<Word>,
    pub readiness_changes: Word,
    pub pipe_wake_targets: Word,
    pub record_locks: record_locks::Table,
    pub readiness_waiters: readiness::WaiterSlots,
    pub(crate) sleepers: readiness::WaitSlots,
    pub process_timers: bool,
    pub unix_wake_targets: readiness::UnixWakeTargets,
    pub framebuffer_deadline: Option<Word>,
    pub monotonic_ticks: Word,
    pub monotonic_tick_hz: Word,
    pub realtime_anchor: Option<(Word, Word)>,
    pub network_port: Word,
    pub network_shm: Word,
    pub network_shm_size: Word,
    pub tcp_receive: tcp_receive::TcpReceive,
    pub next_ephemeral_port: u16,
    pub next_tcp_description: Word,
    pub highest_duplicated_tcp: Word,
    pub input_port: Word,
    pub input_queue: Word,
    pub input_queue_size: Word,
    pub honoka_port: Word,
    pub honoka_pid: Word,
    pub input_keys: [u8; ALTER_EVDEV_KEY_BYTES],
    pub keyboard_events: [Word; ALTER_EVDEV_QUEUE_CAPACITY],
    pub keyboard_head: usize,
    pub keyboard_tail: usize,
    pub mouse_events: [Word; ALTER_EVDEV_QUEUE_CAPACITY],
    pub mouse_head: usize,
    pub mouse_tail: usize,
    pub graphics: [GraphicsSession; ALTER_GRAPHICS_SESSION_MAX],
    pub(crate) drm_images: crate::personality::linux::drm_surface::Surfaces,
    pub(crate) audio: crate::personality::linux::alsa::Card,
    pub client_shm: Word,
    pub client_shm_size: Word,
    pub loaded_entry: Word,
    pub loaded_segment_count: Word,
    pub exec_image_buffer: Word,
    pub exec_image_buffer_size: Word,
    pub interpreter_image_buffer: Word,
    pub interpreter_image_buffer_size: Word,
    pub exec_snapshot_buffer: Word,
    pub exec_snapshot_buffer_size: Word,
    pub exec_stack_buffer: Word,
    pub exec_stack_buffer_size: Word,
    // Parsed metadata for all cache slots must not occupy the native stack.
    pub image_cache: alloc::boxed::Box<super::image_cache::ImageCache>,
    pub readonly_mapping: ReadonlyOrigins,
    // Optional Alpha protocol support belongs to this supervisor's lifetime.
    pub anonymous_fault_support: core::cell::Cell<u8>,
    pub zero_tail_support: core::cell::Cell<Option<bool>>,
    pub zero_prefix_support: core::cell::Cell<Option<bool>>,
    pub fresh_page_support: core::cell::Cell<Option<bool>>,
    pub large_fault_support: core::cell::Cell<Option<bool>>,
    pub anonymous_run_support: core::cell::Cell<Option<bool>>,
    pub fresh_cluster_support: core::cell::Cell<Option<bool>>,
    pub fresh_run_support: core::cell::Cell<Option<bool>>,
    pub anonymous_writes: write_streams::WriteStreams,
    // Advisory only. Each entry names a VM group, cluster and recent writes.
    pub anonymous_write_history: [core::cell::Cell<(Word, Word, u64)>; 64],
    pub trapped_faults: Word,
    // False for the normal non-strace case. Once enabled it remains true so
    // hot syscall paths can skip all trace-related process-table scans.
    pub trace_ever_enabled: bool,
    // Alpha fixes this count at boot. Zero means we have no valid sample yet.
    // A task's affinity and the set of active CPUs can still change.
    pub online_cores: Word,
    pub proc_cpu_info: alloc::vec::Vec<u8>,
    pub syscall_filters: syscall_filters::Filters,
    pub signals_pending: bool,
    trim_task_slots: bool,
    pub managed: alloc::vec::Vec<ManagedProcess>,
    // Stable PCB slots. VM quiescence can detach a peer while holding
    // only a shared reference to the supervisor.
    pub fault_routes: [core::cell::Cell<FaultRoute>; crate::abi::ALTER_MANAGED_PROCESS_MAX],
    process_index: process_index::ProcessIndex,
    pub pipes: alloc::vec::Vec<LinuxPipe>,
    pub poll_objects: poll_objects::Objects,
    memfd_page_factory: core::cell::RefCell<nanami_runtime::MemoryPageFactory>,
    pub tasks: task_sync::Tasks,
    pub unix_sockets: unix_sockets::Sockets,
}

impl Runtime {
    #[cfg(not(target_os = "none"))]
    fn file_io_mapping_changed(&mut self, _: Word, _: Word, _: Word, _: Word) {}

    pub(crate) fn create_memfd_pages(&self, pages: &mut [Word]) -> Result<bool, nanami_runtime::RequestError> {
        self.memfd_page_factory.borrow_mut().create(pages)
    }

    pub fn new(
        posix_port: Word,
        posix_shm: Word,
        posix_shm_size: Word,
        posix_direct_shm: Word,
        posix_direct_shm_size: Word,
        terminal_port: Word,
        terminal_shm: Word,
        terminal_shm_size: Word,
    ) -> Self {
        Self {
            #[cfg(target_os = "none")]
            queued_file_io: crate::personality::linux::queued_io::Controller::new(),
            deferred_mmap: crate::personality::linux::deferred_mmap::Controller::new(),
            read_window: page_window::ReadWindow::new(),
            random: super::random::Generator::new(),
            #[cfg(feature = "syscall-scope")]
            syscall_scope: super::scope_controller::Controller::monotonic(),
            #[cfg(feature = "wait-shape")]
            wait_shape: super::wait_shape::Trace::new(),
            write_window: page_window::WriteWindow::new(),
            current_fault_pid: 0,
            #[cfg(target_arch = "x86_64")]
            reservation: fault_route::Reservation::default(),
            terminal_controls: [TerminalControl::EMPTY; ALTER_CONTROL_CLIENT_MAX],
            ptys: pty::Ptys::new(),
            clients: [clients::ClientMemory::EMPTY; ALTER_CONTROL_CLIENT_MAX],
            internal_shm: 0,
            internal_shm_size: 0,
            posix_port,
            file_reader: super::file_reader::Reader::EMPTY,
            rooted_grants: match option_env!("NANAMI_READ_CURSOR") {
                Some(value) if matches!(value.as_bytes(), [b'0']) => 1,
                _ => 2,
            },
            rooted_channel: super::rooted_channel::Channel::new(),
            vfs_watch_queue: 0,
            identity_cache: IdentityCache::new(),
            posix_shm,
            posix_shm_size,
            posix_direct_shm,
            posix_direct_shm_size,
            terminal_port,
            terminal_shm,
            terminal_shm_size,
            terminal_input_notification_id: 0,
            timer_port: 0,
            clock_reader: guest_clock::GuestClock::new(),
            cpu_accounting: cpu_time::Accounting::new(),
            vdso_supported: None,
            mapping_share_pages_supported: core::cell::Cell::new(None),
            mapping_share_rw_pages_supported: core::cell::Cell::new(None),
            mapping_release_pages_supported: core::cell::Cell::new(None),
            clock_deadline: None,
            readiness_changes: 0,
            pipe_wake_targets: 0,
            record_locks: record_locks::Table::default(),
            readiness_waiters: readiness::WaiterSlots::new(),
            sleepers: readiness::WaitSlots::new(),
            process_timers: false,
            unix_wake_targets: readiness::UnixWakeTargets::EMPTY,
            framebuffer_deadline: None,
            monotonic_ticks: 0,
            monotonic_tick_hz: 0,
            realtime_anchor: None,
            network_port: 0,
            network_shm: 0,
            network_shm_size: 0,
            tcp_receive: tcp_receive::TcpReceive::new(),
            next_ephemeral_port: 49152,
            next_tcp_description: 1,
            highest_duplicated_tcp: 0,
            input_port: 0,
            input_queue: 0,
            input_queue_size: 0,
            honoka_port: 0,
            honoka_pid: 0,
            input_keys: [0; ALTER_EVDEV_KEY_BYTES],
            keyboard_events: [0; ALTER_EVDEV_QUEUE_CAPACITY],
            keyboard_head: 0,
            keyboard_tail: 0,
            mouse_events: [0; ALTER_EVDEV_QUEUE_CAPACITY],
            mouse_head: 0,
            mouse_tail: 0,
            graphics: [GraphicsSession::EMPTY; ALTER_GRAPHICS_SESSION_MAX],
            drm_images: Default::default(),
            audio: Default::default(),
            client_shm: 0,
            client_shm_size: 0,
            loaded_entry: 0,
            loaded_segment_count: 0,
            exec_image_buffer: 0,
            exec_image_buffer_size: 0,
            interpreter_image_buffer: 0,
            interpreter_image_buffer_size: 0,
            exec_snapshot_buffer: 0,
            exec_snapshot_buffer_size: 0,
            exec_stack_buffer: 0,
            exec_stack_buffer_size: 0,
            image_cache: alloc::boxed::Box::new(super::image_cache::ImageCache::new()),
            readonly_mapping: ReadonlyOrigins::new(),
            anonymous_fault_support: core::cell::Cell::new(0),
            zero_tail_support: core::cell::Cell::new(None),
            zero_prefix_support: core::cell::Cell::new(None),
            fresh_page_support: core::cell::Cell::new(None),
            large_fault_support: core::cell::Cell::new(None),
            anonymous_run_support: core::cell::Cell::new(None),
            fresh_cluster_support: core::cell::Cell::new(None),
            fresh_run_support: core::cell::Cell::new(None),
            anonymous_writes: write_streams::WriteStreams::new(),
            anonymous_write_history: [const { core::cell::Cell::new((0, 0, 0)) }; 64],
            trapped_faults: 0,
            trace_ever_enabled: false,
            // Reuse the placement query for procfs. Keep other builds lazy.
            #[cfg(all(target_arch = "x86_64", target_os = "none"))]
            online_cores: nanami_runtime::request_nanami_info_smp().map_or(0, |info| info.online_cores),
            #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
            online_cores: 0,
            proc_cpu_info: alloc::vec::Vec::new(),
            syscall_filters: syscall_filters::Filters::new(),
            signals_pending: false,
            trim_task_slots: false,
            managed: task_slots::new(),
            fault_routes: [const { core::cell::Cell::new(FaultRoute::Central) }; crate::abi::ALTER_MANAGED_PROCESS_MAX],
            process_index: process_index::ProcessIndex::new(),
            pipes: alloc::vec::Vec::new(),
            poll_objects: poll_objects::Objects::new(),
            memfd_page_factory: core::cell::RefCell::new(nanami_runtime::MemoryPageFactory::new()),
            tasks: task_sync::Tasks::new(),
            unix_sockets: unix_sockets::Sockets::new(),
        }
    }
}

fn root_cwd() -> [u8; LINUX_CWD_MAX] {
    let mut cwd = [0; LINUX_CWD_MAX];
    cwd[0] = b'/';
    cwd
}

fn default_files(terminal_id: Word) -> [LinuxFile; 16] {
    let mut files = [LinuxFile::EMPTY; 16];
    if terminal_id != 0 {
        files[0] = LinuxFile::terminal();
        files[1] = LinuxFile::terminal();
        files[2] = LinuxFile::terminal();
    }
    files
}

fn wait_target_matches(
    child_pid: Word,
    target_pid: Word,
    child_group: Word,
    parent_group: Word,
) -> bool {
    if target_pid == Word::MAX {
        return true;
    }
    if target_pid == 0 {
        return child_group == parent_group;
    }
    if (target_pid as isize) < 0 {
        return (target_pid as isize)
            .checked_neg()
            .is_some_and(|group| group as Word == child_group);
    }
    target_pid == child_pid
}

#[derive(Clone, Copy)]
pub enum ReplyAction {
    Reply(Word, Word, Word),
    FaultContinue {
        hardware_context: crate::process::HardwareContext,
        hardware_context_count: usize,
    },
    DropReply,
}
