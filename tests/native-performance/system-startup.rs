extern crate self as nanami_client;
extern crate self as nanami_runtime;

use std::cell::RefCell;
pub type Word = usize;
pub const OS_RESPONSE_INVALID_ARGUMENT: Word = 1;
const SLOT_VFS_SERVICE: Word = 23;
const SLOT_TIMER_SERVICE: Word = 24;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestError {
    Transport,
    Status(Word),
}
const MISSING: RequestError = RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT);

#[derive(Default)]
struct State {
    vfs_queries: usize,
    timer_queries: usize,
    timer_missing: usize,
    sleeps: usize,
    yields: usize,
    ready_after_sleeps: usize,
    ready_after_queries: Option<usize>,
    vfs_error: Option<RequestError>,
    timer_error: Option<RequestError>,
    sleep_error: Option<RequestError>,
}
thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

pub mod registry {
    use super::*;
    pub fn connect_vfs_service(slot: Word) -> Result<(), RequestError> {
        assert_eq!(slot, SLOT_VFS_SERVICE);
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.vfs_queries += 1;
            if let Some(error) = state.vfs_error {
                return Err(error);
            }
            if state
                .ready_after_queries
                .is_some_and(|queries| state.vfs_queries >= queries)
            {
                return Ok(());
            }
            if state.sleeps < state.ready_after_sleeps {
                return Err(MISSING);
            }
            Ok(())
        })
    }
    pub fn connect_timer_service(slot: Word) -> Result<(), RequestError> {
        assert_eq!(slot, SLOT_TIMER_SERVICE);
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            state.timer_queries += 1;
            if let Some(error) = state.timer_error {
                return Err(error);
            }
            if state.timer_queries <= state.timer_missing {
                return Err(MISSING);
            }
            Ok(())
        })
    }
}
pub mod ipc {
    pub fn process_slot_descriptor(slot: usize) -> usize {
        slot
    }
}
pub mod timer {
    use super::*;
    pub fn timer_service_sleep_milliseconds(
        port: Word,
        milliseconds: Word,
    ) -> Result<(), RequestError> {
        assert_eq!((port, milliseconds), (SLOT_TIMER_SERVICE, 10));
        STATE.with(|state| {
            let mut state = state.borrow_mut();
            if let Some(error) = state.sleep_error {
                return Err(error);
            }
            state.sleeps += 1;
            Ok(())
        })
    }
}
pub fn yield_now() {
    STATE.with(|state| state.borrow_mut().yields += 1);
}
#[path = "../../nanami/servers/core-services/system-manager/src/startup.rs"]
mod startup;

#[test]
fn ready_vfs_does_not_wait_for_a_timer() {
    STATE.with(|state| *state.borrow_mut() = State::default());
    startup::connect_vfs_service().unwrap();
    STATE.with(|state| {
        let state = state.borrow();
        assert_eq!(
            (
                state.vfs_queries,
                state.timer_queries,
                state.sleeps,
                state.yields
            ),
            (1, 0, 0, 0)
        );
    });
}

#[test]
fn vfs_can_appear_before_timer_service() {
    STATE.with(|state| {
        *state.borrow_mut() = State {
            timer_missing: usize::MAX,
            ready_after_sleeps: usize::MAX,
            ready_after_queries: Some(7),
            ..State::default()
        }
    });
    startup::connect_vfs_service().unwrap();
    STATE.with(|state| {
        let state = state.borrow();
        assert_eq!(
            (
                state.vfs_queries,
                state.timer_queries,
                state.sleeps,
                state.yields
            ),
            (7, 6, 0, 6)
        );
    });
}

#[test]
fn late_timer_registration_does_not_exhaust_the_rootfs_wait() {
    STATE.with(|state| {
        *state.borrow_mut() = State {
            timer_missing: 16_384,
            ready_after_sleeps: 2,
            ..State::default()
        }
    });
    startup::connect_vfs_service().unwrap();
    STATE.with(|state| {
        let state = state.borrow();
        assert_eq!(state.timer_queries, 16_385);
        assert_eq!(state.sleeps, 2);
        assert_eq!(state.yields, 16_384);
        assert_eq!(state.vfs_queries, 16_387);
    });
}

#[test]
fn rootfs_timeout_counts_completed_timed_waits() {
    STATE.with(|state| {
        *state.borrow_mut() = State {
            ready_after_sleeps: usize::MAX,
            ..State::default()
        }
    });
    assert_eq!(startup::connect_vfs_service(), Err(MISSING));
    STATE.with(|state| {
        let state = state.borrow();
        assert_eq!(
            (state.sleeps, state.yields, state.timer_queries),
            (6000, 0, 1)
        );
        assert_eq!(state.vfs_queries, 6001);
    });
}

#[test]
fn rootfs_ready_at_the_wait_limit_still_connects() {
    STATE.with(|state| {
        *state.borrow_mut() = State {
            ready_after_sleeps: 6000,
            ..State::default()
        }
    });
    startup::connect_vfs_service().unwrap();
    STATE.with(|state| assert_eq!(state.borrow().sleeps, 6000));
}

#[test]
fn real_errors_are_returned_without_retries() {
    for error in [RequestError::Transport, RequestError::Status(3)] {
        for operation in 0..3 {
            let mut next = State {
                ready_after_sleeps: 1,
                ..State::default()
            };
            match operation {
                0 => next.vfs_error = Some(error),
                1 => next.timer_error = Some(error),
                _ => next.sleep_error = Some(error),
            }
            STATE.with(|state| *state.borrow_mut() = next);
            assert_eq!(startup::connect_vfs_service(), Err(error));
            STATE.with(|state| {
                let state = state.borrow();
                assert_eq!(state.vfs_queries, 1);
                assert_eq!((state.sleeps, state.yields), (0, 0));
            });
        }
    }
}
