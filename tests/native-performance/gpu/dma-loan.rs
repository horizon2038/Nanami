//! Model exact Alpha grants and independent peer VAs. Use the production
//! Intel pool, mapping pin, loan and revoke code.
use super::{adjacent_grants, limited, reset, Mapping, RequestError, Word, PAGE};
use std::cell::RefCell;

enum Pages<'a> {
    Linear(Word),
    Scatter(&'a [Word]),
}

#[path = "../../../nanami/servers/core-services/intel-graphics-server/src/renderer/loan.rs"]
mod loan;

#[derive(Default)]
struct Model {
    live: Vec<(bool, Word, Word, Word, Word)>,
    calls: usize,
    lost: Option<usize>,
    deny_revoke: Option<Word>,
    confirms: Vec<(Word, Word)>,
}

thread_local! {
    static MODEL: RefCell<Model> = RefCell::new(Model::default());
}

mod rt {
    use super::*;

    pub fn confirm_dma_exclusive(local: Word, bytes: Word) -> Result<(), RequestError> {
        MODEL.with_borrow_mut(|model| {
            model.confirms.push((local, bytes));
            if model.live.iter().any(|&(_, _, base, len, _)| local < base + len && base < local + bytes) {
                return Err(RequestError::Unsupported);
            }
            Ok(())
        })
    }

    fn request(render: bool, peer: Word, local: Word, bytes: Word, revoke: Word)
        -> Result<Word, RequestError>
    {
        MODEL.with_borrow_mut(|model| {
            model.calls += 1;
            if revoke != 0 {
                if model.deny_revoke == Some(local) { return Err(RequestError::Transport); }
                let key = (render, peer, local, bytes, revoke);
                let index = model.live.iter().position(|&row| row == key).expect("duplicate or wrong revoke");
                model.live.remove(index);
                return Ok(revoke);
            }
            let remote = (1000 + 100 * model.calls) * PAGE;
            model.live.push((render, peer, local, bytes, remote));
            if model.lost == Some(model.calls) { return Err(RequestError::Transport); }
            Ok(remote)
        })
    }

    pub fn request_dma_lease(peer: Word, local: Word, bytes: Word, revoke: Word)
        -> Result<Word, RequestError> {
        request(false, peer, local, bytes, revoke)
    }

    pub fn request_render_dma_lease(peer: Word, local: Word, bytes: Word, revoke: Word)
        -> Result<Word, RequestError> {
        request(true, peer, local, bytes, revoke)
    }
}

fn with_split(check: impl FnOnce(&Mapping, Word)) {
    MODEL.set(Model::default());
    let hw = reset();
    let mut storage = vec![0; 17 * PAGE];
    let mut ctx = limited(7, 16 * PAGE, |_, _| unreachable!());
    let local = adjacent_grants(&hw, &mut ctx, &mut storage, &[4, 5, 7], 0, PAGE);
    for h in 1..=3 { ctx.close(h).unwrap(); }
    ctx.allocate(4, 13 * PAGE).unwrap();
    let pin = ctx.map(4).unwrap();
    ctx.close(4).unwrap();
    check(&pin, local);
    MODEL.with_borrow(|m| assert!(m.live.is_empty()));
    assert_eq!(ctx.idle_pages(), (3, 3));
    drop(pin);
    assert_eq!(ctx.idle_pages(), (16, 7));
}

#[test]
fn scatter_loan_lends_exact_pinned_ranges_in_page_order() {
    for supervised in [false, true] {
        with_split(|pin, local| {
            let mut grant = loan::Loan::default();
            assert!(grant.lend_buffer(8, local + PAGE, 13 * PAGE, Some(pin), supervised).is_err());
            assert!(grant.lend_buffer(8, local, 12 * PAGE, Some(pin), supervised).is_err());
            assert!(grant.lend_buffer(0, local, 13 * PAGE, Some(pin), supervised).is_err());
            loan::confirm(Some(pin), local, 13 * PAGE).unwrap();
            let pages = grant.lend_buffer(8, local, 13 * PAGE, Some(pin), supervised).unwrap();
            let Pages::Scatter(pages) = pages else { panic!("linear loan across a gap") };
            let expected = (1100..1104).chain(1200..1205).chain(1300..1304);
            assert!(pages.iter().copied().eq(expected.map(|n| n * PAGE)));
            MODEL.with_borrow(|m| {
                assert_eq!(m.confirms, [(local, 4 * PAGE), (local + 4 * PAGE, 5 * PAGE),
                    (local + 9 * PAGE, 4 * PAGE)]);
                for (i, &(render, peer, base, bytes, _)) in m.live.iter().enumerate() {
                    assert_eq!((render, peer), (supervised, 8));
                    assert_eq!((base, bytes), m.confirms[i]);
                }
            });
            assert!(grant.lend_buffer(8, local, 13 * PAGE, Some(pin), supervised).is_err());
            assert!(loan::confirm(Some(pin), local, 13 * PAGE).is_err());
            grant.revoke().unwrap();
            grant.revoke().unwrap();
            loan::confirm(Some(pin), local, 13 * PAGE).unwrap();
        });
    }
}

#[test]
fn incomplete_scatter_loan_keeps_unconfirmed_extents_pinned() {
    with_split(|pin, local| {
        let mut grant = loan::Loan::default();
        MODEL.with_borrow_mut(|m| m.lost = Some(2));
        assert!(grant.lend_buffer(8, local, 13 * PAGE, Some(pin), true).is_err());
        assert!(grant.revoke().is_err());
        assert!(grant.lend_buffer(9, local, 13 * PAGE, Some(pin), true).is_err());
        MODEL.with_borrow_mut(|m| {
            assert_eq!((m.calls, m.live.len()), (2, 2));
            assert_eq!(m.confirms, [(local + 4 * PAGE, 5 * PAGE)]);
            m.live.pop(); // Peer released the grant whose address was lost.
        });
        grant.revoke().unwrap();
        loan::confirm(Some(pin), local, 13 * PAGE).unwrap();
    });
}

#[test]
fn scatter_revoke_does_not_replay_an_acknowledged_release() {
    with_split(|pin, local| {
        let mut grant = loan::Loan::default();
        grant.lend_buffer(8, local, 13 * PAGE, Some(pin), false).unwrap();
        MODEL.with_borrow_mut(|m| m.deny_revoke = Some(local + 4 * PAGE));
        assert!(grant.revoke().is_err());
        MODEL.with_borrow_mut(|m| {
            assert_eq!(m.live.len(), 2);
            m.deny_revoke = None;
        });
        grant.revoke().unwrap();
        loan::confirm(Some(pin), local, 13 * PAGE).unwrap();
    });
}

#[test]
fn stream_loan_remains_linear_and_rejects_a_second_borrower() {
    MODEL.set(Model::default());
    let mut grant = loan::Loan::default();
    let pages = grant.lend_buffer(8, PAGE, 3 * PAGE, None, true).unwrap();
    assert!(matches!(pages, Pages::Linear(remote) if remote == 1100 * PAGE));
    assert!(grant.lend(9, PAGE, 3 * PAGE, false).is_err());
    grant.revoke().unwrap();
    loan::confirm(None, PAGE, 3 * PAGE).unwrap();
}
