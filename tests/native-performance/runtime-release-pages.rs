//! Production supervised-release request encoding and uncertain-reply handling.
#![allow(dead_code)]
use std::cell::RefCell;
use nanami_uapi::{os::*, RequestError};
type Word = usize;
#[derive(Default)]
struct Fake {
    calls: Vec<[Word; 5]>,
    reply: Option<Result<(Word, Word, Word), RequestError>>,
}
thread_local! { static FAKE: RefCell<Fake> = RefCell::new(Fake::default()); }
fn call_os_port(code: Word, pid: Word, base: Word, count: Word, reserved: Word, length: u8)
    -> Result<(Word, Word, Word), RequestError> {
    assert_eq!(length, 5);
    assert_eq!(code, OS_REQUEST_PROCESS_MAPPING_RELEASE_PAGES);
    FAKE.with_borrow_mut(|fake| {
        fake.calls.push([code, pid, base, count, reserved]);
        if pid == 0 {
            assert_eq!((base, count, reserved), (0, 0, 0));
            return fake.reply.unwrap_or(Ok((0, OS_MAPPING_RELEASE_PAGES_MAGIC, OS_MAPPING_RELEASE_PAGES_VERSION)));
        }
        fake.reply.unwrap_or(Ok((0, count, 0)))
    })
}
#[path = "../../nanami/servers/libs/nanami-runtime/src/release_pages.rs"]
mod production;
fn reset() { FAKE.with_borrow_mut(|fake| *fake = Fake::default()); }

#[test]
fn release_negotiation_falls_back_only_on_the_old_unsupported_request() {
    for (reply, expected) in [
        (Ok((0, OS_MAPPING_RELEASE_PAGES_MAGIC, 1)), Ok(true)),
        (Ok((OS_RESPONSE_INVALID_ARGUMENT, 0, 0)), Ok(false)),
        (Ok((0, 0, 1)), Err(RequestError::Protocol)),
        (Ok((0, OS_MAPPING_RELEASE_PAGES_MAGIC, 2)), Err(RequestError::Protocol)),
        (Ok((OS_RESPONSE_FATAL, 0, 0)), Err(RequestError::Status(OS_RESPONSE_FATAL))),
        (Ok((OS_RESPONSE_PERMISSION_DENIED, 0, 0)), Err(RequestError::Status(OS_RESPONSE_PERMISSION_DENIED))),
        (Err(RequestError::Transport), Err(RequestError::Transport)),
    ] {
        reset(); FAKE.with_borrow_mut(|fake| fake.reply = Some(reply));
        assert_eq!(production::request_process_mapping_release_pages_supported(), expected);
        FAKE.with_borrow(|fake| assert_eq!(fake.calls, [[OS_REQUEST_PROCESS_MAPPING_RELEASE_PAGES, 0, 0, 0, 0]]));
    }
}

#[test]
fn release_batch_uses_registers_only_and_preserves_exact_supervised_range() {
    for count in [1, OS_MAPPING_RELEASE_PAGES_MAX] {
        reset();
        assert_eq!(production::request_process_mapping_release_pages(7, 0x400000, count), Ok((count, 0)));
        FAKE.with_borrow(|fake| assert_eq!(fake.calls,
            [[OS_REQUEST_PROCESS_MAPPING_RELEASE_PAGES, 7, 0x400000, count, 0]]));
    }
}

#[test]
fn invalid_release_shape_never_sends_a_request() {
    for (pid, base, count) in [(0, 0x400000, 1), (7, 0, 1), (7, 0x400001, 1),
        (7, 0x400000, 0), (7, 0x400000, OS_MAPPING_RELEASE_PAGES_MAX + 1),
        (7, Word::MAX & !4095, 1), (7, 0x400000, Word::MAX)] {
        reset();
        assert_eq!(production::request_process_mapping_release_pages(pid, base, count), Err(RequestError::InvalidArgument));
        FAKE.with_borrow(|fake| assert!(fake.calls.is_empty()));
    }
}

#[test]
fn release_reply_reports_only_confirmed_prefix_and_never_replays_uncertainty() {
    for completed in 0..OS_MAPPING_RELEASE_PAGES_MAX {
        reset(); FAKE.with_borrow_mut(|fake| fake.reply = Some(Ok((0, completed, OS_RESPONSE_FATAL))));
        assert_eq!(production::request_process_mapping_release_pages(7, 0x400000, OS_MAPPING_RELEASE_PAGES_MAX),
            Ok((completed, OS_RESPONSE_FATAL)));
        FAKE.with_borrow(|fake| assert_eq!(fake.calls.len(), 1));
    }
    for reply in [(0, 4, 0), (0, 1, 0), (0, 3, OS_RESPONSE_FATAL), (0, 0, 0)] {
        reset(); FAKE.with_borrow_mut(|fake| fake.reply = Some(Ok(reply)));
        assert_eq!(production::request_process_mapping_release_pages(7, 0x400000, 3), Err(RequestError::Protocol));
        FAKE.with_borrow(|fake| assert_eq!(fake.calls.len(), 1));
    }
    for reply in [Err(RequestError::Transport), Ok((OS_RESPONSE_FATAL, 0, 0)),
        Ok((OS_RESPONSE_PERMISSION_DENIED, 0, 0))] {
        reset(); FAKE.with_borrow_mut(|fake| fake.reply = Some(reply));
        assert!(production::request_process_mapping_release_pages(7, 0x400000, 3).is_err());
        FAKE.with_borrow(|fake| assert_eq!(fake.calls.len(), 1));
    }
}
