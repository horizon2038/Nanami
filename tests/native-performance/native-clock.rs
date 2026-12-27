#![allow(dead_code)]
extern crate self as nanami_runtime;
use std::cell::RefCell;
use std::collections::VecDeque;
type Word = usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestError {
    InvalidArgument,
    Protocol,
    Transport,
    Status(Word),
}
const TIMER_COUNTER_SOURCE_HPET64: Word = 1;
const TIMER_COUNTER_SOURCE_HPET64_CONTINUOUS: Word = 2;

struct Fake {
    memory: usize,
    mapped_physical: Word,
    source: Result<(Word, Word), RequestError>,
    readings: VecDeque<Result<(Word, Word), RequestError>>,
    reads: usize,
    queries: usize,
    maps: usize,
    releases: Vec<Word>,
    map_error: bool,
    continuous: Result<(Word, Word), RequestError>,
    continuous_queries: usize,
}
impl Default for Fake {
    fn default() -> Self {
        Self {
            memory: 0,
            mapped_physical: 0x1000,
            source: Ok((0x1000, 10_000_000)),
            readings: [
                (9000, 1_000_000_000),
                (11000, 1_000_000_000),
                (13000, 1_000_000_000),
                (14000, 1_000_000_000),
            ]
            .into_iter()
            .map(Ok)
            .collect(),
            reads: 0,
            queries: 0,
            maps: 0,
            releases: Vec::new(),
            map_error: false,
            continuous: Ok((0x1000, 10_000_000)),
            continuous_queries: 0,
        }
    }
}
thread_local! { static FAKE: RefCell<Fake> = RefCell::new(Fake::default()); }
fn timer_service_monotonic_ticks(port: Word) -> Result<(Word, Word), RequestError> {
    assert_ne!(port, 0);
    FAKE.with_borrow_mut(|f| {
        f.reads += 1;
        f.readings.pop_front().expect("unexpected clock RPC")
    })
}
fn timer_service_counter_source(port: Word, kind: Word) -> Result<(Word, Word), RequestError> {
    assert_ne!(port, 0);
    if kind == TIMER_COUNTER_SOURCE_HPET64_CONTINUOUS {
        return FAKE.with_borrow_mut(|f| { f.continuous_queries += 1; f.continuous });
    }
    assert_eq!(kind, TIMER_COUNTER_SOURCE_HPET64);
    FAKE.with_borrow_mut(|f| {
        f.queries += 1;
        f.source
    })
}
fn request_mmio(physical: Word, bytes: Word) -> Result<(Word, Word), RequestError> {
    assert_eq!(physical, 0x1000);
    assert_eq!(bytes, 4096);
    FAKE.with_borrow_mut(|f| {
        f.maps += 1;
        if f.map_error {
            return Err(RequestError::Transport);
        }
        Ok((f.mapped_physical, f.memory))
    })
}
fn request_mapping_release(base: Word, bytes: Word) -> Result<(), RequestError> {
    assert_eq!(bytes, 4096);
    FAKE.with_borrow_mut(|f| f.releases.push(base));
    Ok(())
}
#[path = "../../nanami/servers/libs/nanami-client/src/timer/counter.rs"]
mod counter;
use counter::MonotonicReader;

#[test]
fn advancing_continuous_counter_reads_twice_and_returns_the_first_sample() {
    let mut values = [0x1_ffff_fffe, 0x1_ffff_ffff].into_iter();
    assert_eq!(counter::continuous_counter(|| values.next().unwrap(), || panic!("extra MMIO")),
               Some(0x1_ffff_fffe));
    assert_eq!(values.next(), None);
    for live in [true, false] {
        assert_eq!(counter::continuous_counter(|| 73, || live), live.then_some(73));
    }
}

#[test]
fn continuous_counter_rejects_split_rollover_and_limits_retries() {
    for torn in [[0xffff_ffff, 0x1_0000_0001], [0x1_ffff_ffff, 0x1_0000_0001],
                 [0x1_0000_0001, 0x2_0000_0002]] {
        let mut samples = torn.into_iter().chain([0x2_0000_0003, 0x2_0000_0004]);
        assert_eq!(counter::continuous_counter(|| samples.next().unwrap(), || panic!("extra MMIO")),
                   Some(0x2_0000_0003));
    }
    let mut count = 0u64;
    assert_eq!(counter::continuous_counter(|| { count += 1; count << 32 }, || true), None);
    assert_eq!(count, 16);
}

#[test]
fn resolution_hint_requires_provider_match_and_query_shares_monotonic_history() {
    let mut page = fixture();
    let mut reader = MonotonicReader::new();
    assert_eq!(reader.sample(7), Ok((11000, 1_000_000_000)));
    assert_eq!(reader.continuous_tick_hz(7), None);
    assert!(reader.continuous_hpet_source().is_some());
    assert_eq!(reader.continuous_tick_hz(7), Some(1_000_000_000));
    assert_eq!(reader.continuous_tick_hz(0), None);
    assert_eq!(reader.continuous_tick_hz(8), None);
    page.0[0xf0 / 8] = 1200;
    assert_eq!(reader.sample_query(7), Ok((12000, 1_000_000_000)));
    FAKE.with_borrow(|f| assert_eq!(f.reads, 2));
    page.0[0xf0 / 8] = 1199;
    assert_eq!(reader.sample(7), Ok((13000, 1_000_000_000)));
    assert_eq!(reader.continuous_tick_hz(7), None);
}

#[test]
fn stationary_continuous_source_revalidates_hardware_and_retires_invalid_alias() {
    for failure in ["disabled", "period", "width", "reset"] {
        let mut page = fixture();
        let mut reader = MonotonicReader::new();
        assert_eq!(reader.sample_query(7), Ok((11000, 1_000_000_000)));
        assert!(reader.continuous_hpet_source().is_some());
        page.0[0xf0 / 8] = 1200;
        assert_eq!(reader.sample_query(7), Ok((12000, 1_000_000_000)));
        match failure {
            "disabled" => page.0[0x10 / 8] = 0,
            "period" => page.0[0] += 1 << 32,
            "width" => page.0[0] &= !(1 << 13),
            _ => page.0[0xf0 / 8] = 100,
        }
        assert_eq!(reader.sample_query(7), Ok((13000, 1_000_000_000)));
        assert!(!reader.uses_local_counter());
        assert_eq!(reader.continuous_tick_hz(7), None);
        assert_eq!(reader.sample_query(7), Ok((14000, 1_000_000_000)));
        FAKE.with_borrow(|f| assert_eq!(f.releases.len(), 1));
    }
}

#[test]
fn guest_source_requires_matching_explicit_continuity_and_retries_transport_errors() {
    for reply in [Ok((0x1000, 10_000_000)), Ok((0x2000, 10_000_000)),
        Ok((0x1000, 10_000_001)), Err(RequestError::Status(2)), Err(RequestError::Transport)] {
        let page = fixture();
        FAKE.with_borrow_mut(|f| f.continuous = reply);
        let mut reader = MonotonicReader::new();
        assert!(reader.continuous_hpet_source().is_none());
        reader.sample(7).unwrap();
        for _ in 0..2 {
            let source = reader.continuous_hpet_source();
            if reply == Ok((0x1000, 10_000_000)) {
                let source = source.unwrap();
                assert_eq!((source.page, source.offset, source.period_fs),
                    (page.0.as_ptr() as Word, 0, 10_000_000));
            } else { assert!(source.is_none()); }
        }
        FAKE.with_borrow(|f| assert_eq!(f.continuous_queries, if reply == Err(RequestError::Transport) { 2 } else { 1 }));
    }
}

#[repr(align(4096))]
struct Page([u64; 512]);
fn fixture() -> Box<Page> {
    let mut page = Box::new(Page([0; 512]));
    page.0[0] = (10_000_000 << 32) | (1 << 13);
    page.0[0x10 / 8] = 1;
    page.0[0xf0 / 8] = 1000;
    FAKE.with_borrow_mut(|f| {
        *f = Fake::default();
        f.memory = page.0.as_mut_ptr() as usize;
    });
    page
}

#[test]
fn integral_and_fractional_counter_scaling_match_wide_oracle_at_overflow_boundaries() {
    let check = |raw, period| {
        let expected = (u128::from(raw) * u128::from(period) / 1_000_000)
            .min(Word::MAX as u128) as Word;
        assert_eq!(counter::scale_counter(raw, period), expected, "raw={raw} period={period}");
    };
    for nanos in 1u64..=100 {
        for raw in [0, 1, u32::MAX as u64, u64::MAX / nanos, (u64::MAX / nanos).saturating_add(1), u64::MAX] {
            for period in [nanos * 1_000_000 - 1, nanos * 1_000_000, nanos * 1_000_000 + 1] { check(raw, period); }
        }
    }
    let mut rng = 0x3782_8635_1947_2ab1u64;
    for _ in 0..100_000 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        check(rng, (rng.rotate_left(17) % 100_000_000) + 1);
    }
}

#[test]
fn polling_only_reads_never_discover_or_fall_back_to_a_clock_rpc() {
    let mut page = fixture();
    let mut reader = MonotonicReader::new();
    assert_eq!(reader.local_nanoseconds(), None);
    FAKE.with_borrow(|f| assert_eq!((f.reads, f.queries, f.maps), (0, 0, 0)));
    assert_eq!(reader.sample(7), Ok((11000, 1_000_000_000)));
    page.0[0xf0 / 8] = 1200;
    assert_eq!(reader.local_nanoseconds(), Some(12000));
    page.0[0xf0 / 8] = 900;
    assert_eq!(reader.local_nanoseconds(), None);
    assert!(!reader.uses_local_counter());
    assert_eq!(reader.local_nanoseconds(), None);
    FAKE.with_borrow(|f| assert_eq!((f.reads, f.queries, f.maps), (2, 1, 1)));
}

#[test]
fn fresh_local_reads_advance_without_rpc_and_never_program_the_device() {
    let mut page = fixture();
    let mut reader = MonotonicReader::new();
    let snapshot = page.0;
    assert_eq!(reader.sample(7), Ok((11000, 1_000_000_000)));
    assert!(reader.uses_local_counter());
    assert_eq!(page.0, snapshot);
    page.0[0xf0 / 8] = 1200;
    assert_eq!(reader.sample(7), Ok((12000, 1_000_000_000)));
    page.0[0xf0 / 8] = 1250;
    assert_eq!(reader.sample(7), Ok((12500, 1_000_000_000)));
    FAKE.with_borrow(|f| {
        assert_eq!(f.reads, 2);
        assert_eq!(f.queries, 1);
        assert_eq!(f.maps, 1);
    });
    drop(reader);
    FAKE.with_borrow(|f| assert_eq!(f.releases, [page.0.as_ptr() as usize]));
}

#[test]
fn legacy_provider_declines_once_and_every_fallback_sample_is_fresh() {
    let _page = fixture();
    FAKE.with_borrow_mut(|f| f.source = Err(RequestError::Status(2)));
    let mut reader = MonotonicReader::new();
    assert_eq!(reader.sample(7), Ok((11000, 1_000_000_000)));
    assert_eq!(reader.sample(7), Ok((13000, 1_000_000_000)));
    assert!(!reader.uses_local_counter());
    FAKE.with_borrow(|f| {
        assert_eq!(f.queries, 1);
        assert_eq!(f.reads, 3);
        assert_eq!(f.maps, 0);
    });
}

#[test]
fn periodic_units_do_not_query_or_map_an_hpet_source() {
    let _page = fixture();
    FAKE.with_borrow_mut(|f| f.readings = [Ok((90, 100)), Ok((91, 100)), Ok((92, 100))].into());
    let mut reader = MonotonicReader::new();
    assert_eq!(reader.sample(7), Ok((91, 100)));
    assert_eq!(reader.sample(7), Ok((92, 100)));
    FAKE.with_borrow(|f| {
        assert_eq!(f.maps, 0);
        assert_eq!(f.queries, 0);
    });
}

#[test]
fn missing_clock_is_retryable_and_never_uses_capability_zero() {
    let _page = fixture();
    let mut reader = MonotonicReader::new();
    assert_eq!(reader.sample(0), Err(RequestError::InvalidArgument));
    FAKE.with_borrow_mut(|f| f.readings.push_front(Err(RequestError::Transport)));
    assert_eq!(reader.sample(7), Err(RequestError::Transport));
    assert_eq!(reader.sample(7), Ok((11000, 1_000_000_000)));
    FAKE.with_borrow(|f| assert_eq!(f.queries, 1));
}

#[test]
fn invalid_metadata_declines_before_any_mapping() {
    for source in [
        (0, 10),
        (0x1001, 10),
        (0x1ff8, 10),
        (0x1000, 0),
        (0x1000, 100_000_001),
    ] {
        let _page = fixture();
        FAKE.with_borrow_mut(|f| f.source = Ok(source));
        let mut reader = MonotonicReader::new();
        assert_eq!(reader.sample(7), Ok((11000, 1_000_000_000)));
        FAKE.with_borrow(|f| assert_eq!(f.maps, 0));
    }
}

#[test]
fn narrow_disabled_or_mismatched_period_releases_the_mapping_and_uses_rpc() {
    for condition in 0..3 {
        let mut page = fixture();
        match condition {
            0 => page.0[0] &= !(1 << 13),
            1 => page.0[0x10 / 8] = 0,
            _ => page.0[0] ^= 1 << 32,
        }
        let mut reader = MonotonicReader::new();
        assert_eq!(reader.sample(7), Ok((11000, 1_000_000_000)));
        FAKE.with_borrow(|f| assert_eq!(f.releases.len(), 1));
    }
}

#[test]
fn epoch_or_unit_mismatch_is_not_accepted_as_a_local_clock() {
    for after in [(9999, 1_000_000_000), (11000, 100)] {
        let _page = fixture();
        FAKE.with_borrow_mut(|f| {
            f.readings = [
                Ok((9000, 1_000_000_000)),
                Ok(after),
                Ok((13000, 1_000_000_000)),
            ]
            .into()
        });
        let mut reader = MonotonicReader::new();
        assert_eq!(reader.sample(7), Ok((13000, 1_000_000_000)));
        FAKE.with_borrow(|f| assert_eq!(f.releases.len(), 1));
    }
    let mut page = fixture();
    page.0[0xf0 / 8] = 1;
    let mut reader = MonotonicReader::new();
    assert_eq!(reader.sample(7), Ok((13000, 1_000_000_000)));
}

#[test]
fn invalid_mapping_reply_or_mapping_failure_falls_back_without_reading_it() {
    for condition in 0..4 {
        let _page = fixture();
        FAKE.with_borrow_mut(|f| match condition {
            0 => f.map_error = true,
            1 => f.memory = 0,
            2 => f.memory = 1,
            _ => f.mapped_physical = 0x2000,
        });
        let mut reader = MonotonicReader::new();
        assert_eq!(reader.sample(7), Ok((11000, 1_000_000_000)));
        FAKE.with_borrow(|f| assert_eq!(f.releases.len(), usize::from(condition == 3)));
    }
}

#[test]
fn reset_or_disabled_counter_stops_local_reads_instead_of_freezing_time() {
    for disabled in [false, true] {
        let mut page = fixture();
        let mut reader = MonotonicReader::new();
        assert_eq!(reader.sample(7), Ok((11000, 1_000_000_000)));
        if disabled {
            page.0[0x10 / 8] = 0;
        } else {
            page.0[0xf0 / 8] = 1;
        }
        assert_eq!(reader.sample(7), Ok((13000, 1_000_000_000)));
        assert_eq!(reader.sample(7), Ok((14000, 1_000_000_000)));
        FAKE.with_borrow(|f| {
            assert_eq!(f.queries, 1);
            assert_eq!(f.releases.len(), 1);
        });
    }
}

#[test]
fn provider_replacement_drops_the_old_alias_and_revalidates() {
    let _page = fixture();
    let mut reader = MonotonicReader::new();
    assert_eq!(reader.sample(7), Ok((11000, 1_000_000_000)));
    FAKE.with_borrow_mut(|f| f.source = Err(RequestError::Status(2)));
    assert_eq!(reader.sample(8), Ok((14000, 1_000_000_000)));
    FAKE.with_borrow(|f| {
        assert_eq!(f.queries, 2);
        assert_eq!(f.releases.len(), 1);
    });
}

#[test]
fn incoherent_hardware_reads_are_bounded_and_rollover_samples_are_coherent() {
    let mut calls = 0;
    assert_eq!(
        counter::coherent_counter(None, |_| {
            calls += 1;
            calls
        }),
        None
    );
    assert_eq!(calls, 17);
    let mut values = [1, u32::MAX, 2, 3, 2].into_iter();
    assert_eq!(
        counter::coherent_counter(None, |_| values.next().unwrap()),
        Some((2 << 32) | 3)
    );
}

#[test]
fn confirmed_high_hint_removes_one_device_read_but_always_reads_fresh_low_and_high() {
    let mut hint = None;
    for raw in [0, 1, 99, u32::MAX as u64 - 1, u32::MAX as u64, 1 << 32, (1 << 32) + 7, 9 << 32] {
        let mut offsets = Vec::new();
        let result = counter::coherent_counter(hint, |offset| {
            offsets.push(offset);
            if offset == 4 { (raw >> 32) as u32 } else { raw as u32 }
        });
        assert_eq!(result, Some(raw));
        let high = (raw >> 32) as u32;
        assert_eq!(offsets, match hint {
            None => vec![4, 0, 4],
            Some(previous) if previous == high => vec![0, 4],
            _ => vec![0, 4, 0, 4],
        });
        hint = Some(high);
    }
}

#[test]
fn hinted_counter_retries_rollover_at_each_read_and_bounds_incoherent_hardware() {
    for advance_at in 0..=3 {
        let mut raw = (7u64 << 32) | (u32::MAX as u64);
        let mut calls = 0;
        let result = counter::coherent_counter(Some(7), |offset| {
            if calls == advance_at { raw += 1; }
            calls += 1;
            if offset == 4 { (raw >> 32) as u32 } else { raw as u32 }
        });
        assert!(matches!(result, Some(value) if value == (7u64 << 32) | u32::MAX as u64 || value == 8u64 << 32));
    }
    let mut calls = 0;
    assert_eq!(counter::coherent_counter(Some(0), |_| { calls += 1; calls }), None);
    assert_eq!(calls, 16);
}

#[test]
fn hinted_samples_match_a_monotonic_device_across_sparse_calls_and_in_read_wraps() {
    let mut hint = None;
    let mut raw = 0u64;
    let mut rng = 0x45a1_91c3_92b8_d6f0u64;
    for _ in 0..10_000 {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
        raw += rng & 0x3_ffff_ffff; // calls can skip several upper-word changes
        let mut low_samples = Vec::new();
        let result = counter::coherent_counter(hint, |offset| {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            raw += rng & 0xffff;
            if offset == 4 {
                (raw >> 32) as u32
            } else {
                low_samples.push(raw);
                raw as u32
            }
        }).expect("bounded device progress admits a coherent sample");
        assert!(low_samples.contains(&result), "must return an actual fresh low-read instant");
        hint = Some((result >> 32) as u32);
    }
}

#[test]
fn reader_crosses_low_rollover_and_drops_a_reset_high_hint_before_fresh_rpc() {
    let mut page = fixture();
    let mut reader = MonotonicReader::new();
    reader.sample(7).unwrap();
    for raw in [u32::MAX as u64, 1 << 32, (1 << 32) + 5] {
        page.0[0xf0 / 8] = raw;
        assert_eq!(reader.sample(7), Ok((raw as usize * 10, 1_000_000_000)));
    }
    FAKE.with_borrow(|f| assert_eq!(f.reads, 2));
    page.0[0xf0 / 8] = 1;
    assert_eq!(reader.sample(7), Ok((13000, 1_000_000_000)));
    assert!(!reader.uses_local_counter());
    assert_eq!(reader.sample(7), Ok((14000, 1_000_000_000)));
    FAKE.with_borrow(|f| assert_eq!(f.releases.len(), 1));
}

#[test]
fn zero_frequency_is_a_protocol_error_not_a_division_or_cached_time() {
    let _page = fixture();
    FAKE.with_borrow_mut(|f| f.readings = [Ok((9000, 0))].into());
    assert_eq!(
        MonotonicReader::new().sample(7),
        Err(RequestError::Protocol)
    );
    FAKE.with_borrow(|f| {
        assert_eq!(f.maps, 0);
        assert_eq!(f.queries, 0);
    });
}
