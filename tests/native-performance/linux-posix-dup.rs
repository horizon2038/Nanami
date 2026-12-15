//! Exercise the production backend duplicate path, including descriptor zero.
#![allow(dead_code)]
extern crate alloc;
type Word = usize;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/record_locks.rs"]
mod record_locks;
mod state {
    pub mod readiness { pub const READY_RECORD_LOCK: usize = 1; }
}
#[derive(Clone, Copy)]
struct RequestError(i32);
#[derive(Default)]
struct Runtime { posix_port: Word, record_locks: record_locks::Table, readiness_changes: Word }
fn map_request_error(error: RequestError) -> i32 { error.0 }
thread_local! {
    static NEXT: std::cell::Cell<Result<Word, i32>> = const { std::cell::Cell::new(Ok(0)) };
    static CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
mod posix {
    pub(super) fn posix_close(_: usize, _: usize) -> Result<(), super::RequestError> { Ok(()) }
    pub(super) fn posix_dup(port: usize, old: usize) -> Result<usize, super::RequestError> {
        assert_eq!((port, old), (77, 19));
        super::CALLS.with(|calls| calls.set(calls.get() + 1));
        super::NEXT.with(|next| next.get().map_err(super::RequestError))
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/backend_dup.rs"]
mod production;

#[test]
fn valid_backend_descriptors_including_zero_need_exactly_one_duplicate() {
    let mut runtime = Runtime { posix_port: 77, ..Default::default() };
    for fd in [0, 1, 2, 3, 64, 1023] {
        NEXT.with(|next| next.set(Ok(fd)));
        CALLS.with(|calls| calls.set(0));
        assert_eq!(production::duplicate_posix_backend_fd(&mut runtime, 19), Ok(fd));
        assert_eq!(CALLS.with(|calls| calls.get()), 1);
    }
}

#[test]
fn duplicate_failure_does_not_create_partial_low_descriptor_owners() {
    let mut runtime = Runtime { posix_port: 77, ..Default::default() };
    for error in [5, 9, 24] {
        NEXT.with(|next| next.set(Err(error)));
        CALLS.with(|calls| calls.set(0));
        assert_eq!(production::duplicate_posix_backend_fd(&mut runtime, 19), Err(error));
        assert_eq!(CALLS.with(|calls| calls.get()), 1);
    }
}
