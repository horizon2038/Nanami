extern crate self as nanami_client;
extern crate self as nanami_runtime;

use std::cell::{Cell, RefCell};

type Word = usize;
#[derive(Debug)]
enum RequestError {
    Protocol,
}

mod constants {
    pub const SLOT_NOTIFICATION: usize = 21;
}

thread_local! {
    static SAMPLES: Cell<Word> = const { Cell::new(0) };
    static FAIL_ARM: Cell<bool> = const { Cell::new(false) };
    static TICKS: Cell<Word> = const { Cell::new(0) };
    static HZ: Cell<Word> = const { Cell::new(1000) };
    static ALARMS: RefCell<Vec<Option<Word>>> = const { RefCell::new(Vec::new()) };
}

mod timer {
    use super::*;

    pub(super) struct MonotonicReader;
    impl MonotonicReader {
        pub fn new() -> Self {
            Self
        }

        pub fn sample(&mut self, _: Word) -> Result<(Word, Word), RequestError> {
            SAMPLES.set(SAMPLES.get() + 1);
            Ok((TICKS.get(), HZ.get()))
        }
    }

    pub(super) fn timer_service_set_alarm_ticks(
        _: Word,
        slot: Word,
        deadline: Option<Word>,
    ) -> Result<(), RequestError> {
        assert_eq!(slot, constants::SLOT_NOTIFICATION);
        if FAIL_ARM.replace(false) {
            return Err(RequestError::Protocol);
        }
        ALARMS.with_borrow_mut(|alarms| alarms.push(deadline));
        Ok(())
    }
}

#[path = "../../nanami/servers/apps/honoka/src/app/fbdev_clock.rs"]
mod fbdev_clock;

#[test]
fn showing_and_hiding_the_last_legacy_framebuffer_replaces_its_alarm() {
    TICKS.set(0);
    ALARMS.with_borrow_mut(Vec::clear);
    let mut clock = fbdev_clock::Clock::start(1).unwrap();
    clock.update(false, None).unwrap();
    TICKS.set(10);
    clock.update(true, None).unwrap();
    clock.update(true, None).unwrap();
    clock.update(false, None).unwrap();
    TICKS.set(17);
    assert_eq!(clock.timer_event(false).unwrap(), (false, false, false));
    ALARMS.with_borrow(|alarms| assert_eq!(alarms, &[Some(1000), Some(17), Some(1000)]));
}

#[test]
fn missed_frames_are_coalesced_and_panel_deadline_is_preserved() {
    TICKS.set(0);
    ALARMS.with_borrow_mut(Vec::clear);
    let mut clock = fbdev_clock::Clock::start(1).unwrap();
    clock.update(true, None).unwrap();
    TICKS.set(85);
    assert_eq!(clock.timer_event(true).unwrap(), (false, true, false));
    assert_eq!(clock.timer_event(true).unwrap(), (false, false, false));
    TICKS.set(1000);
    assert_eq!(clock.timer_event(true).unwrap(), (true, true, false));
    ALARMS.with_borrow(|alarms| {
        assert_eq!(alarms, &[Some(1000), Some(17), Some(100), Some(1017)])
    });
}

#[test]
fn consecutive_scanouts_need_only_one_alarm_each_until_the_stream_goes_idle() {
    TICKS.set(0);
    SAMPLES.set(0);
    ALARMS.with_borrow_mut(Vec::clear);
    let mut clock = fbdev_clock::Clock::start(1).unwrap();
    for n in 1..=4 {
        clock.update(false, Some(16_000)).unwrap();
        // Intervening input must not sample the clock or postpone the flip.
        clock.update(false, Some(16_000)).unwrap();
        TICKS.set(n * 16);
        assert_eq!(clock.timer_event(false).unwrap(), (false, false, true));
    }
    clock.update(false, None).unwrap();
    ALARMS.with_borrow(|a| assert_eq!(
        a, &[Some(1000), Some(16), Some(32), Some(48), Some(64), Some(1000)]
    ));
    assert_eq!(SAMPLES.get(), 9);
}

#[test]
fn queued_flip_rounds_up_only_to_the_next_timer_tick() {
    TICKS.set(100);
    HZ.set(14_318_180);
    ALARMS.with_borrow_mut(Vec::clear);
    let mut clock = fbdev_clock::Clock::start(1).unwrap();
    clock.update(false, Some(667)).unwrap();
    let due = 100 + (667usize * HZ.get()).div_ceil(1_000_000);
    ALARMS.with_borrow(|alarms| assert_eq!(alarms.last(), Some(&Some(due))));
    TICKS.set(due - 1);
    assert_eq!(clock.timer_event(false).unwrap(), (false, false, false));
    clock.update(false, Some(667)).unwrap();
    TICKS.set(due);
    assert_eq!(clock.timer_event(false).unwrap(), (false, false, true));
    HZ.set(1000);
}

#[test]
fn queued_flip_shares_the_alarm_without_sliding_or_eating_a_panel_or_legacy_tick() {
    TICKS.set(980);
    ALARMS.with_borrow_mut(Vec::clear);
    let mut clock = fbdev_clock::Clock::start(1).unwrap();
    clock.update(true, Some(9_000)).unwrap();
    TICKS.set(984);
    assert_eq!(clock.timer_event(true).unwrap(), (false, true, false));
    TICKS.set(988);
    clock.update(false, Some(9_000)).unwrap();
    assert_eq!(clock.timer_event(false).unwrap(), (false, false, false));
    TICKS.set(989);
    assert_eq!(clock.timer_event(false).unwrap(), (false, false, true));
    assert_eq!(clock.timer_event(false).unwrap(), (false, false, false));
    TICKS.set(1971);
    clock.update(true, Some(9_000)).unwrap();
    TICKS.set(1984);
    assert_eq!(clock.timer_event(true).unwrap(), (true, true, true));
    assert_eq!(clock.timer_event(true).unwrap(), (false, false, false));
    ALARMS.with_borrow(|alarms| {
        assert_eq!(alarms, &[Some(1980), Some(984), Some(989), Some(1980), Some(2000)])
    });
}

#[test]
fn failed_scanout_alarm_can_be_retired_synchronously_without_reusing_a_stale_deadline() {
    TICKS.set(0);
    ALARMS.with_borrow_mut(Vec::clear);
    let mut clock = fbdev_clock::Clock::start(1).unwrap();
    FAIL_ARM.set(true);
    assert!(clock.update(false, Some(7_000)).is_err());
    TICKS.set(5);
    clock.update(false, Some(8_000)).unwrap();
    TICKS.set(7);
    assert_eq!(clock.timer_event(false).unwrap(), (false, false, false));
    TICKS.set(13);
    assert_eq!(clock.timer_event(false).unwrap(), (false, false, true));
    clock.update(false, None).unwrap();
    ALARMS.with_borrow(|alarms| assert_eq!(alarms, &[Some(1000), Some(13), Some(1000)]));
}

#[test]
fn alarm_failure_after_poll_leaves_the_flip_for_synchronous_retirement() {
    TICKS.set(0);
    ALARMS.with_borrow_mut(Vec::clear);
    let mut clock = fbdev_clock::Clock::start(1).unwrap();
    clock.update(false, Some(12_000)).unwrap();
    TICKS.set(12);
    FAIL_ARM.set(true);
    assert_eq!(clock.timer_event(false).unwrap(), (false, false, true));
    assert!(clock.update(false, Some(1_000)).is_err());
    clock.update(false, None).unwrap();
    TICKS.set(13);
    assert_eq!(clock.timer_event(false).unwrap(), (false, false, false));
    ALARMS.with_borrow(|a| assert_eq!(a, &[Some(1000), Some(12), Some(1000)]));
}

#[test]
fn pending_latch_retries_keep_their_own_deadline_across_duplicate_input_and_timer_wakes() {
    TICKS.set(0);
    ALARMS.with_borrow_mut(Vec::clear);
    let mut clock = fbdev_clock::Clock::start(1).unwrap();
    clock.update(false, Some(12_000)).unwrap();
    TICKS.set(12);
    assert_eq!(clock.timer_event(false).unwrap(), (false, false, true));
    for n in 12..16 {
        clock.update(false, Some(1_000)).unwrap();
        clock.update(false, Some(1_000)).unwrap();
        assert_eq!(clock.timer_event(false).unwrap(), (false, false, false));
        ALARMS.with_borrow(|a| assert_eq!(a.last(), Some(&Some(n + 1))));
        TICKS.set(n + 1);
        assert_eq!(clock.timer_event(false).unwrap(), (false, false, true));
    }
    clock.update(false, None).unwrap();
    ALARMS.with_borrow(|a| assert_eq!(a.last(), Some(&Some(1000))));
}
