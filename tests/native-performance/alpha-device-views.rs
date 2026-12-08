//! Real userland admission, map/protect/clone/release; only Kernel calls modeled.
use super::*;
use vm_space::DevicePage;
use capability_call::address_space::Attribute;
const SOURCE: usize = 0x500000;
const VIEW: usize = 0x700000;
const GUEST: usize = 77;
const CHILD: usize = 78;

fn install(alpha: &mut Alpha, pid: usize, reaper: usize, sealed: bool) {
    alpha.processes.install_process(pid, reaper, 200 + pid, 100 + pid, 11 + pid,
        21 + pid, 0, pid, 0, 0, 0x100000, 0x1000000).unwrap();
    alpha.processes.ensure_vm_space_for_pid(pid).unwrap();
    if sealed { alpha.processes.seal_capabilities(pid).unwrap(); }
}
fn setup() -> (Alpha, DevicePage) {
    let mut alpha = Alpha::new();
    install(&mut alpha, GUEST, 1, true);
    install(&mut alpha, CHILD, 1, true);
    let entry = alpha.processes.memory_entry(1).unwrap();
    let (_, _, slot) = alpha.processes.reserve_process_heap_at(1, SOURCE, 1,
        PAGE_SIZE, PROCESS_FRAME_TOTAL_PAGES).unwrap();
    let page = DevicePage { frame: process_frame_descriptor(entry.root_node, slot),
        canonical: 0x123456, cache: Attribute::UNCACHED.bits(), maximum: 7, view: false };
    let vm = alpha.processes.vm_space_mut(1).unwrap();
    vm.record_device_page(SOURCE, page).unwrap();
    vm.confirm_unmapped(SOURCE);
    alpha.map_device_page(1, entry.address_space, SOURCE, 7).unwrap();
    (alpha, page)
}
fn request() -> OsRequestEvent {
    OsRequestEvent { identifier: 1, code: nanami_uapi::os::OS_REQUEST_READONLY_DEVICE_VIEW,
        arg0: GUEST, arg1: SOURCE, arg2: VIEW, arg3: 0 }
}
fn protect(alpha: &mut Alpha, permissions: usize) -> Result<(), CapabilityError> {
    alpha.handle_mapping_protect_request(OsRequestEvent { identifier: 1, code: 0,
        arg0: GUEST, arg1: VIEW, arg2: PAGE_SIZE, arg3: permissions })
}
fn release(alpha: &mut Alpha, pid: usize) -> Result<(), CapabilityError> {
    alpha.handle_mapping_release_request(OsRequestEvent { identifier: 1, code: 0,
        arg0: VIEW, arg1: PAGE_SIZE, arg2: pid, arg3: 0 })
}

#[test]
fn readonly_device_view_maps_canonical_cap_without_ram_allocation_and_releases() {
    let (mut alpha, source) = setup();
    let allocations = alpha.memory.allocation_requests.clone();
    assert_eq!(alpha.handle_readonly_device_view(request()), Ok((VIEW, PAGE_SIZE)));
    let page = alpha.processes.vm_space(GUEST).unwrap().device_page(VIEW).unwrap();
    assert_eq!((page.maximum, page.cache, page.canonical, page.view), (1, source.cache, source.canonical, true));
    assert_ne!(page.frame, source.frame);
    let entry = alpha.processes.memory_entry(GUEST).unwrap();
    KERNEL.with_borrow(|kernel| {
        assert_eq!(kernel.ptes[&(entry.address_space, VIEW)], (page.frame, source.cache | 1));
        assert_eq!(kernel.cap_copy_operations.last().unwrap().2, source.canonical);
    });
    assert!(!alpha.processes.physical_ownership_overlaps(GUEST, VIEW, VIEW + PAGE_SIZE));
    assert_eq!(alpha.memory.allocation_requests, allocations);
    let reservation = alpha.processes.shared_memory_reservation(GUEST, VIEW, 1).unwrap();
    assert!(reservation.is_device());
    assert_eq!(alpha.processes.canonicalize_shared_memory(GUEST, reservation), Err(CapabilityError::PermissionDenied));
    let freed = alpha.memory.freed_pages;
    release(&mut alpha, GUEST).unwrap();
    assert_eq!(alpha.memory.freed_pages, freed);
    assert_eq!(alpha.processes.vm_space(GUEST).unwrap().device_page(VIEW), None);
    assert!(alpha.processes.shared_memory_reservation(GUEST, VIEW, 1).is_none());
    KERNEL.with_borrow(|kernel| assert!(!kernel.ptes.contains_key(&(entry.address_space, VIEW))));
    assert_eq!(alpha.processes.vm_space(1).unwrap().device_page(SOURCE), Some(source));
    assert_eq!(alpha.handle_readonly_device_view(request()), Ok((VIEW, PAGE_SIZE)));
}

#[test]
fn device_maximum_and_uncached_class_survive_none_restore_and_failed_protection() {
    let (mut alpha, source) = setup();
    alpha.handle_readonly_device_view(request()).unwrap();
    let before = KERNEL.with_borrow(|kernel| (kernel.map_attempts, kernel.unmaps));
    let invalidations = alpha.rollbacks;
    for rights in [2, 3, 4, 5, 7] {
        assert_eq!(protect(&mut alpha, rights), Err(CapabilityError::PermissionDenied));
    }
    assert_eq!(KERNEL.with_borrow(|kernel| (kernel.map_attempts, kernel.unmaps)), before);
    assert_eq!(alpha.rollbacks, invalidations);
    protect(&mut alpha, 0).unwrap();
    let vm = alpha.processes.vm_space(GUEST).unwrap();
    assert_eq!(vm.permissions(VIEW), 0);
    assert_eq!(vm.device_page(VIEW).unwrap().cache, source.cache);
    protect(&mut alpha, 1).unwrap();
    let entry = alpha.processes.memory_entry(GUEST).unwrap();
    KERNEL.with_borrow(|kernel| assert_eq!(kernel.ptes[&(entry.address_space, VIEW)].1, source.cache | 1));
    protect(&mut alpha, 0).unwrap();
    KERNEL.with_borrow_mut(|kernel| kernel.fail_map_once = Some((kernel.map_attempts + 1, true)));
    assert_eq!(protect(&mut alpha, 1), Err(CapabilityError::Fatal));
    assert_eq!(alpha.processes.vm_space(GUEST).unwrap().permissions(VIEW), 0);
    assert_eq!(alpha.processes.vm_space(GUEST).unwrap().device_page(VIEW).unwrap().maximum, 1);
    protect(&mut alpha, 1).unwrap();
    KERNEL.with_borrow(|kernel| assert_eq!(kernel.ptes[&(entry.address_space, VIEW)].1, source.cache | 1));
}

#[test]
fn device_range_upgrade_is_rejected_before_an_earlier_ram_page_changes() {
    let (mut alpha, _) = setup();
    alpha.handle_readonly_device_view(request()).unwrap();
    alpha.map_process_initialized_pages_protected(GUEST, Some(VIEW - PAGE_SIZE), 1, None, 1).unwrap();
    let before = KERNEL.with_borrow(|kernel| (kernel.map_attempts, kernel.unmaps));
    assert_eq!(alpha.handle_mapping_protect_request(OsRequestEvent { identifier: 1, code: 0,
        arg0: GUEST, arg1: VIEW - PAGE_SIZE, arg2: 2 * PAGE_SIZE, arg3: 3 }),
        Err(CapabilityError::PermissionDenied));
    assert_eq!(KERNEL.with_borrow(|kernel| (kernel.map_attempts, kernel.unmaps)), before);
    assert_eq!(alpha.processes.vm_space(GUEST).unwrap().permissions(VIEW - PAGE_SIZE), 1);
}

#[test]
fn readonly_device_view_rejects_forged_ram_sources_bad_authority_and_live_destinations() {
    for variant in 0..10 {
        let (mut alpha, _) = setup();
        let mut query = request();
        match variant {
            0 => query.identifier = 0,
            1 => query.identifier = GUEST,
            2 => query.arg1 += 1,
            3 => query.arg2 += 1,
            4 => query.arg3 = 1,
            5 => query.arg0 = 2, // foreign native task, not a supervised guest
            6 => { alpha.processes.vm_space_mut(1).unwrap().confirm_unmapped(SOURCE); }
            7 => { alpha.processes.vm_space_mut(1).unwrap().mark_mapping_uncertain(SOURCE); }
            8 => { let ram = alpha.source(PAGE_SIZE); query.arg1 = ram.address; }
            _ => { alpha.map_process_initialized_pages_protected(GUEST, Some(VIEW), 1, None, 3).unwrap(); }
        }
        let copies = KERNEL.with_borrow(|kernel| kernel.cap_copies);
        assert!(alpha.handle_readonly_device_view(query).is_err(), "variant={variant}");
        assert_eq!(KERNEL.with_borrow(|kernel| kernel.cap_copies), copies);
        assert!(alpha.processes.shared_memory_reservation(GUEST, VIEW, 1).is_none());
    }
}

#[test]
fn deferred_ram_ownership_blocks_device_admission_even_without_a_frame_record() {
    let (mut alpha, _) = setup();
    alpha.map_process_initialized_pages_protected(GUEST, Some(VIEW), 1, None, 3).unwrap();
    release(&mut alpha, GUEST).unwrap();
    let vm = alpha.processes.vm_space(GUEST).unwrap();
    assert_eq!(vm.find_frame(VIEW), None);
    assert!(!vm.has_backed_pages(VIEW, VIEW + PAGE_SIZE));
    assert!(alpha.processes.physical_ownership_overlaps(GUEST, VIEW, VIEW + PAGE_SIZE));
    let before = KERNEL.with_borrow(|kernel| kernel.cap_copies);
    assert_eq!(alpha.handle_readonly_device_view(request()), Err(CapabilityError::IllegalOperation));
    assert_eq!(KERNEL.with_borrow(|kernel| kernel.cap_copies), before);
    assert!(alpha.processes.shared_memory_reservation(GUEST, VIEW, 1).is_none());
}

#[test]
fn device_view_cap_copy_and_map_failures_retain_owned_metadata_without_ram_reuse() {
    for kind in 0..5 {
        let (mut alpha, _) = setup();
        match kind {
            0 | 1 => KERNEL.with_borrow_mut(|kernel| kernel.fail_cap_copy = Some((kernel.cap_copies, kind == 1))),
            2 | 3 => KERNEL.with_borrow_mut(|kernel| kernel.fail_map_once = Some((kernel.map_attempts + 1, kind == 3))),
            _ => alpha.memory.fail_table_va = Some(VIEW),
        }
        let freed = alpha.memory.freed_pages;
        assert_eq!(alpha.handle_readonly_device_view(request()), Err(CapabilityError::Fatal));
        let reservation = alpha.processes.shared_memory_reservation(GUEST, VIEW, 1).unwrap();
        assert!(reservation.is_device());
        let vm = alpha.processes.vm_space(GUEST).unwrap();
        assert!(vm.device_page(VIEW).is_some());
        assert_eq!(vm.permissions(VIEW), 0);
        assert!(!vm.frame_mapping_allowed(VIEW, 0x9999, 7));
        assert_eq!(vm.mapping_is_uncertain(VIEW), matches!(kind, 2 | 3));
        let copies = KERNEL.with_borrow(|kernel| kernel.cap_copies);
        assert_eq!(alpha.handle_readonly_device_view(request()), Err(CapabilityError::IllegalOperation));
        assert_eq!(KERNEL.with_borrow(|kernel| kernel.cap_copies), copies);
        assert_eq!(alpha.memory.freed_pages, freed);
        // Cap-copy uncertainty has no cap-existence proof; leave it for reap.
        if kind >= 2 {
            release(&mut alpha, GUEST).unwrap();
            assert!(alpha.processes.shared_memory_reservation(GUEST, VIEW, 1).is_none());
            assert_eq!(alpha.memory.freed_pages, freed);
        }
    }
}

#[test]
fn device_release_requires_both_unmap_and_cap_removal_acknowledgements() {
    for failure in 0..4 {
        let (mut alpha, _) = setup();
        alpha.handle_readonly_device_view(request()).unwrap();
        KERNEL.with_borrow_mut(|kernel| match failure {
            0 => kernel.fail_unmap = Some(UnmapFailure::Before),
            1 => kernel.fail_unmap = Some(UnmapFailure::After),
            2 => kernel.fail_cap_remove = Some(false),
            _ => kernel.fail_cap_remove = Some(true),
        });
        assert_eq!(release(&mut alpha, GUEST), Err(CapabilityError::Fatal));
        assert!(alpha.processes.shared_memory_reservation(GUEST, VIEW, 1).is_some());
        assert!(alpha.processes.vm_space(GUEST).unwrap().device_page(VIEW).is_some());
        assert_eq!(alpha.processes.vm_space(GUEST).unwrap().mapping_is_uncertain(VIEW), failure < 2);
        assert_eq!(alpha.memory.freed_pages, 0);
    }
}

#[test]
fn eager_and_cow_fork_alias_device_caps_instead_of_copying_device_bytes() {
    for cow in [false, true] {
        for none in [false, true] {
            let (mut alpha, source) = setup();
            alpha.handle_readonly_device_view(request()).unwrap();
            alpha.map_process_initialized_pages_protected(GUEST, Some(VIEW + PAGE_SIZE), 1, None, 1).unwrap();
            if none { protect(&mut alpha, 0).unwrap(); }
            if cow { alpha.clone_process_vm_private_cow(GUEST, CHILD).unwrap(); }
            else { alpha.clone_process_vm(GUEST, CHILD).unwrap(); }
            let vm = alpha.processes.vm_space(CHILD).unwrap();
            let child = vm.device_page(VIEW).unwrap();
            assert_eq!((child.canonical, child.maximum, child.cache), (source.canonical, 1, source.cache));
            assert_eq!(vm.permissions(VIEW), if none { 0 } else { 1 });
            assert!(!alpha.processes.physical_ownership_overlaps(CHILD, VIEW, VIEW + PAGE_SIZE));
            assert_ne!(child.frame, alpha.processes.vm_space(GUEST).unwrap().device_page(VIEW).unwrap().frame);
            assert_eq!(KERNEL.with_borrow(|kernel| kernel.cap_copy_operations.last().unwrap().2), source.canonical);
            release(&mut alpha, GUEST).unwrap();
            let child_space = alpha.processes.memory_entry(CHILD).unwrap().address_space;
            KERNEL.with_borrow(|kernel| {
                assert_eq!(kernel.ptes.get(&(child_space, VIEW)).copied(),
                    if none { None } else { Some((child.frame, source.cache | 1)) });
            });
            release(&mut alpha, CHILD).unwrap();
        }
    }
}

#[test]
fn device_query_is_effect_free_and_exec_discards_only_retired_vm_metadata() {
    let (mut alpha, _) = setup();
    let query = OsRequestEvent { identifier: 1, code: 0, arg0: 0, arg1: 0, arg2: 0, arg3: 0 };
    let before = KERNEL.with_borrow(|kernel| (kernel.cap_copies, kernel.map_attempts));
    assert_eq!(alpha.handle_readonly_device_view(query), Ok((nanami_uapi::os::OS_READONLY_DEVICE_VIEW_MAGIC,
        nanami_uapi::os::OS_READONLY_DEVICE_VIEW_VERSION)));
    assert_eq!(KERNEL.with_borrow(|kernel| (kernel.cap_copies, kernel.map_attempts)), before);
    alpha.handle_readonly_device_view(request()).unwrap();
    let entry = alpha.processes.memory_entry(GUEST).unwrap();
    // Model the exec caller's required old-address-space retirement first.
    KERNEL.with_borrow_mut(|kernel| kernel.ptes.retain(|&(space, _), _| space != entry.address_space));
    assert!(alpha.processes.reset_runtime_memory_for_exec(GUEST, 0, 0x100000, 0x1000000).unwrap().is_empty());
    assert!(!alpha.processes.vm_space(GUEST).unwrap().has_device_pages(0, usize::MAX));
    assert!(alpha.processes.shared_memory_reservation(GUEST, VIEW, 1).is_none());
    assert!(alpha.processes.vm_space(1).unwrap().device_page(SOURCE).is_some());
}
