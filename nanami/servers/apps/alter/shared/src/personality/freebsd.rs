use nanami_runtime::Word;

#[path = "freebsd/auxv.rs"]
pub(crate) mod auxv;
#[path = "freebsd/drm.rs"]
mod drm;
#[path = "freebsd/files.rs"]
mod files;
#[path = "freebsd/pci.rs"]
mod pci;
#[path = "freebsd/threads.rs"]
mod threads;
#[path = "freebsd/umtx.rs"]
mod umtx;

use crate::linux::{self, EmulationAction};
use crate::process::{write_register_value, LinuxSyscallContext, REG_FS_BASE};
use crate::state::Runtime;

const FREEBSD_ENOSYS: isize = 78;
const FREEBSD_EFAULT: isize = 14;
const FREEBSD_EINVAL: isize = 22;

const FREEBSD_SYS_EXIT: Word = 1;
const FREEBSD_SYS_FORK: Word = 2;
const FREEBSD_SYS_READ: Word = 3;
const FREEBSD_SYS_WRITE: Word = 4;
const FREEBSD_SYS_OPEN: Word = 5;
const FREEBSD_SYS_CLOSE: Word = 6;
const FREEBSD_SYS_WAIT4: Word = 7;
const FREEBSD_SYS_UNLINK: Word = 10;
const FREEBSD_SYS_CHDIR: Word = 12;
const FREEBSD_SYS_MKNOD: Word = 14;
const FREEBSD_SYS_BREAK: Word = 17;
const FREEBSD_SYS_GETPID: Word = 20;
const FREEBSD_SYS_RECVMSG: Word = 27;
const FREEBSD_SYS_SENDMSG: Word = 28;
const FREEBSD_SYS_SOCKETPAIR: Word = 135;
const FREEBSD_SYS_GETUID: Word = 24;
const FREEBSD_SYS_GETEUID: Word = 25;
const FREEBSD_SYS_ACCESS: Word = 33;
const FREEBSD_SYS_KILL: Word = 37;
const FREEBSD_SYS_GETPPID: Word = 39;
const FREEBSD_SYS_DUP: Word = 41;
const FREEBSD_SYS_PIPE: Word = 42;
const FREEBSD_SYS_GETGID: Word = 47;
const FREEBSD_SYS_GETEGID: Word = 43;
const FREEBSD_SYS_IOCTL: Word = 54;
const FREEBSD_SYS_READLINK: Word = 58;
const FREEBSD_SYS_EXECVE: Word = 59;
const FREEBSD_SYS_UMASK: Word = 60;
const FREEBSD_SYS_MUNMAP: Word = 73;
const FREEBSD_SYS_MPROTECT: Word = 74;
const FREEBSD_SYS_MADVISE: Word = 75;
const FREEBSD_SYS_DUP2: Word = 90;
const FREEBSD_SYS_FCNTL: Word = 92;
const FREEBSD_SYS_SELECT: Word = 93;
const FREEBSD_SYS_GETTIMEOFDAY: Word = 116;
const FREEBSD_SYS_READV: Word = 120;
const FREEBSD_SYS_WRITEV: Word = 121;
const FREEBSD_SYS_RENAME: Word = 128;
const FREEBSD_SYS_MKDIR: Word = 136;
const FREEBSD_SYS_RMDIR: Word = 137;
const FREEBSD_SYS_UTIMES: Word = 138;
const FREEBSD_SYS_SYSARCH: Word = 165;
const FREEBSD_SYS_STAT: Word = 188;
const FREEBSD_SYS_FSTAT: Word = 189;
const FREEBSD_SYS_LSTAT: Word = 190;
const FREEBSD_SYS_GETDIRENTRIES: Word = 196;
const FREEBSD_SYS___SYSCTL: Word = 202;
const FREEBSD_SYS___SYSCTLBYNAME: Word = 570;
const FREEBSD_SYS_GETPGID: Word = 207;
const FREEBSD_SYS_POLL: Word = 209;
const FREEBSD_SYS_CLOCK_GETTIME: Word = 232;
const FREEBSD_SYS_CLOCK_GETRES: Word = 234;
const FREEBSD_SYS_NANOSLEEP: Word = 240;
const FREEBSD_SYS_CLOCK_NANOSLEEP: Word = 244;
const FREEBSD_SYS_ISSETUGID: Word = 253;
const FREEBSD_SYS_SIGACTION: Word = 416;
const FREEBSD_SYS_SCHED_YIELD: Word = 331;
const FREEBSD_SYS_GETRANDOM: Word = 563;
const FREEBSD_SYS_SIGPROCMASK: Word = 340;
const FREEBSD_SYS_THR_EXIT: Word = 431;
const FREEBSD_SYS_UMTX_OP: Word = 454;
const FREEBSD_SYS_THR_NEW: Word = 455;
const FREEBSD_SYS_THR_SELF: Word = 432;
const FREEBSD_SYS_MMAP: Word = 477;
const FREEBSD_SYS_LSEEK: Word = 478;
const FREEBSD_SYS_CPUSET_GETAFFINITY: Word = 487;
const FREEBSD_SYS_FACCESSAT: Word = 489;
const FREEBSD_SYS_FSTATAT: Word = 493;
const FREEBSD_SYS_MKDIRAT: Word = 496;
const FREEBSD_SYS_MKNODAT: Word = 498;
const FREEBSD_SYS_OPENAT: Word = 499;
const FREEBSD_SYS_READLINKAT: Word = 500;
const FREEBSD_SYS_RENAMEAT: Word = 502;
const FREEBSD_SYS_UNLINKAT: Word = 503;

const AMD64_GET_FSBASE: Word = 128;
const AMD64_SET_FSBASE: Word = 129;

const FREEBSD_O_NONBLOCK: Word = 0x0004;
const FREEBSD_O_APPEND: Word = 0x0008;
const FREEBSD_O_CREAT: Word = 0x0200;
const FREEBSD_O_TRUNC: Word = 0x0400;
const FREEBSD_O_DIRECTORY: Word = 0x0002_0000;
pub(crate) const FREEBSD_O_CLOEXEC: Word = 0x0010_0000;

const LINUX_O_NONBLOCK: Word = 0o4000;
const LINUX_O_APPEND: Word = 0o2000;
const LINUX_O_CREAT: Word = 0o100;
const LINUX_O_TRUNC: Word = 0o1000;
const LINUX_O_DIRECTORY: Word = 0o200000;
const LINUX_O_CLOEXEC: Word = 0o2000000;

const FREEBSD_CTL_KERN: u32 = 1;
const FREEBSD_CTL_HW: u32 = 6;
const FREEBSD_CTL_USER: u32 = 8;

const FREEBSD_KERN_OSTYPE: u32 = 1;
const FREEBSD_KERN_OSRELEASE: u32 = 2;
const FREEBSD_KERN_OSREV: u32 = 3;
const FREEBSD_KERN_VERSION: u32 = 4;
const FREEBSD_KERN_HOSTNAME: u32 = 10;
const FREEBSD_KERN_OSRELDATE: u32 = 24;
const FREEBSD_KERN_USRSTACK: u32 = 33;
const FREEBSD_KERN_ARND: u32 = 37;

const FREEBSD_HW_MACHINE: u32 = 1;
const FREEBSD_HW_MODEL: u32 = 2;
const FREEBSD_HW_NCPU: u32 = 3;
const FREEBSD_HW_BYTEORDER: u32 = 4;
const FREEBSD_HW_PHYSMEM: u32 = 5;
const FREEBSD_HW_USERMEM: u32 = 6;
const FREEBSD_HW_PAGESIZE: u32 = 7;
const FREEBSD_HW_REALMEM: u32 = 12;
const FREEBSD_CPUSET_BYTES: Word = 128;

const FREEBSD_USER_CS_PATH: u32 = 1;

const FREEBSD_USRSTACK: Word = nanami_client::uapi::alter::LINUX_STACK_TOP;

pub fn dispatch_syscall(
    runtime: &mut Runtime,
    native_pid: Word,
    context: LinuxSyscallContext,
) -> EmulationAction {
    if context.number == FREEBSD_SYS_SYSARCH {
        return EmulationAction::Return(sys_sysarch(runtime, native_pid, context));
    }
    if context.number == FREEBSD_SYS_THR_SELF {
        return EmulationAction::Return(write_user_word(
            runtime,
            native_pid,
            context.args[0],
            native_pid,
        ));
    }
    if context.number == FREEBSD_SYS_THR_NEW {
        return EmulationAction::Return(match threads::create(runtime, native_pid, context) {
            Ok(()) => 0,
            Err(errno) => translate_error(-(errno as isize)),
        });
    }
    if context.number == FREEBSD_SYS_UMTX_OP {
        return umtx::dispatch(runtime, native_pid, context).unwrap_or_else(|errno| {
            if runtime.managed_process(native_pid).is_some_and(|p| p.diagnostics_enabled) {
                nanami_runtime::println!("[alter/freebsd] umtx op={} error={}", context.args[1], errno);
            }
            EmulationAction::Return(translate_error(-(errno as isize)))
        });
    }
    if context.number == FREEBSD_SYS_THR_EXIT {
        threads::exit(runtime, native_pid, context.args[0]);
        return EmulationAction::Exit(0);
    }
    if context.number == FREEBSD_SYS___SYSCTL {
        return EmulationAction::Return(sys_sysctl(runtime, native_pid, context));
    }
    if context.number == FREEBSD_SYS___SYSCTLBYNAME {
        return EmulationAction::Return(sysctl_by_name(runtime, native_pid, context));
    }
    if context.number == FREEBSD_SYS_UMASK
        || context.number == FREEBSD_SYS_ISSETUGID
        || context.number == FREEBSD_SYS_SIGACTION
        || context.number == FREEBSD_SYS_SIGPROCMASK
    {
        return EmulationAction::Return(0);
    }

    if matches!(
        context.number,
        files::FSTAT | files::FSTATAT | files::GETDIRENTRIES
    ) {
        let result = if context.number == files::GETDIRENTRIES {
            files::entries(runtime, native_pid, context)
        } else {
            files::stat(runtime, native_pid, context)
        };
        return EmulationAction::Return(match result {
            Ok(n) => n as isize,
            Err(errno) => translate_error(-(errno as isize)),
        });
    }
    if context.number == FREEBSD_SYS_CPUSET_GETAFFINITY {
        let [level, which, id, size, mask, _] = context.args;
        // Return the virtual scheduler's mask for this process or thread.
        // Both personalities use the same CPU namespace.
        if !matches!(level, 1..=3)
            || !matches!(which, 1 | 2 | 9)
            || (id != Word::MAX && id != native_pid)
            || !(8..=FREEBSD_CPUSET_BYTES).contains(&size)
        {
            return EmulationAction::Return(-FREEBSD_EINVAL);
        }
        let translated = LinuxSyscallContext {
            number: linux::SYS_SCHED_GETAFFINITY,
            args: [0, size, mask, 0, 0, 0],
            ..context
        };
        return match linux::dispatch_syscall(runtime, native_pid, translated) {
            EmulationAction::Return(n) => EmulationAction::Return(translate_error(n.min(0))),
            action => action,
        };
    }
    let Some(mut translated) = translate_syscall_context(context) else {
        nanami_runtime::println!(
            "[alter/freebsd] unsupported syscall {}, returning -ENOSYS",
            context.number
        );
        return EmulationAction::Return(-FREEBSD_ENOSYS);
    };
    translate_open_flags(&mut translated);
    if matches!(context.number, FREEBSD_SYS_CLOCK_GETTIME | FREEBSD_SYS_CLOCK_GETRES
        | FREEBSD_SYS_CLOCK_NANOSLEEP)
    {
        // CLOCK_*_FAST and CLOCK_*_PRECISE share their parent's epoch.
        let Some(clock) = clock(context.args[0]) else {
            return EmulationAction::Return(-FREEBSD_EINVAL);
        };
        translated.args[0] = clock;
    }
    if context.number == FREEBSD_SYS_MADVISE {
        // FreeBSD DONTNEED is a reclaim hint. Linux DONTNEED could
        // discard data, so use COLD for the non-destructive operation.
        translated.args[2] = match context.args[2] {
            0..=3 => context.args[2],
            4 => 20, // MADV_COLD
            5 => 8,  // MADV_FREE
            8 => 16, // MADV_DONTDUMP
            9 => 17, // MADV_DODUMP
            _ => return EmulationAction::Return(-FREEBSD_EINVAL),
        };
    }
    if context.number == FREEBSD_SYS_FCNTL {
        match context.args[1] {
            0..=3 => {}
            4 => translated.args[2] = translate_file_flags(context.args[2]),
            17 => translated.args[1] = 1030, // F_DUPFD_CLOEXEC
            _ => return EmulationAction::Return(-FREEBSD_EINVAL),
        }
    }
    if context.number == FREEBSD_SYS_SOCKETPAIR {
        let kind = context.args[1];
        if context.args[0] != 1 || kind & !0x3000_000f != 0 {
            return EmulationAction::Return(-FREEBSD_EINVAL);
        }
        translated.args[1] = kind & 15;
        if kind & 0x1000_0000 != 0 {
            translated.args[1] |= LINUX_O_CLOEXEC;
        }
        if kind & 0x2000_0000 != 0 {
            translated.args[1] |= LINUX_O_NONBLOCK;
        }
    }
    if matches!(context.number, FREEBSD_SYS_RECVMSG | FREEBSD_SYS_SENDMSG) {
        let Some(file) = runtime.linux_file(native_pid, context.args[0]) else {
            return EmulationAction::Return(-9);
        };
        if file.kind != crate::state::LinuxFileKind::SocketUnix {
            return EmulationAction::Return(-38); // ENOTSOCK
        }
        let flags = context.args[2] as u32;
        if flags & !(2 | 0x10 | 0x80 | 0x20000 | 0x40000) != 0 {
            return EmulationAction::Return(-45); // EOPNOTSUPP
        }
        translated.args[2] = (flags & 2) as Word;
        for (bsd, linux) in [
            (0x10, 0x20),
            (0x80, 0x40),
            (0x20000, 0x4000),
            (0x40000, 0x40000000),
        ] {
            if flags & bsd != 0 {
                translated.args[2] |= linux;
            }
        }
    }
    if context.number == FREEBSD_SYS_IOCTL {
        if context.args[1] == pci::GETCONF {
            return EmulationAction::Return(match pci_inventory(runtime, native_pid, context) {
                Ok(()) => 0,
                Err(errno) => translate_error(-(errno as isize)),
            });
        }
        let Some(request) = drm::request(context.args[1]) else {
            return EmulationAction::Return(-25); // ENOTTY
        };
        translated.args[1] = request;
    }
    if context.number == FREEBSD_SYS_MMAP {
        // MAP_SHARED, MAP_PRIVATE and MAP_FIXED match on amd64.
        const MAP_SHARED: Word = 1;
        const MAP_PRIVATE: Word = 2;
        // FreeBSD permits neither bit and defaults to a private mapping.
        if translated.args[3] & MAP_SHARED == 0 {
            translated.args[3] |= MAP_PRIVATE;
        }
        const MAP_STACK: Word = 0x0400;
        const MAP_ANON: Word = 0x1000;
        // FreeBSD MAP_STACK uses an anonymous fd and offset. libthr
        // installs its guard with a separate mprotect after this call.
        if context.args[3] & MAP_STACK != 0
            && (context.args[4] as i32 != -1 || context.args[5] != 0)
        {
            return EmulationAction::Return(-FREEBSD_EINVAL);
        }
        const LINUX_MAP_ANONYMOUS: Word = 0x20;
        translated.args[3] &= !(MAP_ANON | MAP_STACK | LINUX_MAP_ANONYMOUS);
        if context.args[3] & (MAP_ANON | MAP_STACK) != 0 {
            translated.args[3] |= LINUX_MAP_ANONYMOUS;
        }
    }
    let action = linux::dispatch_syscall(runtime, native_pid, translated);
    if context.number == FREEBSD_SYS_FCNTL && context.args[1] == 3 {
        if let EmulationAction::Return(value) = action {
            if value < 0 { return EmulationAction::Return(translate_error(value)); }
            let flags = value as Word;
            let mut out = flags & 3;
            if flags & LINUX_O_NONBLOCK != 0 { out |= FREEBSD_O_NONBLOCK; }
            if flags & LINUX_O_APPEND != 0 { out |= FREEBSD_O_APPEND; }
            if flags & LINUX_O_DIRECTORY != 0 { out |= FREEBSD_O_DIRECTORY; }
            return EmulationAction::Return(out as isize);
        }
    }
    if matches!(
        context.number,
        FREEBSD_SYS_IOCTL
            | FREEBSD_SYS_FCNTL
            | FREEBSD_SYS_GETRANDOM
            | FREEBSD_SYS_READ
            | FREEBSD_SYS_POLL
            | FREEBSD_SYS_MADVISE
            | FREEBSD_SYS_NANOSLEEP
            | FREEBSD_SYS_CLOCK_NANOSLEEP
            | FREEBSD_SYS_MMAP
            | FREEBSD_SYS_SOCKETPAIR
            | FREEBSD_SYS_SENDMSG
            | FREEBSD_SYS_RECVMSG
    ) {
        if let EmulationAction::Return(result) = action {
            return EmulationAction::Return(translate_error(result));
        }
    }
    action
}

fn clock(id: Word) -> Option<Word> {
    match id {
        0 | 9 | 10 => Some(0), // REALTIME
        4 | 5 | 7 | 8 | 11 | 12 => Some(1), // MONOTONIC and UPTIME
        _ => None,
    }
}

fn translate_error(result: isize) -> isize {
    match result {
        -11 => -35, // EAGAIN
        -38 => -FREEBSD_ENOSYS,
        -71 => -92,  // EPROTO
        -75 => -84,  // EOVERFLOW
        -88 => -38,  // ENOTSOCK
        -90 => -40,  // EMSGSIZE
        -91 => -41,  // EPROTOTYPE
        -93 => -43,  // EPROTONOSUPPORT
        -94 => -44,  // ESOCKTNOSUPPORT
        -95 => -45,  // EOPNOTSUPP
        -104 => -54, // ECONNRESET
        -107 => -57, // ENOTCONN
        -110 => -60, // ETIMEDOUT
        -125 => -85, // ECANCELED
        value => value,
    }
}

fn translate_syscall_context(context: LinuxSyscallContext) -> Option<LinuxSyscallContext> {
    let number = match context.number {
        FREEBSD_SYS_SCHED_YIELD => linux::SYS_SCHED_YIELD,
        FREEBSD_SYS_GETRANDOM => linux::SYS_GETRANDOM,
        FREEBSD_SYS_SOCKETPAIR => linux::SYS_SOCKETPAIR,
        FREEBSD_SYS_RECVMSG => linux::SYS_RECVMSG,
        FREEBSD_SYS_SENDMSG => linux::SYS_SENDMSG,
        FREEBSD_SYS_READ => linux::SYS_READ,
        FREEBSD_SYS_WRITE => linux::SYS_WRITE,
        FREEBSD_SYS_OPEN => linux::SYS_OPEN,
        FREEBSD_SYS_CLOSE => linux::SYS_CLOSE,
        FREEBSD_SYS_WAIT4 => linux::SYS_WAIT4,
        FREEBSD_SYS_UNLINK => linux::SYS_UNLINK,
        FREEBSD_SYS_CHDIR => linux::SYS_CHDIR,
        FREEBSD_SYS_MKNOD => linux::SYS_MKNOD,
        FREEBSD_SYS_BREAK => linux::SYS_BRK,
        FREEBSD_SYS_GETPID => linux::SYS_GETPID,
        FREEBSD_SYS_GETUID => linux::SYS_GETUID,
        FREEBSD_SYS_GETEUID => linux::SYS_GETEUID,
        FREEBSD_SYS_ACCESS => linux::SYS_ACCESS,
        FREEBSD_SYS_KILL => linux::SYS_KILL,
        FREEBSD_SYS_GETPPID => linux::SYS_GETPPID,
        FREEBSD_SYS_DUP => linux::SYS_DUP,
        FREEBSD_SYS_PIPE => linux::SYS_PIPE,
        FREEBSD_SYS_GETGID => linux::SYS_GETGID,
        FREEBSD_SYS_GETEGID => linux::SYS_GETEGID,
        FREEBSD_SYS_IOCTL => linux::SYS_IOCTL,
        FREEBSD_SYS_READLINK => linux::SYS_READLINK,
        FREEBSD_SYS_EXECVE => linux::SYS_EXECVE,
        FREEBSD_SYS_MUNMAP => linux::SYS_MUNMAP,
        FREEBSD_SYS_MPROTECT => linux::SYS_MPROTECT,
        FREEBSD_SYS_MADVISE => linux::SYS_MADVISE,
        FREEBSD_SYS_DUP2 => linux::SYS_DUP2,
        FREEBSD_SYS_FCNTL => linux::SYS_FCNTL,
        FREEBSD_SYS_SELECT => linux::SYS_SELECT,
        FREEBSD_SYS_GETTIMEOFDAY => linux::SYS_GETTIMEOFDAY,
        FREEBSD_SYS_READV => return None,
        FREEBSD_SYS_WRITEV => linux::SYS_WRITEV,
        FREEBSD_SYS_RENAME => linux::SYS_RENAME,
        FREEBSD_SYS_MKDIR => linux::SYS_MKDIR,
        FREEBSD_SYS_RMDIR => linux::SYS_RMDIR,
        FREEBSD_SYS_UTIMES => linux::SYS_UTIMES,
        FREEBSD_SYS_STAT => linux::SYS_STAT,
        FREEBSD_SYS_FSTAT => linux::SYS_FSTAT,
        FREEBSD_SYS_LSTAT => linux::SYS_LSTAT,
        FREEBSD_SYS_GETDIRENTRIES => linux::SYS_GETDENTS64,
        FREEBSD_SYS_GETPGID => linux::SYS_GETPGID,
        FREEBSD_SYS_POLL => linux::SYS_POLL,
        FREEBSD_SYS_CLOCK_GETTIME => linux::SYS_CLOCK_GETTIME,
        FREEBSD_SYS_CLOCK_GETRES => linux::SYS_CLOCK_GETRES,
        FREEBSD_SYS_NANOSLEEP => linux::SYS_NANOSLEEP,
        FREEBSD_SYS_CLOCK_NANOSLEEP => linux::SYS_CLOCK_NANOSLEEP,
        FREEBSD_SYS_MMAP => linux::SYS_MMAP,
        FREEBSD_SYS_LSEEK => linux::SYS_LSEEK,
        FREEBSD_SYS_FACCESSAT => linux::SYS_FACCESSAT,
        FREEBSD_SYS_FSTATAT => linux::SYS_NEWFSTATAT,
        FREEBSD_SYS_MKDIRAT => linux::SYS_MKDIRAT,
        FREEBSD_SYS_MKNODAT => linux::SYS_MKNODAT,
        FREEBSD_SYS_OPENAT => linux::SYS_OPENAT,
        FREEBSD_SYS_READLINKAT => linux::SYS_READLINKAT,
        FREEBSD_SYS_RENAMEAT => linux::SYS_RENAMEAT,
        FREEBSD_SYS_UNLINKAT => linux::SYS_UNLINKAT,
        FREEBSD_SYS_FORK => linux::SYS_FORK,
        FREEBSD_SYS_EXIT => linux::SYS_EXIT,
        _ => return None,
    };

    Some(LinuxSyscallContext { number, ..context })
}

fn pci_inventory(runtime: &Runtime, pid: Word, context: LinuxSyscallContext) -> Result<(), i32> {
    let fd = runtime.linux_file(pid, context.args[0]).ok_or(9)?;
    if fd.kind != crate::state::LinuxFileKind::VirtualFile
        || fd.resource != crate::common::virtual_fs::VirtualNode::DevPci.id()
        || !linux::render_enabled(runtime, pid)
    {
        return Err(25);
    }
    let mut query = [0; 48];
    let pointer = context.args[2];
    linux::read_guest_slice(runtime, pid, pointer, &mut query)?;
    let result = pci::enumerate(&mut query, |at, pattern| {
        linux::read_guest_slice(runtime, pid, at, pattern)
    })?;
    if let Some((at, dev)) = result {
        linux::write_guest_bytes(runtime, pid, at, &dev)?;
    }
    linux::write_guest_bytes(runtime, pid, pointer, &query)
}

fn sysctl_by_name(runtime: &mut Runtime, pid: Word, context: LinuxSyscallContext) -> isize {
    let [address, len, old, old_len, new, new_len] = context.args;
    let mut storage = [0; 256];
    let Some(name) = storage.get_mut(..len).filter(|name| !name.is_empty()) else {
        return -FREEBSD_EINVAL;
    };
    if linux::read_guest_slice(runtime, pid, address, name).is_err() {
        return -FREEBSD_EFAULT;
    }
    let value: &[u8] = match &*name {
        b"hw.availpages" | b"hw.physmem" | b"hw.realmem" if new == 0 && new_len == 0 => {
            let Ok(memory) = nanami_runtime::request_nanami_info_memory() else {
                return -5; // EIO
            };
            // FreeBSD libc asks for total usable pages, not the current
            // number of free frames, for sysconf(_SC_PHYS_PAGES).
            let divisor = if name == b"hw.availpages" { auxv::PAGE_SIZE } else { 1 };
            return write_sysctl_word(runtime, pid, old, old_len, memory.total_bytes / divisor);
        }
        b"kern.sched.cpusetsize" if new == 0 && new_len == 0 =>
            &(FREEBSD_CPUSET_BYTES as u32).to_ne_bytes(),
        b"hw.pagesizes" if new == 0 && new_len == 0 => &auxv::PAGE_SIZE.to_ne_bytes(),
        b"kern.devname" if new_len == 8 => {
            let Ok(dev) = read_user_word(runtime, pid, new) else { return -FREEBSD_EFAULT };
            if dev as u64 == files::device(226, 0)
                && runtime.managed_process(pid).is_some_and(|p| p.graphics_enabled) {
                b"drm/0\0"
            } else if dev as u64 == files::device(226, 128) && linux::render_enabled(runtime, pid) {
                b"drm/128\0"
            } else {
                return -2;
            }
        }
        b"hw.dri.0.busid" if new == 0 && new_len == 0 && linux::render_enabled(runtime, pid) => pci::BUS_ID,
        _ => return -2, // ENOENT
    };
    write_sysctl_bytes(runtime, pid, old, old_len, value)
}

fn sys_sysctl(runtime: &mut Runtime, pid: Word, context: LinuxSyscallContext) -> isize {
    let name_ptr = context.args[0];
    let name_len = context.args[1] as usize;
    let old_ptr = context.args[2];
    let old_len_ptr = context.args[3];

    if name_ptr == 0 || name_len == 0 || name_len > 8 {
        return -FREEBSD_EINVAL;
    }
    let mut mib = [0u32; 8];
    if read_user_bytes(runtime, pid, name_ptr, name_len * 4).is_err() {
        return -FREEBSD_EFAULT;
    }
    let mut index = 0usize;
    while index < name_len {
        mib[index] = unsafe {
            ::core::ptr::read_unaligned((runtime.posix_shm as usize + index * 4) as *const u32)
        };
        index += 1;
    }

    if name_len < 2 {
        return -FREEBSD_EINVAL;
    }
    match (mib[0], mib[1]) {
        (FREEBSD_CTL_KERN, FREEBSD_KERN_OSTYPE) => {
            write_sysctl_bytes(runtime, pid, old_ptr, old_len_ptr, b"FreeBSD\0")
        }
        (FREEBSD_CTL_KERN, FREEBSD_KERN_OSRELEASE) => {
            write_sysctl_bytes(runtime, pid, old_ptr, old_len_ptr, b"14.0-Nanami\0")
        }
        (FREEBSD_CTL_KERN, FREEBSD_KERN_OSREV) => {
            write_sysctl_u32(runtime, pid, old_ptr, old_len_ptr, auxv::OSRELDATE)
        }
        (FREEBSD_CTL_KERN, FREEBSD_KERN_VERSION) => {
            write_sysctl_bytes(runtime, pid, old_ptr, old_len_ptr, b"FreeBSD on Nanami\0")
        }
        (FREEBSD_CTL_KERN, FREEBSD_KERN_HOSTNAME) => {
            write_sysctl_bytes(runtime, pid, old_ptr, old_len_ptr, b"nanami\0")
        }
        (FREEBSD_CTL_KERN, FREEBSD_KERN_OSRELDATE) => {
            write_sysctl_u32(runtime, pid, old_ptr, old_len_ptr, auxv::OSRELDATE)
        }
        (FREEBSD_CTL_KERN, FREEBSD_KERN_USRSTACK) => {
            write_sysctl_word(runtime, pid, old_ptr, old_len_ptr, FREEBSD_USRSTACK)
        }
        (FREEBSD_CTL_KERN, FREEBSD_KERN_ARND) => {
            let Ok(len) = read_user_word(runtime, pid, old_len_ptr) else {
                return -FREEBSD_EFAULT;
            };
            let mut random = zeroize::Zeroizing::new([0u8; 256]);
            let bytes = &mut random[..len.min(256)];
            if runtime.random.fill(bytes).is_err() {
                return -5; // EIO
            }
            write_sysctl_bytes(runtime, pid, old_ptr, old_len_ptr, bytes)
        }
        (FREEBSD_CTL_HW, FREEBSD_HW_MACHINE) => {
            write_sysctl_bytes(runtime, pid, old_ptr, old_len_ptr, b"amd64\0")
        }
        (FREEBSD_CTL_HW, FREEBSD_HW_MODEL) => {
            write_sysctl_bytes(runtime, pid, old_ptr, old_len_ptr, b"Nanami Virtual CPU\0")
        }
        (FREEBSD_CTL_HW, FREEBSD_HW_NCPU) => {
            write_sysctl_u32(runtime, pid, old_ptr, old_len_ptr, auxv::NCPUS)
        }
        (FREEBSD_CTL_HW, FREEBSD_HW_BYTEORDER) => {
            write_sysctl_u32(runtime, pid, old_ptr, old_len_ptr, 1234)
        }
        (FREEBSD_CTL_HW, FREEBSD_HW_PHYSMEM | FREEBSD_HW_REALMEM | FREEBSD_HW_USERMEM) => {
            let Ok(memory) = nanami_runtime::request_nanami_info_memory() else {
                return -5;
            };
            write_sysctl_word(runtime, pid, old_ptr, old_len_ptr, memory.total_bytes)
        }
        (FREEBSD_CTL_HW, FREEBSD_HW_PAGESIZE) => {
            write_sysctl_u32(runtime, pid, old_ptr, old_len_ptr, 4096)
        }
        (FREEBSD_CTL_USER, FREEBSD_USER_CS_PATH) => {
            write_sysctl_bytes(runtime, pid, old_ptr, old_len_ptr, b"/bin:/usr/bin\0")
        }
        _ => {
            nanami_runtime::println!(
                "[alter/freebsd] unsupported sysctl mib={}.{}",
                mib[0],
                mib[1]
            );
            -FREEBSD_EINVAL
        }
    }
}

fn write_sysctl_u32(
    runtime: &mut Runtime,
    pid: Word,
    old_ptr: Word,
    old_len_ptr: Word,
    value: u32,
) -> isize {
    let bytes = value.to_le_bytes();
    write_sysctl_bytes(runtime, pid, old_ptr, old_len_ptr, &bytes)
}

fn write_sysctl_word(
    runtime: &mut Runtime,
    pid: Word,
    old_ptr: Word,
    old_len_ptr: Word,
    value: Word,
) -> isize {
    let bytes = value.to_le_bytes();
    write_sysctl_bytes(runtime, pid, old_ptr, old_len_ptr, &bytes)
}

fn write_sysctl_bytes(
    runtime: &mut Runtime,
    pid: Word,
    old_ptr: Word,
    old_len_ptr: Word,
    bytes: &[u8],
) -> isize {
    if old_len_ptr == 0 {
        return -FREEBSD_EFAULT;
    }
    let old_len = match read_user_word(runtime, pid, old_len_ptr) {
        Ok(value) => value as usize,
        Err(()) => return -FREEBSD_EFAULT,
    };
    if write_user_word(runtime, pid, old_len_ptr, bytes.len() as Word) != 0 {
        return -FREEBSD_EFAULT;
    }
    if old_ptr == 0 {
        return 0;
    }
    let copy_len = ::core::cmp::min(old_len, bytes.len());
    unsafe {
        ::core::ptr::copy_nonoverlapping(bytes.as_ptr(), runtime.posix_shm as *mut u8, copy_len);
    }
    match nanami_runtime::request_process_memory_write(
        pid,
        old_ptr,
        runtime.posix_shm,
        copy_len as Word,
    ) {
        Ok(()) => 0,
        Err(_) => -FREEBSD_EFAULT,
    }
}

fn translate_open_flags(context: &mut LinuxSyscallContext) {
    match context.number {
        linux::SYS_OPEN => context.args[1] = translate_file_flags(context.args[1]),
        linux::SYS_OPENAT => context.args[2] = translate_file_flags(context.args[2]),
        _ => {}
    }
}

fn translate_file_flags(flags: Word) -> Word {
    let mut out = flags & 0x3;
    if (flags & FREEBSD_O_NONBLOCK) != 0 {
        out |= LINUX_O_NONBLOCK;
    }
    if (flags & FREEBSD_O_APPEND) != 0 {
        out |= LINUX_O_APPEND;
    }
    if (flags & FREEBSD_O_CREAT) != 0 {
        out |= LINUX_O_CREAT;
    }
    if (flags & FREEBSD_O_TRUNC) != 0 {
        out |= LINUX_O_TRUNC;
    }
    if (flags & FREEBSD_O_DIRECTORY) != 0 {
        out |= LINUX_O_DIRECTORY;
    }
    if (flags & FREEBSD_O_CLOEXEC) != 0 {
        out |= LINUX_O_CLOEXEC;
    }
    out
}

fn sys_sysarch(runtime: &mut Runtime, pid: Word, context: LinuxSyscallContext) -> isize {
    match context.args[0] {
        AMD64_SET_FSBASE => {
            let Ok(fs_base) = read_user_word(runtime, pid, context.args[1]) else {
                return -FREEBSD_EFAULT;
            };
            let Some(process) = runtime.managed_process(pid) else {
                return -FREEBSD_EINVAL;
            };
            if write_register_value(process.pcb, REG_FS_BASE, fs_base).is_err() {
                return -FREEBSD_EFAULT;
            }
            if !runtime.set_fs_base(pid, fs_base) {
                return -FREEBSD_EINVAL;
            }
            0
        }
        AMD64_GET_FSBASE => {
            let Some(process) = runtime.managed_process(pid) else {
                return -FREEBSD_EINVAL;
            };
            write_user_word(runtime, pid, context.args[1], process.fs_base)
        }
        _ => -FREEBSD_ENOSYS,
    }
}

fn read_user_word(runtime: &mut Runtime, pid: Word, user_ptr: Word) -> Result<Word, ()> {
    if user_ptr == 0 {
        return Err(());
    }
    nanami_runtime::request_process_memory_read(pid, user_ptr, runtime.posix_shm, 8)
        .map_err(|_| ())?;
    Ok(unsafe { ::core::ptr::read_unaligned(runtime.posix_shm as *const Word) })
}

fn read_user_bytes(runtime: &mut Runtime, pid: Word, user_ptr: Word, len: usize) -> Result<(), ()> {
    if user_ptr == 0 {
        return Err(());
    }
    nanami_runtime::request_process_memory_read(pid, user_ptr, runtime.posix_shm, len as Word)
        .map_err(|_| ())
}

fn write_user_word(runtime: &mut Runtime, pid: Word, user_ptr: Word, value: Word) -> isize {
    if user_ptr == 0 {
        return -FREEBSD_EFAULT;
    }
    unsafe {
        ::core::ptr::write_unaligned(runtime.posix_shm as *mut Word, value);
    }
    match nanami_runtime::request_process_memory_write(pid, user_ptr, runtime.posix_shm, 8) {
        Ok(()) => 0,
        Err(_) => -FREEBSD_EFAULT,
    }
}
