//! Execute Honoka's production event loop with deterministic IPC/display effects.
#![allow(dead_code)]
extern crate self as nanami_client;
extern crate self as nanami_runtime;

use std::{cell::RefCell, collections::VecDeque};
pub type Word = usize;
pub type NanamiResult = Result<(), RequestError>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestError {
    End,
    Transport,
}
#[path = "../../nanami/servers/apps/honoka/src/app/constants.rs"]
mod constants;
#[path = "../../nanami/servers/apps/honoka/src/app/event_loop.rs"]
mod event_loop;
mod fbdev_clock {
    pub struct Clock;
    impl Clock {
        pub fn update(&mut self, _: bool, delay_us: Option<usize>) -> Result<(), ()> {
            super::STATE.with_borrow_mut(|s| {
                if delay_us.is_some() {
                    if s.fail_alarm_after == Some(s.handled.len()) {
                        return Err(());
                    }
                    s.alarm_armed = true;
                    if !s.next_full {
                        s.pending |= nanami_uapi::timer::TIMER_NOTIFICATION_IDENTIFIER_BIT;
                    }
                }
                Ok(())
            })
        }
    }
}
use constants::*;
use nanami_uapi::ipc::{ServiceEvent, ServiceRequest};

#[derive(Default)]
struct State {
    events: VecDeque<ServiceEvent>,
    pending: Word,
    deferred: Word,
    caller: Option<Word>,
    replies: Vec<(Word, (Word, Word, Word), Word)>,
    renders: Vec<usize>,
    handled: Vec<Word>,
    counted_requests: usize,
    notifications: Vec<Word>,
    wakes: usize,
    polls: usize,
    input: usize,
    processed_input: usize,
    now: Word,
    inject_input: bool,
    next_full: bool,
    queue_after_draw: bool,
    alarm_armed: bool,
    overlaps: Vec<(usize, bool)>,
    inject_late_wake: bool,
    fail_notify: bool,
    fail_reply: Option<Word>,
    fail_alarm_after: Option<usize>,
    retired_at: Vec<(usize, usize)>,
}
thread_local! { static STATE: RefCell<State> = RefCell::default(); }

pub mod input {
    pub struct InputEventQueue;
}
pub mod compositor {
    #[derive(Default)]
    pub struct Compositor {
        pub dirty: bool,
        pub waiting: bool,
    }
    impl Compositor {
        pub fn scanout_delay_us(&self) -> Option<usize> {
            self.waiting.then_some(8_000)
        }
        pub fn retire_scanout(&mut self) {
            super::STATE.with_borrow_mut(|s| {
                assert!(s.caller.is_none());
                s.retired_at.push((s.replies.len(), s.processed_input));
            });
            self.waiting = false;
        }
        pub fn can_render_ahead(&self) -> bool {
            self.waiting && self.dirty && super::STATE.with_borrow(|s| s.next_full)
        }
        pub fn has_pending_render(&self) -> bool {
            self.dirty
        }
        pub fn has_visible_polled_fbdev(&self) -> bool {
            false
        }
        pub fn note_graphics_notification(&mut self, _: bool, _: bool) {}
        pub fn report_frame_events(&mut self) {}
        pub fn note_request(&mut self) {
            super::STATE.with_borrow_mut(|s| s.counted_requests += 1);
        }
    }
}
pub mod gfx {
    pub mod honoka {
        pub use nanami_uapi::gfx::honoka::*;
    }
}
pub mod diagnostics {
    pub enum RpcStage {
        HonokaRender,
    }
    pub fn rpc(_: RpcStage, _: Option<usize>, _: Option<usize>, _: usize, _: bool) {}
    pub enum InputStage {
        Honoka,
    }
    pub fn stamp() -> Option<usize> {
        None
    }
    pub fn wake(_: InputStage, _: usize, _: Option<usize>) {}
}
#[macro_export]
macro_rules! println { ($($arg:tt)*) => {{ let _ = format_args!($($arg)*); }}; }

pub mod ipc {
    use super::*;
    pub use nanami_uapi::ipc::ServiceEvent;

    pub fn process_slot_descriptor(slot: Word) -> Word {
        slot
    }
    fn receive() -> Result<ServiceEvent, RequestError> {
        STATE.with_borrow_mut(|s| {
            assert!(s.caller.is_none(), "receive dropped an unanswered caller");
            // Match the SDK's saved badges before entering the Kernel. Native
            // queued senders otherwise precede pending bound notifications.
            if s.deferred != 0 {
                return Ok(ServiceEvent::Notification {
                    identifier: std::mem::take(&mut s.deferred),
                    value: 0,
                });
            }
            if let Some(event) = s.events.pop_front() {
                if let ServiceEvent::Request(request) = event {
                    s.caller = Some(request.identifier);
                }
                return Ok(event);
            }
            if s.pending != 0 {
                return Ok(ServiceEvent::Notification {
                    identifier: std::mem::take(&mut s.pending),
                    value: 0,
                });
            }
            Err(RequestError::End) // A real idle receiver blocks here.
        })
    }
    pub fn service_receive_event(slot: Word) -> Result<ServiceEvent, RequestError> {
        assert_eq!(slot, SLOT_SERVICE_PORT);
        receive()
    }
    pub fn service_reply(
        slot: Word,
        status: Word,
        first: Word,
        second: Word,
    ) -> Result<(), RequestError> {
        assert_eq!(slot, SLOT_SERVICE_PORT);
        STATE.with_borrow_mut(|s| {
            if s.fail_reply == s.caller && s.caller.is_some() {
                return Err(RequestError::Transport);
            }
            let caller = s.caller.take().expect("reply without a live caller");
            s.replies.push((caller, (status, first, second), s.now));
            Ok(())
        })
    }
    pub fn service_reply_receive_event(
        slot: Word,
        status: Word,
        first: Word,
        second: Word,
    ) -> Result<ServiceEvent, RequestError> {
        service_reply(slot, status, first, second)?;
        receive()
    }
    pub fn notification_notify(slot: Word) -> Result<(), RequestError> {
        assert_eq!(slot, SLOT_RENDER_NOTIFICATION);
        STATE.with_borrow_mut(|s| {
            if s.fail_notify {
                return Err(RequestError::Transport);
            }
            s.wakes += 1;
            s.pending |= RENDER_NOTIFICATION_IDENTIFIER;
            if s.inject_input {
                s.pending |= nanami_uapi::gfx::honoka::HONOKA_NOTIFICATION_INPUT;
                s.input += 7;
            }
            Ok(())
        })
    }
    pub fn notification_poll(slot: Word) -> Result<Word, RequestError> {
        assert_eq!(slot, SLOT_NOTIFICATION);
        STATE.with_borrow_mut(|s| {
            s.polls += 1;
            if s.deferred != 0 {
                return Ok(std::mem::take(&mut s.deferred));
            }
            Ok(std::mem::take(&mut s.pending))
        })
    }
}
mod server {
    use super::*;
    pub fn handle_request(
        request: ServiceRequest,
        compositor: &mut compositor::Compositor,
    ) -> (Word, Word, Word) {
        STATE.with_borrow_mut(|s| {
            s.handled.push(request.identifier);
            if request.code != 0 && request.code != gfx::honoka::HONOKA_REQUEST_PROFILE {
                compositor.dirty = true;
            }
            if request.code == 2 {
                // A nested CALL consumed a bound notification; the runtime
                // delivers it after completing the outstanding normal reply.
                s.deferred |= std::mem::take(&mut s.pending);
            }
            (request.arg0, request.identifier, request.arg1)
        })
    }
}
fn log_error(_: &str, error: RequestError) -> RequestError {
    error
}
fn is_present_notification(identifier: Word) -> bool {
    identifier & nanami_uapi::gfx::honoka::HONOKA_NOTIFICATION_PRESENT != 0
}
fn is_timer_notification(identifier: Word) -> bool {
    identifier & nanami_uapi::timer::TIMER_NOTIFICATION_IDENTIFIER_BIT != 0
}
fn pump_input(_: &mut input::InputEventQueue, compositor: &mut compositor::Compositor) -> usize {
    STATE.with_borrow_mut(|s| {
        let count = std::mem::take(&mut s.input);
        s.processed_input += count;
        compositor.dirty |= count != 0;
        count
    })
}
fn handle_notification(
    identifier: Word,
    _: Word,
    input: &mut input::InputEventQueue,
    compositor: &mut compositor::Compositor,
    _: Option<&mut fbdev_clock::Clock>,
) -> bool {
    if identifier != 0 {
        STATE.with_borrow_mut(|s| s.notifications.push(identifier));
    }
    compositor.dirty |= is_present_notification(identifier);
    pump_input(input, compositor);
    if is_timer_notification(identifier) && compositor.waiting {
        compositor.retire_scanout();
    }
    is_timer_notification(identifier)
}
impl compositor::Compositor {
    fn render_if_needed(&mut self) -> bool {
        if self.can_render_ahead() {
            STATE.with_borrow_mut(|s| {
                assert!(s.caller.is_none());
                s.overlaps.push((s.replies.len(), s.alarm_armed));
                s.next_full = false;
            });
            self.dirty = false;
            return false;
        }
        if !self.dirty || self.waiting {
            return false;
        }
        self.dirty = false;
        STATE.with_borrow_mut(|s| {
            assert!(s.caller.is_none(), "vblank wait held an unanswered RPC");
            assert_eq!(s.input, 0, "rendering ignored queued input");
            s.renders.push(s.replies.len());
            s.now += 16_667; // Modeled display wait, not a host speed measurement.
            if s.inject_late_wake {
                s.inject_late_wake = false;
                s.pending |= RENDER_NOTIFICATION_IDENTIFIER;
            }
            if std::mem::take(&mut s.queue_after_draw) {
                self.waiting = true;
                self.dirty = true;
                s.next_full = true;
            }
        });
        self.dirty
    }
}
fn request(id: Word, code: Word) -> ServiceEvent {
    ServiceEvent::Request(ServiceRequest {
        identifier: id,
        code,
        arg0: 0,
        arg1: id + 1,
        arg2: 0,
        arg3: 0,
    })
}
fn setup(events: impl IntoIterator<Item = ServiceEvent>) {
    STATE.with_borrow_mut(|s| {
        *s = State {
            events: events.into_iter().collect(),
            ..State::default()
        }
    });
}
fn run() -> NanamiResult {
    event_loop::run(
        25,
        &mut compositor::Compositor::default(),
        &mut input::InputEventQueue,
        None,
    )
}

#[test]
fn queued_dirty_calls_reply_before_one_coalesced_frame() {
    setup((1..=8).map(|id| request(id, 1)));
    assert_eq!(run(), Err(RequestError::End));
    STATE.with_borrow(|s| {
        assert_eq!(s.renders, [8]);
        assert_eq!(s.wakes, 1);
        assert_eq!(s.polls, 0);
        for &(id, reply, time) in &s.replies {
            assert_eq!(reply, (0, id, id + 1));
            assert_eq!(time, 0);
        }
    });
}

#[test]
fn last_dirty_call_schedules_a_frame_without_another_caller_or_clock_tick() {
    setup([request(1, 1)]);
    assert_eq!(run(), Err(RequestError::End));
    STATE.with_borrow(|s| {
        assert_eq!(s.renders, [1]);
        assert_eq!(s.wakes, 1);
        assert_eq!(s.notifications, [RENDER_NOTIFICATION_IDENTIFIER]);
    });
}

#[test]
fn continuous_requests_cannot_starve_painting_or_input() {
    let count = 3 * MAX_REQUESTS_PER_RENDER + 1;
    setup((1..=count).map(|id| request(id, 1)));
    STATE.with_borrow_mut(|s| s.inject_input = true);
    assert_eq!(run(), Err(RequestError::End));
    STATE.with_borrow(|s| {
        assert_eq!(
            s.renders,
            [
                MAX_REQUESTS_PER_RENDER,
                2 * MAX_REQUESTS_PER_RENDER,
                3 * MAX_REQUESTS_PER_RENDER,
                count
            ]
        );
        assert_eq!(s.replies.len(), count);
        assert_eq!(s.polls, 3);
        assert_eq!(s.processed_input, 4 * 7);
        assert_eq!(s.input, 0);
    });
}

#[test]
fn queries_keep_reply_receive_without_self_wakes_or_presentation() {
    setup((1..=32).map(|id| request(id, 0)));
    assert_eq!(run(), Err(RequestError::End));
    STATE.with_borrow(|s| {
        assert_eq!(s.replies.len(), 32);
        assert!(s.renders.is_empty());
        assert_eq!((s.wakes, s.polls), (0, 0));
    });
}

#[test]
fn read_only_traffic_cannot_delay_an_already_pending_frame_indefinitely() {
    setup(std::iter::once(request(1, 1)).chain((2..=64).map(|id| request(id, 0))));
    assert_eq!(run(), Err(RequestError::End));
    STATE.with_borrow(|s| {
        assert_eq!(s.renders, [MAX_REQUESTS_PER_RENDER]);
        assert_eq!(s.replies.len(), 64);
        assert_eq!((s.wakes, s.polls), (1, 1));
    });
}

#[test]
fn stale_render_wake_does_not_present_an_unchanged_frame() {
    setup([request(1, 1)]);
    STATE.with_borrow_mut(|s| s.inject_late_wake = true);
    assert_eq!(run(), Err(RequestError::End));
    STATE.with_borrow(|s| {
        assert_eq!(s.notifications.len(), 2);
        assert_eq!(s.renders, [1]);
        assert_eq!(s.replies.len(), 1);
    });
}

#[test]
fn nonzero_status_and_detail_words_are_forwarded_unchanged() {
    let mut event = request(7, 0);
    if let ServiceEvent::Request(request) = &mut event {
        request.arg0 = 4;
        request.arg1 = Word::MAX;
    }
    setup([event]);
    assert_eq!(run(), Err(RequestError::End));
    STATE.with_borrow(|s| {
        assert_eq!(s.replies, [(7, (4, 7, Word::MAX), 0)]);
        assert!(s.renders.is_empty());
    });
}

#[test]
fn profiler_queries_do_not_count_themselves_as_window_rpcs() {
    setup([
        request(1, 0),
        request(2, gfx::honoka::HONOKA_REQUEST_PROFILE),
        request(3, 0),
    ]);
    assert_eq!(run(), Err(RequestError::End));
    STATE.with_borrow(|s| {
        assert_eq!(s.counted_requests, 2);
        assert!(s.renders.is_empty());
    });
}

#[test]
fn wake_consumed_by_a_nested_rpc_is_not_lost_or_replied_twice() {
    setup([request(1, 1), request(2, 2), request(3, 1)]);
    assert_eq!(run(), Err(RequestError::End));
    STATE.with_borrow(|s| {
        assert_eq!(s.renders, [2, 3]);
        assert_eq!(s.replies.len(), 3);
        assert_eq!(s.wakes, 2);
    });
}

#[test]
fn combined_self_and_present_wake_keeps_fbdev_damage_and_input() {
    setup([request(1, 1)]);
    STATE.with_borrow_mut(|s| {
        s.pending = nanami_uapi::gfx::honoka::HONOKA_NOTIFICATION_PRESENT;
        s.inject_input = true;
    });
    assert_eq!(run(), Err(RequestError::End));
    STATE.with_borrow(|s| {
        assert_eq!(s.renders, [1]);
        assert_eq!(s.processed_input, 7);
        assert!(is_present_notification(s.notifications[0]));
        assert_ne!(s.notifications[0] & RENDER_NOTIFICATION_IDENTIFIER, 0);
    });
}

#[test]
fn failed_reply_never_enters_display_wait_or_retries_the_reply() {
    setup([request(1, 1)]);
    STATE.with_borrow_mut(|s| s.fail_reply = Some(1));
    assert_eq!(run(), Err(RequestError::Transport));
    STATE.with_borrow(|s| {
        assert!(s.replies.is_empty());
        assert!(s.renders.is_empty());
        assert_eq!(s.handled, [1]);
    });
}

#[test]
fn failed_self_wake_is_reported_without_blocking_for_an_event_that_was_not_queued() {
    setup([request(1, 1)]);
    STATE.with_borrow_mut(|s| s.fail_notify = true);
    assert_eq!(run(), Err(RequestError::Transport));
    STATE.with_borrow(|s| {
        assert_eq!(s.handled, [1]);
        assert!(s.renders.is_empty());
    });
}

#[test]
fn read_only_streams_cannot_starve_a_queued_flip_and_input_runs_before_wait() {
    for fail_after in [None, Some(4)] {
        setup((1..=MAX_REQUESTS_PER_RENDER + 1).map(|id| request(id, 0)));
        STATE.with_borrow_mut(|s| {
            s.fail_alarm_after = fail_after;
            s.input = 3;
        });
        let mut compositor = compositor::Compositor { waiting: true, dirty: false };
        assert_eq!(event_loop::run(25, &mut compositor, &mut input::InputEventQueue,
                                  Some(fbdev_clock::Clock)), Err(RequestError::End));
        STATE.with_borrow(|s| {
            assert_eq!(s.retired_at, [(fail_after.unwrap_or(MAX_REQUESTS_PER_RENDER), 3)]);
            assert_eq!(s.renders, [fail_after.unwrap_or(MAX_REQUESTS_PER_RENDER)]);
            assert_eq!(s.replies.len(), MAX_REQUESTS_PER_RENDER + 1);
            assert_eq!(s.wakes, 0);
        });
    }
}

#[test]
fn a_full_damage_request_behind_a_flip_does_not_wait_for_the_latch_to_start_painting() {
    setup([request(1, 1), request(2, 1)]);
    STATE.with_borrow_mut(|s| s.next_full = true);
    let mut compositor = compositor::Compositor { waiting: true, dirty: false };
    assert_eq!(event_loop::run(25, &mut compositor, &mut input::InputEventQueue,
                              Some(fbdev_clock::Clock)), Err(RequestError::End));
    STATE.with_borrow(|s| {
        assert_eq!(s.wakes, 1);
        assert_eq!(s.overlaps, [(2, true)]);
        assert_eq!(s.renders, []);
    });
}

#[test]
fn a_second_full_frame_does_not_push_back_the_first_flip_deadline() {
    setup([request(1, 1)]);
    STATE.with_borrow_mut(|s| s.queue_after_draw = true);
    let mut compositor = compositor::Compositor::default();
    assert_eq!(event_loop::run(25, &mut compositor, &mut input::InputEventQueue,
                              Some(fbdev_clock::Clock)), Err(RequestError::End));
    STATE.with_borrow(|s| {
        assert_eq!(s.overlaps, [(1, true)]);
        assert_eq!(s.renders, [1]);
    });
}
