use super::{
    read_shm_u64, read_target_memory, EmulationAction, LinuxSyscallContext, Runtime, Word, ENOSYS,
    SYS_ACCESS, SYS_ARCH_PRCTL, SYS_BRK, SYS_CHDIR, SYS_CHOWN, SYS_CLOCK_GETTIME, SYS_CLONE,
    SYS_CLOSE, SYS_CREAT, SYS_DUP, SYS_DUP2, SYS_DUP3, SYS_EXECVE, SYS_EXIT, SYS_EXIT_GROUP,
    SYS_FACCESSAT, SYS_FACCESSAT2, SYS_FCHOWN, SYS_FCHOWNAT, SYS_FCNTL, SYS_FDATASYNC, SYS_FORK,
    SYS_FSTAT, SYS_FSYNC, SYS_FTRUNCATE, SYS_FALLOCATE, SYS_FUTEX, SYS_FUTIMESAT, SYS_GETCWD, SYS_GETDENTS64,
    SYS_GETEGID, SYS_GETEUID, SYS_GETGID, SYS_GETPGID, SYS_GETPID, SYS_GETPPID, SYS_GETRANDOM,
    SYS_GETRESGID, SYS_GETRESUID, SYS_GETRLIMIT, SYS_SETRLIMIT, SYS_GETTID, SYS_GETTIMEOFDAY, SYS_GETUID,
    SYS_IOCTL, SYS_KILL, SYS_LCHOWN, SYS_LINK, SYS_LINKAT, SYS_LSEEK, SYS_LSTAT, SYS_MADVISE,
    SYS_MKDIR, SYS_MKDIRAT, SYS_MKNOD, SYS_MKNODAT, SYS_MMAP, SYS_MPROTECT, SYS_MREMAP, SYS_MSYNC,
    SYS_MUNMAP, SYS_NANOSLEEP, SYS_NEWFSTATAT, SYS_OPEN, SYS_OPENAT, SYS_PIPE, SYS_PIPE2, SYS_POLL,
    SYS_PPOLL, SYS_PREAD64, SYS_PRLIMIT64, SYS_PSELECT6, SYS_PWRITE64, SYS_READ, SYS_READLINK,
    SYS_READLINKAT, SYS_READV, SYS_RECVMSG, SYS_RENAME, SYS_RENAMEAT, SYS_RMDIR, SYS_RSEQ,
    SYS_RT_SIGACTION, SYS_RT_SIGPROCMASK, SYS_RT_SIGSUSPEND, SYS_SCHED_GETAFFINITY, SYS_SELECT,
    SYS_SENDMSG, SYS_SENDMMSG, SYS_SETITIMER, SYS_SETPGID, SYS_SET_ROBUST_LIST, SYS_SET_TID_ADDRESS,
    SYS_SIGALTSTACK, SYS_STAT, SYS_STATX, SYS_SYNC, SYS_SYNCFS, SYS_UNAME, SYS_UNLINK,
    SYS_UNLINKAT, SYS_UTIMENSAT, SYS_UTIMES, SYS_VFORK, SYS_WAIT4, SYS_WRITE, SYS_WRITEV,
};
use super::{
    SYS_CLOCK_GETRES, SYS_EPOLL_CREATE, SYS_EPOLL_CREATE1, SYS_EPOLL_CTL, SYS_EPOLL_PWAIT,
    SYS_EPOLL_WAIT, SYS_EVENTFD, SYS_EVENTFD2,
    SYS_TIMER_CREATE, SYS_TIMER_SETTIME, SYS_TIMER_GETTIME, SYS_TIMER_GETOVERRUN, SYS_TIMER_DELETE,
};

pub(super) fn trace_syscall_action(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
    action: EmulationAction,
) {
    #[cfg(feature = "wait-shape")]
    runtime.wait_shape.path_result(pid, context.number, match action {
        EmulationAction::Return(value) => Some(value),
        _ => None,
    });
    if !runtime.trace_ever_enabled {
        return;
    }
    let Some(process) = runtime.managed_process(pid) else {
        return;
    };
    if !process.trace_enabled
        || runtime.terminal_port == 0
        || runtime.terminal_shm == 0
        || process.terminal_id == 0
    {
        return;
    }

    let mut line = [0u8; 192];
    let mut pos = 0usize;
    pos = trace_append_bytes(&mut line, pos, b"[strace ");
    pos = trace_append_decimal(&mut line, pos, pid);
    pos = trace_append_bytes(&mut line, pos, b"] ");
    pos = trace_append_bytes(&mut line, pos, syscall_name(context.number));
    pos = trace_append_bytes(&mut line, pos, b"(");
    let argc = syscall_arg_count(context.number);
    let mut i = 0usize;
    while i < argc {
        if i != 0 {
            pos = trace_append_bytes(&mut line, pos, b", ");
        }
        pos = trace_append_hex(&mut line, pos, context.args[i]);
        i += 1;
    }
    pos = trace_append_bytes(&mut line, pos, b") = ");
    match action {
        EmulationAction::Return(value) => {
            pos = trace_append_isize(&mut line, pos, value);
        }
        EmulationAction::Resume | EmulationAction::RestoreSignalFrame => {
            pos = trace_append_bytes(&mut line, pos, b"0 <resume>");
        }
        EmulationAction::Park => {
            pos = trace_append_bytes(&mut line, pos, b"? <park>");
        }
        EmulationAction::Exit(status) => {
            pos = trace_append_bytes(&mut line, pos, b"? <exit ");
            pos = trace_append_decimal(&mut line, pos, status);
            pos = trace_append_bytes(&mut line, pos, b">");
        }
        EmulationAction::Unsupported(_) => {
            pos = trace_append_bytes(&mut line, pos, b"-38 <ENOSYS>");
        }
    }
    pos = trace_append_bytes(&mut line, pos, b"\n");
    if process.diagnostics_enabled {
        // Keep explicit -t -d diagnostics outside the application's curses
        // screen. Ordinary -t retains the existing terminal trace.
        if let Ok(text) = core::str::from_utf8(&line[..pos]) {
            nanami_runtime::print!("{}", text);
        }
        return;
    }
    unsafe {
        ::core::ptr::copy_nonoverlapping(line.as_ptr(), runtime.terminal_shm as *mut u8, pos);
    }
    let _ = nanami_client::terminal::terminal_write_output(
        runtime.terminal_port,
        process.terminal_id,
        0,
        pos as Word,
    );
}

// The fault handler already resolved the task. Keep its previous syscall on
// exit, and leave deferred completions to record_syscall_result below.
#[inline]
pub(crate) fn record_trapped_syscall(
    runtime: &mut Runtime,
    slot: usize,
    syscall: Word,
    action: EmulationAction,
) {
    if matches!(action, EmulationAction::Exit(_)) {
        return;
    }
    let task = &mut runtime.managed[slot];
    // Resolve the optional image filter only on exit. Without an explicit
    // debug mode or a build filter there is no reader of this field.
    if !task.trace_enabled
        && !task.diagnostics_enabled
        && option_env!("NANAMI_LINUX_EXIT_TRACE").is_none()
    {
        return;
    }
    task.last_syscall = syscall;
    if task.trace_enabled {
        task.last_syscall_return = action_result(action);
    }
}

pub(super) fn record_syscall_result(runtime: &mut Runtime, pid: Word, syscall: Word, value: isize) {
    if !runtime.trace_ever_enabled {
        return;
    }
    if let Some(process) = runtime.managed_process_mut(pid) {
        if !process.trace_enabled {
            return;
        }
        process.last_syscall = syscall;
        process.last_syscall_return = value;
    }
}

pub(super) fn record_action_result(
    runtime: &mut Runtime,
    pid: Word,
    syscall: Word,
    action: EmulationAction,
) {
    record_syscall_result(runtime, pid, syscall, action_result(action));
}

fn action_result(action: EmulationAction) -> isize {
    match action {
        EmulationAction::Return(value) => value,
        EmulationAction::Resume | EmulationAction::RestoreSignalFrame => 0,
        EmulationAction::Park => isize::MIN,
        EmulationAction::Exit(status) => status as isize,
        EmulationAction::Unsupported(_) => -(ENOSYS as isize),
    }
}

pub(super) fn process_trace_enabled(runtime: &Runtime, pid: Word) -> bool {
    if !runtime.trace_ever_enabled {
        return false;
    }
    runtime
        .managed_process(pid)
        .map(|process| process.trace_enabled)
        .unwrap_or(false)
}

pub(super) fn trace_critical_syscall(
    runtime: &Runtime,
    pid: Word,
    context: LinuxSyscallContext,
    value: isize,
) {
    if !process_trace_enabled(runtime, pid) {
        return;
    }
    match context.number {
        SYS_READ if context.args[0] == 0 => {
            nanami_runtime::println!(
                "[alter/linux] read stdin pid={} buf={:#x} len={} ret={}",
                pid,
                context.args[1],
                context.args[2],
                value
            );
        }
        SYS_WAIT4 | SYS_RT_SIGSUSPEND | SYS_VFORK | SYS_FORK | SYS_CLONE => {
            nanami_runtime::println!(
                "[alter/linux] sync syscall pid={} nr={} a0={:#x} a1={:#x} ret={}",
                pid,
                context.number,
                context.args[0],
                context.args[1],
                value
            );
        }
        _ => {}
    }
}

pub(super) fn trace_critical_action(
    runtime: &Runtime,
    pid: Word,
    context: LinuxSyscallContext,
    action: EmulationAction,
) {
    trace_critical_syscall(runtime, pid, context, action_result(action));
}

pub(super) fn syscall_arg_count(number: Word) -> usize {
    match number {
        super::SYS_GETRUSAGE => return 2,
        super::SYS_TKILL => return 2,
        super::SYS_TGKILL | super::SYS_RT_SIGQUEUEINFO => return 3,
        super::SYS_RT_TGSIGQUEUEINFO => return 4,
        super::SYS_GET_MEMPOLICY => return 5,
        super::SYS_SCHED_GETSCHEDULER | super::SYS_SCHED_GET_PRIORITY_MAX
        | super::SYS_SCHED_GET_PRIORITY_MIN => return 1,
        super::SYS_SCHED_SETPARAM | super::SYS_SCHED_GETPARAM => return 2,
        super::SYS_SCHED_SETSCHEDULER | super::SYS_SCHED_SETATTR => return 3,
        super::SYS_SCHED_GETATTR => return 4,
        SYS_TIMER_CREATE => return 3,
        SYS_TIMER_SETTIME => return 4,
        SYS_TIMER_GETTIME => return 2,
        SYS_TIMER_GETOVERRUN | SYS_TIMER_DELETE => return 1,
        super::SYS_INOTIFY_INIT => return 0,
        super::SYS_INOTIFY_INIT1 | super::SYS_SETFSUID | super::SYS_SETFSGID => return 1,
        super::SYS_INOTIFY_RM_WATCH
        | super::SYS_PIDFD_OPEN
        | super::SYS_GETGROUPS
        | super::SYS_SETGROUPS
        | super::SYS_CAPGET
        | super::SYS_CAPSET
        | super::SYS_GETPRIORITY => return 2,
        super::SYS_CLOSE_RANGE
        | super::SYS_INOTIFY_ADD_WATCH
        | super::SYS_SETPRIORITY
        | super::SYS_OPEN_BY_HANDLE_AT => return 3,
        super::SYS_PIDFD_SEND_SIGNAL => return 4,
        super::SYS_WAITID | super::SYS_NAME_TO_HANDLE_AT => return 5,
        super::SYS_UNSHARE | super::SYS_SETUID | super::SYS_SETGID => return 1,
        super::SYS_SETREUID | super::SYS_SETREGID => return 2,
        super::SYS_SETRESUID
        | super::SYS_SETRESGID
        | super::SYS_SHMGET
        | super::SYS_SHMAT
        | super::SYS_SHMCTL => return 3,
        super::SYS_SHMDT => return 1,
        super::SYS_STATFS | super::SYS_FSTATFS | super::SYS_CLONE3 => return 2,
        super::SYS_PRCTL => return 5,
        super::SYS_UMASK => return 1,
        super::SYS_CHMOD | super::SYS_FCHMOD => return 2,
        super::SYS_FCHMODAT => return 3,
        super::SYS_FCHMODAT2 => return 4,
        super::SYS_FLOCK | super::SYS_IO_URING_SETUP => return 2,
        super::SYS_IO_URING_REGISTER => return 4,
        super::SYS_IO_URING_ENTER => return 6,
        _ => {}
    }
    match number {
        super::SYS_LISTEN | super::SYS_SHUTDOWN => 2,
        super::SYS_SOCKET
        | super::SYS_BIND
        | super::SYS_CONNECT
        | super::SYS_ACCEPT
        | super::SYS_GETSOCKNAME
        | super::SYS_GETPEERNAME => 3,
        super::SYS_SOCKETPAIR | super::SYS_ACCEPT4 => 4,
        super::SYS_SETSOCKOPT | super::SYS_GETSOCKOPT => 5,
        SYS_GETPID | SYS_GETPPID | SYS_GETUID | SYS_GETEUID | SYS_GETGID | SYS_GETEGID
        | SYS_FORK | SYS_VFORK | SYS_GETTID | SYS_SYNC => 0,
        SYS_CLOSE
        | SYS_EXIT
        | SYS_EXIT_GROUP
        | SYS_PIPE
        | SYS_GETPGID
        | SYS_FSYNC
        | SYS_FDATASYNC
        | SYS_SYNCFS
        | super::SYS_TIME
        | SYS_EPOLL_CREATE
        | SYS_EPOLL_CREATE1
        | SYS_EVENTFD => 1,
        SYS_OPEN | SYS_CREAT | SYS_STAT | SYS_LSTAT | SYS_FSTAT | SYS_ACCESS | SYS_ARCH_PRCTL
        | SYS_DUP | SYS_CLOCK_GETTIME | SYS_SET_TID_ADDRESS | SYS_GETRANDOM | SYS_GETRLIMIT | SYS_SETRLIMIT
        | SYS_CHDIR | SYS_MKDIR | SYS_RMDIR | SYS_LINK | SYS_UNLINK | SYS_UTIMES | SYS_DUP2
        | SYS_RENAME | SYS_RT_SIGSUSPEND | SYS_SIGALTSTACK | SYS_PIPE2 | SYS_KILL | SYS_SETPGID
        | SYS_NANOSLEEP | SYS_FTRUNCATE | SYS_CLOCK_GETRES | SYS_EVENTFD2 => 2,
        SYS_READ
        | SYS_WRITE
        | SYS_READV
        | SYS_WRITEV
        | SYS_SENDMSG
        | SYS_RECVMSG
        | SYS_OPENAT
        | SYS_FACCESSAT
        | SYS_IOCTL
        | SYS_LSEEK
        | SYS_POLL
        | SYS_PPOLL
        | SYS_EXECVE
        | SYS_WAIT4
        | SYS_DUP3
        | SYS_GETDENTS64
        | SYS_GETCWD
        | SYS_UNAME
        | SYS_BRK
        | SYS_FCNTL
        | SYS_FUTIMESAT
        | SYS_MKDIRAT
        | SYS_MKNOD
        | SYS_UNLINKAT
        | SYS_READLINK
        | SYS_GETRESUID
        | SYS_GETRESGID
        | SYS_MADVISE
        | SYS_MSYNC
        | SYS_CHOWN
        | SYS_FCHOWN
        | SYS_LCHOWN
        | SYS_SETITIMER
        | SYS_SCHED_GETAFFINITY | super::SYS_SCHED_SETAFFINITY | super::SYS_GETCPU => 3,
        super::SYS_MLOCK | super::SYS_MUNLOCK => 2,
        super::SYS_SETXATTR | super::SYS_LSETXATTR | super::SYS_FSETXATTR => 5,
        super::SYS_GETXATTR | super::SYS_LGETXATTR | super::SYS_FGETXATTR => 4,
        super::SYS_LISTXATTR | super::SYS_LLISTXATTR | super::SYS_FLISTXATTR => 3,
        super::SYS_REMOVEXATTR | super::SYS_LREMOVEXATTR | super::SYS_FREMOVEXATTR => 2,
        SYS_MMAP
        | SYS_SENDMMSG
        | SYS_SELECT
        | SYS_PSELECT6
        | SYS_PRLIMIT64
        | SYS_UTIMENSAT
        | SYS_RENAMEAT
        | SYS_READLINKAT
        | SYS_MKNODAT
        | SYS_FACCESSAT2
        | SYS_PREAD64
        | SYS_PWRITE64
        | SYS_FALLOCATE
        | SYS_NEWFSTATAT
        | super::SYS_CLOCK_NANOSLEEP
        | SYS_EPOLL_CTL
        | SYS_EPOLL_WAIT => 4,
        SYS_CLONE | SYS_STATX | SYS_FCHOWNAT | SYS_LINKAT | super::SYS_RENAMEAT2 => 5,
        _ => 6,
    }
}

pub(super) fn syscall_name(number: Word) -> &'static [u8] {
    match number {
        super::SYS_GETRUSAGE => return b"getrusage",
        super::SYS_TKILL => return b"tkill",
        super::SYS_TGKILL => return b"tgkill",
        super::SYS_RT_SIGQUEUEINFO => return b"rt_sigqueueinfo",
        super::SYS_RT_TGSIGQUEUEINFO => return b"rt_tgsigqueueinfo",
        super::SYS_GET_MEMPOLICY => return b"get_mempolicy",
        SYS_TIMER_CREATE => return b"timer_create",
        SYS_TIMER_SETTIME => return b"timer_settime",
        SYS_TIMER_GETTIME => return b"timer_gettime",
        SYS_TIMER_GETOVERRUN => return b"timer_getoverrun",
        SYS_TIMER_DELETE => return b"timer_delete",
        super::SYS_UNSHARE => return b"unshare",
        super::SYS_CLOSE_RANGE => return b"close_range",
        super::SYS_INOTIFY_INIT => return b"inotify_init",
        super::SYS_INOTIFY_INIT1 => return b"inotify_init1",
        super::SYS_INOTIFY_ADD_WATCH => return b"inotify_add_watch",
        super::SYS_INOTIFY_RM_WATCH => return b"inotify_rm_watch",
        super::SYS_PIDFD_OPEN => return b"pidfd_open",
        super::SYS_PIDFD_SEND_SIGNAL => return b"pidfd_send_signal",
        super::SYS_GETGROUPS => return b"getgroups",
        super::SYS_SETGROUPS => return b"setgroups",
        super::SYS_CAPGET => return b"capget",
        super::SYS_CAPSET => return b"capset",
        super::SYS_SETFSUID => return b"setfsuid",
        super::SYS_SETFSGID => return b"setfsgid",
        super::SYS_GETPRIORITY => return b"getpriority",
        super::SYS_SCHED_SETATTR => return b"sched_setattr",
        super::SYS_SCHED_GETATTR => return b"sched_getattr",
        super::SYS_SCHED_SETPARAM => return b"sched_setparam",
        super::SYS_SCHED_GETPARAM => return b"sched_getparam",
        super::SYS_SCHED_SETSCHEDULER => return b"sched_setscheduler",
        super::SYS_SCHED_GETSCHEDULER => return b"sched_getscheduler",
        super::SYS_SCHED_GET_PRIORITY_MAX => return b"sched_get_priority_max",
        super::SYS_SCHED_GET_PRIORITY_MIN => return b"sched_get_priority_min",
        super::SYS_SETPRIORITY => return b"setpriority",
        super::SYS_WAITID => return b"waitid",
        super::SYS_NAME_TO_HANDLE_AT => return b"name_to_handle_at",
        super::SYS_OPEN_BY_HANDLE_AT => return b"open_by_handle_at",
        super::SYS_SETUID => return b"setuid",
        super::SYS_SETGID => return b"setgid",
        super::SYS_SETREUID => return b"setreuid",
        super::SYS_SETREGID => return b"setregid",
        super::SYS_SETRESUID => return b"setresuid",
        super::SYS_SETRESGID => return b"setresgid",
        super::SYS_SHMGET => return b"shmget",
        super::SYS_SHMAT => return b"shmat",
        super::SYS_SHMCTL => return b"shmctl",
        super::SYS_SHMDT => return b"shmdt",
        super::SYS_STATFS => return b"statfs",
        super::SYS_FSTATFS => return b"fstatfs",
        super::SYS_CLONE3 => return b"clone3",
        super::SYS_PRCTL => return b"prctl",
        super::SYS_UMASK => return b"umask",
        super::SYS_CHMOD => return b"chmod",
        super::SYS_FCHMOD => return b"fchmod",
        super::SYS_FCHMODAT => return b"fchmodat",
        super::SYS_FCHMODAT2 => return b"fchmodat2",
        super::SYS_FLOCK => return b"flock",
        super::SYS_IO_URING_SETUP => return b"io_uring_setup",
        super::SYS_IO_URING_ENTER => return b"io_uring_enter",
        super::SYS_IO_URING_REGISTER => return b"io_uring_register",
        _ => {}
    }
    match number {
        SYS_READ => b"read",
        SYS_CLOCK_GETRES => b"clock_getres",
        SYS_EVENTFD => b"eventfd",
        SYS_EVENTFD2 => b"eventfd2",
        SYS_EPOLL_CREATE => b"epoll_create",
        SYS_EPOLL_CREATE1 => b"epoll_create1",
        SYS_EPOLL_CTL => b"epoll_ctl",
        SYS_EPOLL_WAIT => b"epoll_wait",
        SYS_EPOLL_PWAIT => b"epoll_pwait",
        SYS_PREAD64 => b"pread64",
        SYS_PWRITE64 => b"pwrite64",
        SYS_WRITE => b"write",
        super::SYS_SENDFILE => b"sendfile",
        SYS_READV => b"readv",
        SYS_SENDMSG => b"sendmsg",
        SYS_SENDMMSG => b"sendmmsg",
        SYS_RECVMSG => b"recvmsg",
        SYS_OPEN => b"open",
        SYS_DUP => b"dup",
        SYS_DUP2 => b"dup2",
        SYS_DUP3 => b"dup3",
        SYS_PIPE => b"pipe",
        super::SYS_SOCKETPAIR => b"socketpair",
        super::SYS_SOCKET => b"socket",
        super::SYS_BIND => b"bind",
        super::SYS_LISTEN => b"listen",
        super::SYS_CONNECT => b"connect",
        super::SYS_ACCEPT => b"accept",
        super::SYS_ACCEPT4 => b"accept4",
        super::SYS_GETSOCKNAME => b"getsockname",
        super::SYS_GETPEERNAME => b"getpeername",
        super::SYS_SETSOCKOPT => b"setsockopt",
        super::SYS_GETSOCKOPT => b"getsockopt",
        super::SYS_SHUTDOWN => b"shutdown",
        super::SYS_SENDTO => b"sendto",
        super::SYS_RECVFROM => b"recvfrom",
        SYS_PIPE2 => b"pipe2",
        SYS_CREAT => b"creat",
        SYS_CLOSE => b"close",
        SYS_FSYNC => b"fsync",
        SYS_FDATASYNC => b"fdatasync",
        SYS_FTRUNCATE => b"ftruncate",
        SYS_FALLOCATE => b"fallocate",
        SYS_SYNC => b"sync",
        SYS_SYNCFS => b"syncfs",
        SYS_STAT => b"stat",
        SYS_LSTAT => b"lstat",
        super::SYS_SETXATTR => b"setxattr",
        super::SYS_LSETXATTR => b"lsetxattr",
        super::SYS_FSETXATTR => b"fsetxattr",
        super::SYS_GETXATTR => b"getxattr",
        super::SYS_LGETXATTR => b"lgetxattr",
        super::SYS_FGETXATTR => b"fgetxattr",
        super::SYS_LISTXATTR => b"listxattr",
        super::SYS_LLISTXATTR => b"llistxattr",
        super::SYS_FLISTXATTR => b"flistxattr",
        super::SYS_REMOVEXATTR => b"removexattr",
        super::SYS_LREMOVEXATTR => b"lremovexattr",
        super::SYS_FREMOVEXATTR => b"fremovexattr",
        SYS_STATX => b"statx",
        SYS_FSTAT => b"fstat",
        SYS_CHOWN => b"chown",
        SYS_FCHOWN => b"fchown",
        SYS_LCHOWN => b"lchown",
        SYS_FCHOWNAT => b"fchownat",
        SYS_POLL => b"poll",
        SYS_LSEEK => b"lseek",
        SYS_MMAP => b"mmap",
        SYS_MPROTECT => b"mprotect",
        SYS_MUNMAP => b"munmap",
        SYS_MSYNC => b"msync",
        super::SYS_MLOCK => b"mlock",
        super::SYS_MUNLOCK => b"munlock",
        SYS_MADVISE => b"madvise",
        SYS_MREMAP => b"mremap",
        SYS_BRK => b"brk",
        SYS_RT_SIGACTION => b"rt_sigaction",
        SYS_RT_SIGPROCMASK => b"rt_sigprocmask",
        SYS_RT_SIGSUSPEND => b"rt_sigsuspend",
        SYS_SIGALTSTACK => b"sigaltstack",
        SYS_IOCTL => b"ioctl",
        SYS_WRITEV => b"writev",
        SYS_NANOSLEEP => b"nanosleep",
        super::SYS_CLOCK_NANOSLEEP => b"clock_nanosleep",
        SYS_ACCESS => b"access",
        SYS_SELECT => b"select",
        SYS_GETPID => b"getpid",
        SYS_CLONE => b"clone",
        SYS_FORK => b"fork",
        SYS_VFORK => b"vfork",
        SYS_EXECVE => b"execve",
        SYS_EXIT => b"exit",
        SYS_WAIT4 => b"wait4",
        SYS_UNAME => b"uname",
        SYS_GETCWD => b"getcwd",
        SYS_CHDIR => b"chdir",
        SYS_RENAME => b"rename",
        SYS_LINK => b"link",
        SYS_MKDIR => b"mkdir",
        SYS_RMDIR => b"rmdir",
        SYS_UNLINK => b"unlink",
        SYS_READLINK => b"readlink",
        super::SYS_TIME => b"time",
        SYS_GETTIMEOFDAY => b"gettimeofday",
        SYS_SETITIMER => b"setitimer",
        SYS_GETRLIMIT => b"getrlimit",
        SYS_SETRLIMIT => b"setrlimit",
        SYS_GETUID => b"getuid",
        SYS_GETGID => b"getgid",
        SYS_GETEUID => b"geteuid",
        SYS_GETEGID => b"getegid",
        SYS_GETPPID => b"getppid",
        SYS_SETPGID => b"setpgid",
        SYS_GETPGID => b"getpgid",
        SYS_KILL => b"kill",
        SYS_ARCH_PRCTL => b"arch_prctl",
        SYS_GETTID => b"gettid",
        SYS_SCHED_GETAFFINITY => b"sched_getaffinity",
        super::SYS_GETCPU => b"getcpu",
        super::SYS_SCHED_SETAFFINITY => b"sched_setaffinity",
        SYS_FUTEX => b"futex",
        SYS_GETDENTS64 => b"getdents64",
        SYS_SET_TID_ADDRESS => b"set_tid_address",
        SYS_CLOCK_GETTIME => b"clock_gettime",
        SYS_UTIMES => b"utimes",
        SYS_EXIT_GROUP => b"exit_group",
        SYS_OPENAT => b"openat",
        SYS_MKDIRAT => b"mkdirat",
        SYS_MKNOD => b"mknod",
        SYS_MKNODAT => b"mknodat",
        SYS_FUTIMESAT => b"futimesat",
        SYS_NEWFSTATAT => b"newfstatat",
        SYS_UNLINKAT => b"unlinkat",
        SYS_LINKAT => b"linkat",
        SYS_RENAMEAT => b"renameat",
        super::SYS_RENAMEAT2 => b"renameat2",
        SYS_READLINKAT => b"readlinkat",
        SYS_FACCESSAT => b"faccessat",
        SYS_FACCESSAT2 => b"faccessat2",
        SYS_UTIMENSAT => b"utimensat",
        SYS_PSELECT6 => b"pselect6",
        SYS_PPOLL => b"ppoll",
        SYS_SET_ROBUST_LIST => b"set_robust_list",
        SYS_PRLIMIT64 => b"prlimit64",
        SYS_GETRANDOM => b"getrandom",
        SYS_GETRESUID => b"getresuid",
        SYS_GETRESGID => b"getresgid",
        SYS_RSEQ => b"rseq",
        _ => b"syscall",
    }
}

pub(super) fn trace_append_bytes(out: &mut [u8], mut pos: usize, bytes: &[u8]) -> usize {
    let mut i = 0usize;
    while i < bytes.len() && pos < out.len() {
        out[pos] = bytes[i];
        pos += 1;
        i += 1;
    }
    pos
}

pub(super) fn trace_append_decimal(out: &mut [u8], pos: usize, value: Word) -> usize {
    if value == 0 {
        return trace_append_bytes(out, pos, b"0");
    }
    let mut digits = [0u8; 20];
    let mut count = 0usize;
    let mut n = value;
    while n != 0 && count < digits.len() {
        digits[count] = b'0' + (n % 10) as u8;
        n /= 10;
        count += 1;
    }
    let mut out_pos = pos;
    while count != 0 {
        count -= 1;
        out_pos = trace_append_bytes(out, out_pos, &digits[count..count + 1]);
    }
    out_pos
}

pub(super) fn trace_append_isize(out: &mut [u8], pos: usize, value: isize) -> usize {
    if value < 0 {
        let pos = trace_append_bytes(out, pos, b"-");
        trace_append_decimal(out, pos, value.unsigned_abs() as Word)
    } else {
        trace_append_decimal(out, pos, value as Word)
    }
}

pub(super) fn trace_append_hex(out: &mut [u8], pos: usize, value: Word) -> usize {
    let mut pos = trace_append_bytes(out, pos, b"0x");
    let mut shift = (::core::mem::size_of::<Word>() * 8) as isize - 4;
    let mut seen = false;
    while shift >= 0 {
        let nibble = ((value >> shift) & 0xf) as u8;
        if nibble != 0 || seen || shift == 0 {
            seen = true;
            let byte = if nibble < 10 {
                b'0' + nibble
            } else {
                b'a' + (nibble - 10)
            };
            pos = trace_append_bytes(out, pos, &[byte]);
        }
        shift -= 4;
    }
    pos
}

pub(super) fn log_exec_image_entry(runtime: &mut Runtime, pid: Word, entry_point: Word) {
    if read_target_memory(runtime, pid, entry_point, 16).is_err() {
        nanami_runtime::println!(
            "[alter/linux] execve entry read-back failed pid={} entry={:#x}",
            pid,
            entry_point
        );
        return;
    }
    let word0 = read_shm_u64(runtime, 0);
    let word1 = read_shm_u64(runtime, 8);
    nanami_runtime::println!(
        "[alter/linux] execve entry pid={} entry={:#x} bytes={:#018x} {:#018x}",
        pid,
        entry_point,
        word0,
        word1
    );
}

pub(super) fn log_exec_stack(runtime: &mut Runtime, pid: Word, guest_sp: Word) {
    if read_target_memory(runtime, pid, guest_sp, 64).is_err() {
        nanami_runtime::println!(
            "[alter/linux] execve stack read-back failed pid={} sp={:#x}",
            pid,
            guest_sp
        );
        return;
    }
    let argc = read_shm_u64(runtime, 0);
    let argv0 = read_shm_u64(runtime, 8);
    let argv1 = read_shm_u64(runtime, 16);
    let env0 = read_shm_u64(runtime, 24);
    nanami_runtime::println!(
        "[alter/linux] execve stack pid={} sp={:#x} argc={} argv0={:#x} argv1={:#x} env0={:#x}",
        pid,
        guest_sp,
        argc,
        argv0,
        argv1,
        env0
    );
}

pub(super) fn process_diagnostics_enabled(runtime: &Runtime, pid: Word) -> bool {
    runtime
        .managed_process(pid)
        .map(|process| process.diagnostics_enabled)
        .unwrap_or(false)
}
