//! Preserve sparse page boundaries while batching existing file-page RPCs.
use super::*;

#[test]
fn contiguous_file_pages_batch_protection_but_release_each_native_object() {
    let (mut r, id, base) = shared_file_fixture();
    memfd::prepare_read(&r, 1, base, 8 * LINUX_PAGE_SIZE).unwrap();
    PROTECT_TRACE.with_borrow_mut(|trace| *trace = (Some(Vec::new()), false));
    memfd::protect(&r, 1, base, 128 << 20, 0).unwrap();
    PROTECT_TRACE.with_borrow(|trace| assert_eq!(trace.0.as_ref().unwrap(), &[(1, base, 8 * LINUX_PAGE_SIZE, 0)]));
    SPARSE_RELEASE_TRACE.with_borrow_mut(|trace| *trace = Some((Vec::new(), None)));
    memfd::unmap(&mut r, 1, base, 128 << 20).unwrap();
    SPARSE_RELEASE_TRACE.with_borrow(|trace| assert_eq!(trace.as_ref().unwrap().0,
        (0..8).map(|page| (1, base + page * LINUX_PAGE_SIZE, LINUX_PAGE_SIZE)).collect::<Vec<_>>()));
    SPARSE_RELEASE_TRACE.with_borrow_mut(|trace| *trace = None);
    assert!(r.poll_objects.get(id).is_none());
}

#[test]
fn sparse_batches_never_cover_holes_and_keep_uncertain_releases_quarantined() {
    for failure in [None, Some(1), Some(2)] {
        let (mut r, id, base) = shared_file_fixture();
        memfd::prepare_read(&r, 1, base + 2 * LINUX_PAGE_SIZE, 2 * LINUX_PAGE_SIZE).unwrap();
        memfd::prepare_read(&r, 1, base + 9 * LINUX_PAGE_SIZE, 3 * LINUX_PAGE_SIZE).unwrap();
        PROTECT_TRACE.with_borrow_mut(|trace| *trace = (Some(Vec::new()), false));
        memfd::protect(&r, 1, base, 128 << 20, 0).unwrap();
        PROTECT_TRACE.with_borrow(|trace| assert_eq!(trace.0.as_ref().unwrap(), &[
            (1, base + 2 * LINUX_PAGE_SIZE, 2 * LINUX_PAGE_SIZE, 0),
            (1, base + 9 * LINUX_PAGE_SIZE, 3 * LINUX_PAGE_SIZE, 0)]));
        SPARSE_RELEASE_TRACE.with_borrow_mut(|trace| *trace = Some((Vec::new(), failure)));
        assert_eq!(memfd::unmap(&mut r, 1, base, 128 << 20), failure.map_or(Ok(()), |_| Err(EIO)));
        if let Some(failure) = failure {
            let failed = base + (1 + failure) * LINUX_PAGE_SIZE;
            assert_eq!(memfd::prepare_read(&r, 1, failed, 1), Err(EIO));
            assert!(r.poll_objects.get(id).is_some());
        }
        SPARSE_RELEASE_TRACE.with_borrow_mut(|trace| *trace = None);
        memfd::unmap(&mut r, 1, base, 128 << 20).unwrap();
        assert!(r.poll_objects.get(id).is_none());
    }
}
