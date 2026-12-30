//! Real Nanami userland request encoder and conservative reply validation.
#![allow(dead_code)]
use nanami_uapi::{os::*, RequestError};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::vec::Vec;
type Word = usize;
#[derive(Default)]
struct Fake {
    calls: Vec<Vec<Word>>,
    reply: Option<Result<(Word, Word, Word), RequestError>>,
    replies: VecDeque<Result<(Word, Word, Word), RequestError>>,
}
thread_local! { static FAKE: RefCell<Fake> = RefCell::new(Fake::default()); }
fn call_os_port(code: Word, target: Word, source: Word, address: Word, flags: Word, length: u8)
    -> Result<(Word, Word, Word), RequestError> {
    FAKE.with_borrow_mut(|fake| {
        fake.calls.push([code, target, source, address, flags][..length as usize].to_vec());
        if let Some(reply) = fake.replies.pop_front() {
            return reply;
        }
        fake.reply.unwrap_or(Ok((0, if length == 1 { OS_READONLY_DEVICE_VIEW_MAGIC }
            else if address == 0 { 0x800000 } else { address },
            if length == 1 { OS_READONLY_DEVICE_VIEW_VERSION } else { 4096 })))
    })
}
#[path = "../../nanami/servers/libs/nanami-runtime/src/device_views.rs"]
mod production;
mod rt {
    pub use super::production::*;
    pub use nanami_uapi::os::OS_DEVICE_PAGE_LEASES_MAX;
}
const PAGE: Word = 4096;
struct Window { local: Word }
#[path = "../../nanami/servers/core-services/virtio-gpu-server/src/venus/loan.rs"]
mod loan;
use loan::{Loan, LoanPolicy};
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

#[test]
fn device_lease_checks_arguments_and_exact_revocation_reply() {
    reset();
    assert!(production::request_device_page_lease(0, 4096, 0).is_err());
    assert!(production::request_device_page_lease(1, 0, 0).is_err());
    assert!(production::request_device_page_lease(1, 4096, 1).is_err());
    assert_eq!(production::request_device_page_lease(5, 4096, 0), Ok(0x800000));
    assert_eq!(production::request_device_page_lease(5, 4096, 0x800000), Ok(0x800000));
    FAKE.with_borrow(|f| assert_eq!(f.calls, [
        vec![OS_REQUEST_DEVICE_PAGE_LEASE, 5, 4096, 0, OS_DEVICE_PAGE_LEASE_VERSION],
        vec![OS_REQUEST_DEVICE_PAGE_LEASE, 5, 4096, 0x800000, OS_DEVICE_PAGE_LEASE_VERSION],
    ]));
    FAKE.with_borrow_mut(|f| f.reply = Some(Ok((0, 0x900000, 4096))));
    assert_eq!(production::request_device_page_lease(5, 4096, 0x800000), Err(RequestError::Protocol));
}

#[test]
fn unknown_device_grant_needs_explicit_absence_ack() {
    reset();
    assert!(production::confirm_device_page_absent(0, 4096).is_err());
    assert!(production::confirm_device_page_absent(2, 0).is_err());
    assert!(production::confirm_device_page_absent(2, 4097).is_err());
    assert_eq!(production::confirm_device_page_absent(2, 4096), Err(RequestError::Protocol));
    FAKE.with_borrow_mut(|fake| {
        assert_eq!(fake.calls, [vec![OS_REQUEST_DEVICE_PAGE_LEASE, 2, 4096, 0, OS_DEVICE_PAGE_LEASE_ABSENT]]);
        fake.reply = Some(Ok((0, 0, 4096)));
    });
    assert_eq!(production::confirm_device_page_absent(2, 4096), Ok(()));
}

#[test]
fn dma_grants_opt_into_page_alignment_without_changing_the_legacy_request() {
    reset();
    assert_eq!(production::request_page_aligned_dma(0), Err(RequestError::InvalidArgument));
    assert_eq!(production::request_dma(4096), Ok((0x800000, 4096)));
    assert_eq!(production::request_page_aligned_dma(42_844_160), Ok((0x800000, 4096)));
    FAKE.with_borrow(|fake| assert_eq!(fake.calls, [
        vec![OS_REQUEST_DMA_REQUEST, 4096],
        vec![OS_REQUEST_DMA_REQUEST, 42_844_160, DMA_PAGE_ALIGNED],
    ]));
    FAKE.with_borrow_mut(|fake| fake.reply = Some(Ok((OS_RESPONSE_DMA_UNAVAILABLE, 0, 0))));
    assert_eq!(production::request_page_aligned_dma(65536),
        Err(RequestError::Status(OS_RESPONSE_DMA_UNAVAILABLE)));
}

#[test]
fn dma_loan_checks_complete_extent_and_authenticated_return_address() {
    reset();
    for (peer, source, bytes, remote) in [(0, 4096, 4096, 0), (1, 0, 4096, 0),
        (1, 4096, 0, 0), (2, 8192, 4097, 0), (2, 8192, 4096, 1),
        (2, Word::MAX & !4095, 8192, 0)] {
        assert!(production::request_dma_lease(peer, source, bytes, remote).is_err());
    }
    FAKE.with_borrow(|fake| assert!(fake.calls.is_empty()));
    let grant = |remote| production::request_dma_lease(2, 4096, 8192, remote);
    FAKE.with_borrow_mut(|fake| fake.reply = Some(Ok((0, 32768, 8192))));
    assert_eq!(grant(0), Ok(32768));
    assert_eq!(grant(32768), Ok(32768));
    assert_eq!(grant(65536), Err(RequestError::Protocol));
    assert!(production::confirm_dma_exclusive(4096, 8192).is_err());
    FAKE.with_borrow_mut(|fake| fake.reply = Some(Ok((0, 0, 8192))));
    assert_eq!(production::confirm_dma_exclusive(4096, 8192), Ok(()));
    assert_eq!(grant(0), Err(RequestError::Protocol));
    FAKE.with_borrow(|fake| assert_eq!(fake.calls[1],
        vec![OS_REQUEST_DMA_LEASE, 2, 4096, 8192, 32768]));
}

#[test]
fn render_lease_protocol_keeps_supervisor_authority_explicit() {
    reset();
    FAKE.with_borrow_mut(|f| f.reply = Some(Ok((OS_RESPONSE_OK, 0x800000, 4096))));
    production::request_render_dma_lease(77, 0x400000, 4096, 0).unwrap();
    production::request_render_device_lease(77, 0x500000, 0).unwrap();
    assert!(production::request_render_dma_lease(0, 0x400000, 4096, 0).is_err());
    assert!(production::request_render_device_lease(77, 0x500000, 1).is_err());
    FAKE.with_borrow(|f| assert_eq!(f.calls, [
        vec![OS_REQUEST_RENDER_LEASE, 77, 0x400000, 4096, 0],
        vec![OS_REQUEST_DEVICE_PAGE_LEASE, 77, 0x500000, 0, OS_DEVICE_PAGE_LEASE_SUPERVISED],
    ]));
}

const WINDOW: Window = Window { local: 0x400000 };
const BASE: Word = 0x800000;
const SUP: Word = OS_DEVICE_PAGE_LEASES_SUPERVISED;
const RUN: Word = OS_REQUEST_DEVICE_PAGE_LEASES;
const SCALAR: Word = OS_REQUEST_DEVICE_PAGE_LEASE;
const QUERY: (Word, Word, Word) = (0, OS_DEVICE_PAGE_LEASES_MAGIC, OS_DEVICE_PAGE_LEASES_VERSION);

fn schedule(replies: impl IntoIterator<Item = Result<(Word, Word, Word), RequestError>>) {
    FAKE.with_borrow_mut(|f| {
        f.replies.extend(replies);
        f.reply = Some(Err(RequestError::Protocol));
    });
}

#[test]
fn bounded_runs_validate_lengths_addresses_and_acknowledgements() {
    reset();
    for (source, remote, count) in [(0, 0, 1), (PAGE, 1, 2), (1, 0, 1),
        (PAGE, 0, 0), (PAGE, 0, OS_DEVICE_PAGE_LEASES_MAX + 1),
        (Word::MAX - PAGE + 1, 0, 2), (PAGE, Word::MAX - PAGE + 1, 1)] {
        assert!(rt::request_device_page_leases(1, source, remote, count, true).is_err());
    }
    FAKE.with_borrow(|f| assert!(f.calls.is_empty()));
    for reply in [(0, 0, 1), (0, BASE, 0), (0, 7, 1), (0, BASE, 3),
        (0, Word::MAX - PAGE + 1, 2), (OS_RESPONSE_PERMISSION_DENIED, BASE, 2)] {
        schedule([Ok(reply)]);
        assert!(matches!(rt::request_device_page_leases(1, PAGE, 0, 2, true),
            Err(RequestError::Protocol)));
    }
    for reply in [(0, BASE, 1), (0, BASE + PAGE, 2)] {
        schedule([Ok(reply)]);
        assert!(matches!(rt::request_device_page_leases(1, PAGE, BASE, 2, false),
            Err(RequestError::Protocol)));
    }
}

#[test]
fn fragmented_device_loan_reclaims_only_the_confirmed_suffix() {
    reset();
    let other = BASE + 10 * PAGE;
    let mut loan = Loan::default();
    schedule([Ok(QUERY), Ok((0, BASE, 2)), Ok((0, other, 3)),
        Ok((OS_RESPONSE_ILLEGAL_OPERATION, other, 1)), Ok((0, other, 2)), Ok((0, BASE, 2))]);
    let policy = LoanPolicy::supervised().unwrap();
    loan.lend(5, &WINDOW, 5 * PAGE, policy).unwrap();
    assert_eq!(loan.pages, [BASE, BASE + PAGE, other, other + PAGE, other + 2 * PAGE]);
    assert_eq!(loan.revoke(&WINDOW), Err(RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION)));
    assert_eq!(loan.pages, [BASE, BASE + PAGE, other, other + PAGE]);
    assert!(loan.lend(5, &WINDOW, PAGE, policy).is_err());
    loan.revoke(&WINDOW).unwrap();
    assert!(loan.pages.is_empty());
    FAKE.with_borrow(|f| assert_eq!(f.calls, [
        [RUN, 0, 0, 0, 0],
        [RUN, 5, WINDOW.local, 0, SUP | 5],
        [RUN, 5, WINDOW.local + 2 * PAGE, 0, SUP | 3],
        [RUN, 5, WINDOW.local + 2 * PAGE, other, SUP | 3],
        [RUN, 5, WINDOW.local + 2 * PAGE, other, SUP | 2],
        [RUN, 5, WINDOW.local, BASE, SUP | 2],
    ]));
}

#[test]
fn interrupted_device_run_requires_absence_for_every_unknown_page_without_regrant() {
    reset();
    let mut loan = Loan::default();
    schedule([Ok(QUERY), Err(RequestError::Transport),
        Ok((0, 0, PAGE)), Ok((OS_RESPONSE_ILLEGAL_OPERATION, 0, 0)),
        Ok((0, 0, PAGE)), Ok((0, 0, PAGE))]);
    let policy = LoanPolicy::native().unwrap();
    assert_eq!(loan.lend(5, &WINDOW, 3 * PAGE, policy), Err(RequestError::Transport));
    assert!(loan.revoke(&WINDOW).is_err());
    assert!(loan.lend(5, &WINDOW, PAGE, policy).is_err());
    loan.revoke(&WINDOW).unwrap();
    FAKE.with_borrow(|f| {
        assert_eq!(f.calls.len(), 6);
        assert_eq!(f.calls[1], [RUN, 5, WINDOW.local, 0, 3]);
        for (call, index) in f.calls[2..].iter().zip([2, 1, 1, 0]) {
            assert_eq!(*call, [SCALAR, 5, WINDOW.local + index * PAGE, 0, OS_DEVICE_PAGE_LEASE_ABSENT]);
        }
    });
}

#[test]
fn partial_grant_checks_only_the_failed_page_then_revokes_the_known_prefix() {
    reset();
    let mut loan = Loan::default();
    schedule([Ok(QUERY), Ok((OS_RESPONSE_FATAL, BASE, 2)), Ok((0, 0, PAGE)), Ok((0, BASE, 2))]);
    let policy = LoanPolicy::supervised().unwrap();
    assert_eq!(loan.lend(5, &WINDOW, 4 * PAGE, policy), Err(RequestError::Status(OS_RESPONSE_FATAL)));
    assert_eq!(loan.pages, [BASE, BASE + PAGE]);
    loan.revoke(&WINDOW).unwrap();
    FAKE.with_borrow(|f| {
        assert_eq!(f.calls.len(), 4);
        assert_eq!(f.calls[2], [SCALAR, 5, WINDOW.local + 2 * PAGE, 0, OS_DEVICE_PAGE_LEASE_ABSENT]);
        assert_eq!(f.calls[3], [RUN, 5, WINDOW.local, BASE, SUP | 2]);
    });
}

#[test]
fn only_the_read_only_negotiation_can_select_scalar_leases() {
    reset();
    schedule([Ok((0, 0, 0)), Err(RequestError::Transport),
        Ok((OS_RESPONSE_INVALID_ARGUMENT, 0, 0)), Ok((0, BASE, PAGE)), Ok((0, BASE + PAGE, PAGE)),
        Ok((0, BASE + PAGE, PAGE)), Ok((0, BASE, PAGE))]);
    assert!(matches!(LoanPolicy::native(), Err(RequestError::Protocol)));
    assert!(matches!(LoanPolicy::native(), Err(RequestError::Transport)));
    let policy = LoanPolicy::supervised().unwrap();
    let mut loan = Loan::default();
    loan.lend(5, &WINDOW, PAGE * 2, policy).unwrap();
    loan.revoke(&WINDOW).unwrap();
    FAKE.with_borrow(|f| {
        assert_eq!(f.calls.len(), 7);
        assert!(f.calls[3..].iter().all(|c| c[0] == SCALAR && c[4] == OS_DEVICE_PAGE_LEASE_SUPERVISED));
    });
}
