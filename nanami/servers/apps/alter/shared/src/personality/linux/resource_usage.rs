use super::*;

pub(super) fn get(_runtime: &mut Runtime, _pid: Word, who: Word, _output: Word) -> Result<Word, i32> {
    // The existing Kernel ABI exposes no task execution counters. Do not
    // fabricate CPU time from uptime, elapsed syscall latency or zero samples.
    // Keep the selector check, but explicitly report unavailable accounting.
    match who as i32 {
        0 | -1 | -2 => Err(EOPNOTSUPP),
        _ => Err(EINVAL),
    }
}
