//! Real Nanami userland request encoder and conservative reply validation.
#![allow(dead_code)]
use nanami_uapi::{os::*, RequestError};
use std::cell::RefCell;
type Word = usize;
#[derive(Default)]
struct Fake {
    calls: Vec<Vec<Word>>,
    reply: Option<Result<(Word, Word, Word), RequestError>>,
}
thread_local! { static FAKE: RefCell<Fake> = RefCell::new(Fake::default()); }
fn call_os_port(code: Word, target: Word, source: Word, address: Word, flags: Word, length: u8)
    -> Result<(Word, Word, Word), RequestError> {
    FAKE.with_borrow_mut(|fake| {
        fake.calls.push([code, target, source, address, flags][..length as usize].to_vec());
        fake.reply.unwrap_or(Ok((0, if length == 1 { OS_READONLY_DEVICE_VIEW_MAGIC }
            else if address == 0 { 0x800000 } else { address },
            if length == 1 { OS_READONLY_DEVICE_VIEW_VERSION } else { 4096 })))
    })
}
#[path = "../../nanami/servers/libs/nanami-runtime/src/device_views.rs"]
mod production;
fn reset() { FAKE.with_borrow_mut(|fake| *fake = Fake::default()); }

#[test]
fn query_and_views_transmit_exact_protocol_words_and_zero_flags() {
    reset();
    assert_eq!(production::readonly_device_views_supported(), Ok(()));
    assert_eq!(production::request_readonly_device_view(0, 0x400000, 0), Ok(0x800000));
    assert_eq!(production::request_readonly_device_view(77, 0x400000, 0xa00000), Ok(0xa00000));
    FAKE.with_borrow(|fake| assert_eq!(fake.calls, [
        vec![OS_REQUEST_READONLY_DEVICE_VIEW],
        vec![OS_REQUEST_READONLY_DEVICE_VIEW, 0, 0x400000, 0, 0],
        vec![OS_REQUEST_READONLY_DEVICE_VIEW, 77, 0x400000, 0xa00000, 0],
    ]));
}

#[test]
fn invalid_source_or_target_never_issues_ipc() {
    for (source, target) in [(0, 0), (1, 0), (4096, 1), (Word::MAX & !4095, 0),
        (4096, Word::MAX & !4095)] {
        reset();
        assert_eq!(production::request_readonly_device_view(77, source, target), Err(RequestError::InvalidArgument));
        FAKE.with_borrow(|fake| assert!(fake.calls.is_empty()));
    }
}

#[test]
fn bad_reply_is_not_replayed_or_misreported_as_success() {
    for reply in [(0, 0, 4096), (0, 0x800001, 4096), (0, 0x800000, 8192),
        (0, Word::MAX & !4095, 4096), (0, 0xa00000, 4096)] {
        reset();
        FAKE.with_borrow_mut(|fake| fake.reply = Some(Ok(reply)));
        assert_eq!(production::request_readonly_device_view(77, 0x400000, 0x800000), Err(RequestError::Protocol));
        FAKE.with_borrow(|fake| assert_eq!(fake.calls.len(), 1));
    }
    for reply in [(0, 0, 1), (0, OS_READONLY_DEVICE_VIEW_MAGIC, 2)] {
        reset();
        FAKE.with_borrow_mut(|fake| fake.reply = Some(Ok(reply)));
        assert_eq!(production::readonly_device_views_supported(), Err(RequestError::Protocol));
        FAKE.with_borrow(|fake| assert_eq!(fake.calls.len(), 1));
    }
}

#[test]
fn rejected_or_uncertain_transport_reply_keeps_original_error_without_retry() {
    for reply in [Err(RequestError::Transport), Ok((OS_RESPONSE_PERMISSION_DENIED, 0, 0)),
        Ok((OS_RESPONSE_INVALID_ARGUMENT, 0, 0))] {
        let expected = match reply { Err(error) => error, Ok((status, _, _)) => RequestError::Status(status) };
        reset();
        FAKE.with_borrow_mut(|fake| fake.reply = Some(reply));
        assert_eq!(production::request_readonly_device_view(77, 0x400000, 0), Err(expected));
        assert_eq!(production::readonly_device_views_supported(), Err(expected));
        FAKE.with_borrow(|fake| assert_eq!(fake.calls.len(), 2));
    }
}
