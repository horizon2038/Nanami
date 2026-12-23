//! Placement only. The supervisor has already completed the operation,
//! including any offset changes, copying, and descriptor checks.
use super::{arch_syscalls::*, ENOENT, ENOTDIR, LINUX_PAGE_SIZE};
use nanami_runtime::Word;

// File access often alternates with mapping segments and setting up
// process state. Count only synchronous completions. Anonymous mmap
// has its own size and deferred-reservation checks in the caller.
pub(super) fn setup_reply(number: Word, result: isize, anonymous: bool) -> bool {
    result >= 0 && match number {
        SYS_MMAP => !anonymous,
        SYS_MPROTECT | SYS_BRK | SYS_PRLIMIT64 | SYS_FCNTL
        | SYS_RT_SIGACTION | SYS_RT_SIGPROCMASK => true,
        _ => false,
    }
}

pub(super) fn short_file_reply(
    number: Word, result: isize, regular: impl FnOnce() -> bool,
) -> bool {
    match number {
        SYS_OPENAT | SYS_OPEN => result >= 0 || result == -(ENOENT as isize)
            || result == -(ENOTDIR as isize),
        SYS_LSEEK | SYS_FSTAT | SYS_CLOSE | SYS_GETCWD => result >= 0,
        SYS_READ | SYS_PREAD64 => (0..=LINUX_PAGE_SIZE as isize).contains(&result)
            && regular(),
        // Short writes can alternate with reads and seeks on a file.
        // Only count completed transfers. A queued request never reaches
        // this predicate, and a zero-byte write made no progress.
        SYS_WRITE | SYS_PWRITE64 => (1..=LINUX_PAGE_SIZE as isize).contains(&result)
            && regular(),
        _ => false,
    }
}
