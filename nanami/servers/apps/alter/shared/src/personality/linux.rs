#[path = "linux/alsa.rs"]
pub(crate) mod alsa;
#[path = "linux/clone3.rs"]
mod clone3;
#[cfg(feature = "syscall-scope")]
#[path = "linux/scope_outcome.rs"]
mod scope_outcome;
#[cfg(feature = "syscall-scope")]
pub(crate) use scope_outcome::outcome as scoped_outcome;
#[path = "linux/vfork_wait.rs"]
mod vfork_wait;
#[path = "linux/vfork.rs"]
mod vfork;
use vfork::sys_vfork;
#[path = "linux/anonymous_fault.rs"]
mod anonymous_fault;
pub(crate) use anonymous_fault::materialize_anonymous_fault;
#[path = "linux/large_fault.rs"]
mod large_fault;
pub(crate) use large_fault::try_large_fault;
#[path = "linux/snapshot_fault.rs"]
mod snapshot_fault;
pub(crate) use snapshot_fault::materialize_snapshot_fault;
#[path = "linux/path_checks.rs"]
mod path_checks;
#[path = "linux/private_memory.rs"]
mod private_memory;
#[path = "linux/memory_advice.rs"]
mod memory_advice;
#[path = "linux/memory_lock.rs"]
mod memory_lock;
#[path = "linux/memory_sync.rs"]
mod memory_sync;
#[path = "linux/random.rs"]
mod random;
pub(crate) use private_memory::materialize_private_write_fault;
#[path = "linux/seccomp.rs"]
pub(crate) mod seccomp;
#[path = "linux/prctl.rs"]
mod prctl;
#[path = "linux/statfs.rs"]
mod statfs;
#[path = "linux/sysv_shm.rs"]
mod sysv_shm;
#[path = "linux/threads.rs"]
mod threads;
pub(crate) use threads::{start_thread, ThreadEntry};
#[path = "linux/group_exit.rs"]
mod group_exit;
pub(crate) use group_exit::GroupExit;
#[path = "linux/vectored.rs"]
mod vectored;

#[path = "linux/file_io.rs"]
mod file_io;
#[path = "linux/positioned_io.rs"]
mod positioned_io;
#[path = "linux/file_read.rs"]
mod file_read;
use file_io::*;

#[path = "linux/sendfile.rs"]
mod sendfile;

#[path = "linux/input_device.rs"]
mod input_device;
use input_device::*;

#[path = "linux/framebuffer.rs"]
mod framebuffer;
use framebuffer::*;

#[path = "linux/drm.rs"]
mod drm;
#[path = "linux/drm/refresh.rs"]
mod drm_refresh;
#[path = "linux/drm_sync.rs"]
mod drm_sync;
#[path = "linux/virtgpu.rs"]
pub(crate) mod virtgpu;
#[path = "linux/dma_buf.rs"]
mod dma_buf;

#[path = "linux/network_wait.rs"]
mod network_wait;
use network_wait::*;

#[path = "linux/sockets.rs"]
mod sockets;
use sockets::*;

#[path = "linux/socket_ioctl.rs"]
mod socket_ioctl;

#[path = "linux/socket_io.rs"]
mod socket_io;
#[path = "linux/tcp_write.rs"]
mod tcp_write;
#[path = "linux/tcp_status.rs"]
mod tcp_status;
#[path = "linux/tcp_read.rs"]
mod tcp_read;
use socket_io::*;

#[path = "linux/message_io.rs"]
mod message_io;

#[path = "linux/netlink.rs"]
mod netlink;
use netlink::*;

#[path = "linux/fixed_abi.rs"]
mod fixed_abi;
#[path = "linux/guest_memory.rs"]
mod guest_memory;
#[path = "linux/guest_views.rs"]
mod guest_views;
use guest_memory::*;

pub(crate) fn read_guest_slice(
    runtime: &Runtime, pid: Word, address: Word, bytes: &mut [u8],
) -> Result<(), i32> {
    copyin_bytes(runtime, pid, address, bytes)
}

pub(crate) fn write_guest_bytes(
    runtime: &Runtime, pid: Word, address: Word, bytes: &[u8],
) -> Result<(), i32> {
    copyout_owned(runtime, pid, address, bytes)
}

#[path = "linux/network_packet.rs"]
mod network_packet;
use network_packet::*;

#[path = "linux/terminal.rs"]
mod terminal;
use terminal::*;
#[path = "linux/job_control.rs"]
mod job_control;
#[path = "linux/terminal_signals.rs"]
mod terminal_signals;

#[path = "linux/pipe.rs"]
mod pipe;
use pipe::*;
#[path = "linux/eventfd.rs"]
mod eventfd;
#[path = "linux/fd_events.rs"]
mod fd_events;
#[path = "linux/flock.rs"]
mod flock;
#[path = "linux/record_lock.rs"]
mod record_lock;
#[path = "linux/futex.rs"]
pub(crate) mod futex;
#[path = "linux/io_uring.rs"]
mod io_uring;
#[path = "linux/memfd.rs"]
mod memfd;
#[path = "linux/namespace.rs"]
mod namespace;
use namespace::*;
#[path = "linux/pipe_wait.rs"]
mod pipe_wait;
#[path = "linux/pty.rs"]
mod pty;
pub(crate) use memfd::{bus_fault, try_materialize_file_fault};
#[path = "linux/epoll.rs"]
mod epoll;
#[path = "linux/unix.rs"]
mod unix;
#[path = "linux/unix_message.rs"]
mod unix_message;

#[path = "linux/filesystem.rs"]
mod filesystem;
use filesystem::*;
#[path = "linux/readlink.rs"]
mod readlink;
use readlink::{sys_readlink, sys_readlinkat};

#[path = "linux/directory.rs"]
mod directory;
use directory::sys_getdents64;
#[path = "linux/console.rs"]
mod console;

#[path = "linux/virtual_files.rs"]
pub(crate) mod virtual_files;
use virtual_files::*;
#[path = "linux/proc_meminfo.rs"]
mod proc_meminfo;
#[path = "linux/resource_usage.rs"]
mod resource_usage;
#[path = "linux/scheduler.rs"]
mod scheduler;

#[path = "linux/proc_net.rs"]
mod proc_net;

#[path = "linux/procfs.rs"]
mod procfs;
#[path = "linux/fdinfo.rs"]
mod fdinfo;

#[path = "linux/resolver.rs"]
mod resolver;

#[path = "linux/descriptors.rs"]
mod descriptors;
#[path = "linux/fd_range.rs"]
mod fd_range;
use descriptors::*;
#[path = "linux/opening.rs"]
mod opening;
use opening::*;

#[path = "linux/fadvise.rs"]
mod fadvise;
#[path = "linux/sync.rs"]
mod sync;
use sync::*;
#[path = "linux/file_attributes.rs"]
mod file_attributes;
use file_attributes::Update::{Mode, Owner};
#[path = "linux/truncate.rs"]
mod truncate;

#[path = "linux/graphics_session.rs"]
mod graphics_session;
pub(crate) use graphics_session::render_enabled;
use graphics_session::*;

#[path = "linux/framebuffer_info.rs"]
mod framebuffer_info;

#[path = "linux/fork.rs"]
mod fork;
use fork::*;

#[path = "linux/exec_image.rs"]
mod exec_image;
use exec_image::*;

#[path = "linux/exec.rs"]
mod exec;
#[path = "linux/exec_script.rs"]
mod exec_script;
use exec::*;
#[path = "linux/exec_error.rs"]
mod exec_error;
use exec_error::ExecError;

#[path = "linux/metadata.rs"]
pub(crate) mod metadata;
#[path = "linux/stat.rs"]
mod stat;
use metadata::*;

#[path = "linux/sysinfo.rs"]
mod sysinfo;
#[path = "linux/system.rs"]
mod system;
use system::*;

#[path = "linux/vm.rs"]
mod vm;
use vm::*;
#[path = "linux/memory_protection.rs"]
mod memory_protection;
#[path = "linux/program_break.rs"]
mod program_break;
use program_break::sys_brk;

#[path = "linux/wait_signals.rs"]
mod wait_signals;
use wait_signals::*;
#[path = "linux/signal_syscalls.rs"]
mod signal_syscalls;
use signal_syscalls::*;
#[path = "linux/signal_frame.rs"]
mod signal_frame;
#[path = "linux/signal_timers.rs"]
mod signal_timers;
#[path = "linux/posix_timers.rs"]
mod posix_timers;
#[path = "linux/signals_runtime.rs"]
pub mod signals_runtime;
#[path = "linux/orphans.rs"]
mod orphans;

#[path = "linux/readiness.rs"]
mod readiness;
#[path = "linux/poll_set.rs"]
mod poll_set;
use poll_set::*;
#[path = "linux/poll_timeout.rs"]
mod poll_timeout;
use poll_timeout::*;
#[path = "linux/poll_wait.rs"]
mod poll_wait;
use poll_wait::sys_poll_action;
#[path = "linux/socket_readiness.rs"]
mod socket_readiness;
use socket_readiness::socket_readiness;

#[path = "linux/clocks.rs"]
mod clocks;
use clocks::*;
#[path = "linux/affinity.rs"]
mod affinity;
use affinity::*;
#[path = "linux/clock_events.rs"]
mod clock_events;
#[path = "linux/realtime.rs"]
mod realtime;
use clock_events::arm_clock_timer;
#[cfg(feature = "wait-shape")]
#[path = "linux/wait_shape.rs"]
mod wait_shape;

#[path = "linux/tracing.rs"]
mod tracing;
use tracing::*;
pub(crate) use tracing::record_trapped_syscall;
#[path = "linux/diagnostics.rs"]
pub(crate) mod diagnostics;

#[path = "linux/file_mapping.rs"]
mod file_mapping;
#[path = "linux/anonymous_mapping.rs"]
mod anonymous_mapping;
#[path = "linux/address_gap.rs"]
mod address_gap;
#[path = "linux/file_snapshot.rs"]
mod file_snapshot;
#[path = "linux/file_remap.rs"]
mod file_remap;
#[path = "linux/memory_copy.rs"]
mod memory_copy;
use memory_copy::*;

#[path = "linux/exec_strings.rs"]
mod exec_strings;
use exec_strings::*;

#[path = "linux/exec_stack.rs"]
mod exec_stack;
use exec_stack::*;

#[path = "linux/paths.rs"]
mod paths;
#[path = "linux/path_string.rs"]
mod path_string;
use paths::*;

#[path = "linux/errors.rs"]
mod errors;
use errors::*;

#[path = "linux/constants.rs"]
mod constants;
use constants::*;

use nanami_client::{gfx::honoka, input, net, posix, vfs};
use nanami_runtime::{RequestError, Word};

use crate::abi::{
    ALTER_DEFAULT_SHM_BYTES, ALTER_IO_OFFSET, ALTER_LAUNCH_MAX_ARGS,
    SLOT_HONOKA_PRESENT_NOTIFICATION_BASE, SLOT_HONOKA_SERVICE, SLOT_INPUT_SERVICE,
    SLOT_NETWORK_SERVICE,
};
use crate::arch::{self, PLATFORM, STAT_SIZE};
use crate::common::virtual_fs::{self, VirtualNode};
use crate::elf::ElfMetadata;
use crate::loader::LoadError;
use crate::personality;
use crate::process::{
    read_register_value, write_exec_registers, write_register_value,
    write_syscall_return, LinuxSyscallContext, REG_FS_BASE,
};
use crate::state::{
    IdentityField, LinuxFile, LinuxFileKind, OsPersonality, Runtime, LINUX_CWD_MAX, LINUX_FD_MAX,
    LINUX_PIPE_BUF, LINUX_PIPE_BYTES, LINUX_TERMINAL_LINE_MAX,
};

#[cfg(target_arch = "x86_64")]
#[path = "linux/arch/x86_64.rs"]
mod arch_syscalls;

#[cfg(target_arch = "aarch64")]
#[path = "linux/arch/aarch64.rs"]
mod arch_syscalls;

pub use arch_syscalls::*;

#[path = "linux/identity.rs"]
mod identity;
#[path = "linux/credentials.rs"]
mod credentials;
#[path = "linux/user_namespace.rs"]
mod user_namespace;
#[path = "linux/pid_namespace.rs"]
mod pid_namespace;
#[path = "linux/inotify.rs"]
mod inotify;
#[path = "linux/pidfd.rs"]
mod pidfd;
#[path = "linux/priority.rs"]
mod priority;
#[path = "linux/drm_surface.rs"]
pub(crate) mod drm_surface;
#[path = "linux/deferred_mmap.rs"]
pub mod deferred_mmap;
#[path = "linux/fault_peer.rs"]
pub mod fault_peer;
#[cfg(target_os = "none")]
#[path = "linux/queued_io.rs"]
pub mod queued_io;

#[derive(Clone, Copy)]
pub enum EmulationAction {
    Return(isize),
    Resume,
    RestoreSignalFrame,
    Park,
    Exit(Word),
    Unsupported(Word),
}

pub fn dispatch_syscall(
    runtime: &mut Runtime,
    native_pid: Word,
    context: LinuxSyscallContext,
) -> EmulationAction {
    #[cfg(feature = "wait-shape")]
    runtime.wait_shape.syscall(native_pid, context.number);
    if let Some(action) = unix::dispatch(runtime, native_pid, context) {
        trace_syscall_action(runtime, native_pid, context, action);
        return action;
    }
    #[cfg(target_os = "none")]
    if let Some(action) = queued_io::start(runtime, native_pid, context) {
        trace_syscall_action(runtime, native_pid, context, action);
        return action;
    }
    let mut context = context;
    if let Err(errno) = pid_namespace::translate(runtime, native_pid, &mut context) {
        return EmulationAction::Return(-(errno as isize));
    }
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    if fault_peer::touches_window(context.number, context.args)
        // Isolated receivers never reserve an address in the guest VM.
        // Translation barriers and filter synchronization remain independent.
        && runtime.managed_process(native_pid).is_some_and(|p|
            p.mode == nanami_uapi::alter::ExecutionMode::UnderTheDesk)
        && fault_peer::detach_peers(runtime, native_pid).is_err()
    {
        return EmulationAction::Return(-(EIO as isize));
    }
    let mut result = match context.number {
        SYS_READ => {
            let mut action = sys_read_action(
                runtime,
                native_pid,
                context.args[0],
                context.args[1],
                context.args[2],
                context,
            );
            if matches!(action, EmulationAction::Return(value) if value == -(EAGAIN as isize)) {
                action = match pty::park(runtime, native_pid, context) {
                    Ok(true) => EmulationAction::Park,
                    Err(errno) => EmulationAction::Return(-(errno as isize)),
                    Ok(false) if pipe_wait::park(runtime, native_pid, context) => {
                        EmulationAction::Park
                    }
                    Ok(false) => action,
                };
            }
            trace_critical_action(runtime, native_pid, context, action);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_WRITE => sys_write(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_SENDFILE => sendfile::sys_sendfile(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
        ),
        SYS_PREAD64 | SYS_PWRITE64 => sys_positioned_io(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
            context.number == SYS_PWRITE64,
        ),
        SYS_READV => sys_readv(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_WRITEV => sys_writev(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_NANOSLEEP | SYS_CLOCK_NANOSLEEP => {
            let action = if context.number == SYS_CLOCK_NANOSLEEP {
                sys_clock_nanosleep_action(runtime, native_pid, context)
            } else {
                sys_nanosleep_action(runtime, native_pid, context)
            };
            trace_critical_action(runtime, native_pid, context, action);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_GETDENTS64 => sys_getdents64(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_CREAT => sys_open(
            runtime,
            native_pid,
            context.args[0],
            LINUX_O_WRONLY | LINUX_O_CREAT | LINUX_O_TRUNC,
            context.args[1],
        ),
        SYS_OPEN => sys_open(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_OPENAT => sys_openat(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
        ),
        SYS_CLOSE => sys_close(runtime, native_pid, context.args[0]),
        SYS_FLOCK => flock::lock(runtime, native_pid, context.args[0], context.args[1]),
        SYS_FADVISE64 => fadvise::advise(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
        ),
        SYS_FSYNC | SYS_FDATASYNC => sys_fsync(runtime, native_pid, context.args[0]),
        SYS_SYNCFS => sys_syncfs(runtime, native_pid, context.args[0]),
        SYS_SYNC => sys_sync(runtime),
        SYS_FTRUNCATE => {
            truncate::sys_ftruncate(runtime, native_pid, context.args[0], context.args[1])
        }
        SYS_FALLOCATE => truncate::sys_fallocate(
            runtime, native_pid, context.args[0], context.args[1], context.args[2], context.args[3],
        ),
        SYS_MEMFD_CREATE => memfd::create(runtime, native_pid, context.args[0], context.args[1]),
        SYS_IO_URING_SETUP => {
            io_uring::setup(runtime, native_pid, context.args[0], context.args[1])
        }
        SYS_IO_URING_REGISTER => io_uring::register(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
        ),
        SYS_IO_URING_ENTER => {
            let action = io_uring::enter(runtime, native_pid, context);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_DUP => sys_dup(runtime, native_pid, context.args[0]),
        SYS_DUP2 => sys_dup2(runtime, native_pid, context.args[0], context.args[1]),
        SYS_DUP3 => sys_dup3(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_PIPE => sys_pipe(runtime, native_pid, context.args[0], 0),
        SYS_PIPE2 => sys_pipe(runtime, native_pid, context.args[0], context.args[1]),
        SYS_TIMERFD_CREATE => {
            fd_events::timer_create(runtime, native_pid, context.args[0], context.args[1])
        }
        SYS_TIMERFD_SETTIME => fd_events::timer_set(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
        ),
        SYS_TIMERFD_GETTIME => {
            fd_events::timer_get(runtime, native_pid, context.args[0], context.args[1])
        }
        SYS_SIGNALFD | SYS_SIGNALFD4 => fd_events::signal_create(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            if context.number == SYS_SIGNALFD {
                0
            } else {
                context.args[3]
            },
        ),
        SYS_EVENTFD | SYS_EVENTFD2 => eventfd::create(
            runtime,
            native_pid,
            context.args[0],
            if context.number == SYS_EVENTFD {
                0
            } else {
                context.args[1]
            },
        ),
        SYS_EPOLL_CREATE | SYS_EPOLL_CREATE1 => {
            if context.number == SYS_EPOLL_CREATE && context.args[0] as i32 <= 0 {
                Err(EINVAL)
            } else {
                epoll::create(
                    runtime,
                    native_pid,
                    if context.number == SYS_EPOLL_CREATE {
                        0
                    } else {
                        context.args[0]
                    },
                )
            }
        }
        SYS_EPOLL_CTL => epoll::control(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
        ),
        SYS_SOCKET => sys_socket(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_CONNECT => {
            let action = sys_connect_action(runtime, native_pid, context);
            trace_critical_action(runtime, native_pid, context, action);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_BIND => sys_bind(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_LISTEN => sys_listen(runtime, native_pid, context.args[0]),
        SYS_ACCEPT | SYS_ACCEPT4 => {
            let action = sys_accept_action(runtime, native_pid, context);
            trace_critical_action(runtime, native_pid, context, action);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_SENDTO => sys_sendto(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[4],
            context.args[5],
        ),
        SYS_SENDMMSG => message_io::send_many(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
        ),
        SYS_SENDMSG => sys_sendmsg(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_RECVMSG => {
            let action = sys_recvmsg_action(runtime, native_pid, context);
            trace_critical_action(runtime, native_pid, context, action);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_RECVFROM => {
            let action = sys_recvfrom_action(runtime, native_pid, context);
            trace_critical_action(runtime, native_pid, context, action);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_SHUTDOWN => sys_shutdown(runtime, native_pid, context.args[0]),
        SYS_GETSOCKNAME => sys_getsockname(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            false,
        ),
        SYS_GETPEERNAME => sys_getsockname(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            true,
        ),
        SYS_SETSOCKOPT => sys_setsockopt(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
            context.args[4],
        ),
        SYS_GETSOCKOPT => sys_getsockopt(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
            context.args[4],
        ),
        SYS_POLL | SYS_PPOLL | SYS_SELECT | SYS_PSELECT6 | SYS_EPOLL_WAIT | SYS_EPOLL_PWAIT => {
            let action = sys_poll_action(runtime, native_pid, context);
            trace_critical_action(runtime, native_pid, context, action);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_STAT => sys_stat(runtime, native_pid, context.args[0], context.args[1]),
        SYS_LSTAT => sys_lstat(runtime, native_pid, context.args[0], context.args[1]),
        SYS_SYMLINK => namespace::symlink(
            runtime,
            native_pid,
            context.args[0],
            LINUX_AT_FDCWD,
            context.args[1],
        ),
        SYS_FCHDIR => namespace::fchdir(runtime, native_pid, context.args[0]),
        SYS_SYMLINKAT => namespace::symlink(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_FSTAT => sys_fstat(runtime, native_pid, context.args[0], context.args[1]),
        SYS_CHMOD => file_attributes::at(
            runtime, native_pid, LINUX_AT_FDCWD, context.args[0], Mode(context.args[1]), 0,
        ),
        SYS_FCHMOD => file_attributes::descriptor(runtime, native_pid, context.args[0], Mode(context.args[1])),
        SYS_FCHMODAT | SYS_FCHMODAT2 => file_attributes::at(
            runtime, native_pid, context.args[0], context.args[1], Mode(context.args[2]),
            if context.number == SYS_FCHMODAT2 { context.args[3] } else { 0 },
        ),
        SYS_CHOWN | SYS_LCHOWN => file_attributes::at(
            runtime, native_pid, LINUX_AT_FDCWD, context.args[0],
            Owner { uid: context.args[1], gid: context.args[2] },
            if context.number == SYS_LCHOWN { file_attributes::AT_SYMLINK_NOFOLLOW } else { 0 },
        ),
        SYS_FCHOWN => file_attributes::descriptor(
            runtime, native_pid, context.args[0], Owner { uid: context.args[1], gid: context.args[2] },
        ),
        SYS_FCHOWNAT => file_attributes::at(
            runtime, native_pid, context.args[0], context.args[1],
            Owner { uid: context.args[2], gid: context.args[3] }, context.args[4],
        ),
        SYS_NEWFSTATAT => sys_newfstatat(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
        ),
        SYS_SETXATTR | SYS_LSETXATTR | SYS_FSETXATTR
        | SYS_GETXATTR | SYS_LGETXATTR | SYS_FGETXATTR
        | SYS_LISTXATTR | SYS_LLISTXATTR | SYS_FLISTXATTR
        | SYS_REMOVEXATTR | SYS_LREMOVEXATTR | SYS_FREMOVEXATTR =>
            metadata::xattr(runtime, native_pid, context),
        SYS_STATX => sys_statx(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[4],
        ),
        SYS_LSEEK => sys_lseek(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_MMAP => {
            // File lookup uses an unsigned int. The syscall register may
            // contain nonzero upper bits, including Chromium's shared buffers.
            // Both the deferred plan and immediate lookup need the same FD.
            let mut context = context;
            context.args[4] = context.args[4] as u32 as Word;
            if let Some(started) = deferred_mmap::start(runtime, native_pid, context) {
                match started {
                    Ok(()) => return EmulationAction::Park,
                    Err(errno) => Err(errno),
                }
            } else { sys_mmap(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
            context.args[4],
            context.args[5],
            ) }
        },
        SYS_MPROTECT => sys_mprotect(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_MUNMAP => vm::guest_munmap(runtime, native_pid, context.args[0], context.args[1]),
        SYS_MSYNC => sys_msync(runtime, native_pid, context.args[0], context.args[1], context.args[2] as u32),
        SYS_MINCORE => memory_advice::mincore(runtime, native_pid, context.args[0], context.args[1], context.args[2]),
        SYS_GET_MEMPOLICY => memory_advice::get_mempolicy(runtime, native_pid, context.args),
        SYS_SYNC_FILE_RANGE => sync::sync_file_range(runtime, native_pid, context.args),
        SYS_MLOCK | SYS_MUNLOCK => memory_lock::change(
            runtime, native_pid, context.args[0], context.args[1], context.number == SYS_MLOCK,
        ),
        SYS_MADVISE => sys_madvise(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_MREMAP => sys_mremap(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
            context.args[4],
        ),
        SYS_BRK => sys_brk(runtime, native_pid, context.args[0]),
        SYS_IOCTL if drm::is_display_request(context.args[1]) => {
            let fd = context.args[0];
            let address = context.args[2];
            let result = runtime.linux_file(native_pid, fd).ok_or(EBADF)
                .and_then(|file| drm::submit_display(runtime, native_pid, file, context.args[1], address));
            match result {
                Ok(None) => Ok(0),
                Ok(Some(plan)) => match drm_sync::wait_commit(runtime, native_pid, context, plan) {
                    Ok(None) => return EmulationAction::Park,
                    Ok(Some(value)) => Ok(value),
                    Err(errno) => Err(errno),
                },
                Err(errno) => Err(errno),
            }
        }
        SYS_IOCTL if context.args[1] as u32 == drm_refresh::WAIT_VBLANK => {
            match drm::wait_vblank(runtime, native_pid, context.args[0], context.args[2]) {
                Ok(None) => Ok(0),
                Ok(Some(deadline)) => match poll_wait::park_vblank(runtime, native_pid, context, deadline) {
                    Ok(()) => return EmulationAction::Park,
                    Err(errno) => Err(errno),
                },
                Err(errno) => Err(errno),
            }
        }
        SYS_IOCTL if virtgpu::is_request(runtime, native_pid, &context) => {
            match virtgpu::ioctl(runtime, native_pid, context) {
                Ok(None) => return EmulationAction::Park,
                Ok(Some(value)) => Ok(value),
                Err(errno) => Err(errno),
            }
        }
        SYS_IOCTL if drm_sync::is_request(context.args[1]) => {
            match drm_sync::ioctl(runtime, native_pid, context) {
                Ok(None) => return EmulationAction::Park,
                Ok(Some(value)) => Ok(value),
                Err(errno) => Err(errno),
            }
        }
        SYS_IOCTL => sys_ioctl(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_FCNTL if matches!(context.args[1] as u32 as Word,
            LINUX_F_GETLK | LINUX_F_SETLK | LINUX_F_SETLKW
            | LINUX_F_OFD_GETLK | LINUX_F_OFD_SETLK | LINUX_F_OFD_SETLKW) => {
            match record_lock::fcntl(runtime, native_pid, context) {
                Ok(None) => return EmulationAction::Park,
                Ok(Some(value)) => Ok(value),
                Err(errno) => Err(errno),
            }
        }
        SYS_FCNTL => sys_fcntl(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_RT_SIGACTION => sys_rt_sigaction(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
        ),
        SYS_RT_SIGPROCMASK => sys_rt_sigprocmask(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
        ),
        SYS_RT_SIGRETURN => return EmulationAction::RestoreSignalFrame,
        SYS_RT_SIGPENDING => {
            sys_rt_sigpending(runtime, native_pid, context.args[0], context.args[1])
        }
        SYS_RT_SIGTIMEDWAIT => return sys_rt_sigtimedwait(runtime, native_pid, context),
        SYS_PAUSE => {
            runtime.park_signal_waiter(native_pid, Word::MAX, context);
            return EmulationAction::Park;
        }
        SYS_TKILL => sys_tgkill(
            runtime,
            native_pid,
            runtime.thread_group(context.args[0]),
            context.args[0],
            context.args[1],
            None,
        ),
        SYS_TGKILL | SYS_RT_TGSIGQUEUEINFO => sys_tgkill(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            (context.number == SYS_RT_TGSIGQUEUEINFO).then_some(context.args[3]),
        ),
        SYS_RT_SIGQUEUEINFO => sys_sigqueue(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_SIGALTSTACK => sys_sigaltstack(runtime, native_pid, context.args[0], context.args[1]),
        SYS_RT_SIGSUSPEND => {
            let action = sys_rt_sigsuspend(runtime, native_pid, context);
            trace_critical_action(runtime, native_pid, context, action);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_GETPID => pid_namespace::tgid(runtime, native_pid),
        SYS_CLONE if context.args[0] & clone3::CLONE_VFORK != 0 => {
            let action = clone3::finish(runtime, native_pid, context, context);
            trace_critical_action(runtime, native_pid, context, action);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_CLONE | SYS_FORK => sys_fork(runtime, native_pid, context),
        SYS_CLONE3 => {
            let action = clone3::clone3(runtime, native_pid, context);
            trace_critical_action(runtime, native_pid, context, action);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_SECCOMP => seccomp::syscall(runtime, native_pid, context.args),
        SYS_PRCTL if context.args[0] as u32 == 21 => {
            Ok(if runtime.syscall_filters.active(native_pid) { 2 } else { 0 })
        }
        SYS_PRCTL if context.args[0] as u32 == 22 => {
            seccomp::set_mode(runtime, native_pid, context.args[1], context.args[2])
        }
        SYS_PRCTL => prctl::prctl(runtime, native_pid, context.args),
        SYS_SETRESUID | SYS_SETRESGID => {
            let field = if context.number == SYS_SETRESUID { IdentityField::RealUser } else { IdentityField::RealGroup };
            user_namespace::validate_ids(runtime, native_pid, context.number == SYS_SETRESUID, &context.args[..3])
                .and_then(|_| map_word(identity::visible_for(runtime, native_pid, field)))
                .and_then(|id| prctl::setresid(id as u32, context.args))
        }
        SYS_SHMGET => sysv_shm::get(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_SHMAT => sysv_shm::attach(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_SHMCTL => sysv_shm::control(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_SHMDT => sysv_shm::detach(runtime, native_pid, context.args[0]),
        SYS_FSTATFS => statfs::fstatfs(runtime, native_pid, context.args[0], context.args[1]),
        SYS_STATFS => statfs::statfs(runtime, native_pid, context.args[0], context.args[1]),
        SYS_VFORK => {
            let action = sys_vfork(runtime, native_pid, context);
            trace_critical_action(runtime, native_pid, context, action);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_EXECVE => {
            let action = match sys_execve(
                runtime,
                native_pid,
                context.args[0],
                context.args[1],
                context.args[2],
            ) {
                Ok(()) => EmulationAction::Resume,
                // Once exec has replaced the image, its old syscall PC is invalid.
                Err(ExecError::ImageReplaced) => EmulationAction::Exit(127),
                Err(ExecError::Errno(errno)) => EmulationAction::Return(-(errno as isize)),
            };
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_WAIT4 => {
            let action = sys_wait4(runtime, native_pid, context);
            trace_critical_action(runtime, native_pid, context, action);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_GETPPID => pid_namespace::ppid(runtime, native_pid),
        SYS_TIME => sys_time(runtime, native_pid, context.args[0]),
        SYS_GETTIMEOFDAY => sys_gettimeofday(runtime, native_pid, context.args[0]),
        SYS_GETRUSAGE => resource_usage::get(runtime, native_pid, context.args[0], context.args[1]),
        SYS_TIMER_CREATE => posix_timers::create(runtime, native_pid, context.args[0], context.args[1], context.args[2]),
        SYS_TIMER_SETTIME => posix_timers::set(runtime, native_pid, context.args[0], context.args[1], context.args[2], context.args[3]),
        SYS_TIMER_GETTIME => posix_timers::get(runtime, native_pid, context.args[0], context.args[1]),
        SYS_TIMER_GETOVERRUN => posix_timers::overrun(runtime, native_pid, context.args[0]),
        SYS_TIMER_DELETE => posix_timers::delete(runtime, native_pid, context.args[0]),
        SYS_GETITIMER => signal_timers::get(runtime, native_pid, context.args[0], context.args[1]),
        SYS_ALARM => signal_timers::alarm(runtime, native_pid, context.args[0]),
        SYS_SETITIMER => signal_timers::set(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_EXIT | SYS_EXIT_GROUP => {
            if context.number == SYS_EXIT_GROUP {
                GroupExit::Code(context.args[0]).exit_peers(runtime, native_pid);
            }
            let action = EmulationAction::Exit(context.args[0]);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
        SYS_UNAME => sys_uname(runtime, native_pid, context.args[0]),
        SYS_SYSINFO => sysinfo::sysinfo(runtime, native_pid, context.args[0]),
        SYS_GETCWD => sys_getcwd(runtime, native_pid, context.args[0], context.args[1]),
        SYS_CHROOT => filesystem::sys_chroot(runtime, native_pid, context.args[0]),
        SYS_CHDIR => sys_chdir(runtime, native_pid, context.args[0]),
        SYS_UMASK => runtime.set_umask(native_pid, context.args[0]).ok_or(ESRCH),
        SYS_MKDIR => sys_mkdir(runtime, native_pid, context.args[0], context.args[1]),
        SYS_RMDIR => sys_rmdir(runtime, native_pid, context.args[0]),
        SYS_RENAME => sys_rename(runtime, native_pid, context.args[0], context.args[1]),
        SYS_LINK => sys_link(runtime, native_pid, context.args[0], context.args[1]),
        SYS_UNLINK => sys_unlink(runtime, native_pid, context.args[0]),
        SYS_READLINK => sys_readlink(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_ACCESS => sys_faccessat(
            runtime, native_pid, LINUX_AT_FDCWD, context.args[0], context.args[1], 0,
        ),
        SYS_FACCESSAT2 => sys_faccessat(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
        ),
        SYS_MKDIRAT => sys_mkdirat(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_MKNOD => sys_mknod(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_MKNODAT => sys_mknodat(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
        ),
        SYS_UNLINKAT => sys_unlinkat(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_LINKAT => sys_linkat(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
            context.args[4],
        ),
        SYS_RENAMEAT | SYS_RENAMEAT2 => sys_renameat(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
            if context.number == SYS_RENAMEAT2 { context.args[4] as u32 } else { 0 },
        ),
        SYS_READLINKAT => sys_readlinkat(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            context.args[3],
        ),
        SYS_FACCESSAT => sys_faccessat(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            0,
        ),
        SYS_UNSHARE => user_namespace::unshare(runtime, native_pid, context.args[0]),
        SYS_CLOSE_RANGE => descriptors::close_range(
            runtime, native_pid, context.args[0], context.args[1], context.args[2],
        ),
        SYS_INOTIFY_INIT | SYS_INOTIFY_INIT1 => inotify::create(runtime, native_pid,
            if context.number == SYS_INOTIFY_INIT1 { context.args[0] } else { 0 }),
        SYS_INOTIFY_ADD_WATCH => inotify::add(runtime, native_pid, context.args[0], context.args[1], context.args[2]),
        SYS_INOTIFY_RM_WATCH => inotify::remove(runtime, native_pid, context.args[0], context.args[1]),
        SYS_PIDFD_OPEN => pidfd::open(runtime, native_pid, context.args[0], context.args[1]),
        SYS_PIDFD_SEND_SIGNAL => pidfd::send_signal(runtime, native_pid, context.args),
        SYS_GETPRIORITY | SYS_SETPRIORITY => priority::dispatch(runtime, native_pid, context),
        SYS_SCHED_SETATTR | SYS_SCHED_GETATTR
        | SYS_SCHED_SETPARAM | SYS_SCHED_GETPARAM | SYS_SCHED_SETSCHEDULER
        | SYS_SCHED_GETSCHEDULER | SYS_SCHED_GET_PRIORITY_MAX | SYS_SCHED_GET_PRIORITY_MIN =>
            scheduler::dispatch(runtime, native_pid, context),
        SYS_NAME_TO_HANDLE_AT => {
            let flags = context.args[4];
            if flags & !(LINUX_AT_EMPTY_PATH | 0x400) != 0 { Err(EINVAL) }
            else {
                let bytes = read_c_string(runtime, native_pid, context.args[1]);
                bytes.and_then(|bytes| {
                    if bytes == 0 && flags & LINUX_AT_EMPTY_PATH != 0 {
                        runtime.linux_file(native_pid, context.args[0]).ok_or(EBADF)?;
                    } else {
                        namespace::stat_at(runtime, native_pid, context.args[0], bytes, flags & 0x400 != 0)?;
                    }
                    Err(EOPNOTSUPP) // This VFS has no exportable file-handle authority.
                })
            }
        }
        SYS_OPEN_BY_HANDLE_AT => Err(EPERM), // No CAP_DAC_READ_SEARCH is granted.
        SYS_WAITID => return wait_signals::sys_waitid(runtime, native_pid, context, None),
        SYS_GETGROUPS => credentials::getgroups(context.args[0]),
        SYS_SETGROUPS if runtime.managed_process(native_pid).is_some_and(|p| p.rootfs.user_ids.serial != 0) => Err(EPERM),
        SYS_SETGROUPS => credentials::setgroups(context.args[0]),
        SYS_CAPGET | SYS_CAPSET => credentials::capabilities(runtime, native_pid, context),
        SYS_SETFSUID => map_word(identity::visible_for(runtime, native_pid, IdentityField::EffectiveUser)),
        SYS_SETFSGID => map_word(identity::visible_for(runtime, native_pid, IdentityField::EffectiveGroup)),
        SYS_GETUID | SYS_GETEUID | SYS_GETGID | SYS_GETEGID => {
            let field = identity::GETTERS.iter().find(|(nr, _)| *nr == context.number)
                .map(|(_, field)| *field);
            match field {
                Some(field) => map_word(identity::visible_for(runtime, native_pid, field)),
                None => Err(ENOSYS),
            }
        }
        SYS_SETUID | SYS_SETGID => {
            let field = if context.number == SYS_SETUID { IdentityField::RealUser } else { IdentityField::RealGroup };
            user_namespace::validate_ids(runtime, native_pid, context.number == SYS_SETUID, &context.args[..1])
                .and_then(|_| map_word(identity::visible_for(runtime, native_pid, field)))
                .and_then(|id| prctl::setid(id as u32, context.args[0]))
        }
        SYS_GETRESUID => sys_getresid(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            true,
        ),
        SYS_GETRESGID => sys_getresid(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
            false,
        ),
        SYS_SETPGID => runtime
            .set_process_group(native_pid, context.args[0], context.args[1])
            .map(|_| 0)
            .map_err(job_control::errno),
        SYS_GETPGID => sys_getpgid(runtime, native_pid, context.args[0]),
        SYS_GETPGRP => runtime
            .process_group(native_pid, 0)
            .map(|id| pid_namespace::visible(runtime, native_pid, id))
            .map_err(job_control::errno),
        SYS_SETSID => runtime
            .create_session(native_pid)
            .map(|id| pid_namespace::visible(runtime, native_pid, id))
            .map_err(job_control::errno),
        SYS_GETSID => runtime
            .process_session(native_pid, context.args[0])
            .map(|id| pid_namespace::visible(runtime, native_pid, id))
            .map_err(job_control::errno),
        SYS_KILL => {
            // Linux pid_t and int are 32 bits. libc can leave the upper
            // register half clear even for a negative process group.
            let target = context.args[0] as i32 as Word;
            let signal = context.args[1] as u32 as Word;
            let result = sys_kill(runtime, native_pid, target, signal);
            if signal != 0
                && runtime
                    .managed_process(native_pid)
                    .is_none_or(|process| process.exited)
            {
                return EmulationAction::Exit(128 + signal);
            }
            result
        }
        SYS_ARCH_PRCTL => sys_arch_prctl(runtime, native_pid, context.args[0], context.args[1]),
        SYS_GETTID => pid_namespace::tid(runtime, native_pid),
        SYS_SCHED_YIELD => {
            // The fault reply requeues the caller at its CPU's ready-queue tail.
            // An explicit yield here would yield Alter, not the trapped thread.
            Ok(0)
        }
        SYS_GETCPU => sys_getcpu(runtime, native_pid, context.args[0], context.args[1]),
        SYS_SCHED_SETAFFINITY => sys_sched_setaffinity(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_SCHED_GETAFFINITY => sys_sched_getaffinity(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_SET_TID_ADDRESS => futex::set_tid(runtime, native_pid, context.args[0])
            .and_then(|tid| pid_namespace::tid(runtime, tid)),
        SYS_CLOCK_GETTIME => {
            sys_clock_gettime(runtime, native_pid, context.args[0], context.args[1])
        }
        SYS_CLOCK_GETRES => sys_clock_getres(runtime, native_pid, context.args[0], context.args[1]),
        SYS_UTIMES => sys_utime_path(runtime, native_pid, context.args[0]),
        SYS_FUTIMESAT => sys_utime_at(runtime, native_pid, context.args[0], context.args[1], 0),
        SYS_UTIMENSAT => sys_utime_at(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[3],
        ),
        SYS_SET_ROBUST_LIST => {
            futex::set_robust(runtime, native_pid, context.args[0], context.args[1])
        }
        SYS_GET_ROBUST_LIST => futex::get_robust(
            runtime,
            native_pid,
            context.args[0],
            context.args[1],
            context.args[2],
        ),
        SYS_GETRANDOM => random::getrandom(runtime, native_pid, context.args[0], context.args[1], context.args[2]),
        SYS_GETRLIMIT | SYS_SETRLIMIT | SYS_PRLIMIT64 => sys_getrlimit(runtime, native_pid, context),
        SYS_FUTEX => return futex::dispatch(runtime, native_pid, context),
        SYS_RSEQ => Err(ENOSYS),
        _ => {
            let action = EmulationAction::Unsupported(context.number);
            trace_syscall_action(runtime, native_pid, context, action);
            return action;
        }
    };

    if result == Err(EAGAIN) {
        match pty::park(runtime, native_pid, context) {
            Ok(true) => return EmulationAction::Park,
            Err(errno) => result = Err(errno),
            Ok(false) => {}
        }
    }
    if result == Err(EAGAIN) {
        match alsa::park(runtime, native_pid, context) {
            Ok(true) => return EmulationAction::Park,
            Err(errno) => result = Err(errno),
            Ok(false) => {}
        }
    }
    if result == Err(EAGAIN)
        && (pipe_wait::park(runtime, native_pid, context)
            || flock::park(runtime, native_pid, context))
    {
        let action = EmulationAction::Park;
        trace_syscall_action(runtime, native_pid, context, action);
        return action;
    }
    // PCM underrun uses EPIPE for recovery without delivering SIGPIPE.
    if result == Err(EPIPE) && !alsa::is_audio_io(runtime, native_pid, context) {
        let _ = signals_runtime::queue(
            runtime,
            native_pid,
            crate::common::signals::Info::new(13, 0, native_pid),
        );
    }
    let value = result_to_linux_return(result);
    trace_critical_syscall(runtime, native_pid, context, value);
    let action = EmulationAction::Return(value);
    trace_syscall_action(runtime, native_pid, context, action);
    action
}

pub use clock_events::{elapsed_alarm_hint, handle_timer_notification};
pub use descriptors::{close_process_files, close_process_files_checked};
pub use input_device::wake_device_readers;
pub use network_wait::wake_network_waiters;
pub use poll_wait::{
    handle_readiness_changes, handle_readiness_notification, wake_readiness_waiters,
};
pub use terminal::wake_terminal_readers;
pub use terminal_signals::handle_terminal_input;
pub use wait_signals::wake_waiter_for_child;
