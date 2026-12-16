//! Opt-in handler elapsed time. Includes time descheduled in service calls.
//! Bounded global totals for this single-threaded Alter event loop; no guest
//! memory, timers or scheduling are changed. Never use as exclusive CPU time.
use core::sync::atomic::{AtomicU64, Ordering};

pub(crate) const ENABLED: bool = match option_env!("NANAMI_ALTER_PROFILE") {
    Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
    None => false,
};
const SYSCALLS: usize = 512;
#[cfg(feature = "syscall-scope")]
const _: () = assert!(
    !ENABLED,
    "legacy and scoped syscall profilers must not run together"
);
static CALLS: [AtomicU64; SYSCALLS] = [const { AtomicU64::new(0) }; SYSCALLS];
static TICKS: [AtomicU64; SYSCALLS] = [const { AtomicU64::new(0) }; SYSCALLS];
const SLOW_TICKS: u64 = 50_000_000;
pub enum Other {
    MemoryFault,
    PostDispatch,
    Continuation,
}
const OTHER_NAMES: [&str; 3] = ["memory-fault", "post-dispatch", "continuation"];
static OTHER_CALLS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static OTHER_TICKS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static OTHER_MAX: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

pub fn record_other(pid: usize, stage: Other, before: Option<u64>) {
    if !ENABLED {
        return;
    }
    let Some(ticks) = nanami_runtime::diagnostics::elapsed(before, stamp()) else {
        return;
    };
    let index = stage as usize;
    OTHER_CALLS[index].fetch_add(1, Ordering::Relaxed);
    OTHER_TICKS[index].fetch_add(ticks, Ordering::Relaxed);
    OTHER_MAX[index].fetch_max(ticks, Ordering::Relaxed);
    if ticks >= SLOW_TICKS {
        nanami_runtime::println!(
            "[alter.slow] pid={} stage={} ticks={}",
            pid,
            OTHER_NAMES[index],
            ticks
        );
    }
}

pub fn stamp() -> Option<u64> {
    if !ENABLED {
        return None;
    }
    nanami_runtime::diagnostics::local_stamp()
}

pub fn record(pid: usize, number: usize, before: Option<u64>, exiting: bool) {
    if !ENABLED {
        return;
    }
    let after = stamp();
    if let Some(ticks) = nanami_runtime::diagnostics::elapsed(before, after) {
        if ticks >= SLOW_TICKS {
            nanami_runtime::println!(
                "[alter.slow] pid={} syscall={} ticks={}",
                pid,
                number,
                ticks
            );
        }
        if number < SYSCALLS {
            CALLS[number].fetch_add(1, Ordering::Relaxed);
            TICKS[number].fetch_add(ticks, Ordering::Relaxed);
        }
    }
    if !exiting {
        return;
    }
    // Flush outside the sampled handler. Totals can include other guests that
    // ran since the last exit; PID identifies the flush trigger, not ownership.
    for number in 0..SYSCALLS {
        let calls = CALLS[number].swap(0, Ordering::Relaxed);
        let ticks = TICKS[number].swap(0, Ordering::Relaxed);
        if calls != 0 {
            nanami_runtime::println!(
                "[alter.profile] trigger={} syscall={} calls={} ticks={}",
                pid,
                number,
                calls,
                ticks
            );
        }
    }
    for index in 0..OTHER_NAMES.len() {
        let calls = OTHER_CALLS[index].swap(0, Ordering::Relaxed);
        let ticks = OTHER_TICKS[index].swap(0, Ordering::Relaxed);
        let max = OTHER_MAX[index].swap(0, Ordering::Relaxed);
        if calls != 0 {
            nanami_runtime::println!(
                "[alter.events] trigger={} stage={} calls={} ticks={} max={}",
                pid,
                OTHER_NAMES[index],
                calls,
                ticks,
                max
            );
        }
    }
}
