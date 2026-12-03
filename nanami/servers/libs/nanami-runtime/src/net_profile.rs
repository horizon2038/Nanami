//! Build-time opt-in network profiling. Disabled builds do not read clocks or
//! update counters. Measurements are inclusive local counter ticks, including
//! time descheduled in IPC; never subtract timestamps belonging to two CPUs.
use core::sync::atomic::{AtomicU64, Ordering};

pub const ENABLED: bool = match option_env!("NANAMI_NET_PROFILE") {
    Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
    None => false,
};

#[derive(Clone, Copy)]
#[repr(usize)]
pub enum Stage {
    HttpCycle,
    HttpExchange,
    HttpWait,
    NetRequest,
    BackendTx,
    BackendRx,
    RxFrame,
    NicTx,
    NicRx,
    NicControl,
    NicNotify,
    NicPump,
    NetChannel,
    HttpPoll,
    HttpNotify,
}
const NAMES: [&str; 15] = [
    "http-cycle",
    "http-exchange",
    "http-wait",
    "net-request",
    "backend-tx",
    "backend-rx",
    "rx-frame",
    "nic-tx",
    "nic-rx",
    "nic-control",
    "nic-notify",
    "nic-pump",
    "net-channel",
    "http-poll",
    "http-notify",
];
struct Counter {
    calls: AtomicU64,
    ticks: AtomicU64,
    max: AtomicU64,
}
impl Counter {
    const fn new() -> Self {
        Self {
            calls: AtomicU64::new(0),
            ticks: AtomicU64::new(0),
            max: AtomicU64::new(0),
        }
    }
    fn record(&self, ticks: u64) -> u64 {
        self.ticks.fetch_add(ticks, Ordering::Relaxed);
        self.max.fetch_max(ticks, Ordering::Relaxed);
        self.calls.fetch_add(1, Ordering::Relaxed) + 1
    }
}
static COUNTERS: [Counter; NAMES.len()] = [const { Counter::new() }; NAMES.len()];

#[inline]
pub fn measure<T>(stage: Stage, work: impl FnOnce() -> T) -> T {
    if !ENABLED {
        return work();
    }
    let before = crate::diagnostics::local_stamp();
    let result = work();
    let after = crate::diagnostics::local_stamp();
    if let Some(ticks) = before.zip(after).and_then(|(a, b)| b.checked_sub(a)) {
        let calls = COUNTERS[stage as usize].record(ticks);
        // Report HTTP only after the outer cycle has finished: its inclusive
        // total and the nested exchange totals then cover the same boundary.
        if (matches!(stage, Stage::NetRequest | Stage::NicTx) && calls % 8192 == 0)
            || (matches!(stage, Stage::HttpCycle) && calls % 1024 == 0)
        {
            report();
        }
    }
    result
}

pub fn report() {
    if !ENABLED {
        return;
    }
    crate::println!("[net.profile] cumulative local-counter-ticks; inclusive IPC/descheduling; instrumented run");
    for (index, name) in NAMES.iter().enumerate() {
        let counter = &COUNTERS[index];
        let calls = counter.calls.load(Ordering::Relaxed);
        if calls != 0 {
            crate::println!(
                "[net.profile] stage={} calls={} ticks={} max={}",
                name,
                calls,
                counter.ticks.load(Ordering::Relaxed),
                counter.max.load(Ordering::Relaxed)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counter_retains_total_and_max_without_rounding_ticks() {
        let counter = Counter::new();
        assert_eq!(counter.record(100), 1);
        assert_eq!(counter.record(3), 2);
        assert_eq!(counter.record(400), 3);
        assert_eq!(counter.calls.load(Ordering::Relaxed), 3);
        assert_eq!(counter.ticks.load(Ordering::Relaxed), 503);
        assert_eq!(counter.max.load(Ordering::Relaxed), 400);
    }
    #[test]
    fn measuring_preserves_the_closures_value_and_executes_it_once() {
        let mut calls = 0;
        let value = measure(Stage::NicControl, || {
            calls += 1;
            Err::<usize, _>(17)
        });
        assert_eq!(value, Err(17));
        assert_eq!(calls, 1);
    }
}
