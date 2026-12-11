//! Actual client state machine, including late/ambiguous provider responses.
#![allow(dead_code)]
use std::cell::RefCell;
use nanami_uapi::{os::*, RequestError};
type Word = usize;
#[repr(align(4096))]
struct Window([Word; 512]);
struct Fake {
    calls: Vec<[Word; 4]>,
    query: Result<(Word, Word, Word), RequestError>,
    reply: Option<Result<(Word, Word, Word), RequestError>>,
    pages: Vec<Word>,
    windows: Vec<Box<Window>>,
}
thread_local! { static FAKE: RefCell<Fake> = RefCell::new(Fake {
    calls: Vec::new(), query: Ok((0, OS_MEMORY_PAGES_MAGIC, OS_MEMORY_PAGES_VERSION)),
    reply: None, pages: Vec::new(), windows: Vec::new(),
}); }
fn request_memory_create(bytes: Word) -> Result<Word, RequestError> {
    assert_eq!(bytes, 4096);
    FAKE.with_borrow_mut(|fake| {
        let mut window = Box::new(Window([0; 512]));
        let address = window.0.as_mut_ptr() as Word;
        assert_eq!(address & 4095, 0);
        fake.windows.push(window);
        Ok(address)
    })
}
fn call_os_port(code: Word, output: Word, count: Word, cookie: Word, zero: Word, length: u8)
    -> Result<(Word, Word, Word), RequestError> {
    assert_eq!((code, zero, length), (OS_REQUEST_MEMORY_PAGES_CREATE, 0, 5));
    FAKE.with_borrow_mut(|fake| {
        fake.calls.push([output, count, cookie, zero]);
        if output == 0 {
            return fake.query;
        }
        for index in 0..count {
            let value = fake.pages.get(index).copied().unwrap_or((index + 1) * 4096);
            unsafe { core::ptr::write((output as *mut Word).add(index), value); }
        }
        fake.reply.unwrap_or(Ok((0, count, cookie)))
    })
}
#[path = "../../nanami/servers/libs/nanami-runtime/src/memory_pages.rs"]
mod production;
use production::MemoryPageFactory;
fn reset() {
    FAKE.with_borrow_mut(|fake| {
        fake.calls.clear();
        fake.query = Ok((0, OS_MEMORY_PAGES_MAGIC, OS_MEMORY_PAGES_VERSION));
        fake.reply = None;
        fake.pages.clear();
        fake.windows.clear();
    });
}

#[test]
fn one_query_one_persistent_window_and_cookie_bound_successes() {
    reset();
    let mut factory = MemoryPageFactory::new();
    for count in [OS_MEMORY_PAGES_MAX, 1, 3] {
        let mut pages = vec![Word::MAX; count];
        assert_eq!(factory.create(&mut pages), Ok(true));
        assert_eq!(pages, (1..=count).map(|index| index * 4096).collect::<Vec<_>>());
    }
    FAKE.with_borrow(|fake| {
        assert_eq!(fake.windows.len(), 1);
        assert_eq!(fake.calls.len(), 4);
        assert_eq!(fake.calls[0], [0; 4]);
        for (index, call) in fake.calls[1..].iter().enumerate() {
            assert_eq!(call[0], fake.calls[1][0]);
            assert_eq!(call[2], index + 1);
        }
    });
}

#[test]
fn only_an_explicit_unsupported_query_permits_scalar_fallback() {
    for (query, expected) in [
        (Ok((OS_RESPONSE_INVALID_ARGUMENT, 0, 0)), Ok(false)),
        (Err(RequestError::Transport), Err(RequestError::Transport)),
        (Ok((0, 0, 1)), Err(RequestError::Protocol)),
        (Ok((0, OS_MEMORY_PAGES_MAGIC, 2)), Err(RequestError::Protocol)),
        (Ok((OS_RESPONSE_FATAL, 0, 0)), Err(RequestError::Status(OS_RESPONSE_FATAL))),
    ] {
        reset();
        FAKE.with_borrow_mut(|fake| fake.query = query);
        let mut factory = MemoryPageFactory::new();
        let mut pages = [77; 3];
        assert_eq!(factory.create(&mut pages), expected);
        assert_eq!(pages, [77; 3]);
        if expected == Ok(false) {
            assert_eq!(factory.create(&mut pages), Ok(false));
        } else {
            assert_eq!(factory.create(&mut pages), Err(RequestError::Protocol));
        }
        FAKE.with_borrow(|fake| {
            assert_eq!(fake.calls, [[0; 4]]);
            assert!(fake.windows.is_empty());
        });
    }
}

#[test]
fn errors_never_consume_output_replay_mutations_or_reuse_the_window() {
    for reply in [
        Err(RequestError::Transport),
        Ok((OS_RESPONSE_FATAL, 0, 0)),
        Ok((0, 2, 1)),
        Ok((0, 4, 1)),
        Ok((0, 3, 0)),
    ] {
        reset();
        FAKE.with_borrow_mut(|fake| fake.reply = Some(reply));
        let mut factory = MemoryPageFactory::new();
        let mut pages = [77; 3];
        assert!(factory.create(&mut pages).is_err());
        assert_eq!(pages, [77; 3]);
        assert_eq!(factory.create(&mut pages), Err(RequestError::Protocol));
        drop(factory);
        FAKE.with_borrow(|fake| {
            assert_eq!(fake.calls.len(), 2);
            // Simulate a provider write after the lost reply and client drop.
            // The result page remains allocated; no returned stack is used.
            unsafe { core::ptr::write(fake.calls[1][0] as *mut Word, 0x7000); }
            assert_eq!(fake.windows[0].0[0], 0x7000);
        });
    }
}

#[test]
fn malformed_owners_never_become_usable_pages() {
    for invalid in [0, 1, 4096, Word::MAX & !4095] {
        reset();
        FAKE.with_borrow_mut(|fake| fake.pages = vec![4096, invalid, 12288]);
        let mut factory = MemoryPageFactory::new();
        let mut pages = [77; 3];
        assert_eq!(factory.create(&mut pages), Err(RequestError::Protocol));
        assert_eq!(pages, [77; 3]);
        assert_eq!(factory.create(&mut pages), Err(RequestError::Protocol));
    }
}

#[test]
fn invalid_count_does_not_issue_a_request_or_poison_the_factory() {
    reset();
    let mut factory = MemoryPageFactory::new();
    assert_eq!(factory.create(&mut []), Err(RequestError::InvalidArgument));
    assert_eq!(factory.create(&mut [0; OS_MEMORY_PAGES_MAX + 1]), Err(RequestError::InvalidArgument));
    FAKE.with_borrow(|fake| assert!(fake.calls.is_empty()));
    assert_eq!(factory.create(&mut [0]), Ok(true));
}
