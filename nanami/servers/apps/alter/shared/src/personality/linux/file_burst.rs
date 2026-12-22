//! Placement only. The supervisor has already completed the operation,
//! including any offset changes, copying, and descriptor checks.
use super::{arch_syscalls::*, ENOENT, ENOTDIR, LINUX_PAGE_SIZE};
use nanami_runtime::Word;

pub(super) fn short_file_reply(
    number: Word, result: isize, regular: impl FnOnce() -> bool,
) -> bool {
    match number {
        SYS_OPENAT | SYS_OPEN => result >= 0 || result == -(ENOENT as isize)
            || result == -(ENOTDIR as isize),
        SYS_LSEEK | SYS_FSTAT | SYS_CLOSE | SYS_GETCWD => result >= 0,
        SYS_READ | SYS_PREAD64 => (0..=LINUX_PAGE_SIZE as isize).contains(&result)
            && regular(),
        _ => false,
    }
}
