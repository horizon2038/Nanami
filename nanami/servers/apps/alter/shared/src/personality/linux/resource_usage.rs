use super::*;

pub(super) fn get(_runtime: &mut Runtime, _pid: Word, who: Word, _output: Word) -> Result<Word, i32> {
    // The existing Kernel ABI exposes no task execution counters. Do not
    // fabricate CPU time from uptime, elapsed syscall latency or zero samples.
    // The virtual CPU clocks cannot distinguish user and system execution.
    // Linux accepts SELF, CHILDREN and THREAD. BOTH (-2) is wait-internal.
    match who as i32 {
        0 | -1 | 1 => Err(EOPNOTSUPP),
        _ => Err(EINVAL),
    }
}
