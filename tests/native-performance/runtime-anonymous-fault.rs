//! Production client, with only its synchronous OS-port transport modeled.
use std::cell::RefCell;
pub use nanami_uapi::{os::*, RequestError, Word};
type Call = (Word, Word, Word, Word, Word, Word);
type Reply = Result<(Word, Word, Word), RequestError>;
thread_local! {
    static CALLS: RefCell<Vec<Call>> = const { RefCell::new(Vec::new()) };
    static REPLY: RefCell<Reply> = const { RefCell::new(Ok((OS_RESPONSE_OK, 1, 0))) };
}
fn call_os_port(code: Word, a: Word, b: Word, c: Word, d: Word, words: Word) -> Reply {
    CALLS.with_borrow_mut(|calls| calls.push((code, a, b, c, d, words)));
    REPLY.with_borrow(Clone::clone)
}
// No endpoint bound in these transport tests.
#[allow(dead_code)]
mod ipc {
    pub fn process_slot_descriptor(_: usize) -> usize { unreachable!() }
}
fn call_port(_: Word, _: Word, _: Word, _: Word, _: Word, _: Word, _: u8) -> Reply {
    panic!("unbound runtime sent a local request")
}
#[allow(dead_code)]
#[path = "../../nanami/servers/libs/nanami-runtime/src/vm_worker.rs"]
mod vm_worker;
#[path = "../../nanami/servers/libs/nanami-runtime/src/anonymous_fault.rs"]
mod production;

#[test]
fn discovery_requires_exact_versioned_support_and_never_targets_a_guest() {
    for (reply, expected) in [
        (Ok((OS_RESPONSE_OK, OS_PRIVATE_WRITE_ANONYMOUS_MAGIC, 0)), Ok(true)),
        (Ok((3, 0, 0)), Ok(false)),
        (Err(RequestError::Protocol), Err(RequestError::Protocol)),
        (Ok((OS_RESPONSE_OK, 0, 0)), Err(RequestError::Protocol)),
        (Ok((OS_RESPONSE_OK, OS_PRIVATE_WRITE_ANONYMOUS_MAGIC + 1, 0)), Err(RequestError::Protocol)),
        (Ok((OS_RESPONSE_OK, OS_PRIVATE_WRITE_ANONYMOUS_MAGIC, 1)), Err(RequestError::Protocol)),
    ] {
        CALLS.with_borrow_mut(Vec::clear);
        REPLY.with_borrow_mut(|value| *value = reply);
        assert_eq!(production::request_process_anonymous_fault_supported(), expected);
        CALLS.with_borrow(|calls| assert_eq!(*calls,
            [(OS_REQUEST_PROCESS_PRIVATE_WRITE, 0, 0, 0, OS_PRIVATE_WRITE_ANONYMOUS_POPULATE, 5)]));
    }
}

#[test]
fn invalid_pages_never_reach_the_transport() {
    CALLS.with_borrow_mut(Vec::clear);
    for (pid, page) in [(0, 0x10000), (7, 0), (7, 0x10001), (7, Word::MAX & !4095)] {
        assert_eq!(production::request_process_anonymous_fault(pid, page), Err(RequestError::InvalidArgument));
    }
    CALLS.with_borrow(|calls| assert!(calls.is_empty()));
}

#[test]
fn only_an_exact_completion_acknowledgement_succeeds_without_retry() {
    for reply in [Err(RequestError::Protocol), Ok((3, 1, 0)), Ok((OS_RESPONSE_OK, 0, 0)),
        Ok((OS_RESPONSE_OK, 2, 0)), Ok((OS_RESPONSE_OK, 1, 1)), Ok((OS_RESPONSE_OK, 1, 0))]
    {
        let succeeds = reply == Ok((OS_RESPONSE_OK, 1, 0));
        CALLS.with_borrow_mut(Vec::clear);
        REPLY.with_borrow_mut(|value| *value = reply);
        assert_eq!(production::request_process_anonymous_fault(7, 0x10000).is_ok(), succeeds);
        CALLS.with_borrow(|calls| assert_eq!(*calls,
            [(OS_REQUEST_PROCESS_PRIVATE_WRITE, 7, 0x10000, 4096, OS_PRIVATE_WRITE_ANONYMOUS_POPULATE, 5)]));
    }
}

#[test]
fn fresh_discovery_requires_its_own_version_and_never_mutates_a_target() {
    for (reply, expected) in [
        (Ok((OS_RESPONSE_OK, OS_PRIVATE_WRITE_FRESH_ANONYMOUS_MAGIC, 0)), Ok(true)),
        (Ok((3, 0, 0)), Ok(false)),
        (Err(RequestError::Protocol), Err(RequestError::Protocol)),
        (Ok((OS_RESPONSE_OK, OS_PRIVATE_WRITE_ANONYMOUS_MAGIC, 0)), Err(RequestError::Protocol)),
        (Ok((OS_RESPONSE_OK, OS_PRIVATE_WRITE_FRESH_ANONYMOUS_MAGIC, 1)), Err(RequestError::Protocol)),
    ] {
        CALLS.with_borrow_mut(Vec::clear);
        REPLY.with_borrow_mut(|value| *value = reply);
        assert_eq!(production::request_process_fresh_anonymous_fault_supported(), expected);
        CALLS.with_borrow(|calls| assert_eq!(*calls,
            [(OS_REQUEST_PROCESS_PRIVATE_WRITE, 0, 0, 0, OS_PRIVATE_WRITE_FRESH_ANONYMOUS, 5)]));
    }
}

#[test]
fn fresh_initialization_and_nonmutating_decline_are_distinct_from_every_failure() {
    for reply in [Err(RequestError::Protocol), Ok((3, 0, 0)), Ok((OS_RESPONSE_OK, 0, 1)),
        Ok((OS_RESPONSE_OK, 2, 0)), Ok((OS_RESPONSE_OK, 0, 0)), Ok((OS_RESPONSE_OK, 1, 0))]
    {
        let expected = match reply {
            Ok((OS_RESPONSE_OK, 0, 0)) => Ok(false),
            Ok((OS_RESPONSE_OK, 1, 0)) => Ok(true),
            Ok((status, _, _)) if status != OS_RESPONSE_OK => Err(RequestError::Status(status)),
            _ => Err(RequestError::Protocol),
        };
        CALLS.with_borrow_mut(Vec::clear);
        REPLY.with_borrow_mut(|value| *value = reply);
        assert_eq!(production::request_process_try_fresh_anonymous_fault(7, 0x10000), expected);
        CALLS.with_borrow(|calls| assert_eq!(*calls,
            [(OS_REQUEST_PROCESS_PRIVATE_WRITE, 7, 0x10000, 4096, OS_PRIVATE_WRITE_FRESH_ANONYMOUS, 5)]));
    }
}

#[test]
fn fresh_invalid_pages_never_issue_requests() {
    CALLS.with_borrow_mut(Vec::clear);
    for (pid, page) in [(0, 0x10000), (7, 0), (7, 0x10001), (7, Word::MAX & !4095)] {
        assert_eq!(production::request_process_try_fresh_anonymous_fault(pid, page), Err(RequestError::InvalidArgument));
    }
    CALLS.with_borrow(|calls| assert!(calls.is_empty()));
}

#[test]
fn run_discovery_and_completion_require_version_and_exact_count_without_replay() {
    for magic in [OS_PRIVATE_WRITE_ANONYMOUS_MAGIC, OS_PRIVATE_WRITE_ANONYMOUS_RUN_MAGIC] {
        REPLY.with_borrow_mut(|value| *value = Ok((OS_RESPONSE_OK, magic, 0)));
        assert_eq!(production::request_process_anonymous_run_supported().is_ok(),
            magic == OS_PRIVATE_WRITE_ANONYMOUS_RUN_MAGIC);
    }
    for (page, last) in [(0x10000, 0x17000), (0x17000, 0x10000)] {
        for (reply, expected) in [
            (Ok((OS_RESPONSE_OK, 8, 0)), Ok(last)),
            (Ok((OS_RESPONSE_OK, 1, 0)), Ok(page)),
            (Ok((OS_RESPONSE_OK, 7, 0)), Err(RequestError::Protocol)),
            (Ok((OS_RESPONSE_OK, 8, 1)), Err(RequestError::Protocol)),
            (Err(RequestError::Protocol), Err(RequestError::Protocol)),
            (Ok((3, 0, 0)), Err(RequestError::Status(3))),
        ] {
            CALLS.with_borrow_mut(Vec::clear);
            REPLY.with_borrow_mut(|value| *value = reply);
            assert_eq!(production::request_process_anonymous_run(7, page, last), expected);
            CALLS.with_borrow(|calls| assert_eq!(*calls,
                [(OS_REQUEST_PROCESS_PRIVATE_WRITE, 7, page, last, OS_PRIVATE_WRITE_ANONYMOUS_RUN, 5)]));
        }
    }
}

#[test]
fn invalid_run_addresses_and_cross_cluster_hints_never_reach_alpha() {
    CALLS.with_borrow_mut(Vec::clear);
    for (page, last) in [(0, 4096), (4096, 4096), (4096, 8193), (0x3f000, 0x40000),
        (Word::MAX - 8191, Word::MAX - 4095)]
    {
        assert_eq!(production::request_process_anonymous_run(7, page, last),
            Err(RequestError::InvalidArgument));
    }
    CALLS.with_borrow(|calls| assert!(calls.is_empty()));
}

#[test]
fn large_fault_only_declines_on_an_explicit_unmodified_reply() {
    REPLY.with_borrow_mut(|r| *r = Ok((OS_RESPONSE_OK, OS_PRIVATE_WRITE_LARGE_FAULT_MAGIC, 0)));
    assert_eq!(production::request_process_large_fault_supported(), Ok(true));
    for (reply, expected) in [
        (Ok((OS_RESPONSE_OK, 0, 0)), Ok(false)),
        (Ok((OS_RESPONSE_OK, 1, 0)), Ok(true)),
        (Ok((OS_RESPONSE_OK, 2, 0)), Err(RequestError::Protocol)),
        (Ok((OS_RESPONSE_OK, 0, 1)), Err(RequestError::Protocol)),
        (Err(RequestError::Protocol), Err(RequestError::Protocol)),
    ] {
        REPLY.with_borrow_mut(|r| *r = reply);
        CALLS.with_borrow_mut(Vec::clear);
        assert_eq!(production::request_process_large_fault(7, 0x201000, false), expected);
        CALLS.with_borrow(|calls| assert_eq!(*calls,
            [(OS_REQUEST_PROCESS_PRIVATE_WRITE, 7, 0x201000, 1, OS_PRIVATE_WRITE_LARGE_FAULT, 5)]));
    }
}

#[test]
fn zero_prefix_and_tail_require_distinct_versions_and_an_unambiguous_reply() {
    for magic in [OS_PRIVATE_WRITE_LARGE_FAULT_MAGIC, OS_PRIVATE_WRITE_ZERO_TAIL_MAGIC,
                  OS_PRIVATE_WRITE_ZERO_PREFIX_MAGIC] {
        REPLY.with_borrow_mut(|r| *r = Ok((OS_RESPONSE_OK, magic, 0)));
        assert_eq!(production::request_process_zero_tail_supported(),
            if magic == OS_PRIVATE_WRITE_ZERO_TAIL_MAGIC { Ok(true) } else { Err(RequestError::Protocol) });
        assert_eq!(production::request_process_zero_prefix_supported(),
            if magic == OS_PRIVATE_WRITE_ZERO_PREFIX_MAGIC { Ok(true) } else { Err(RequestError::Protocol) });
    }
    CALLS.with_borrow_mut(Vec::clear);
    for (pid, page) in [(0, 0x40000), (1, 0x1000), (1, 0x40001), (1, Word::MAX - 4095)] {
        assert_eq!(production::request_process_zero_tail(pid, page), Err(RequestError::InvalidArgument));
        assert_eq!(production::request_process_zero_prefix(pid, page), Err(RequestError::InvalidArgument));
    }
    CALLS.with_borrow(|calls| assert!(calls.is_empty()));
    for (reply, expected) in [
        (Ok((OS_RESPONSE_OK, 0, 0)), Ok(false)),
        (Ok((OS_RESPONSE_OK, 1, 0)), Ok(true)),
        (Ok((OS_RESPONSE_OK, 2, 0)), Err(RequestError::Protocol)),
        (Ok((OS_RESPONSE_OK, 0, 1)), Err(RequestError::Protocol)),
        (Err(RequestError::Protocol), Err(RequestError::Protocol)),
    ] {
        REPLY.with_borrow_mut(|r| *r = reply);
        CALLS.with_borrow_mut(Vec::clear);
        assert_eq!(production::request_process_zero_tail(7, 0x241000), expected);
        CALLS.with_borrow(|calls| assert_eq!(*calls,
            [(OS_REQUEST_PROCESS_PRIVATE_WRITE, 7, 0x241000, 1, OS_PRIVATE_WRITE_ZERO_TAIL, 5)]));
        CALLS.with_borrow_mut(Vec::clear);
        assert_eq!(production::request_process_zero_prefix(7, 0x241000), expected);
        CALLS.with_borrow(|calls| assert_eq!(*calls,
            [(OS_REQUEST_PROCESS_PRIVATE_WRITE, 7, 0x241000, 1, OS_PRIVATE_WRITE_ZERO_PREFIX, 5)]));
    }
}

#[test]
fn live_cluster_requires_its_own_probe_and_an_unambiguous_reply() {
    use production::{request_process_try_fresh_cluster as publish, request_process_fresh_cluster_supported as probe};
    const SIZE: usize = OS_PRIVATE_WRITE_POPULATE_WINDOW;
    for (magic, expected) in [
        (OS_PRIVATE_WRITE_FRESH_ANONYMOUS_MAGIC, Err(RequestError::Protocol)),
        (OS_PRIVATE_WRITE_ANONYMOUS_RUN_MAGIC, Err(RequestError::Protocol)),
        (OS_PRIVATE_WRITE_FRESH_CLUSTER_MAGIC, Ok(true)),
    ] {
        REPLY.with_borrow_mut(|reply| *reply = Ok((OS_RESPONSE_OK, magic, 0)));
        assert_eq!(probe(), expected);
    }
    CALLS.with_borrow_mut(Vec::clear);
    for (pid, base) in [(0, SIZE), (7, 0), (7, SIZE + 4096), (7, Word::MAX - SIZE + 1)] {
        assert_eq!(publish(pid, base), Err(RequestError::InvalidArgument));
    }
    CALLS.with_borrow(|calls| assert!(calls.is_empty()));
    for (reply, expected) in [
        (Ok((OS_RESPONSE_OK, 0, 0)), Ok(false)),
        (Ok((OS_RESPONSE_OK, 1, 0)), Ok(true)),
        (Ok((OS_RESPONSE_OK, 2, 0)), Err(RequestError::Protocol)),
        (Ok((OS_RESPONSE_OK, 0, 1)), Err(RequestError::Protocol)),
        (Ok((9, 0, 0)), Err(RequestError::Status(9))),
        (Err(RequestError::Transport), Err(RequestError::Transport)),
    ] {
        REPLY.with_borrow_mut(|r| *r = reply);
        assert_eq!(publish(7, SIZE), expected);
        CALLS.with_borrow_mut(|calls| {
            assert_eq!(calls.as_slice(), &[(OS_REQUEST_PROCESS_PRIVATE_WRITE, 7, SIZE, SIZE,
                OS_PRIVATE_WRITE_FRESH_CLUSTER, 5)]);
            calls.clear();
        });
    }
}

#[test]
fn fresh_run_needs_a_versioned_probe_and_an_exact_publication_reply() {
    use production::{request_process_try_fresh_run as publish, request_process_fresh_run_supported as probe};
    let start = 0x423000;
    let end = 0x42a000;
    for (magic, expected) in [
        (OS_PRIVATE_WRITE_FRESH_CLUSTER_MAGIC, Err(RequestError::Protocol)),
        (OS_PRIVATE_WRITE_ANONYMOUS_RUN_MAGIC, Err(RequestError::Protocol)),
        (OS_PRIVATE_WRITE_FRESH_RUN_MAGIC, Ok(true)),
    ] {
        REPLY.with_borrow_mut(|r| *r = Ok((OS_RESPONSE_OK, magic, 0)));
        assert_eq!(probe(), expected);
    }
    CALLS.with_borrow_mut(Vec::clear);
    for (pid, first, last) in [(0, end, start), (1, 0, end), (1, start, start),
        (1, end, start + 1), (1, start, start + 4096), (1, start, 0x440000), (1, Word::MAX - 4095, Word::MAX - 8191)]
    {
        assert_eq!(publish(pid, first, last), Err(RequestError::InvalidArgument));
    }
    CALLS.with_borrow(|calls| assert!(calls.is_empty()));
    for (first, last) in [(start, end), (end, start)] {
        for (reply, expected) in [
            (Ok((OS_RESPONSE_OK, 0, 0)), Ok(false)),
            (Ok((OS_RESPONSE_OK, 1, 0)), Ok(true)),
            (Ok((OS_RESPONSE_OK, 8, 0)), Err(RequestError::Protocol)),
            (Ok((OS_RESPONSE_OK, 1, 1)), Err(RequestError::Protocol)),
            (Ok((9, 0, 0)), Err(RequestError::Status(9))),
            (Err(RequestError::Transport), Err(RequestError::Transport)),
        ] {
            REPLY.with_borrow_mut(|r| *r = reply);
            assert_eq!(publish(7, first, last), expected);
            CALLS.with_borrow_mut(|calls| {
                assert_eq!(calls.as_slice(), &[(OS_REQUEST_PROCESS_PRIVATE_WRITE, 7, first, last,
                    OS_PRIVATE_WRITE_FRESH_RUN, 5)]);
                calls.clear();
            });
        }
    }
}
