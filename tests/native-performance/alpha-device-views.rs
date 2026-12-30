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
fn fork_device_admission_checks_unmapped_child_ownership_before_copying_ram() {
    let (mut alpha, _) = setup();
    alpha.handle_readonly_device_view(request()).unwrap();
    let lo = VIEW - PAGE_SIZE;
    alpha.map_process_initialized_pages_protected(GUEST, Some(lo), 1, None, 3).unwrap();
    alpha.map_process_initialized_pages_protected(CHILD, Some(VIEW), 1, None, 3).unwrap();
    release(&mut alpha, CHILD).unwrap();
    assert!(alpha.processes.physical_ownership_overlaps(CHILD, VIEW, VIEW + PAGE_SIZE));
    let copies = KERNEL.with_borrow(|kernel| kernel.cap_copies);
    assert_eq!(alpha.clone_process_vm_private_cow(GUEST, CHILD), Err(CapabilityError::IllegalOperation));
    let vm = alpha.processes.vm_space(CHILD).unwrap();
    assert!(!vm.has_backed_pages(lo, VIEW + PAGE_SIZE));
    assert!(vm.device_page(VIEW).is_none());
    assert!(alpha.processes.shared_memory_reservation(CHILD, VIEW, 1).is_none());
    assert_eq!(KERNEL.with_borrow(|kernel| kernel.cap_copies), copies);
    assert!(alpha.processes.vm_space(GUEST).unwrap().find_frame(lo).is_some());
    assert!(alpha.processes.physical_ownership_overlaps(CHILD, VIEW, VIEW + PAGE_SIZE));
}

#[test]
fn high_device_view_does_not_search_the_new_childs_private_image() {
    let (mut alpha, source) = setup();
    let pages = 1024;
    let base = VIEW - pages * PAGE_SIZE;
    alpha.handle_readonly_device_view(request()).unwrap();
    alpha.map_process_initialized_pages_protected(GUEST, Some(base), pages, None, 1).unwrap();
    alpha.map_process_initialized_pages_protected(GUEST, Some(VIEW + PAGE_SIZE), 1, None, 1).unwrap();
    alpha.processes.take_physical_page_range_visits();
    alpha.clone_process_vm_private_cow(GUEST, CHILD).unwrap();
    let visits = alpha.processes.take_physical_page_range_visits();
    let vm = alpha.processes.vm_space(CHILD).unwrap();
    assert_eq!(vm.device_page(VIEW).unwrap().canonical, source.canonical);
    for va in [base, VIEW - PAGE_SIZE, VIEW + PAGE_SIZE] {
        assert!(vm.find_frame(va).is_some());
        assert_eq!(vm.permissions(va), 1);
        assert!(vm.device_page(va).is_none());
    }
    // The source walk may visit each RAM record once. No image-sized
    // walk of the child is needed to validate the one device address.
    assert!(visits <= pages + 1, "visited {visits} ownership records");
    release(&mut alpha, CHILD).unwrap();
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

#[test]
fn native_device_lease_is_non_inheritable_and_revoked_by_original_owner() {
    let (mut alpha, original) = setup();
    let peer = CHILD + 1;
    install(&mut alpha, peer, 1, false);
    let lease = |peer, revoke| OsRequestEvent {
        identifier: 1, code: nanami_uapi::os::OS_REQUEST_DEVICE_PAGE_LEASE,
        arg0: peer, arg1: SOURCE, arg2: revoke,
        arg3: nanami_uapi::os::OS_DEVICE_PAGE_LEASE_VERSION,
    };
    assert!(alpha.handle_device_page_lease(lease(GUEST, 0)).is_err());
    let (address, bytes) = alpha.handle_device_page_lease(lease(peer, 0)).unwrap();
    assert_eq!(bytes, PAGE_SIZE);
    let vm = alpha.processes.vm_space(peer).unwrap();
    let alias = vm.device_page(address).unwrap();
    assert_eq!((alias.maximum, alias.cache, alias.canonical, alias.view),
        (3, original.cache, original.canonical, true));
    assert_eq!(vm.permissions(address), 3);
    assert!(!vm.device_permissions_allowed(address, address + PAGE_SIZE, 7));
    assert!(alpha.clone_device_view(peer, address, CHILD, VIEW, alias, 3).is_err());
    let mut forward = lease(1, 0);
    forward.identifier = peer;
    forward.arg1 = address;
    assert!(alpha.handle_device_page_lease(forward).is_err());
    assert_eq!(alpha.handle_device_page_lease(lease(peer, address)), Ok((address, PAGE_SIZE)));
    assert!(alpha.processes.vm_space(peer).unwrap().device_page(address).is_none());
    assert_eq!(alpha.processes.vm_space(1).unwrap().device_page(SOURCE), Some(original));
}

#[test]
fn absence_proof_conservatively_tracks_the_canonical_loan() {
    let (mut alpha, _) = setup();
    let peer = CHILD + 1;
    let query = |address, check| OsRequestEvent {
        identifier: 1, code: nanami_uapi::os::OS_REQUEST_DEVICE_PAGE_LEASE,
        arg0: peer, arg1: SOURCE, arg2: address,
        arg3: if check { nanami_uapi::os::OS_DEVICE_PAGE_LEASE_ABSENT }
            else { nanami_uapi::os::OS_DEVICE_PAGE_LEASE_VERSION },
    };
    assert!(alpha.handle_device_page_lease(query(0, false)).is_err());
    assert_eq!(alpha.handle_device_page_lease(query(0, true)), Ok((0, PAGE_SIZE)));
    assert_eq!(alpha.handle_device_page_lease(query(VIEW, false)), Ok((VIEW, PAGE_SIZE)));
    install(&mut alpha, peer, 1, false);
    let (a, _) = alpha.handle_device_page_lease(query(0, false)).unwrap();
    let (b, _) = alpha.handle_device_page_lease(query(0, false)).unwrap();
    assert!(alpha.handle_device_page_lease(query(a, true)).is_err());
    assert!(alpha.handle_device_page_lease(query(0, true)).is_err());
    alpha.handle_device_page_lease(query(a, false)).unwrap();
    assert!(alpha.handle_device_page_lease(query(0, true)).is_err());
    alpha.handle_device_page_lease(query(b, false)).unwrap();
    assert_eq!(alpha.handle_device_page_lease(query(0, true)), Ok((0, PAGE_SIZE)));
}

#[test]
fn supervised_device_window_remains_pinned_until_the_last_sealed_fork_releases() {
    let (mut alpha, original) = setup();
    let peer = CHILD + 1;
    let app = peer + 1;
    let fork = app + 1;
    install(&mut alpha, peer, 1, false);
    install(&mut alpha, app, peer, true);
    install(&mut alpha, fork, peer, true);
    let grant = || OsRequestEvent {
        identifier: 1, code: nanami_uapi::os::OS_REQUEST_DEVICE_PAGE_LEASE,
        arg0: peer, arg1: SOURCE, arg2: 0,
        arg3: nanami_uapi::os::OS_DEVICE_PAGE_LEASE_SUPERVISED,
    };
    let (local, _) = alpha.handle_device_page_lease(grant()).unwrap();
    let revoke = || OsRequestEvent { arg2: local, ..grant() };
    let absent = || OsRequestEvent { arg3: nanami_uapi::os::OS_DEVICE_PAGE_LEASE_ABSENT, ..grant() };
    let share = OsRequestEvent { identifier: peer, code: 0, arg0: app, arg1: local,
        arg2: PAGE_SIZE, arg3: VIEW };
    assert!(alpha.share_render_device_page(OsRequestEvent {arg0: CHILD, ..share}).is_err());
    assert_eq!(alpha.share_render_device_page(share), Ok((local, VIEW)));
    let vm = alpha.processes.vm_space(app).unwrap();
    let page = vm.device_page(VIEW).unwrap();
    assert_eq!((page.canonical, page.maximum, page.cache), (original.canonical, 3, original.cache));
    assert!(alpha.clone_device_view(app, VIEW, CHILD, VIEW, page, 3).is_err());
    alpha.clone_device_view(app, VIEW, fork, VIEW, page, 3).unwrap();
    assert!(alpha.handle_device_page_lease(revoke()).is_err());
    // A supervisor dropping its own view never releases a descendant.
    for (pid, va) in [(peer, local), (app, VIEW), (fork, VIEW)] {
        assert!(alpha.handle_device_page_lease(absent()).is_err());
        assert!(alpha.handle_device_page_lease(revoke()).is_err());
        let entry = alpha.processes.memory_entry(pid).unwrap();
        let res = alpha.processes.shared_memory_reservation(pid, va, 1).unwrap();
        alpha.release_device_view(entry, res).unwrap();
    }
    assert_eq!(alpha.handle_device_page_lease(revoke()), Ok((local, PAGE_SIZE)));
    assert_eq!(alpha.handle_device_page_lease(absent()), Ok((0, PAGE_SIZE)));
    let (next, _) = alpha.handle_device_page_lease(grant()).unwrap();
    alpha.handle_device_page_lease(OsRequestEvent {arg2: next, ..grant()}).unwrap();
}

#[test]
fn supervised_render_reuses_only_acknowledged_unmapped_pool_pages() {
    let (mut alpha, _) = setup();
    let peer = CHILD + 1;
    let app = peer + 1;
    install(&mut alpha, peer, 1, false);
    install(&mut alpha, app, peer, true);
    let grant = OsRequestEvent {
        identifier: 1, code: nanami_uapi::os::OS_REQUEST_DEVICE_PAGE_LEASE,
        arg0: peer, arg1: SOURCE, arg2: 0,
        arg3: nanami_uapi::os::OS_DEVICE_PAGE_LEASE_SUPERVISED,
    };
    let (local, _) = alpha.handle_device_page_lease(grant).unwrap();
    let share = || OsRequestEvent { identifier: peer, code: 0, arg0: app, arg1: local,
        arg2: PAGE_SIZE, arg3: VIEW };
    alpha.map_process_initialized_pages_protected(app, Some(VIEW), 1, None, 3).unwrap();
    let before = KERNEL.with_borrow(|kernel| kernel.cap_copies);
    assert_eq!(alpha.share_render_device_page(share()), Err(CapabilityError::IllegalOperation));
    alpha.handle_mapping_release_request(OsRequestEvent { identifier: peer, code: 0,
        arg0: VIEW, arg1: PAGE_SIZE, arg2: app, arg3: 0 }).unwrap();
    assert!(alpha.processes.physical_ownership_overlaps(app, VIEW, VIEW + PAGE_SIZE));
    alpha.memory.fail_free = true;
    assert_eq!(alpha.share_render_device_page(share()), Err(CapabilityError::Fatal));
    assert!(alpha.processes.physical_ownership_overlaps(app, VIEW, VIEW + PAGE_SIZE));
    assert_eq!(KERNEL.with_borrow(|kernel| kernel.cap_copies), before);
    alpha.memory.fail_free = false;
    for _ in 0..2 {
        let frame = alpha.memory.allocate_physical_any(PAGE_SIZE).unwrap();
        let (_, _, slot) = alpha.processes.reserve_private_replacement_slot(app, PROCESS_FRAME_TOTAL_PAGES).unwrap();
        alpha.processes.register_pool_aliases(app, VIEW, slot, core::iter::once(frame)).unwrap();
        alpha.processes.defer_active_physical_allocation(app, VIEW, 1).unwrap();
    }
    assert_eq!(alpha.processes.deferred_physical_allocations_for_pid(app)
        .filter(|entry| entry.base_va == VIEW).count(), 3);
    assert_eq!(alpha.share_render_device_page(share()), Ok((local, VIEW)));
    assert!(!alpha.processes.physical_ownership_overlaps(app, VIEW, VIEW + PAGE_SIZE));
    assert_eq!(alpha.memory.freed_pages, 3);
    assert_eq!(KERNEL.with_borrow(|kernel| kernel.cap_copies), before + 1);
    assert_eq!(alpha.share_render_device_page(share()), Err(CapabilityError::IllegalOperation));

    // A single unconfirmed deferral under a newer munmap blocks reuse.
    let va = VIEW + PAGE_SIZE;
    let frame = alpha.memory.allocate_physical_any(PAGE_SIZE).unwrap();
    let (_, _, slot) = alpha.processes.reserve_private_replacement_slot(app, PROCESS_FRAME_TOTAL_PAGES).unwrap();
    alpha.processes.defer_physical_allocation_for_pid(app, nanami_core::process::ProcessPhysicalAllocation {
        base_va: va, base_page: frame, page_count: 1, start_slot: slot, owns_frame_cap: false,
    });
    let other = alpha.memory.allocate_physical_any(PAGE_SIZE).unwrap();
    let (_, _, slot) = alpha.processes.reserve_private_replacement_slot(app, PROCESS_FRAME_TOTAL_PAGES).unwrap();
    alpha.processes.register_pool_aliases(app, va, slot, core::iter::once(other)).unwrap();
    alpha.processes.defer_active_physical_allocation(app, va, 1).unwrap();
    assert_eq!(alpha.share_render_device_page(OsRequestEvent { arg3: va, ..share() }),
        Err(CapabilityError::IllegalOperation));
    assert_eq!(alpha.memory.freed_pages, 4);
    assert_eq!(alpha.processes.deferred_physical_allocations_for_pid(app)
        .find(|entry| entry.base_va == va).unwrap().base_page, frame);
    assert_eq!(KERNEL.with_borrow(|kernel| kernel.cap_copies), before + 1);
}

fn device_run(count: usize) -> (Alpha, OsRequestEvent) {
    let (mut alpha, page) = setup();
    let peer = CHILD + 1;
    install(&mut alpha, peer, 1, false);
    let entry = alpha.processes.memory_entry(1).unwrap();
    for i in 1..count {
        let va = SOURCE + i * PAGE_SIZE;
        let (_, _, slot) = alpha.processes.reserve_process_heap_at(1, va, 1,
            PAGE_SIZE, PROCESS_FRAME_TOTAL_PAGES).unwrap();
        let next = DevicePage { frame: process_frame_descriptor(entry.root_node, slot),
            canonical: page.canonical + i, ..page };
        let vm = alpha.processes.vm_space_mut(1).unwrap();
        vm.record_device_page(va, next).unwrap();
        vm.confirm_unmapped(va);
        alpha.map_device_page(1, entry.address_space, va, 7).unwrap();
    }
    let request = OsRequestEvent {
        identifier: 1, code: nanami_uapi::os::OS_REQUEST_DEVICE_PAGE_LEASES,
        arg0: peer, arg1: SOURCE, arg2: 0,
        arg3: nanami_uapi::os::OS_DEVICE_PAGE_LEASES_SUPERVISED | count,
    };
    (alpha, request)
}

#[test]
fn consecutive_grants_reuse_only_confirmed_ram_holes_and_stop_at_new_backing() {
    use nanami_uapi::os::*;
    let count = OS_DEVICE_PAGE_LEASES_MAX;
    let (mut alpha, grant) = device_run(count);
    let peer = grant.arg0;
    let first = alpha.processes.next_device_view_address(peer).unwrap();
    alpha.processes.register_pool_page_run(peer, 0x800000, 2048, 8192, 1024).unwrap();
    alpha.processes.register_physical_allocation(peer, 0xd00000, 4096, 16384, 2).unwrap();
    alpha.processes.take_physical_page_range_visits();
    assert_eq!(alpha.handle_device_page_leases(grant), Ok((first, count, Ok(()))));
    // The first probe activates the index after 1,024 rows. The two-page
    // extent and every further grant are covered without a list walk.
    assert_eq!(alpha.processes.take_physical_page_range_visits(), 1024);
    let revoke = OsRequestEvent { arg2: first, ..grant };
    assert_eq!(alpha.handle_device_page_leases(revoke), Ok((first, count, Ok(()))));

    // A deferred RAM alias has no PTE, yet it still owns the destination.
    let prefix = count / 2;
    let occupied = first + prefix * PAGE_SIZE;
    alpha.processes.register_physical_allocation(peer, occupied, 5000, 32768, 1).unwrap();
    alpha.processes.defer_active_physical_allocation(peer, occupied, 1).unwrap();
    assert_eq!(alpha.handle_device_page_leases(grant),
        Ok((first, prefix, Err(CapabilityError::IllegalOperation))));
    let vm = alpha.processes.vm_space(peer).unwrap();
    assert!(vm.device_page(occupied - PAGE_SIZE).is_some());
    assert!(vm.device_page(occupied).is_none());
    assert!(alpha.processes.physical_ownership_overlaps(peer, occupied, occupied + PAGE_SIZE));
    assert_eq!(alpha.processes.take_physical_page_range_visits(), 0);
    assert_eq!(alpha.handle_device_page_leases(OsRequestEvent {
        arg3: OS_DEVICE_PAGE_LEASES_SUPERVISED | prefix, ..revoke
    }), Ok((first, prefix, Ok(()))));
}

#[test]
fn lease_run_query_and_invalid_ranges_do_not_install_or_remove_pages() {
    use nanami_uapi::os::*;
    let (mut alpha, grant) = device_run(OS_DEVICE_PAGE_LEASES_MAX);
    let query = OsRequestEvent { arg0: 0, arg1: 0, arg2: 0, arg3: 0, ..grant };
    assert_eq!(alpha.handle_device_page_leases(query),
        Ok((OS_DEVICE_PAGE_LEASES_MAGIC, OS_DEVICE_PAGE_LEASES_VERSION, Ok(()))));
    let first = alpha.processes.next_device_view_address(grant.arg0).unwrap();
    for invalid in [
        OsRequestEvent { identifier: 0, ..query },
        OsRequestEvent { arg3: 0, ..grant },
        OsRequestEvent { arg3: OS_DEVICE_PAGE_LEASES_MAX + 1, ..grant },
        OsRequestEvent { arg3: (1 << 17) | 2, ..grant },
        OsRequestEvent { arg1: 0, arg2: first, ..grant },
        OsRequestEvent { arg1: usize::MAX - PAGE_SIZE + 1, ..grant },
        OsRequestEvent { arg2: usize::MAX - PAGE_SIZE + 1, ..grant },
        OsRequestEvent { arg2: first + 1, ..grant },
    ] {
        assert!(alpha.handle_device_page_leases(invalid).is_err());
    }
    assert_eq!(alpha.processes.next_device_view_address(grant.arg0), Some(first));
    assert_eq!(alpha.handle_device_page_leases(grant),
        Ok((first, OS_DEVICE_PAGE_LEASES_MAX, Ok(()))));
    let revoke = OsRequestEvent { arg2: first, ..grant };
    assert_eq!(alpha.handle_device_page_leases(revoke),
        Ok((first, OS_DEVICE_PAGE_LEASES_MAX, Ok(()))));
    assert_eq!(alpha.processes.next_device_view_address(grant.arg0), Some(first));
}

#[test]
fn device_run_stops_before_a_hole_and_reports_only_completed_grants() {
    let (mut alpha, grant) = device_run(5);
    let group = OsRequestEvent { arg3: 3, ..grant };
    let (first, count, status) = alpha.handle_device_page_leases(group).unwrap();
    assert_eq!((count, status), (3, Ok(())));
    let hole = first + PAGE_SIZE;
    alpha.handle_device_page_lease(OsRequestEvent { arg1: SOURCE + PAGE_SIZE, arg2: hole,
        arg3: nanami_uapi::os::OS_DEVICE_PAGE_LEASE_VERSION, ..grant }).unwrap();
    let more = OsRequestEvent { arg1: SOURCE + 3 * PAGE_SIZE, arg3: 2, ..grant };
    assert_eq!(alpha.handle_device_page_leases(more), Ok((hole, 1, Ok(()))));
    let vm = alpha.processes.vm_space(grant.arg0).unwrap();
    assert_eq!(vm.device_page(hole).unwrap().canonical, 0x123456 + 3);
    assert_eq!(vm.device_page(hole + PAGE_SIZE).unwrap().canonical, 0x123456 + 2);

    let tail = first + 3 * PAGE_SIZE;
    let missing = OsRequestEvent { arg1: SOURCE + 4 * PAGE_SIZE, ..more };
    assert_eq!(alpha.handle_device_page_leases(missing),
        Ok((tail, 1, Err(CapabilityError::PermissionDenied))));
    assert_eq!(alpha.processes.next_device_view_address(grant.arg0), Some(tail + PAGE_SIZE));
}

#[test]
fn supervised_device_run_revokes_only_the_suffix_above_a_live_alias() {
    let (mut alpha, grant) = device_run(4);
    let peer = grant.arg0;
    let app = peer + 1;
    install(&mut alpha, app, peer, true);
    let (first, count, status) = alpha.handle_device_page_leases(grant).unwrap();
    assert_eq!((count, status), (4, Ok(())));
    let share = OsRequestEvent { identifier: peer, code: 0, arg0: app,
        arg1: first + PAGE_SIZE, arg2: PAGE_SIZE, arg3: VIEW };
    alpha.share_render_device_page(share).unwrap();
    let revoke = OsRequestEvent { arg2: first, ..grant };
    assert_eq!(alpha.handle_device_page_leases(revoke),
        Ok((first, 2, Err(CapabilityError::IllegalOperation))));
    let vm = alpha.processes.vm_space(peer).unwrap();
    for i in 0..4 {
        assert_eq!(vm.device_page(first + i * PAGE_SIZE).is_some(), i < 2);
    }
    let entry = alpha.processes.memory_entry(app).unwrap();
    let res = alpha.processes.shared_memory_reservation(app, VIEW, 1).unwrap();
    alpha.release_device_view(entry, res).unwrap();
    assert_eq!(alpha.handle_device_page_leases(OsRequestEvent {
        arg3: nanami_uapi::os::OS_DEVICE_PAGE_LEASES_SUPERVISED | 2, ..revoke
    }), Ok((first, 2, Ok(()))));
}
