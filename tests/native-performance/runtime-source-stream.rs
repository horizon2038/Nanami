#![allow(dead_code)]
use nanami_uapi::{os::*, RequestError};
use std::cell::RefCell;
type Word = usize;
thread_local! {
    static CALLS: RefCell<Vec<[Word; 5]>> = const { RefCell::new(Vec::new()) };
    static REPLY: RefCell<Result<(Word, Word, Word), RequestError>> = const { RefCell::new(Ok((0, 0x10000, 4096))) };
}
fn call_os_port(
    code: Word,
    mode: Word,
    total: Word,
    source: Word,
    bytes: Word,
    length: u8,
) -> Result<(Word, Word, Word), RequestError> {
    assert_eq!(length, 5);
    CALLS.with_borrow_mut(|calls| calls.push([code, mode, total, source, bytes]));
    REPLY.with_borrow(|reply| *reply)
}
#[path = "../../nanami/servers/libs/nanami-runtime/src/source_stream.rs"]
mod production;

#[test]
fn source_stream_negotiation_is_allocation_free_and_only_old_service_errors_fall_back() {
    for (reply, expected) in [
        (Ok((0, Word::MAX, 1)), Ok(true)),
        (Ok((OS_RESPONSE_INVALID_ARGUMENT, 0, 0)), Ok(false)),
        (Ok((0, Word::MAX, 2)), Err(RequestError::Protocol)),
        (Ok((0, 0x10000, 1)), Err(RequestError::Protocol)),
        (
            Ok((OS_RESPONSE_PERMISSION_DENIED, 0, 0)),
            Err(RequestError::Status(OS_RESPONSE_PERMISSION_DENIED)),
        ),
        (
            Ok((OS_RESPONSE_FATAL, 0, 0)),
            Err(RequestError::Status(OS_RESPONSE_FATAL)),
        ),
        (Err(RequestError::Transport), Err(RequestError::Transport)),
    ] {
        CALLS.with_borrow_mut(Vec::clear);
        REPLY.with_borrow_mut(|value| *value = reply);
        assert_eq!(
            production::request_memory_source_stream_supported(),
            expected
        );
        CALLS.with_borrow(|calls| {
            assert_eq!(
                calls.as_slice(),
                &[[OS_REQUEST_MEMORY_SOURCE_CREATE, Word::MAX, 0, 0, 0,]]
            )
        });
    }
}

#[test]
fn source_stream_wire_checks_exact_offsets_and_completion_without_replaying_errors() {
    assert_eq!(
        production::request_memory_source_begin(8193, 0x2000, 4096),
        Ok(0x10000)
    );
    CALLS.with_borrow(|calls| {
        assert_eq!(
            calls.last(),
            Some(&[
                OS_REQUEST_MEMORY_SOURCE_CREATE,
                Word::MAX,
                8193,
                0x2000,
                4096
            ])
        )
    });
    REPLY.with_borrow_mut(|reply| *reply = Ok((0, 0x10000, 8193)));
    assert_eq!(
        production::request_memory_source_append(0x10000, 4096, 0x2000, 4097),
        Ok(())
    );
    CALLS.with_borrow(|calls| {
        assert_eq!(
            calls.last(),
            Some(&[OS_REQUEST_MEMORY_SOURCE_CREATE, 0x10000, 4096, 0x2000, 4097])
        )
    });
    for bad in [
        (0, 0, 4096),
        (0, 0x10001, 4096),
        (0, 0x10000, 1),
        (0, 0x10000, 4097),
    ] {
        REPLY.with_borrow_mut(|reply| *reply = Ok(bad));
        assert_eq!(
            production::request_memory_source_begin(8193, 0x2000, 4096),
            Err(RequestError::Protocol)
        );
        assert_eq!(
            production::request_memory_source_append(0x10000, 4096, 0x2000, 4097),
            Err(RequestError::Protocol)
        );
    }
    for error in [
        RequestError::Transport,
        RequestError::Status(OS_RESPONSE_FATAL),
    ] {
        REPLY.with_borrow_mut(|reply| *reply = Err(error));
        let before = CALLS.with_borrow(Vec::len);
        assert_eq!(
            production::request_memory_source_begin(8193, 0x2000, 4096),
            Err(error)
        );
        assert_eq!(CALLS.with_borrow(Vec::len), before + 1);
    }
}

#[test]
fn source_stream_rejects_bad_headers_before_any_ipc() {
    CALLS.with_borrow_mut(Vec::clear);
    for (size, source, bytes) in [
        (0, 1, 1),
        (8193, 0, 1),
        (8193, 1, 0),
        (8193, 1, 17),
        (4096, 1, 4097),
        (Word::MAX, 1, 4096),
        (8193, Word::MAX, 4096),
    ] {
        assert_eq!(
            production::request_memory_source_begin(size, source, bytes),
            Err(RequestError::InvalidArgument)
        );
    }
    for (local, offset, source, bytes) in [
        (0, 0, 1, 1),
        (1, 0, 1, 1),
        (4096, 1, 1, 1),
        (4096, 0, 0, 1),
        (4096, 0, 1, 0),
        (4096, 0, Word::MAX, 1),
    ] {
        assert_eq!(
            production::request_memory_source_append(local, offset, source, bytes),
            Err(RequestError::InvalidArgument)
        );
    }
    CALLS.with_borrow(|calls| assert!(calls.is_empty()));
}
