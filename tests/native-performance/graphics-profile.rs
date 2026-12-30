//! Exercise the real opt-in compositor profiler, not an alternate implementation.
extern crate self as nanami_client;
extern crate self as nanami_runtime;
use std::cell::RefCell;
type Word = usize;
pub use nanami_uapi::RequestError;
pub mod gfx {
    pub mod honoka {
        pub use nanami_uapi::gfx::honoka::*;
    }
}

#[derive(Default)]
struct Fake {
    clock: Option<(Word, Word)>,
    reads: usize,
    logs: Vec<String>,
}
thread_local! { static FAKE: RefCell<Fake> = RefCell::new(Fake::default()); }
#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => { $crate::FAKE.with(|fake| fake.borrow_mut().logs.push(format!($($arg)*))) };
}
pub mod timer {
    #[derive(Default)]
    pub struct MonotonicReader;
    impl MonotonicReader {
        pub fn sample(&mut self, port: usize) -> Result<(usize, usize), super::RequestError> {
            timer_service_monotonic_ticks(port)
        }
        pub fn uses_local_counter(&self) -> bool {
            false
        }
    }
    pub fn timer_service_monotonic_ticks(_: usize) -> Result<(usize, usize), super::RequestError> {
        super::FAKE.with(|fake| {
            let mut fake = fake.borrow_mut();
            fake.reads += 1;
            fake.clock.ok_or(super::RequestError::Transport)
        })
    }
}
#[path = "../../nanami/servers/apps/honoka/src/app/profile.rs"]
mod profile;

fn enabled() -> bool {
    option_env!("NANAMI_FB_PROFILE") == Some("1")
}
fn clock(ticks: Word, hz: Word) {
    FAKE.with(|fake| fake.borrow_mut().clock = Some((ticks, hz)));
}

#[test]
fn disabled_profile_or_missing_port_never_queries_timer() {
    let mut profile = profile::Profile::new(if enabled() { 0 } else { 42 });
    assert_eq!(profile.now(), None);
    profile.record(None, None, 1);
    profile.request_handled(true);
    assert_eq!(profile.request(gfx::honoka::HONOKA_PROFILE_RPC).unwrap(), (0, 0));
    FAKE.with(|fake| {
        assert_eq!(fake.borrow().reads, 0);
        assert!(fake.borrow().logs.is_empty());
    });
}

#[test]
#[cfg(not(feature = "honoka-frame-events"))]
fn overlap_counts_have_the_same_window_as_repaints_without_extra_clock_reads() {
    use gfx::honoka::*;
    let mut profile = profile::Profile::new(42);
    clock(1_000, 1_000_000_000);
    profile.begin_overlap();
    assert_eq!(profile.request(HONOKA_PROFILE_OVERLAP).unwrap(), (0, 0));
    profile.request(HONOKA_PROFILE_START).unwrap();
    let reads = FAKE.with_borrow(|f| f.reads);
    profile.begin_overlap();
    profile.finish_overlap();
    profile.begin_overlap();
    profile.request(HONOKA_PROFILE_STOP).unwrap();
    profile.finish_overlap();
    assert_eq!(profile.request(HONOKA_PROFILE_OVERLAP).unwrap(), (2, 1));
    assert_eq!(FAKE.with_borrow(|f| f.reads), reads);
    profile.request(HONOKA_PROFILE_START).unwrap();
    assert_eq!(profile.request(HONOKA_PROFILE_OVERLAP).unwrap(), (0, 0));
}

#[test]
#[cfg(not(feature = "honoka-frame-events"))]
fn rpc_counters_measure_completed_repaint_batches_and_freeze_on_stop() {
    use gfx::honoka::*;
    let mut profile = profile::Profile::new(42);
    clock(1_000, 1_000_000_000);
    profile.request(HONOKA_PROFILE_START).unwrap();
    profile.request_handled(false); // Read-only query without pending damage.
    for _ in 0..8 {
        profile.request_handled(true);
    }
    clock(2_000, 1_000_000_000);
    profile.record(Some(1_100), Some(1_200), 1);
    for _ in 0..3 {
        profile.request_handled(true);
    }
    clock(3_000, 1_000_000_000);
    profile.record(Some(2_100), Some(2_200), 1);
    assert_eq!(profile.request(HONOKA_PROFILE_RPC).unwrap(), (12, 8));
    profile.request(HONOKA_PROFILE_STOP).unwrap();
    profile.request_handled(true);
    assert_eq!(profile.request(HONOKA_PROFILE_RPC).unwrap(), (12, 8));
    profile.request(HONOKA_PROFILE_START).unwrap();
    assert_eq!(profile.request(HONOKA_PROFILE_RPC).unwrap(), (0, 0));
}

#[test]
fn conversion_supports_hpet_and_non_nanosecond_clock_sources() {
    let profile = profile::Profile::new(42);
    for (ticks, hz, ns) in [
        (123, 100, 1_230_000_000),
        (7, 3, 2_333_333_333),
        (123, 1_000_000_000, 123),
    ] {
        clock(ticks, hz);
        assert_eq!(profile.now(), enabled().then_some(ns));
    }
}

#[test]
fn batches_separate_composition_from_presentation_and_preserve_idle_time() {
    if !enabled() {
        return;
    }
    let mut profile = profile::Profile::new(42);
    // The first render is well after boot. Do not count uptime before it.
    clock(10_000_005_000, 1_000_000_000);
    profile.record(Some(10_000_000_000), Some(10_000_002_000), 2);
    clock(12_000_009_000, 1_000_000_000);
    profile.record(Some(12_000_000_000), Some(12_000_005_000), 1);
    FAKE.with(|fake| assert_eq!(fake.borrow().logs, [
        "[honoka.perf] interval-ms=2000 renders=2 rects=3 compose-us=7 present-us=7 max-compose-us=5 max-present-us=4"
    ]));
    clock(16_000_003_000, 1_000_000_000);
    profile.record(Some(16_000_000_000), Some(16_000_001_000), 1);
    FAKE.with(|fake| assert_eq!(fake.borrow().logs[1],
        "[honoka.perf] interval-ms=3999 renders=1 rects=1 compose-us=1 present-us=2 max-compose-us=1 max-present-us=2"
    ));
}

#[test]
fn failed_or_zero_frequency_samples_do_not_produce_measurements() {
    if !enabled() {
        return;
    }
    let mut profile = profile::Profile::new(42);
    assert_eq!(profile.now(), None);
    profile.record(Some(0), Some(1), 1);
    clock(4_000_000_000, 0);
    assert_eq!(profile.now(), None);
    profile.record(Some(0), Some(1), 1);
    clock(4_000_000_000, 1_000_000_000);
    profile.record(None, Some(1), 1);
    profile.record(Some(0), None, 1);
    FAKE.with(|fake| assert!(fake.borrow().logs.is_empty()));
    profile.record(Some(1_000_000_000), Some(1_000_001_000), 1);
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.logs.len(), 1);
        assert!(fake.logs[0].contains("renders=1 rects=1 compose-us=1 "));
    });
}

#[test]
#[cfg(not(feature = "honoka-frame-events"))]
fn runtime_profile_separates_frame_stages_capture_and_input_without_logging() {
    use gfx::honoka::*;
    let mut profile = profile::Profile::new(42);
    clock(1_000_000, 1_000_000_000);
    assert_eq!(profile.request(HONOKA_PROFILE_START).unwrap(), (0, 0));
    clock(1_015_000, 1_000_000_000);
    profile.record(Some(1_000_000), Some(1_005_000), 2);
    clock(1_042_000, 1_000_000_000);
    profile.record(Some(1_020_000), Some(1_027_000), 3);
    clock(1_050_000, 1_000_000_000);
    profile.record_capture(Some(1_045_000));
    profile.input_batch(64, true);
    profile.input_batch(12, false);
    assert_eq!(profile.request(HONOKA_PROFILE_STOP).unwrap(), (2, 1));
    let reads = FAKE.with(|fake| fake.borrow().reads);
    profile.record(Some(1_060_000), Some(1_061_000), 1);
    profile.record_capture(Some(1_060_000));
    FAKE.with(|fake| assert_eq!(fake.borrow().reads, reads));
    assert_eq!(profile.request(HONOKA_PROFILE_STOP).unwrap(), (2, 1));
    assert_eq!(
        profile.request(HONOKA_PROFILE_COMPOSE).unwrap(),
        (12_000, 7_000)
    );
    assert_eq!(
        profile.request(HONOKA_PROFILE_PRESENT).unwrap(),
        (25_000, 15_000)
    );
    assert_eq!(
        profile.request(HONOKA_PROFILE_CAPTURE).unwrap(),
        (5_000, 5_000)
    );
    profile.input_batch(9, true);
    assert_eq!(profile.request(HONOKA_PROFILE_INPUT).unwrap(), (76, 1));
    FAKE.with(|fake| assert!(fake.borrow().logs.is_empty()));
    profile.request(HONOKA_PROFILE_START).unwrap();
    assert_eq!(profile.request(HONOKA_PROFILE_STOP).unwrap(), (0, 0));
}

#[test]
#[cfg(not(feature = "honoka-frame-events"))]
fn runtime_profile_rejects_failed_or_backwards_clocks_and_still_stops() {
    use gfx::honoka::*;
    let mut profile = profile::Profile::new(42);
    assert!(profile.request(HONOKA_PROFILE_START).is_err());
    clock(1_000_000, 1_000_000_000);
    profile.request(HONOKA_PROFILE_START).unwrap();
    profile.record(Some(1_000_002), Some(1_000_003), 1);
    assert_eq!(
        profile.request(HONOKA_PROFILE_STOP),
        Err(RequestError::Protocol)
    );
    // Restart discards the incomplete session and permits another measurement.
    profile.request(HONOKA_PROFILE_START).unwrap();
    assert_eq!(profile.request(HONOKA_PROFILE_STOP).unwrap(), (0, 0));
    assert_eq!(
        profile.request(Word::MAX),
        Err(RequestError::InvalidArgument)
    );
}

#[test]
fn transactions_are_reported_only_for_intervals_that_presented() {
    if !enabled() {
        return;
    }
    let mut profile = profile::Profile::new(42);
    profile.transaction_kind = Some("virtual");
    clock(2_100_000_000, 1_000_000_000);
    profile.record(Some(0), Some(10), 1);
    clock(4_200_000_000, 1_000_000_000);
    profile.record(Some(2_100_000_000), Some(2_100_000_010), 1);
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.logs.len(), 3);
        assert_eq!(fake.logs[0], "[honoka.perf] display transactions presented kind=virtual");
    });
}
