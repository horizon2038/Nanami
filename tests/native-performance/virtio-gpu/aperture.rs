use crate::aperture::{Aperture, Placement, Reservation};
use crate::{RequestError, Word, PAGE};

fn reply(slot: &mut Reservation, cache: Word) -> Result<Placement, RequestError> {
    if slot.window.local == 0 {
        slot.window.local = 0x1000_0000 + slot.offset;
        slot.window.cache = cache;
    } else if slot.window.cache != cache {
        return Ok(Placement::Vacated(cache));
    }
    Ok(Placement::Ready)
}

#[test]
fn equal_size_blobs_survive_different_device_cache_replies() {
    let span = 64 * PAGE;
    let mut aperture = Aperture::new(PAGE, PAGE + 2 * span);
    let mut old = aperture.allocate(true, span).unwrap();
    aperture.place(&mut old, |s| reply(s, 16)).unwrap();
    let local = old.window.local;
    aperture.recycle(old);
    let mut next = aperture.allocate(true, span).unwrap();
    let mut offsets = vec![];
    aperture.place(&mut next, |s| {
        offsets.push(s.offset);
        reply(s, 0)
    }).unwrap();
    assert_eq!(offsets, [PAGE, PAGE + span]);
    assert_eq!(next.window.cache, 0);
    assert_ne!(next.window.local, local);
    aperture.recycle(next);

    // Steady state on the last confirmed cache class needs one MAP.
    let mut hot = aperture.allocate(true, span - PAGE).unwrap();
    let mut calls = 0;
    aperture.place(&mut hot, |s| {
        calls += 1;
        reply(s, 0)
    }).unwrap();
    assert_eq!(calls, 1);
    assert_eq!(hot.offset, PAGE + span);
    let mut other = aperture.allocate(true, span).unwrap();
    aperture.place(&mut other, |s| reply(s, 16)).unwrap();
    assert_eq!(other.window.local, local);
    assert!(aperture.allocate(true, span).is_err());
    aperture.recycle(hot);
    aperture.recycle(other);
    // With no unused BAR space, alternate both cache classes repeatedly.
    for cache in [0, 16].into_iter().cycle().take(128) {
        let mut s = aperture.allocate(true, span).unwrap();
        aperture.place(&mut s, |s| reply(s, cache)).unwrap();
        assert_eq!(s.window.cache, cache);
        assert_eq!(s.window.local == local, cache == 16);
        aperture.recycle(s);
    }
}

#[test]
fn failed_unmap_keeps_original_reservation_exclusive() {
    let mut aperture = Aperture::new(PAGE, 2 * PAGE);
    let mut s = aperture.allocate(true, PAGE).unwrap();
    aperture.place(&mut s, |s| reply(s, 16)).unwrap();
    aperture.recycle(s);
    let mut s = aperture.allocate(true, PAGE).unwrap();
    assert_eq!(aperture.place(&mut s, |_| Err(RequestError::Transport)), Err(RequestError::Transport));
    assert_eq!(s.offset, PAGE);
    assert_eq!(s.window.cache, 16);
    assert!(aperture.allocate(true, PAGE).is_err());
    assert_eq!(aperture.place(&mut s, |s| reply(s, 0)), Err(RequestError::Unsupported));
    assert!(aperture.allocate(true, PAGE).is_err());
    aperture.recycle(s);
    let mut s = aperture.allocate(true, PAGE).unwrap();
    aperture.place(&mut s, |s| reply(s, 16)).unwrap();
}

#[test]
fn changed_reply_does_not_loop_or_publish_an_inconsistent_mapping() {
    let mut aperture = Aperture::new(PAGE, 3 * PAGE);
    let mut s = aperture.allocate(true, PAGE).unwrap();
    aperture.place(&mut s, |s| reply(s, 0)).unwrap();
    aperture.recycle(s);
    let mut s = aperture.allocate(true, PAGE).unwrap();
    let mut calls = 0;
    let result = aperture.place(&mut s, |s| {
        calls += 1;
        reply(s, calls)
    });
    assert_eq!(result, Err(RequestError::Protocol));
    assert_eq!(calls, 2);
    assert_eq!(s.offset, 2 * PAGE);
    let prior = aperture.allocate(true, PAGE).unwrap();
    assert_eq!(prior.offset, PAGE);
    assert_eq!(prior.window.cache, 0);
    assert!(aperture.allocate(true, PAGE).is_err());
}

#[test]
fn range_checks_and_classes_precede_reuse() {
    let mut aperture = Aperture::new(PAGE, 3 * PAGE);
    assert!(aperture.allocate(false, 0).is_err());
    assert!(aperture.allocate(false, Word::MAX).is_err());
    let mut s = aperture.allocate(false, PAGE + 1).unwrap();
    assert_eq!(s.span, 2 * PAGE);
    assert_eq!(aperture.place(&mut s, |_| Ok(Placement::Ready)), Err(RequestError::Protocol));
    aperture.recycle(s);
    assert!(aperture.allocate(true, 2 * PAGE).is_err());
    let mut s = aperture.allocate(false, 2 * PAGE).unwrap();
    aperture.place(&mut s, |s| reply(s, 0)).unwrap();
    let mut overflow = Aperture::new(Word::MAX - PAGE + 1, Word::MAX);
    assert!(overflow.allocate(false, PAGE).is_err());
}
