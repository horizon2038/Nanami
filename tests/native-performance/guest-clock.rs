//! Exercise the real per-runtime choice of Linux timebase with controlled
//! hardware and TSC observations. A tick defaults to two nanoseconds.
#![cfg(target_arch = "x86_64")]
extern crate self as nanami_client;
extern crate self as nanami_runtime;
type Word = usize;
pub use nanami_uapi::{os::OS_RESPONSE_INVALID_ARGUMENT, RequestError};

#[path = "../../nanami/servers/apps/alter/shared/src/common/state/guest_clock.rs"]
mod guest_clock;
use guest_clock::GuestClock;

const PORT: usize = 42;
const RATE: u64 = 500_000_000;
const NS: usize = 1_000_000_000;
struct Fake {
    ns: usize,
    step: usize,
    offset: usize,
    candidate: Option<u64>,
    actual_rate: u64,
    continuous: bool,
    hpet_reads: usize,
    queries: usize,
    lost: bool,
    delays: Vec<Word>,
    alarms: Vec<Option<Word>>,
    fail: Option<RequestError>,
}
impl Default for Fake {
    fn default() -> Self {
        Self {
            ns: 12 * NS,
            step: 2000,
            offset: NS,
            candidate: Some(RATE),
            actual_rate: RATE,
            continuous: true,
            hpet_reads: 0,
            queries: 0,
            lost: false,
            delays: Vec::new(),
            alarms: Vec::new(),
            fail: None,
        }
    }
}
thread_local! { static F: std::cell::RefCell<Fake> = Default::default(); }
pub fn request_nanami_info_tsc_hz() -> Result<Option<u64>, RequestError> {
    F.with_borrow_mut(|f| {
        f.queries += 1;
        Ok(f.candidate)
    })
}

mod diagnostics {
    pub fn local_stamp() -> Option<u64> {
        super::F.with_borrow_mut(|f| {
            f.ns += f.step;
            Some((f.ns as u128 * f.actual_rate as u128 / super::NS as u128) as u64)
        })
    }
}

mod timer {
    use super::*;
    pub fn timer_service_set_alarm_after_ticks(
        port: Word,
        slot: Word,
        delay: Word,
    ) -> Result<(), RequestError> {
        assert_eq!((port, slot), (PORT, 9));
        F.with_borrow_mut(|f| {
            f.delays.push(delay);
            f.fail.map_or(Ok(()), Err)
        })
    }
    pub fn timer_service_set_alarm_ticks(
        port: Word,
        slot: Word,
        deadline: Option<Word>,
    ) -> Result<(), RequestError> {
        assert_eq!((port, slot), (PORT, 9));
        F.with_borrow_mut(|f| f.alarms.push(deadline));
        Ok(())
    }
    pub fn timer_service_monotonic_ticks(port: Word) -> Result<(Word, Word), RequestError> {
        MonotonicReader.sample(port)
    }
    pub struct HpetSource;
    pub struct MonotonicReader;
    impl MonotonicReader {
        pub const fn new() -> Self {
            Self
        }
        pub fn uses_local_counter(&self) -> bool {
            F.with_borrow(|f| f.continuous)
        }
        pub fn continuous_tick_hz(&self, port: Word) -> Option<Word> {
            assert_eq!(port, PORT);
            F.with_borrow(|f| f.continuous.then_some(NS))
        }
        pub fn continuous_hpet_source(&mut self) -> Option<HpetSource> {
            F.with_borrow(|f| f.continuous.then_some(HpetSource))
        }
        pub fn sample_query(&mut self, port: Word) -> Result<(Word, Word), RequestError> {
            self.sample(port)
        }
        pub fn sample(&mut self, port: Word) -> Result<(Word, Word), RequestError> {
            assert_eq!(port, PORT);
            F.with_borrow_mut(|f| {
                f.hpet_reads += 1;
                f.ns += f.step;
                if f.lost {
                    f.continuous = false;
                }
                Ok((f.ns + f.offset, NS))
            })
        }
    }
}

fn opted_out() -> bool {
    option_env!("NANAMI_GUEST_TSC") == Some("0")
        || option_env!("NANAMI_ALTER_LOCAL_CLOCK").is_some_and(|v| v != "1")
}

#[test]
fn clocksource_reports_only_the_active_reader_without_a_clock_query() {
    let mut reader = GuestClock::new();
    F.with_borrow_mut(|f| f.continuous = false);
    assert_eq!(reader.clocksource(), "timer-server");
    F.with_borrow_mut(|f| f.continuous = true);
    assert_eq!(reader.clocksource(), "hpet");
    F.with_borrow(|f| assert_eq!((f.queries, f.hpet_reads), (0, 0)));
    let (_, tsc) = reader.vdso_clock(PORT).unwrap();
    assert_eq!(tsc.is_some(), !opted_out());
    let counts = F.with_borrow(|f| (f.queries, f.hpet_reads));
    assert_eq!(reader.calibration(PORT), tsc);
    assert_eq!(reader.calibration(PORT + 1), None);
    assert_eq!(reader.clocksource(), if opted_out() { "hpet" } else { "tsc" });
    F.with_borrow(|f| assert_eq!((f.queries, f.hpet_reads), counts));
}

#[test]
fn one_conversion_survives_exec_and_serves_queries_and_deadlines() {
    if opted_out() {
        let mut reader = GuestClock::new();
        assert!(reader.vdso_clock(PORT).unwrap().1.is_none());
        assert!(!reader.uses_tsc());
        F.with_borrow(|f| assert_eq!((f.queries, f.hpet_reads), (0, 0)));
        return;
    }
    let mut reader = GuestClock::new();
    let before = reader.sample(PORT).unwrap().0;
    let (_, Some([cycles, origin, hz])) = reader.vdso_clock(PORT).unwrap() else {
        panic!()
    };
    assert_eq!(hz, RATE);
    assert!(reader.uses_tsc());
    assert!(origin as usize > before);
    let reads = F.with_borrow(|f| f.hpet_reads);
    F.with_borrow_mut(|f| {
        f.ns += 600 * NS;
        f.offset += 19_000_000;
        f.candidate = None;
    });
    assert_eq!(
        reader.vdso_clock(PORT).unwrap().1,
        Some([cycles, origin, hz])
    );
    assert_eq!(reader.continuous_tick_hz(PORT), Some(NS));
    let query = reader.sample_query(PORT).unwrap();
    F.with_borrow(|f| {
        assert_eq!(f.queries, 1);
        assert_eq!(f.hpet_reads, reads);
        assert_eq!(query, (f.ns + NS, NS));
        assert_eq!(query.0 as u64, origin + 2 * (f.ns as u64 / 2 - cycles));
    });
    let target = query.0 + 1_500_000;
    assert_eq!(
        reader.native_deadline(PORT, target),
        Ok(target + 19_000_000 + 2000)
    );
    let past = reader.native_deadline(PORT, 0).unwrap();
    F.with_borrow(|f| assert_eq!(past, f.ns + f.offset));
    assert_eq!(reader.native_deadline(PORT, Word::MAX), Ok(Word::MAX));
    assert!(reader.sample(999).is_err());
    F.with_borrow_mut(|f| f.ns = 0);
    assert_eq!(reader.sample(PORT), Err(RequestError::Protocol));
}

#[test]
fn shared_constructor_stamps_stay_inside_the_guest_time_window() {
    let mut reader = GuestClock::new();
    assert_eq!(reader.sample_shared(PORT).unwrap().1, NS);
    reader.sample(PORT).unwrap();
    let _ = reader.vdso_clock(PORT).unwrap();
    assert_eq!(reader.uses_tsc(), !opted_out());

    // If the native clock drifts ahead, a timer RPC here would put the
    // shared-memory phase outside its enclosing dispatch interval.
    F.with_borrow_mut(|f| f.offset += 19_000_000);
    let start = reader.sample(PORT).unwrap().0;
    let (shared, hz) = reader.sample_shared(PORT).unwrap();
    let end = reader.sample(PORT).unwrap().0;
    assert_eq!(hz, NS);
    assert!((start..=end).contains(&shared));

    if reader.uses_tsc() {
        let reads = F.with_borrow(|f| f.hpet_reads);
        assert!(reader.sample_shared(999).is_err());
        F.with_borrow_mut(|f| f.ns = 0);
        assert!(reader.sample_shared(PORT).is_err());
        assert_eq!(F.with_borrow(|f| f.hpet_reads), reads);
    }
}

#[test]
fn no_continuous_source_does_not_start_discovery() {
    let mut reader = GuestClock::new();
    F.with_borrow_mut(|f| f.continuous = false);
    assert!(reader.vdso_clock(PORT).is_none());
    F.with_borrow(|f| assert_eq!((f.queries, f.hpet_reads), (0, 0)));
}

#[test]
fn hpet_cross_check_distinguishes_the_exact_ratio_from_rounded_mhz() {
    if opted_out() { return; }
    let exact = 3_096_000_000;
    for candidate in [3_100_000_000, exact] {
        F.with_borrow_mut(|f| {
            *f = Fake {
                candidate: Some(candidate),
                actual_rate: exact,
                ..Fake::default()
            }
        });
        let mut reader = GuestClock::new();
        let (_, params) = reader.vdso_clock(PORT).unwrap();
        assert_eq!(params.map(|data| data[2]), (candidate == exact).then_some(exact));
    }
}

#[test]
fn failed_or_unreliable_check_cannot_switch_published_hpet_images_later() {
    if opted_out() {
        return;
    }
    for (step, candidate) in [
        (0, Some(RATE)),
        (2000, None),
        (2000, Some(2 * RATE)),
        (2000, Some(RATE + RATE / 50)),
        (30_000, Some(RATE)),
    ] {
        F.with_borrow_mut(|f| {
            *f = Fake {
                step,
                candidate,
                ..Fake::default()
            }
        });
        let mut reader = GuestClock::new();
        assert_eq!(reader.vdso_clock(PORT).unwrap().1, None);
        assert!(!reader.uses_tsc());
        F.with_borrow_mut(|f| {
            f.candidate = Some(RATE);
            f.step = 2000;
        });
        assert_eq!(reader.vdso_clock(PORT).unwrap().1, None);
        assert_eq!(reader.native_deadline(PORT, 7), Ok(7));
        let now = reader.sample_query(PORT).unwrap();
        F.with_borrow(|f| {
            assert_eq!(f.queries, 1);
            assert_eq!(now, (f.ns + f.offset, NS));
        });
    }
}

#[test]
fn lost_counter_during_calibration_never_publishes_a_stale_device_mapping() {
    if opted_out() {
        return;
    }
    F.with_borrow_mut(|f| f.lost = true);
    let mut reader = GuestClock::new();
    assert!(reader.vdso_clock(PORT).is_none());
    assert!(!reader.uses_tsc());
}

#[test]
fn relative_alarm_and_cancel_avoid_all_client_side_hpet_loads() {
    let mut reader = GuestClock::new();
    reader.vdso_clock(PORT).unwrap();
    let (start, _) = reader.sample(PORT).unwrap();
    let count = F.with_borrow(|f| f.hpet_reads);
    reader.set_alarm(PORT, 9, Some(start + 1_000_000)).unwrap();
    reader.set_alarm(PORT, 9, Some(start)).unwrap();
    reader.set_alarm(PORT, 9, None).unwrap();
    F.with_borrow(|f| {
        assert_eq!(f.hpet_reads, count);
        if opted_out() {
            assert!(f.delays.is_empty());
            assert_eq!(f.alarms, [Some(start + 1_000_000), Some(start), None]);
        } else {
            assert_eq!(f.delays, [998_000, 0]);
            assert_eq!(f.alarms, [None]);
        }
    });
}

#[test]
fn only_explicit_protocol_rejection_uses_older_alarm_api() {
    if opted_out() {
        return;
    }
    let mut reader = GuestClock::new();
    reader.vdso_clock(PORT).unwrap();
    let (start, _) = reader.sample(PORT).unwrap();
    let end = start + 1_000_000;
    F.with_borrow_mut(|f| f.fail = Some(RequestError::Transport));
    assert_eq!(
        reader.set_alarm(PORT, 9, Some(end)),
        Err(RequestError::Transport)
    );
    F.with_borrow_mut(|f| {
        assert!(f.alarms.is_empty());
        f.fail = Some(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT));
        f.offset += 100_000;
    });
    reader.set_alarm(PORT, 9, Some(end)).unwrap();
    reader.set_alarm(PORT, 9, Some(end + 100)).unwrap();
    F.with_borrow(|f| {
        assert_eq!(f.delays, [998_000, 996_000]);
        assert_eq!(f.alarms, [Some(end + 102_000), Some(end + 102_100)]);
    });
}
