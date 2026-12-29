//! Timer SDK regression tests: badges are coalesced hints, not timer IDs.
#![allow(dead_code)]
extern crate self as a9n_abi;
extern crate self as nanami_runtime;
use std::{cell::RefCell, collections::VecDeque};
pub type Word = usize;
pub type CapabilityDescriptor = usize;
pub const OS_RESPONSE_OK: Word = 0;
pub const PROCESS_SLOT_NOTIFICATION: Word = 21;
#[derive(Debug, PartialEq)]
pub enum RequestError {
    InvalidArgument,
    Status(Word),
    Protocol,
    Exhausted,
}
#[derive(Default)]
struct State {
    calls: Vec<Word>,
    counter: Option<(Word, Word, Word)>,
    counter_request: Option<(Word, Word, u8)>,
    bound: Word,
    requested_slot: Word,
    fires_during_rpc: bool,
    now: Word,
    requested: Word,
    deferred: Word,
    notifications: VecDeque<(Word, Word)>,
}
thread_local! { static STATE: RefCell<State> = RefCell::default(); }
pub fn call_port(
    port: Word,
    code: Word,
    delay: Word,
    source_slot: Word,
    arg2: Word,
    arg3: Word,
    words: u8,
) -> Result<(Word, Word, Word), RequestError> {
    STATE.with_borrow_mut(|s| {
        s.calls.push(code);
        if code == timer::TIMER_SERVICE_REQUEST_ALARM_AFTER_TICKS {
            assert_eq!((port, arg2, arg3, words), (24, 0, 0, 3));
            s.requested = delay;
            s.requested_slot = source_slot;
            return Ok(s.counter.unwrap_or((0, 0, 0)));
        }
        if code == timer::TIMER_SERVICE_REQUEST_COUNTER_SOURCE {
            assert_eq!((source_slot, arg2, arg3), (0, 0, 0));
            s.counter_request = Some((port, delay, words));
            return Ok(s.counter.unwrap_or((2, 0, 0)));
        }
        if code == timer::TIMER_SERVICE_REQUEST_MONOTONIC_TICKS {
            return Ok((0, s.now, 1000));
        }
        s.requested = delay;
        s.requested_slot = source_slot;
        if s.fires_during_rpc {
            s.now = delay;
            if source_slot == s.bound {
                s.deferred |= TIMER;
            } else {
                s.notifications.push_back((s.now, TIMER));
            }
        }
        Ok((0, 0, 0))
    })
}
pub fn request_mmio(_: Word, _: Word) -> Result<(Word, Word), RequestError> {
    Err(RequestError::Protocol)
}
pub fn request_mapping_release(_: Word, _: Word) -> Result<(), RequestError> {
    Err(RequestError::Protocol)
}
pub mod ipc {
    use super::*;
    pub fn process_slot_descriptor(slot: Word) -> Word {
        slot
    }
    pub fn bound_notification_slot() -> Result<Word, RequestError> {
        STATE.with_borrow(|s| Ok(s.bound))
    }
    pub fn preserve_interrupted_notification(badge: Word) {
        STATE.with_borrow_mut(|s| s.deferred |= badge);
    }
    pub fn notification_wait(slot: Word) -> Result<Word, RequestError> {
        STATE.with_borrow_mut(|s| {
            if slot == s.bound && s.deferred != 0 {
                return Ok(std::mem::take(&mut s.deferred));
            }
            let (time, badge) = s.notifications.pop_front().ok_or(RequestError::Exhausted)?;
            s.now = time;
            Ok(badge)
        })
    }
}
#[path = "../../nanami/servers/libs/nanami-client/src/timer.rs"]
mod timer;
const TIMER: Word = timer::TIMER_NOTIFICATION_IDENTIFIER_BIT;
const IRQ: Word = 1 << 16;

#[test]
fn optional_counter_query_uses_two_register_words_and_preserves_metadata() {
    STATE.with_borrow_mut(|s| {
        *s = State::default();
        s.counter = Some((0, 0xfed00000, 10_000_000));
    });
    assert_eq!(
        timer::timer_service_counter_source(24, timer::TIMER_COUNTER_SOURCE_HPET64),
        Ok((0xfed00000, 10_000_000))
    );
    STATE.with_borrow(|s| assert_eq!(s.counter_request, Some((24, 1, 2))));
}

#[test]
fn legacy_counter_query_does_not_disguise_an_error_as_a_source() {
    STATE.with_borrow_mut(|s| *s = State::default());
    assert_eq!(
        timer::timer_service_counter_source(24, timer::TIMER_COUNTER_SOURCE_HPET64),
        Err(RequestError::Status(2))
    );
}
fn setup(events: &[(Word, Word)]) {
    STATE.with_borrow_mut(|s| {
        *s = State {
            bound: 21,
            notifications: events.iter().copied().collect(),
            ..State::default()
        }
    });
}

#[test]
fn sleep_on_irq_alias_consumes_a_timer_badge_deferred_during_its_rpc() {
    setup(&[]);
    STATE.with_borrow_mut(|s| {
        s.bound = 18;
        s.deferred = IRQ;
        s.fires_during_rpc = true;
    });
    timer::timer_service_sleep_milliseconds(24, 100).unwrap();
    STATE.with_borrow(|s| assert_eq!(s.requested_slot, 18));
    assert_eq!(ipc::notification_wait(18), Ok(IRQ));
}
#[test]
fn sleep_preserves_unrelated_and_combined_irq_badges() {
    setup(&[(1, IRQ), (100, TIMER | 2)]);
    timer::timer_service_sleep_milliseconds(24, 100).unwrap();
    assert_eq!(ipc::notification_wait(21), Ok(IRQ | 2));
}
#[test]
fn periodic_notification_does_not_complete_a_longer_sleep() {
    setup(&[(10, TIMER), (20, TIMER), (100, TIMER)]);
    timer::timer_service_sleep_milliseconds(24, 100).unwrap();
    STATE.with_borrow(|s| assert_eq!(s.now, 100));
}
#[test]
fn failed_wait_restores_consumed_irq() {
    setup(&[(1, IRQ)]);
    assert_eq!(
        timer::timer_service_sleep_milliseconds(24, 100),
        Err(RequestError::Exhausted)
    );
    assert_eq!(ipc::notification_wait(21), Ok(IRQ));
}
#[test]
fn private_delay_does_not_consume_bound_notification() {
    setup(&[(100, TIMER)]);
    ipc::preserve_interrupted_notification(IRQ | TIMER);
    timer::timer_service_sleep_on_notification_milliseconds(24, 100, 26).unwrap();
    STATE.with_borrow(|s| {
        assert_eq!(s.requested_slot, 26);
        assert_eq!(
            s.calls,
            [timer::TIMER_SERVICE_REQUEST_SLEEP_ASYNC_MILLISECONDS]
        );
        assert_eq!(s.now, 100);
    });
    assert_eq!(ipc::notification_wait(21), Ok(IRQ | TIMER));
}

#[test]
fn private_expiry_before_rpc_reply_is_consumed_without_a_clock_query() {
    setup(&[]);
    STATE.with_borrow_mut(|s| s.fires_during_rpc = true);
    ipc::preserve_interrupted_notification(IRQ);
    timer::timer_service_sleep_on_notification_milliseconds(24, 100, 26).unwrap();
    STATE.with_borrow(|s| {
        assert_eq!(
            s.calls,
            [timer::TIMER_SERVICE_REQUEST_SLEEP_ASYNC_MILLISECONDS]
        );
        assert!(s.notifications.is_empty());
    });
    assert_eq!(ipc::notification_wait(21), Ok(IRQ));
}
#[test]
fn blocking_sleep_waits_for_expiry_not_just_server_ack() {
    setup(&[(100, TIMER)]);
    timer::timer_service_sleep_blocking_server_milliseconds(24, 100).unwrap();
    STATE.with_borrow(|s| assert_eq!(s.now, 100));
}

#[test]
fn explicit_default_slot_uses_the_shared_notification_rules() {
    setup(&[(10, TIMER | IRQ), (100, TIMER)]);
    timer::timer_service_sleep_on_notification_milliseconds(24, 100, 21).unwrap();
    STATE.with_borrow(|s| assert_eq!(s.now, 100));
    assert_eq!(ipc::notification_wait(21), Ok(IRQ));
}

#[test]
fn relative_alarm_uses_tick_units_and_preserves_rejection() {
    STATE.with_borrow_mut(|s| *s = State::default());
    assert_eq!(timer::timer_service_set_alarm_after_ticks(24, 31, 1_002_345), Ok(()));
    STATE.with_borrow_mut(|s| {
        assert_eq!((s.requested, s.requested_slot), (1_002_345, 31));
        s.counter = Some((2, 0, 0));
    });
    assert_eq!(timer::timer_service_set_alarm_after_ticks(24, 9, 0), Err(RequestError::Status(2)));
    STATE.with_borrow(|s| {
        assert_eq!((s.requested, s.requested_slot), (0, 9));
        assert_eq!(s.calls, [timer::TIMER_SERVICE_REQUEST_ALARM_AFTER_TICKS; 2]);
    });
}
