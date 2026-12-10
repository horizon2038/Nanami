//! Actual supervisor client; model only the synchronous OS-port transport.
use std::cell::RefCell;
pub use nanami_uapi::{os::*, RequestError, Word};
type Call = (Word, Word, Word, Word, Word, Word);
type Reply = Result<(Word, Word, Word), RequestError>;
thread_local! {
    static CALLS: RefCell<Vec<Call>> = const { RefCell::new(Vec::new()) };
    static REPLY: RefCell<Reply> = const { RefCell::new(Ok((OS_RESPONSE_OK, 0, OS_MEMORY_FRESH_RANGE_REPLY_TAG | 8))) };
}
fn call_os_port(code: Word, a: Word, b: Word, c: Word, d: Word, words: Word) -> Reply {
    CALLS.with_borrow_mut(|calls| calls.push((code, a, b, c, d, words)));
    REPLY.with_borrow(Clone::clone)
}
#[path = "../../nanami/servers/libs/nanami-runtime/src/memory_fresh.rs"]
mod production;

#[test]
fn explicit_mode_accepts_only_confirmed_empty_or_occupied_with_the_exact_page_count() {
    for occupied in [0, 1] {
        CALLS.with_borrow_mut(Vec::clear);
        REPLY.with_borrow_mut(|reply| *reply = Ok((OS_RESPONSE_OK, occupied, OS_MEMORY_FRESH_RANGE_REPLY_TAG | 8)));
        assert_eq!(production::request_process_memory_fresh_range(7, 0x10000, 8), Ok(occupied == 0));
        CALLS.with_borrow(|calls| assert_eq!(*calls,
            [(OS_REQUEST_PROCESS_MEMORY_RESIDENCY, 7, 0x10000, 8, OS_MEMORY_RESIDENCY_FRESH_RANGE, 5)]));
    }
}

#[test]
fn invalid_ranges_never_issue_transport_requests() {
    CALLS.with_borrow_mut(Vec::clear);
    for (pid, base, pages) in [(0, 0x10000, 8), (7, 0, 8), (7, 0x10001, 8),
        (7, 0x10000, 0), (7, 0x10000, OS_MEMORY_RESIDENCY_PAGES + 1),
        (7, Word::MAX & !4095, 8)]
    {
        assert_eq!(production::request_process_memory_fresh_range(pid, base, pages),
            Err(RequestError::InvalidArgument));
    }
    CALLS.with_borrow(|calls| assert!(calls.is_empty()));
}

#[test]
fn unsupported_failed_or_malformed_replies_never_prove_absence() {
    for reply in [Err(RequestError::Protocol), Ok((3, 0, 8)),
        Ok((OS_RESPONSE_OK, 2, OS_MEMORY_FRESH_RANGE_REPLY_TAG | 8)),
        Ok((OS_RESPONSE_OK, 0, OS_MEMORY_FRESH_RANGE_REPLY_TAG | 7)),
        Ok((OS_RESPONSE_OK, 0, OS_MEMORY_FRESH_RANGE_REPLY_TAG | 9)),
        Ok((OS_RESPONSE_OK, 0, 8))]
    {
        REPLY.with_borrow_mut(|value| *value = reply.clone());
        assert!(production::request_process_memory_fresh_range(7, 0x10000, 8).is_err());
    }
}

#[test]
fn feature_query_distinguishes_rejection_transport_failure_and_exact_support() {
    for (reply, expected) in [
        (Ok((OS_RESPONSE_OK, OS_MEMORY_FRESH_RANGE_MAGIC, OS_MEMORY_FRESH_RANGE_VERSION)), Ok(true)),
        (Ok((3, 0, 0)), Ok(false)),
        (Err(RequestError::Protocol), Err(RequestError::Protocol)),
        (Ok((OS_RESPONSE_OK, 0, 0)), Err(RequestError::Protocol)),
        (Ok((OS_RESPONSE_OK, OS_MEMORY_FRESH_RANGE_MAGIC, 2)), Err(RequestError::Protocol)),
    ] {
        CALLS.with_borrow_mut(Vec::clear);
        REPLY.with_borrow_mut(|value| *value = reply);
        assert_eq!(production::request_process_memory_fresh_supported(), expected);
        CALLS.with_borrow(|calls| assert_eq!(*calls,
            [(OS_REQUEST_PROCESS_MEMORY_RESIDENCY, 0, 0, 0, OS_MEMORY_RESIDENCY_FRESH_RANGE, 5)]));
    }
}
