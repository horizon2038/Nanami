//! Real Alpha SHARE transactions and ProcessManager; checked mapping mocks.
use super::*;
use nanami_uapi::os::*;
const DEST: Word = 0x1_0000_0000;
fn setup(count: usize) -> (Alpha, Vec<Word>) {
    let mut alpha = super::alpha();
    let entry = alpha.processes.find_entry_by_pid(2).unwrap();
    alpha.processes.install_process(2, 1, entry.root_slot, entry.root_node, entry.pcb,
        entry.address_space, entry.os_port, entry.os_port_identifier, entry.affinity,
        entry.next_frame_slot, entry.user_heap_next_va, entry.user_heap_limit_va).unwrap();
    let sources = (0..count).map(|_| alpha.handle_shared_memory_request(
        owned_request(PAGE_SIZE, 0, 0)).unwrap().0).collect();
    (alpha, sources)
}
fn request(alpha: &mut Alpha, sources: &[Word]) -> OsRequestEvent {
    alpha.descriptor = sources.iter().flat_map(|source| source.to_ne_bytes()).collect();
    OsRequestEvent { identifier: 1, arg0: 2, arg1: 1, arg2: sources.len(), arg3: DEST }
}
fn finish(alpha: &mut Alpha, sources: &[Word], targets: usize) {
    for index in 0..targets { release(alpha, 2, DEST + index * PAGE_SIZE, 1).unwrap(); }
    for &source in sources { release(alpha, 1, source, 1).unwrap(); }
    assert_empty();
}

#[test]
fn share_pages_query_neither_reads_a_header_nor_installs_a_mapping() {
    let mut alpha = super::alpha();
    let query = OsRequestEvent { identifier: 1, arg0: 0, arg1: 0, arg2: 0, arg3: 0 };
    assert_eq!(alpha.handle_mapping_share_pages_request(query), Ok((OS_MAPPING_SHARE_PAGES_MAGIC, OS_MAPPING_SHARE_PAGES_VERSION)));
    assert_eq!(alpha.descriptor_reads, 0);
    assert_eq!(alpha.handle_mapping_share_pages_request(OsRequestEvent { identifier: 0, ..query }), Err(CapabilityError::PermissionDenied));
    assert_empty();
}

#[test]
fn share_pages_preserve_distinct_one_page_owners_frame_identity_and_release_orders() {
    for source_first in [false, true] {
        let (mut alpha, sources) = setup(OS_MAPPING_SHARE_PAGES_MAX);
        let request = request(&mut alpha, &sources);
        let before = machine(|m| (m.next_page, m.zero_calls, m.copy_calls, m.cap_copy_calls));
        assert_eq!(alpha.handle_mapping_share_pages_request(request), Ok((sources.len(), 0)));
        assert_eq!(alpha.descriptor_reads, 1);
        machine(|m| assert_eq!((m.next_page, m.zero_calls, m.copy_calls, m.cap_copy_calls), before));
        for (index, &source) in sources.iter().enumerate() {
            let target = DEST + index * PAGE_SIZE;
            assert_eq!(alpha.processes.vm_space(1).unwrap().find_frame(source), alpha.processes.vm_space(2).unwrap().find_frame(target));
            assert!(alpha.processes.shared_memory_reservation(2, target, 1).is_some());
        }
        if source_first { for &source in &sources { release(&mut alpha, 1, source, 1).unwrap(); } }
        for index in 0..sources.len() { release(&mut alpha, 2, DEST + index * PAGE_SIZE, 1).unwrap(); }
        if !source_first { for &source in &sources { release(&mut alpha, 1, source, 1).unwrap(); } }
        assert_empty();
    }
}

#[test]
fn share_pages_validate_every_header_entry_before_the_first_effect() {
    for invalid in 0..14 {
        let (mut alpha, sources) = setup(2);
        let mut input = sources.clone();
        let mut req = request(&mut alpha, &input);
        match invalid {
            0 => req.identifier = 0,
            1 => req.arg0 = 0,
            2 => req.arg0 = 1,
            3 => req.arg1 = 0,
            4 => req.arg2 = 0,
            5 => req.arg2 = OS_MAPPING_SHARE_PAGES_MAX + 1,
            6 => req.arg3 = 0,
            7 => req.arg3 += 1,
            8 => req.arg1 = Word::MAX,
            9 => req.arg3 = Word::MAX & !(PAGE_SIZE - 1),
            10 => { alpha.descriptor.pop(); },
            11 => { input[1] = 0; req = request(&mut alpha, &input); },
            12 => { input[1] += 1; req = request(&mut alpha, &input); },
            _ => { input[1] = Word::MAX & !(PAGE_SIZE - 1); req = request(&mut alpha, &input); },
        }
        let before = machine(|m| (m.maps.clone(), m.live.clone()));
        assert!(alpha.handle_mapping_share_pages_request(req).is_err());
        machine(|m| assert_eq!((m.maps.clone(), m.live.clone()), before));
        finish(&mut alpha, &sources, 0);
    }
}

#[test]
fn share_pages_do_not_expand_partial_source_or_supervision_authority() {
    let (mut alpha, sources) = setup(2);
    let entry = alpha.processes.find_entry_by_pid(2).unwrap();
    alpha.processes.install_process(2, 0, entry.root_slot, entry.root_node, entry.pcb,
        entry.address_space, entry.os_port, entry.os_port_identifier, entry.affinity,
        entry.next_frame_slot, entry.user_heap_next_va, entry.user_heap_limit_va).unwrap();
    let req = request(&mut alpha, &sources);
    assert_eq!(alpha.handle_mapping_share_pages_request(req), Ok((0, OS_RESPONSE_PERMISSION_DENIED)));
    let protected = OsRequestEvent { arg3: req.arg3 | 1, ..req };
    assert_eq!(alpha.handle_protected_share_pages_request(protected), Ok((0, OS_RESPONSE_PERMISSION_DENIED)));
    finish(&mut alpha, &sources, 0);

    let mut alpha = super::alpha();
    let source = alpha.handle_shared_memory_request(owned_request(3 * PAGE_SIZE, 0, 0)).unwrap().0;
    let req = request(&mut alpha, &[source, source + PAGE_SIZE]);
    assert_eq!(alpha.handle_mapping_share_pages_request(req), Ok((0, OS_RESPONSE_PERMISSION_DENIED)));
    let protected = OsRequestEvent { arg3: req.arg3 | 1, ..req };
    assert_eq!(alpha.handle_protected_share_pages_request(protected), Ok((0, OS_RESPONSE_PERMISSION_DENIED)));
    release(&mut alpha, 1, source, 3).unwrap(); assert_empty();
}

#[test]
fn share_pages_report_exact_failed_prefix_without_attempting_suffix() {
    for fail in 1..=OS_MAPPING_SHARE_PAGES_MAX {
        let (mut alpha, sources) = setup(OS_MAPPING_SHARE_PAGES_MAX);
        let req = request(&mut alpha, &sources);
        machine(|m| m.fail_at = Some(m.operation + fail));
        assert_eq!(alpha.handle_mapping_share_pages_request(req), Ok((fail - 1, OS_RESPONSE_ILLEGAL_OPERATION)));
        machine(|m| m.fail_at = None);
        for index in 0..sources.len() {
            assert_eq!(alpha.processes.shared_memory_reservation(2, DEST + index * PAGE_SIZE, 1).is_some(), index < fail - 1);
        }
        finish(&mut alpha, &sources, fail - 1);
    }
}

#[test]
fn share_pages_allow_repeated_sources_with_independent_alias_lifetimes() {
    let (mut alpha, sources) = setup(1);
    let frame = alpha.processes.vm_space(1).unwrap().find_frame(sources[0]);
    let req = request(&mut alpha, &[sources[0]; 3]);
    assert_eq!(alpha.handle_mapping_share_pages_request(req), Ok((3, 0)));
    release(&mut alpha, 1, sources[0], 1).unwrap();
    for index in [1, 0, 2] {
        let target = DEST + index * PAGE_SIZE;
        assert_eq!(alpha.processes.vm_space(2).unwrap().find_frame(target), frame);
        release(&mut alpha, 2, target, 1).unwrap();
    }
    assert_empty();
}

#[test]
fn share_pages_failed_rollback_retains_the_failing_owner_but_never_touches_suffix() {
    let (mut alpha, sources) = setup(3);
    let req = request(&mut alpha, &sources);
    machine(|m| { m.fail_at = Some(m.operation + 2); m.fail_unmap = true; });
    assert_eq!(alpha.handle_mapping_share_pages_request(req), Ok((1, OS_RESPONSE_ILLEGAL_OPERATION)));
    assert!(alpha.processes.shared_memory_reservation(2, DEST, 1).is_some());
    assert!(alpha.processes.shared_memory_reservation(2, DEST + PAGE_SIZE, 1).is_some());
    assert!(alpha.processes.shared_memory_reservation(2, DEST + 2 * PAGE_SIZE, 1).is_none());
    machine(|m| { m.fail_at = None; m.fail_unmap = false; });
    finish(&mut alpha, &sources, 2);
}

#[test]
fn protected_shares_apply_current_rights_to_the_first_pte_and_checked_copies() {
    for rights in 1..=7 {
        let (mut alpha, sources) = setup(OS_MAPPING_SHARE_PAGES_MAX);
        let space = alpha.processes.memory_entry(2).unwrap().address_space;
        let mut req = request(&mut alpha, &sources);
        req.arg3 |= rights;
        let before = machine(|m| m.user_map_calls);
        assert_eq!(alpha.handle_protected_share_pages_request(req), Ok((sources.len(), 0)));
        assert_eq!(machine(|m| m.user_map_calls) - before, sources.len());
        for (i, &source) in sources.iter().enumerate() {
            let va = DEST + i * PAGE_SIZE;
            let vm = alpha.processes.vm_space(2).unwrap();
            assert_eq!(vm.permissions(va), rights);
            for bit in [1, 2] {
                assert_eq!(vm.user_range_allowed(va, va + PAGE_SIZE, bit), rights & bit != 0);
            }
            assert_eq!(machine(|m| m.permissions.get(&(space, va)).copied().unwrap_or(7)), rights);
            let owner = alpha.processes.vm_space(1).unwrap();
            assert_eq!(owner.permissions(source), 7);
            assert_eq!(owner.find_frame(source), vm.find_frame(va));
        }
        finish(&mut alpha, &sources, sources.len());
    }
}

#[test]
fn protected_share_probe_and_invalid_destinations_create_no_aliases() {
    let (mut alpha, sources) = setup(2);
    let query = OsRequestEvent { identifier: 1, arg0: 0, arg1: 0, arg2: 0, arg3: 0 };
    assert_eq!(alpha.handle_protected_share_pages_request(query),
        Ok((OS_MAPPING_SHARE_PAGES_MAGIC, OS_MAPPING_SHARE_PAGES_VERSION)));
    let mut req = request(&mut alpha, &sources);
    for target in [1, 7, DEST, DEST | 9, Word::MAX] {
        req.arg3 = target;
        assert_eq!(alpha.handle_protected_share_pages_request(req), Err(CapabilityError::InvalidArgument));
    }
    assert_eq!(alpha.descriptor_reads, 0);
    assert!(alpha.processes.shared_memory_reservation(2, DEST, 1).is_none());
    finish(&mut alpha, &sources, 0);
}
