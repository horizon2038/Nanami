//! Production request encoding, negotiation and uncertain-reply validation.
#![allow(dead_code)]
use std::cell::RefCell;
use nanami_uapi::{os::*, RequestError};
type Word = usize;
#[derive(Default)]
struct Fake {
    calls: Vec<[Word; 5]>,
    sources: Vec<Word>,
    reply: Option<Result<(Word, Word, Word), RequestError>>,
}
thread_local! { static FAKE: RefCell<Fake> = RefCell::new(Fake::default()); }
fn call_os_port(code: Word, pid: Word, pointer: Word, count: Word, target: Word, length: u8)
    -> Result<(Word, Word, Word), RequestError> {
    assert_eq!(length, 5);
    assert!(matches!(code, OS_REQUEST_MAPPING_SHARE_PAGES | OS_REQUEST_MAPPING_SHARE_PAGES_PROTECTED));
    FAKE.with_borrow_mut(|fake| {
        fake.calls.push([code, pid, pointer, count, target]);
        if pid == 0 {
            assert_eq!((pointer, count, target), (0, 0, 0));
            return fake.reply.unwrap_or(Ok((0, OS_MAPPING_SHARE_PAGES_MAGIC, OS_MAPPING_SHARE_PAGES_VERSION)));
        }
        fake.sources = unsafe { core::slice::from_raw_parts(pointer as *const Word, count) }.to_vec();
        fake.reply.unwrap_or(Ok((0, count, 0)))
    })
}
#[path = "../../nanami/servers/libs/nanami-runtime/src/share_pages.rs"]
mod production;
fn reset() { FAKE.with_borrow_mut(|fake| *fake = Fake::default()); }

#[test]
fn negotiation_falls_back_only_for_the_old_unsupported_header() {
    for (reply, expected) in [
        (Ok((0, OS_MAPPING_SHARE_PAGES_MAGIC, OS_MAPPING_SHARE_PAGES_VERSION)), Ok(true)),
        (Ok((OS_RESPONSE_INVALID_ARGUMENT, 0, 0)), Ok(false)),
        (Ok((0, 0, 1)), Err(RequestError::Protocol)),
        (Ok((0, OS_MAPPING_SHARE_PAGES_MAGIC, 2)), Err(RequestError::Protocol)),
        (Ok((OS_RESPONSE_FATAL, 0, 0)), Err(RequestError::Status(OS_RESPONSE_FATAL))),
        (Ok((OS_RESPONSE_PERMISSION_DENIED, 0, 0)), Err(RequestError::Status(OS_RESPONSE_PERMISSION_DENIED))),
        (Err(RequestError::Transport), Err(RequestError::Transport)),
    ] {
        reset(); FAKE.with_borrow_mut(|fake| fake.reply = Some(reply));
        assert_eq!(production::request_mapping_share_pages_supported(), expected);
        FAKE.with_borrow(|fake| assert_eq!(fake.calls, [[OS_REQUEST_MAPPING_SHARE_PAGES, 0, 0, 0, 0]]));
    }
}

#[test]
fn vector_sends_exact_owned_sources_and_preserves_aliasing_duplicates() {
    for count in [1, OS_MAPPING_SHARE_PAGES_MAX] {
        reset();
        let sources = vec![0x8000; count];
        assert_eq!(production::request_mapping_share_pages(7, &sources, 0x400000), Ok((count, 0)));
        FAKE.with_borrow(|fake| {
            assert_eq!(fake.calls, [[OS_REQUEST_MAPPING_SHARE_PAGES, 7, sources.as_ptr() as Word, count, 0x400000]]);
            assert_eq!(fake.sources, sources);
        });
    }
}

#[test]
fn invalid_vector_shape_never_issues_a_share() {
    for invalid in 0..9 {
        reset(); let mut pid = 7; let mut target = 0x400000; let mut sources = vec![0x8000, 0xc000];
        match invalid {
            0 => pid = 0,
            1 => target = 0,
            2 => target += 1,
            3 => sources.clear(),
            4 => sources.resize(OS_MAPPING_SHARE_PAGES_MAX + 1, 0x8000),
            5 => target = Word::MAX & !4095,
            6 => sources[1] = 0,
            7 => sources[1] += 1,
            _ => sources[1] = Word::MAX & !4095,
        }
        assert_eq!(production::request_mapping_share_pages(pid, &sources, target), Err(RequestError::InvalidArgument));
        FAKE.with_borrow(|fake| assert!(fake.calls.is_empty()));
    }
}

#[test]
fn vector_preserves_failure_prefix_without_replaying_and_rejects_bad_replies() {
    for completed in 0..3 {
        reset(); FAKE.with_borrow_mut(|fake| fake.reply = Some(Ok((0, completed, OS_RESPONSE_FATAL))));
        assert_eq!(production::request_mapping_share_pages(7, &[0x8000; 3], 0x400000), Ok((completed, OS_RESPONSE_FATAL)));
        FAKE.with_borrow(|fake| assert_eq!(fake.calls.len(), 1));
    }
    for reply in [(0, 4, 0), (0, 1, 0), (0, 3, OS_RESPONSE_FATAL), (0, 0, 0)] {
        reset(); FAKE.with_borrow_mut(|fake| fake.reply = Some(Ok(reply)));
        assert_eq!(production::request_mapping_share_pages(7, &[0x8000; 3], 0x400000), Err(RequestError::Protocol));
        FAKE.with_borrow(|fake| assert_eq!(fake.calls.len(), 1));
    }
    for error in [RequestError::Transport, RequestError::Status(OS_RESPONSE_FATAL)] {
        reset(); FAKE.with_borrow_mut(|fake| fake.reply = Some(if error == RequestError::Transport {
            Err(error)
        } else { Ok((OS_RESPONSE_FATAL, 0, 0)) }));
        assert_eq!(production::request_mapping_share_pages(7, &[0x8000; 3], 0x400000), Err(error));
    }
}

#[test]
fn protected_share_requires_its_own_negotiation_and_keeps_the_prefix_contract() {
    reset();
    assert_eq!(production::request_protected_share_pages_supported(), Err(RequestError::Protocol));
    FAKE.with_borrow_mut(|f| f.reply = Some(Ok((0, OS_MAPPING_SHARE_PAGES_PROTECTED_MAGIC, 1))));
    assert_eq!(production::request_protected_share_pages_supported(), Ok(true));
    FAKE.with_borrow_mut(|f| f.reply = Some(Ok((OS_RESPONSE_INVALID_ARGUMENT, 0, 0))));
    assert_eq!(production::request_protected_share_pages_supported(), Ok(false));
    let pages = [0x1000, 0x3000];
    reset();
    for rights in [0, 2, 4, 6, 9, 0x1001] {
        assert_eq!(production::request_protected_share_pages(8, &pages, 0x4000, rights),
            Err(RequestError::InvalidArgument));
    }
    assert_eq!(production::request_protected_share_pages(8, &pages, 0x4001, 3),
        Err(RequestError::InvalidArgument));
    FAKE.with_borrow(|f| assert!(f.calls.is_empty()));
    for reply in [Ok((0, 1, OS_RESPONSE_FATAL)), Err(RequestError::Transport), Ok((0, 1, 0))] {
        reset();
        FAKE.with_borrow_mut(|f| f.reply = Some(reply));
        let expected = match reply {
            Err(e) => Err(e),
            Ok((_, _, 0)) => Err(RequestError::Protocol),
            _ => Ok((1, OS_RESPONSE_FATAL)),
        };
        assert_eq!(production::request_protected_share_pages(8, &pages, 0x4000, 3), expected);
        FAKE.with_borrow(|f| assert_eq!(f.calls, [[OS_REQUEST_MAPPING_SHARE_PAGES_PROTECTED,
            8, pages.as_ptr() as Word, 2, 0x4003]]));
    }
}
