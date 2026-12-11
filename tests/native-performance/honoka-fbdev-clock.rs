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
    static TICKS: Cell<Word> = const { Cell::new(0) };
    static ALARMS: RefCell<Vec<Option<Word>>> = const { RefCell::new(Vec::new()) };
}

mod timer {
    use super::*;

    pub(super) fn timer_service_monotonic_ticks(_: Word) -> Result<(Word, Word), RequestError> {
        Ok((TICKS.get(), 1000))
    }

    pub(super) fn timer_service_set_alarm_ticks(
        _: Word,
        slot: Word,
        deadline: Option<Word>,
    ) -> Result<(), RequestError> {
        assert_eq!(slot, constants::SLOT_NOTIFICATION);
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
    clock.update_visibility(false).unwrap();
    TICKS.set(10);
    clock.update_visibility(true).unwrap();
    clock.update_visibility(true).unwrap();
    clock.update_visibility(false).unwrap();
    TICKS.set(17);
    assert_eq!(clock.timer_event(false).unwrap(), (false, false));
    ALARMS.with_borrow(|alarms| assert_eq!(alarms, &[Some(1000), Some(17), Some(1000)]));
}

#[test]
fn missed_frames_are_coalesced_and_panel_deadline_is_preserved() {
    TICKS.set(0);
    ALARMS.with_borrow_mut(Vec::clear);
    let mut clock = fbdev_clock::Clock::start(1).unwrap();
    clock.update_visibility(true).unwrap();
    TICKS.set(85);
    assert_eq!(clock.timer_event(true).unwrap(), (false, true));
    assert_eq!(clock.timer_event(true).unwrap(), (false, false));
    TICKS.set(1000);
    assert_eq!(clock.timer_event(true).unwrap(), (true, true));
    ALARMS.with_borrow(|alarms| {
        assert_eq!(alarms, &[Some(1000), Some(17), Some(100), Some(1017)])
    });
}
