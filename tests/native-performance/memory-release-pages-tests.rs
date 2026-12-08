//! Real Alpha scalar release machinery under the ordered supervised protocol.
use super::*;
use nanami_uapi::os::*;
const DEST: Word = 0x1_0000_0000;

fn setup(count: usize) -> (Alpha, Vec<Word>) {
    let mut alpha = super::alpha();
    let e = alpha.processes.find_entry_by_pid(2).unwrap();
    alpha.processes.install_process(2, 1, e.root_slot, e.root_node, e.pcb,
        e.address_space, e.os_port, e.os_port_identifier, e.affinity,
        e.next_frame_slot, e.user_heap_next_va, e.user_heap_limit_va).unwrap();
    let mut sources = Vec::new();
    for index in 0..count {
        let source = alpha.handle_shared_memory_request(owned_request(PAGE_SIZE, 0, 0)).unwrap().0;
        alpha.handle_mapping_share_request(OsRequestEvent { identifier: 1, arg0: 2,
            arg1: source, arg2: PAGE_SIZE, arg3: DEST + index * PAGE_SIZE }).unwrap();
        sources.push(source);
    }
    (alpha, sources)
}
fn request(count: usize) -> OsRequestEvent {
    OsRequestEvent { identifier: 1, arg0: 2, arg1: DEST, arg2: count, arg3: 0 }
}
fn finish(alpha: &mut Alpha, sources: &[Word]) {
    for (index, &source) in sources.iter().enumerate() {
        alpha.handle_mapping_release_request(OsRequestEvent { identifier: 1,
            arg0: DEST + index * PAGE_SIZE, arg1: PAGE_SIZE, arg2: 2,
            arg3: OS_MAPPING_RELEASE_ALLOW_HOLES }).unwrap();
        release(alpha, 1, source, 1).unwrap();
    }
    assert_empty();
}

#[test]
fn release_query_has_no_header_mapping_or_ownership_effects() {
    let mut alpha = super::alpha();
    let query = OsRequestEvent { identifier: 1, arg0: 0, arg1: 0, arg2: 0, arg3: 0 };
    assert_eq!(alpha.handle_mapping_release_pages_request(query), Ok((OS_MAPPING_RELEASE_PAGES_MAGIC, 1)));
    assert_eq!(alpha.descriptor_reads, 0);
    assert_eq!(alpha.handle_mapping_release_pages_request(OsRequestEvent { identifier: 0, ..query }), Err(CapabilityError::PermissionDenied));
    assert_empty();
}

#[test]
fn release_batch_keeps_distinct_page_owners_source_bytes_and_confirmed_holes() {
    let (mut alpha, sources) = setup(OS_MAPPING_RELEASE_PAGES_MAX);
    let before = machine(|m| (m.next_page, m.copy_calls, m.zero_calls, m.unmap_calls));
    assert_eq!(alpha.handle_mapping_release_pages_request(request(sources.len())), Ok((sources.len(), 0)));
    machine(|m| assert_eq!((m.next_page, m.copy_calls, m.zero_calls, m.unmap_calls),
        (before.0, before.1, before.2, before.3 + sources.len())));
    for (index, &source) in sources.iter().enumerate() {
        assert!(alpha.processes.shared_memory_reservation(2, DEST + index * PAGE_SIZE, 1).is_none());
        let allocation = alpha.processes.find_active_physical_allocation_reference(1, source, 1).unwrap();
        assert_eq!(alpha.processes.physical_reference_count(allocation), 1);
    }
    let unmaps = machine(|m| m.unmap_calls);
    assert_eq!(alpha.handle_mapping_release_pages_request(request(sources.len())), Ok((sources.len(), 0)));
    assert_eq!(machine(|m| m.unmap_calls), unmaps);
    finish(&mut alpha, &sources);
}

#[test]
fn release_batch_rejects_bad_headers_and_unrelated_supervisors_before_effects() {
    for shape in 0..11 {
        let (mut alpha, sources) = setup(2);
        let mut req = request(2);
        match shape {
            0 => req.identifier = 0,
            1 => req.arg0 = 0,
            2 => req.arg0 = 1,
            3 => req.arg0 = 999,
            4 => req.arg1 = 0,
            5 => req.arg1 += 1,
            6 => req.arg2 = 0,
            7 => req.arg2 = OS_MAPPING_RELEASE_PAGES_MAX + 1,
            8 => req.arg3 = 1,
            9 => req.arg1 = Word::MAX & !(PAGE_SIZE - 1),
            _ => req.identifier = 99,
        }
        let before = machine(|m| (m.maps.clone(), m.live.clone(), m.unmap_calls, m.freed));
        assert!(alpha.handle_mapping_release_pages_request(req).is_err());
        machine(|m| assert_eq!((m.maps.clone(), m.live.clone(), m.unmap_calls, m.freed), before));
        finish(&mut alpha, &sources);
    }
}

#[test]
fn release_batch_stops_at_every_failed_unmap_preserving_suffix_and_retry() {
    for failure in 1..=OS_MAPPING_RELEASE_PAGES_MAX {
        for after in [false, true] {
            let (mut alpha, sources) = setup(OS_MAPPING_RELEASE_PAGES_MAX);
            let space = alpha.processes.memory_context(2).unwrap().address_space;
            let before = machine(|m| m.unmap_calls);
            machine(|m| {
                if after { m.fail_unmap_after_at = Some(before + failure); }
                else { m.fail_unmap_at = Some(before + failure); }
            });
            assert_eq!(alpha.handle_mapping_release_pages_request(request(sources.len())),
                Ok((failure - 1, OS_RESPONSE_ILLEGAL_OPERATION)));
            assert_eq!(machine(|m| m.unmap_calls), before + failure);
            for (index, &source) in sources.iter().enumerate() {
                let target = DEST + index * PAGE_SIZE;
                assert_eq!(alpha.processes.shared_memory_reservation(2, target, 1).is_some(), index >= failure - 1);
                let allocation = alpha.processes.find_active_physical_allocation_reference(1, source, 1).unwrap();
                assert_eq!(alpha.processes.physical_reference_count(allocation), 1 + usize::from(index >= failure - 1));
                machine(|m| assert_eq!(m.maps.contains_key(&(space, target)),
                    index >= failure - 1 && !(after && index == failure - 1)));
            }
            assert!(alpha.processes.vm_space(2).unwrap().mapping_is_uncertain(DEST + (failure - 1) * PAGE_SIZE));
            machine(|m| { m.fail_unmap_at = None; m.fail_unmap_after_at = None; });
            assert_eq!(alpha.handle_mapping_release_pages_request(request(sources.len())), Ok((sources.len(), 0)));
            finish(&mut alpha, &sources);
        }
    }
}

#[test]
fn release_batch_cannot_split_a_multi_page_shared_reservation() {
    let (mut alpha, sources) = setup(1);
    let (local, peer) = alpha.handle_shared_memory_request(OsRequestEvent {
        identifier: 1, arg0: 2, arg1: 2 * PAGE_SIZE, arg2: 0, arg3: 0,
    }).unwrap();
    let before = machine(|m| (m.maps.clone(), m.live.clone(), m.unmap_calls));
    assert_eq!(alpha.handle_mapping_release_pages_request(OsRequestEvent { arg1: peer, ..request(2) }),
        Ok((0, OS_RESPONSE_INVALID_ARGUMENT)));
    machine(|m| assert_eq!((m.maps.clone(), m.live.clone(), m.unmap_calls), before));
    release(&mut alpha, 2, peer, 2).unwrap();
    release(&mut alpha, 1, local, 2).unwrap();
    finish(&mut alpha, &sources);
}
