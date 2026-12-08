//! Exercise production memfd unmap with ordered RPCs, including uncertain ACKs.
use super::*;

fn batched() -> bool { option_env!("NANAMI_BATCH_SHARED_RELEASE") != Some("0") }
fn fixture(pages: usize) -> (Runtime, Word, Word, Vec<Word>) {
    let (r, id, base, rights) = inherit_memfd_fixture(pages, pages, true, 0);
    SPARSE_RELEASE_TRACE.with(|trace| *trace.borrow_mut() = Some((Vec::new(), None)));
    (r, id, base, rights)
}
fn maps(r: &Runtime, id: Word) -> Vec<(Word, Word, Word, Word)> {
    match r.poll_objects.get(id).unwrap() {
        poll_objects::Object::Memory(memory) => memory.maps.iter()
            .map(|m| (m.pid, m.base, m.bytes, m.offset)).collect(),
        _ => panic!(),
    }
}
fn sources(r: &Runtime, id: Word) -> Vec<Word> {
    match r.poll_objects.get(id).unwrap() {
        poll_objects::Object::Memory(memory) => memory.pages.borrow().values().copied().collect(),
        _ => panic!(),
    }
}
fn assert_sources_retained(expected: &[Word]) {
    OWNED.with_borrow(|owned| {
        for source in expected { assert!(owned.contains_key(source)); }
    });
}
fn reset_trace() {
    SPARSE_RELEASE_TRACE.with(|trace| *trace.borrow_mut() = Some((Vec::new(), None)));
    RELEASE_PAGES_CALLS.with_borrow_mut(|calls| calls.clear());
    RELEASE_SCALAR_RPCS.with(|calls| calls.set(0));
}

#[test]
fn shared_release_batches_reduce_ipcs_and_preserve_split_order_and_sources() {
    for count in [1, 16, 17, 18, 34, 129] {
        for shared_owner in [false, true] {
            let (mut r, id, base, _) = fixture(count + 2);
            if shared_owner {
                r.managed[0].vm_group = 7;
                r.managed[1].vm_group = 7;
                r.poll_objects.memory_mut(id).unwrap().maps[0].pid = 2;
            }
            let expected_sources = sources(&r, id);
            let start = base + LINUX_PAGE_SIZE;
            assert_eq!(memfd::unmap(&mut r, 1, start, count * LINUX_PAGE_SIZE), Ok(()));
            let calls = SPARSE_RELEASE_TRACE.with(|trace| trace.borrow().as_ref().unwrap().0.clone());
            assert_eq!(calls, (0..count).map(|i| (1, start + i * LINUX_PAGE_SIZE, LINUX_PAGE_SIZE)).collect::<Vec<_>>());
            let rpc_count = RELEASE_PAGES_CALLS.with_borrow(|calls| calls.len());
            let scalar_count = RELEASE_SCALAR_RPCS.with(|calls| calls.get());
            if batched() && count > 1 {
                assert_eq!((rpc_count, scalar_count), (count.div_ceil(OS_MAPPING_RELEASE_PAGES_MAX), 0));
                assert_eq!(RELEASE_PAGES_QUERIES.with(|q| q.get()), 1);
                RELEASE_PAGES_CALLS.with_borrow(|calls| {
                    for (index, &(pid, va, n)) in calls.iter().enumerate() {
                        assert_eq!((pid, va, n), (1, start + index * 17 * LINUX_PAGE_SIZE, (count - index * 17).min(17)));
                    }
                });
            } else {
                assert_eq!((rpc_count, scalar_count), (0, count));
                assert_eq!(RELEASE_PAGES_QUERIES.with(|q| q.get()), 0);
            }
            assert_eq!(maps(&r, id), [(1, base, LINUX_PAGE_SIZE, 0),
                (1, start + count * LINUX_PAGE_SIZE, LINUX_PAGE_SIZE, (count + 1) * LINUX_PAGE_SIZE)]);
            ALIASES.with_borrow(|aliases| {
                for i in 0..count + 2 {
                    assert_eq!(aliases.contains_key(&(1, base + i * LINUX_PAGE_SIZE)), i == 0 || i == count + 1);
                }
            });
            assert_eq!(sources(&r, id), expected_sources);
            assert_sources_retained(&expected_sources);
            if count == 129 { println!("SHARED-RELEASE pages={count} scalar-before={count} batch-rpcs={rpc_count} scalar-rpcs={scalar_count}"); }
        }
    }
}

#[test]
fn shared_release_batches_cache_only_confirmed_support_and_keep_private_scalar() {
    if !batched() { return; }
    for support in [Some(false), None, Some(true)] {
        let (mut r, id, base, _) = fixture(36);
        RELEASE_PAGES_SUPPORT.with(|value| value.set(support));
        let before = maps(&r, id);
        let result = memfd::unmap(&mut r, 1, base + LINUX_PAGE_SIZE, 18 * LINUX_PAGE_SIZE);
        assert_eq!(result, if support.is_none() { Err(EIO) } else { Ok(()) });
        if support.is_none() {
            assert_eq!(maps(&r, id), before);
            assert!(SPARSE_RELEASE_TRACE.with(|t| t.borrow().as_ref().unwrap().0.is_empty()));
            assert_eq!(r.mapping_release_pages_supported.get(), None);
            RELEASE_PAGES_SUPPORT.with(|value| value.set(Some(true)));
            assert_eq!(memfd::unmap(&mut r, 1, base + LINUX_PAGE_SIZE, 18 * LINUX_PAGE_SIZE), Ok(()));
        }
        assert_eq!(memfd::unmap(&mut r, 1, base + 19 * LINUX_PAGE_SIZE, 16 * LINUX_PAGE_SIZE), Ok(()));
        assert_eq!(RELEASE_PAGES_QUERIES.with(|q| q.get()), if support.is_none() { 2 } else { 1 });
        assert_eq!(RELEASE_SCALAR_RPCS.with(|q| q.get()), if support == Some(false) { 34 } else { 0 });
    }
    let (mut r, id, base, _) = fixture(20);
    r.poll_objects.memory_mut(id).unwrap().maps[0].shared = false;
    assert_eq!(memfd::unmap(&mut r, 1, base + LINUX_PAGE_SIZE, 18 * LINUX_PAGE_SIZE), Ok(()));
    assert_eq!(RELEASE_SCALAR_RPCS.with(|q| q.get()), 18);
    assert_eq!(RELEASE_PAGES_QUERIES.with(|q| q.get()), 0);
}

#[test]
fn shared_release_batches_stop_at_each_failure_keep_metadata_and_retry_holes() {
    for failure in 1..=35 {
        let (mut r, id, base, _) = fixture(37);
        let before = maps(&r, id);
        let owned = sources(&r, id);
        SPARSE_RELEASE_TRACE.with(|trace| trace.borrow_mut().as_mut().unwrap().1 = Some(failure));
        let start = base + LINUX_PAGE_SIZE;
        assert_eq!(memfd::unmap(&mut r, 1, start, 35 * LINUX_PAGE_SIZE), Err(EIO));
        assert_eq!(maps(&r, id), before);
        assert_eq!(SPARSE_RELEASE_TRACE.with(|t| t.borrow().as_ref().unwrap().0.len()), failure);
        ALIASES.with_borrow(|aliases| {
            for i in 0..35 { assert_eq!(aliases.contains_key(&(1, start + i * LINUX_PAGE_SIZE)), i + 1 >= failure); }
        });
        assert_sources_retained(&owned);
        if batched() {
            assert_eq!(RELEASE_PAGES_CALLS.with_borrow(|calls| calls.len()), failure.div_ceil(17));
            assert_eq!(RELEASE_SCALAR_RPCS.with(|q| q.get()), 0);
        }
        reset_trace();
        assert_eq!(memfd::unmap(&mut r, 1, start, 35 * LINUX_PAGE_SIZE), Ok(()));
        assert_eq!(maps(&r, id).len(), 2);
        assert_eq!(sources(&r, id), owned);
        assert_sources_retained(&owned);
    }
}

#[test]
fn shared_release_batches_lost_or_malformed_ack_never_replay_or_collect_sources() {
    if !batched() { return; }
    for lost in [Some((1, 0)), Some((1, 8)), Some((1, 17)), Some((2, 0)), Some((2, 1)), Some((2, 17)), None] {
        let (mut r, id, base, _) = fixture(36);
        let before = maps(&r, id);
        let owned = sources(&r, id);
        RELEASE_PAGES_LOST_AFTER.with(|value| value.set(lost));
        RELEASE_PAGES_MALFORMED.with(|bad| bad.set(lost.is_none()));
        let start = base + LINUX_PAGE_SIZE;
        assert_eq!(memfd::unmap(&mut r, 1, start, 34 * LINUX_PAGE_SIZE), Err(EIO));
        assert_eq!(maps(&r, id), before);
        assert_sources_retained(&owned);
        assert_eq!(RELEASE_SCALAR_RPCS.with(|q| q.get()), 0);
        assert_eq!(RELEASE_PAGES_CALLS.with_borrow(|calls| calls.len()), lost.map_or(1, |(call, _)| call));
        RELEASE_PAGES_LOST_AFTER.with(|value| value.set(None));
        RELEASE_PAGES_MALFORMED.with(|bad| bad.set(false));
        reset_trace();
        assert_eq!(memfd::unmap(&mut r, 1, start, 34 * LINUX_PAGE_SIZE), Ok(()));
        assert_eq!(maps(&r, id).len(), 2);
        assert_sources_retained(&owned);
    }
}
