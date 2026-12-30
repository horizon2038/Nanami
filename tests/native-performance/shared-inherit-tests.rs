//! Suspended-child inheritance during fork.
use super::*;

fn parent_snapshot() -> Vec<(Word, Word, Word)> {
    ALIASES.with_borrow(|aliases| aliases.iter().filter(|((pid, _), _)| *pid == 1)
        .map(|((_, va), (ram, prot))| (*va, ram.as_ptr() as Word, *prot)).collect())
}
fn assert_parent(before: &[(Word, Word, Word)]) {
    assert_eq!(parent_snapshot(), before);
    ALIASES.with_borrow(|aliases| {
        for ((pid, _), (ram, _)) in aliases {
            if *pid == 1 { assert!(ram.iter().all(|byte| *byte == 0)); }
        }
    });
}
fn enabled() -> bool { option_env!("NANAMI_BATCH_SHARED_INHERIT") != Some("0") }

#[test]
fn shared_inherit_queries_before_effects_and_keeps_old_alpha_scalar_compatibility() {
    for support in [Some(true), Some(false), None] {
        let (mut r, _, base, _) = inherit_memfd_fixture(40, 37, true, 0);
        let before = parent_snapshot();
        SHARE_PAGES_SUPPORT.with(|supported| supported.set(support));
        SHARE_SCALAR_RPCS.with(|calls| calls.set(0));
        SPARSE_RELEASE_TRACE.with(|trace| *trace.borrow_mut() = Some((Vec::new(), None)));
        PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (Some(Vec::new()), false));
        let negotiate = enabled() && option_env!("NANAMI_BATCH_SHARED_RAM") != Some("0");
        let failed = negotiate && support.is_none();
        assert_eq!(memfd::inherit(&mut r, 1, 2), if failed { Err(EIO) } else { Ok(()) });
        assert_parent(&before);
        assert_eq!(SHARE_PAGES_QUERIES.with(|calls| calls.get()), usize::from(negotiate));
        let batched = negotiate && support == Some(true);
        SHARE_PAGES_CALLS.with_borrow(|calls| assert_eq!(calls.as_slice(), if batched { &[17, 17, 3][..] } else { &[][..] }));
        assert_eq!(SHARE_SCALAR_RPCS.with(|calls| calls.get()), if failed || batched { 0 } else { 37 });
        SPARSE_RELEASE_TRACE.with_borrow(|trace| assert_eq!(trace.as_ref().unwrap().0.len(), if failed { 0 } else { 40 }));
        PROTECT_TRACE.with_borrow(|trace| assert_eq!(trace.0.as_ref().unwrap().len(), if failed { 0 } else if enabled() { 1 } else { 37 }));
        if !failed {
            ALIASES.with_borrow(|aliases| {
                for index in 0..37 {
                    let parent = &aliases[&(1, base + index * LINUX_PAGE_SIZE)];
                    let child = &aliases[&(2, base + index * LINUX_PAGE_SIZE)];
                    assert!(std::rc::Rc::ptr_eq(&parent.0, &child.0)); assert_eq!(child.1, 3);
                }
                for index in 37..40 { assert!(!aliases.contains_key(&(2, base + index * LINUX_PAGE_SIZE))); }
            });
        }
    }
}

fn batches_releases() -> bool {
    enabled() && option_env!("NANAMI_BATCH_SHARED_RAM") != Some("0")
        && option_env!("NANAMI_BATCH_SHARED_RELEASE") != Some("0")
}

#[test]
fn shared_inherit_releases_one_batch_before_each_share_and_the_eof_tail_last() {
    if !batches_releases() { return; }
    for support in [Some(true), Some(false), None] {
        let (mut r, _, base, _) = inherit_memfd_fixture(40, 37, true, 0);
        let before = parent_snapshot();
        RELEASE_PAGES_SUPPORT.with(|s| s.set(support));
        SPARSE_RELEASE_TRACE.with(|t| *t.borrow_mut() = Some((Vec::new(), None)));
        let result = memfd::inherit(&mut r, 1, 2);
        assert_parent(&before);
        assert_eq!(RELEASE_PAGES_QUERIES.with(|q| q.get()), 1);
        let expected = [(2, base, 17), (2, base + 17 * LINUX_PAGE_SIZE, 17),
            (2, base + 34 * LINUX_PAGE_SIZE, 3), (2, base + 37 * LINUX_PAGE_SIZE, 3)];
        RELEASE_PAGES_CALLS.with_borrow(|calls| assert_eq!(calls.as_slice(),
            if support == Some(true) { &expected[..] } else { &[] }));
        assert_eq!(RELEASE_SCALAR_RPCS.with(|n| n.get()), if support == Some(false) { 40 } else { 0 });
        if support.is_none() {
            assert_eq!(result, Err(EIO));
            SPARSE_RELEASE_TRACE.with_borrow(|t| assert!(t.as_ref().unwrap().0.is_empty()));
            SHARE_PAGES_CALLS.with_borrow(|calls| assert!(calls.is_empty()));
        } else {
            result.unwrap();
            SHARE_PAGES_CALLS.with_borrow(|calls| assert_eq!(calls, &[17, 17, 3]));
        }
    }
}

#[test]
fn shared_inherit_does_not_share_or_retry_after_an_uncertain_release() {
    if !batches_releases() { return; }
    for (i, n) in [17, 17, 3, 3].into_iter().enumerate() {
        for after in 0..=n {
            let (mut r, _, _, _) = inherit_memfd_fixture(40, 37, true, 0);
            let before = parent_snapshot();
            RELEASE_PAGES_LOST_AFTER.with(|at| at.set(Some((i + 1, after))));
            assert_eq!(memfd::inherit(&mut r, 1, 2), Err(EIO));
            assert_parent(&before);
            assert_eq!(RELEASE_SCALAR_RPCS.with(|n| n.get()), 0);
            RELEASE_PAGES_CALLS.with_borrow(|calls| assert_eq!(calls.len(), i + 1));
            SHARE_PAGES_CALLS.with_borrow(|calls| assert_eq!(calls.len(), i));
        }
    }
    let (mut r, _, _, _) = inherit_memfd_fixture(37, 37, true, 0);
    RELEASE_PAGES_MALFORMED.with(|bad| bad.set(true));
    assert_eq!(memfd::inherit(&mut r, 1, 2), Err(EIO));
    RELEASE_PAGES_CALLS.with_borrow(|calls| assert_eq!(calls.len(), 1));
    assert_eq!(RELEASE_SCALAR_RPCS.with(|n| n.get()), 0);
    SHARE_PAGES_CALLS.with_borrow(|calls| assert!(calls.is_empty()));
}

#[test]
fn shared_inherit_failures_leave_parent_intact_and_stop_without_replay() {
    if !enabled() || option_env!("NANAMI_BATCH_SHARED_RAM") == Some("0") { return; }
    // Child-only effects may be reordered: on every error the fork caller
    // discards this unpublished child instead of exposing its partial state.
    for kind in 0..4 {
        for fail in 1..=40 {
            if kind != 0 && fail > 37 { continue; }
            let (mut r, _, _, _) = inherit_memfd_fixture(40, 37, true, 2);
            let before = parent_snapshot();
            SHARE_SCALAR_RPCS.with(|calls| calls.set(0));
            SPARSE_RELEASE_TRACE.with(|trace| *trace.borrow_mut() = Some((Vec::new(), if kind == 0 { Some(fail) } else { None })));
            SHARE_TRACE.with(|trace| *trace.borrow_mut() = Some((Vec::new(), if kind == 1 || kind == 2 { Some(fail) } else { None }, kind == 2)));
            PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (Some(Vec::new()), false));
            PROTECT_FAIL_AT.with(|at| at.set(if kind == 3 { Some(fail) } else { None }));
            assert_eq!(memfd::inherit(&mut r, 1, 2), Err(EIO));
            PROTECT_FAIL_AT.with(|at| at.set(None));
            assert_parent(&before);
            assert_eq!(SHARE_SCALAR_RPCS.with(|calls| calls.get()), 0);
            if kind == 1 || kind == 2 {
                SHARE_PAGES_CALLS.with_borrow(|calls| assert_eq!(calls.len(), fail.div_ceil(17)));
                SPARSE_RELEASE_TRACE.with_borrow(|trace| assert_eq!(trace.as_ref().unwrap().0.len(), (fail.div_ceil(17) * 17).min(37)));
            }
            if kind == 0 {
                SPARSE_RELEASE_TRACE.with_borrow(|trace| assert_eq!(trace.as_ref().unwrap().0.len(), fail));
            }
            if kind == 3 {
                PROTECT_TRACE.with_borrow(|trace| assert_eq!(trace.0.as_ref().unwrap().len(), fail));
                SPARSE_RELEASE_TRACE.with_borrow(|trace| assert!(trace.as_ref().unwrap().0.len() <= 37));
            }
        }
    }
}

#[test]
fn shared_inherit_lost_or_malformed_replies_stop_before_protection_or_replay() {
    if !enabled() || option_env!("NANAMI_BATCH_SHARED_RAM") == Some("0") { return; }
    for after in 0..=18 {
        let (mut r, _, _, _) = inherit_memfd_fixture(40, 37, true, 0);
        let before = parent_snapshot();
        SHARE_SCALAR_RPCS.with(|calls| calls.set(0));
        if after <= 17 { SHARE_PAGES_LOST_AFTER.with(|at| at.set(Some(after))); }
        else { SHARE_PAGES_MALFORMED.with(|bad| bad.set(true)); }
        PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (Some(Vec::new()), false));
        assert_eq!(memfd::inherit(&mut r, 1, 2), Err(EIO));
        assert_parent(&before);
        SHARE_PAGES_CALLS.with_borrow(|calls| assert_eq!(calls, &[17]));
        assert_eq!(SHARE_SCALAR_RPCS.with(|calls| calls.get()), 0);
        PROTECT_TRACE.with_borrow(|trace| assert!(trace.0.as_ref().unwrap().is_empty()));
    }
}

#[test]
fn shared_inherit_respects_first_match_rights_in_overlapping_legacy_vmas() {
    let (mut r, _, base, _) = inherit_memfd_fixture(40, 37, true, 0);
    r.managed[1].mappings.clear();
    for (index, pages, prot) in [(5, 2, 0), (19, 3, 5), (0, 40, 3)] {
        assert!(r.managed[1].mappings.push(ProcessMapping { data_exempt: true, base: base + index * LINUX_PAGE_SIZE,
            size: pages * LINUX_PAGE_SIZE, prot, anonymous: false }));
    }
    let desired: Vec<_> = (0..37).map(|index| r.mapping_at(2, base + index * LINUX_PAGE_SIZE).unwrap().prot).collect();
    PROTECT_TRACE.with(|trace| *trace.borrow_mut() = (Some(Vec::new()), false));
    assert_eq!(memfd::inherit(&mut r, 1, 2), Ok(()));
    ALIASES.with_borrow(|aliases| {
        for (index, prot) in desired.iter().enumerate() { assert_eq!(aliases[&(2, base + index * LINUX_PAGE_SIZE)].1, *prot); }
    });
    PROTECT_TRACE.with_borrow(|trace| assert_eq!(trace.0.as_ref().unwrap().len(), if enabled() { 5 } else { 37 }));
}

#[test]
fn shared_inherit_keeps_render_grants_and_never_fills_a_missing_page() {
    for available in [0, 16, 17, 18, 19] {
        let (mut r, id, base, rights) = inherit_memfd_fixture(19, 19, true, 2);
        let before = parent_snapshot();
        let memory = r.poll_objects.memory_mut(id).unwrap();
        let pages = std::mem::take(memory.pages.get_mut());
        memory.granted = Some(pages.into_values().take(available).collect());
        let result = memfd::inherit(&mut r, 1, 2);
        assert_parent(&before);
        assert!(r.poll_objects.memory_mut(id).unwrap().pages.get_mut().is_empty());
        if available < 19 {
            assert_eq!(result, Err(EFAULT));
            if enabled() && option_env!("NANAMI_BATCH_SHARED_RAM") != Some("0") {
                SHARE_PAGES_CALLS.with_borrow(|calls| assert_eq!(calls.len(), available / 17));
            }
            continue;
        }
        result.unwrap();
        ALIASES.with_borrow(|aliases| {
            for (i, &prot) in rights.iter().enumerate() {
                let address = base + i * LINUX_PAGE_SIZE;
                let child = &aliases[&(2, address)];
                assert_eq!(child.1, prot);
                assert!(std::rc::Rc::ptr_eq(&aliases[&(1, address)].0, &child.0));
            }
        });
    }
}

#[test]
fn shared_inherit_preserves_nonzero_file_offsets_and_partial_eof_page_bytes() {
    let offset = 2 * LINUX_PAGE_SIZE;
    let (mut r, file, expected) = final_memfd_fixture(offset, 37, 2);
    r.managed[1].pid = 2;
    let base = memfd::map(&mut r, 1, 0, 40 * LINUX_PAGE_SIZE, 3, 1, file, offset).unwrap();
    request_process_map_anonymous_at(2, base, 40 * LINUX_PAGE_SIZE).unwrap();
    assert!(r.inherit_mappings(1, 2));
    assert_eq!(memfd::inherit(&mut r, 1, 2), Ok(()));
    ALIASES.with_borrow(|aliases| {
        for (index, bytes) in expected.iter().enumerate() {
            let parent = &aliases[&(1, base + index * LINUX_PAGE_SIZE)];
            let child = &aliases[&(2, base + index * LINUX_PAGE_SIZE)];
            assert_eq!(&child.0[..], bytes); assert_eq!(child.1, 3);
            assert!(std::rc::Rc::ptr_eq(&parent.0, &child.0));
        }
        for index in 37..40 { assert!(!aliases.contains_key(&(2, base + index * LINUX_PAGE_SIZE))); }
    });
    assert!(!memfd::bus_fault(&r, 2, base + 36 * LINUX_PAGE_SIZE));
    assert!(memfd::bus_fault(&r, 2, base + 37 * LINUX_PAGE_SIZE));
}

fn sparse_file_child() -> (Runtime, Word, Word) {
    let (mut r, id, base) = shared_file_fixture();
    let p = LINUX_PAGE_SIZE;
    r.managed[1].pid = 2;
    assert!(r.add_mapping(2, base, 128 * 1024 * 1024, 1));
    // Two runs and one isolated page. Leave the gaps untouched.
    for index in (17..25).chain(27..28).chain(32..36) {
        let addr = base + index * p;
        assert_eq!(memfd::prepare_read(&r, 1, addr, 1), Ok(true));
        request_process_map_anonymous_at(2, addr, p).unwrap();
    }
    assert!(r.protect_mapping(2, base + 21 * p, 3 * p, 0));
    SHARE_SCALAR_RPCS.with(|v| v.set(0));
    SHARE_PAGES_CALLS.with_borrow_mut(Vec::clear);
    PROTECT_TRACE.with(|v| *v.borrow_mut() = (Some(Vec::new()), false));
    SPARSE_RELEASE_TRACE.with(|v| *v.borrow_mut() = None);
    (r, id, base)
}

#[test]
fn resident_inherit_skips_holes_and_preserves_parent_pages_and_split_child_rights() {
    use poll_objects::FilePageState;
    let p = LINUX_PAGE_SIZE;
    for available in [true, false] {
        let (mut r, id, base) = sparse_file_child();
        SHARE_PAGES_SUPPORT.with(|v| v.set(Some(available)));
        let before = parent_snapshot();
        assert_eq!(memfd::inherit(&mut r, 1, 2), Ok(()));
        assert_eq!(parent_snapshot(), before);
        let file = r.poll_objects.memory_mut(id).unwrap();
        let resident = file.resident.get_mut();
        assert_eq!(resident.len(), 26);
        ALIASES.with_borrow(|aliases| {
            for i in 0..40 {
                let addr = base + i * p;
                if let Some(parent) = aliases.get(&(1, addr)) {
                    let child = &aliases[&(2, addr)];
                    assert!(std::rc::Rc::ptr_eq(&parent.0, &child.0));
                    assert_eq!(child.1, usize::from(!(21..24).contains(&i)));
                    assert_eq!(resident.get(&(2, addr)), Some(&FilePageState::Resident));
                } else {
                    assert!(!aliases.contains_key(&(2, addr)));
                    assert!(!resident.contains_key(&(2, addr)));
                }
            }
        });
        FILE_PAGE_READS.with_borrow(|v| assert_eq!(v.as_ref().unwrap().len(), 13));
        if enabled() && available && option_env!("NANAMI_BATCH_SHARED_RAM") != Some("0") {
            SHARE_PAGES_CALLS.with_borrow(|v| assert_eq!(v, &[8, 4]));
            assert_eq!(SHARE_SCALAR_RPCS.with(|v| v.get()), 1);
            PROTECT_TRACE.with_borrow(|v| assert_eq!(v.0.as_ref().unwrap().len(), 5));
        }
        assert_eq!(memfd::prepare_read(&r, 2, base + 28 * p, 1), Ok(true));
        assert!(alias_pointer(1, base + 28 * p, 1).is_none());
        FILE_PAGE_READS.with_borrow(|v| assert_eq!(v.as_ref().unwrap().len(), 14));
    }
}

#[test]
fn resident_inherit_rejects_an_unfinished_parent_alias() {
    use poll_objects::FilePageState;
    let (mut r, id, base) = sparse_file_child();
    let pending = (1, base + 19 * LINUX_PAGE_SIZE);
    r.poll_objects.memory_mut(id).unwrap().resident.get_mut().insert(pending, FilePageState::Pending);
    let before = parent_snapshot();
    assert_eq!(memfd::inherit(&mut r, 1, 2), Err(EIO));
    assert_eq!(parent_snapshot(), before);
    assert_eq!(r.poll_objects.memory_mut(id).unwrap().resident.get_mut().get(&pending),
        Some(&FilePageState::Pending));
}

#[test]
fn resident_inherit_never_publishes_or_retries_uncertain_aliases() {
    use poll_objects::FilePageState;
    if !enabled() || option_env!("NANAMI_BATCH_SHARED_RAM") == Some("0") { return; }
    for fail in 0..5 {
        let (mut r, id, base) = sparse_file_child();
        let before = parent_snapshot();
        match fail {
            0 => SHARE_PAGES_LOST_AFTER.with(|s| s.set(Some(7))),
            1 => SHARE_PAGES_MALFORMED.with(|s| s.set(true)),
            2 => SHARE_PAGES_SUPPORT.with(|s| s.set(None)),
            3 => SPARSE_RELEASE_TRACE.with(|s| *s.borrow_mut() = Some((Vec::new(), Some(2)))),
            _ => PROTECT_TRACE.with(|s| *s.borrow_mut() = (Some(Vec::new()), true)),
        }
        assert_eq!(memfd::inherit(&mut r, 1, 2), Err(EIO));
        assert_eq!(parent_snapshot(), before);
        assert_eq!(SHARE_SCALAR_RPCS.with(|v| v.get()), 0);
        let first = base + 17 * LINUX_PAGE_SIZE;
        let file = r.poll_objects.memory_mut(id).unwrap();
        let resident = file.resident.get_mut();
        assert_eq!(resident.get(&(2, first)), Some(&FilePageState::Pending));
        assert!(!resident.keys().any(|&(group, addr)| group == 2 && addr >= base + 25 * LINUX_PAGE_SIZE));
        // The only caller closes the failed, unpublished child and discards its VM.
        memfd::forget_process(&mut r, 2);
        assert_eq!(r.poll_objects.memory_mut(id).unwrap().resident.get_mut().len(), 13);
        assert_eq!(parent_snapshot(), before);
        SHARE_PAGES_LOST_AFTER.with(|s| s.set(None));
        SHARE_PAGES_MALFORMED.with(|s| s.set(false));
        SPARSE_RELEASE_TRACE.with(|s| *s.borrow_mut() = None);
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn resident_inherit_sealed_ram_respects_offset_and_rights_across_share_batches() {
    ALIASES.with_borrow_mut(|aliases| aliases.clear());
    let mut r = runtime();
    let p = LINUX_PAGE_SIZE;
    let fd = memfd::create(&mut r, 1, c"frame".as_ptr() as Word, 2).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    memfd::truncate(&mut r, file, 512 * p).unwrap();
    memfd::seals(&mut r, file, Some(7)).unwrap();
    let base = memfd::map(&mut r, 1, 0, 256 * p, 3, 1, file, 19 * p).unwrap();
    assert!(memfd::mapping_at(&r, 1, base).unwrap().1.on_demand);
    r.managed[1].pid = 2;
    assert!(r.add_mapping(2, base, 256 * p, 3));
    // One read faults in a run bounded by the end of this VMA.
    let start = base + (256 - 37) * p;
    assert_eq!(memfd::prepare_read(&r, 1, start, 1), Ok(true));
    for index in 0..37 {
        request_process_map_anonymous_at(2, start + index * p, p).unwrap();
    }
    assert!(r.protect_mapping(2, start + 16 * p, 3 * p, 0));
    SHARE_PAGES_CALLS.with_borrow_mut(Vec::clear);
    PROTECT_TRACE.with(|v| *v.borrow_mut() = (Some(Vec::new()), false));
    let before = parent_snapshot();
    assert_eq!(memfd::inherit(&mut r, 1, 2), Ok(()));
    assert_eq!(parent_snapshot(), before);
    ALIASES.with_borrow(|aliases| {
        for i in 0..37 {
            let addr = start + i * p;
            let child = &aliases[&(2, addr)];
            assert!(std::rc::Rc::ptr_eq(&aliases[&(1, addr)].0, &child.0));
            assert_eq!(child.1, if (16..19).contains(&i) { 0 } else { 3 });
        }
    });
    assert_eq!(r.poll_objects.memory_mut(file.resource).unwrap().pages.get_mut().len(), 37);
    if enabled() && option_env!("NANAMI_BATCH_SHARED_RAM") != Some("0") {
        SHARE_PAGES_CALLS.with_borrow(|v| assert_eq!(v, &[17, 17, 3]));
        PROTECT_TRACE.with_borrow(|v| assert_eq!(v.0.as_ref().unwrap().len(), 3));
    }
}

#[test]
fn resident_inherit_uses_the_parent_vm_group_and_keeps_a_partial_last_file_page() {
    ALIASES.with_borrow_mut(|aliases| aliases.clear());
    let mut r = runtime();
    r.managed[1].pid = 2;
    r.managed.push(Process { pid: 3, vm_group: 1, ..Process::default() });
    let p = LINUX_PAGE_SIZE;
    FILE_PAGE_READS.with(|reads| *reads.borrow_mut() = Some(Vec::new()));
    let file = LinuxFile { kind: LinuxFileKind::Posix, posix_fd: 3, ..LinuxFile::EMPTY };
    let base = memfd::map_shared_file(&mut r, 1, 0, 3 * p + 17, 1, 1, file, 7 * p + 17, 4 * p).unwrap();
    assert_eq!(memfd::prepare_read(&r, 1, base + p, 3 * p), Ok(true));
    assert!(r.add_mapping(2, base, 4 * p, 1));
    for i in 1..4 { request_process_map_anonymous_at(2, base + i * p, p).unwrap(); }
    let before = parent_snapshot();
    SHARE_PAGES_CALLS.with_borrow_mut(Vec::clear);
    assert_eq!(memfd::inherit(&mut r, 3, 2), Ok(()));
    assert_eq!(parent_snapshot(), before);
    assert_eq!(memfd::prepare_read(&r, 2, base + p, 3 * p), Ok(false));
    assert!(memfd::mapping_at(&r, 2, base + 4 * p).is_none());
    assert!(alias_pointer(2, base, 1).is_none());
    assert!(alias_pointer(2, base + 4 * p, 1).is_none());
    FILE_PAGE_READS.with_borrow(|v| assert_eq!(v.as_ref().unwrap(), &[5 * p, 6 * p, 7 * p]));
    if enabled() && option_env!("NANAMI_BATCH_SHARED_RAM") != Some("0") {
        SHARE_PAGES_CALLS.with_borrow(|v| assert_eq!(v, &[3]));
    }
}
