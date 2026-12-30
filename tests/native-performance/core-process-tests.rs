#![allow(dead_code)]
extern crate alloc;
extern crate self as nun;

thread_local! {
    static PROTECT_ALLOCATIONS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    static FAIL_LOOKUP_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static COUNT_LAYOUT: std::cell::Cell<Option<(usize, usize)>> = const { std::cell::Cell::new(None) };
}
struct CountedAllocator;
fn allocation_fails(bytes: usize) -> bool {
    FAIL_LOOKUP_BYTES.try_with(|fail| {
        if bytes != 0 && fail.get() == bytes {
            fail.set(0);
            true
        } else {
            false
        }
    }).unwrap_or(false)
}
fn count_allocation(bytes: usize) {
    let _=PROTECT_ALLOCATIONS.try_with(|count| {
        if let Some(n)=count.get() {count.set(Some(n+1));}
    });
    let _ = COUNT_LAYOUT.try_with(|count| {
        if let Some((wanted, total)) = count.get() {
            if bytes == wanted { count.set(Some((wanted, total + 1))); }
        }
    });
}
unsafe impl std::alloc::GlobalAlloc for CountedAllocator {
    unsafe fn alloc(&self,layout:std::alloc::Layout)->*mut u8 {
        if allocation_fails(layout.size()) { return core::ptr::null_mut(); }
        let result=std::alloc::GlobalAlloc::alloc(&std::alloc::System,layout);
        if !result.is_null() {count_allocation(layout.size());} result
    }
    unsafe fn realloc(&self,pointer:*mut u8,layout:std::alloc::Layout,bytes:usize)->*mut u8 {
        if allocation_fails(bytes) { return core::ptr::null_mut(); }
        let result=std::alloc::GlobalAlloc::realloc(&std::alloc::System,pointer,layout,bytes);
        if !result.is_null() {count_allocation(bytes);} result
    }
    unsafe fn dealloc(&self,pointer:*mut u8,layout:std::alloc::Layout) {
        std::alloc::GlobalAlloc::dealloc(&std::alloc::System,pointer,layout);
    }
}
#[global_allocator]
static ALLOCATOR:CountedAllocator=CountedAllocator;

pub type Word = usize;
pub type CapabilityDescriptor = usize;
pub mod capability_call {
    pub use a9n_abi::capability_call::{ipc_port, process_control_block};
    pub mod address_space {
        pub use a9n_abi::capability_call::address_space::Attribute;
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityError {
    IllegalOperation,
    InvalidArgument,
    PermissionDenied,
    Fatal,
}
#[macro_export]
macro_rules! info {
    ($($args:tt)*) => {};
}
#[macro_export]
macro_rules! error {
    ($($args:tt)*) => {};
}

#[path = "../../nanami/src/nanami_utils/avl.rs"]
pub mod avl;
#[path = "../../nanami/src/nanami_utils/static_avl.rs"]
pub mod static_avl;
pub mod nanami_utils {
    pub use crate::{avl, static_avl};
}
#[path = "../../nanami/src/nanami_core/vm_space.rs"]
pub mod vm_space;
pub mod nanami_core {
    pub use crate::vm_space;
    pub mod elf_loader {
        #[derive(Clone, Copy)]
        pub struct ElfImage;
    }
    pub mod process {
        include!(env!("NANAMI_PROCESS_SOURCE"));

        #[test]
        fn process_ids_stop_before_session_badges_without_leaking_a_root_slot() {
            let mut manager = crate::manager();
            let tag = nanami_uapi::service::SESSION_IDENTIFIER_BIT;
            manager.next_pid = tag - 0x6001;
            let (pid, slot) = manager.alloc_process_slot().unwrap();
            assert_eq!(pid, tag - 0x6001);
            manager.release_process_slot_reservation(slot);
            let before = manager.used_root_slots.clone();
            for _ in 0..2 {
                assert_eq!(manager.alloc_process_slot(), Err(CapabilityError::InvalidArgument));
                assert_eq!(manager.used_root_slots, before);
            }
        }
    }
}
use nanami_core::process::ProcessManager;
use vm_space::VmTracker;

#[path = "shared-memory-reservations.rs"]
mod shared_memory_reservations;

#[path = "allocation-index.rs"]
mod allocation_index;

#[path = "alpha-mapping-release.rs"]
mod mapping_release_tests;
#[path = "alpha-mapping-protection.rs"]
mod mapping_protection_tests;

#[path = "alpha-checked-memory.rs"]
mod checked_memory_tests;
#[path = "alpha-memory-clone.rs"]
mod memory_clone_tests;
#[path = "alpha-memory-private.rs"]
mod memory_private_tests;
#[path = "alpha-memory-staging.rs"]
mod memory_staging_tests;
#[path = "alpha-capability-sealing.rs"]
mod capability_sealing_tests;
#[cfg(target_arch = "x86_64")]
#[path = "alpha-fault-receiver.rs"]
mod fault_receiver_tests;
#[path = "alpha-memory-retirement.rs"]
mod memory_retirement_tests;
#[path = "alpha-exec-retirement.rs"]
mod exec_retirement_tests;
#[path = "alpha-exec-space.rs"]
mod exec_space_tests;
#[path = "shared-memory-lifecycle.rs"]
mod shared_memory_lifecycle;

fn manager() -> ProcessManager {
    ProcessManager::new_alpha(1, 2, 99, 3, 4096, &[], 4).unwrap()
}

#[test]
fn process_ids_cross_ipc_source_boundaries_with_unique_normal_badges() {
    use a9n_abi::capability_call::ipc_port::MessageInfo;
    use nanami_uapi::os::FAULT_RECEIVER_BADGE;
    let mut m = manager();
    let mut last = 0;
    for expected in (1..8192).chain(32768..40960).chain(65536..73728).chain([98304]) {
        let (pid, slot) = m.alloc_process_slot().unwrap();
        assert_eq!(pid, expected);
        assert!(pid > last);
        assert_eq!(pid & FAULT_RECEIVER_BADGE, 0);
        for data in [pid, pid | FAULT_RECEIVER_BADGE] {
            assert!((MessageInfo { data }).is_normal());
        }
        m.release_process_slot_reservation(slot);
        last = pid;
    }
}

#[test]
fn process_and_thread_slots_share_the_full_range_and_skip_reserved_bits() {
    use nanami_core::process::PROCESS_ROOT_SLOT_BASE as BASE;
    const RESERVED: &[usize] = &[0, BASE - 1, BASE, BASE + 63, BASE + 64, BASE + 132, 1025, usize::MAX];
    for limit in [0, BASE - 1, BASE, BASE + 1, BASE + 2, BASE + 64, BASE + 65,
                  BASE + 127, BASE + 128, BASE + 133, 4096] {
        let mut m = ProcessManager::new_alpha(1, 2, 99, 3, limit, RESERVED, 4).unwrap();
        let mut free = (BASE..limit).filter(|s| !RESERVED.contains(s));
        let mut assigned = vec![];
        let mut next_pid = 1;
        loop {
            let thread = next_pid % 3 != 0;
            let Some(slot) = (if thread { free.next_back() } else { free.next() }) else { break; };
            let result = if thread { m.alloc_thread_slot() } else { m.alloc_process_slot() };
            assert_eq!(result, Ok((next_pid, slot)));
            next_pid += 1;
            assigned.push(slot);
        }
        for &invalid in RESERVED.iter().chain([limit, limit + 1].iter()) {
            m.release_process_slot_reservation(invalid);
        }
        assert_eq!(m.alloc_thread_slot(), Err(CapabilityError::InvalidArgument));
        assert_eq!(m.alloc_process_slot(), Err(CapabilityError::InvalidArgument));
        assigned.sort_unstable();
        for &slot in assigned.iter().step_by(3) {
            m.release_process_slot_reservation(slot);
            m.release_process_slot_reservation(slot);
        }
        for &slot in assigned.iter().step_by(3) {
            assert_eq!(m.alloc_process_slot(), Ok((next_pid, slot)));
            next_pid += 1;
        }
        assert!(m.alloc_thread_slot().is_err());
    }
}

#[test]
fn failing_to_allocate_the_slot_bitmap_preserves_the_first_pid_and_both_ends() {
    use nanami_core::process::PROCESS_ROOT_SLOT_BASE as BASE;
    let mut m = manager();
    let words = (4096 - BASE).div_ceil(usize::BITS as usize);
    FAIL_LOOKUP_BYTES.with(|fail| fail.set(words * size_of::<usize>()));
    assert_eq!(m.alloc_thread_slot(), Err(CapabilityError::InvalidArgument));
    assert_eq!(FAIL_LOOKUP_BYTES.with(|fail| fail.replace(0)), 0);
    assert_eq!(m.alloc_thread_slot(), Ok((1, 4095)));
    assert_eq!(m.alloc_process_slot(), Ok((2, BASE)));
}

#[test]
fn task_slot_reuse_respects_reap_and_rollback_and_needs_no_warm_allocations() {
    let mut m = ProcessManager::new_alpha(1, 2, 99, 3, 201, &[], 4).unwrap();
    let (pid, slot) = m.alloc_thread_slot().unwrap();
    install(&mut m, pid, slot);
    assert!(m.reap_process(pid, true).is_err());
    assert!(m.alloc_process_slot().is_err());
    m.mark_exited(pid, 1, 0).unwrap();
    m.reap_process(pid, false).unwrap();
    assert!(m.alloc_process_slot().is_err());
    m.release_process_slot_reservation(slot);
    let (pid, reused) = m.alloc_process_slot().unwrap();
    assert_eq!(reused, slot);
    install(&mut m, pid, reused);
    m.mark_exited(pid, 1, 0).unwrap();
    m.reap_process(pid, true).unwrap();
    let (pid, reused) = m.alloc_thread_slot().unwrap();
    assert_eq!(reused, slot);
    m.discard_process_artifacts(pid, reused);
    assert_eq!(m.alloc_process_slot().unwrap().1, slot);

    let mut m = manager();
    let first = m.alloc_process_slot().unwrap().1;
    PROTECT_ALLOCATIONS.with(|count| count.set(Some(0)));
    for _ in 0..16 {
        for i in 0..440 {
            assert_eq!(m.alloc_thread_slot().unwrap().1, 4095 - i);
        }
        for i in 0..440 {
            m.release_process_slot_reservation(4095 - i);
        }
    }
    let allocations = PROTECT_ALLOCATIONS.with(|count| count.replace(None)).unwrap();
    assert_eq!(allocations, 0);
    assert_eq!(m.alloc_process_slot().unwrap().1, first + 1);
}

#[test]
fn prepared_snapshot_deferral_moves_existing_records_without_allocating_or_recounting_ram() {
    let mut m = manager();
    install(&mut m, 1, 201);
    let base = 0x400000;
    m.register_pool_page_run(1, base, 71, 811, 4096).unwrap();
    let end = base + 4096 * 4096;
    assert!(m.find_active_physical_allocation_reference(1, base, 1).is_some());
    let pages = m.physical_pages_in_range(1, base, end);
    assert_eq!(pages.len(), 4096);
    m.prepare_physical_deferral(1).unwrap();
    PROTECT_ALLOCATIONS.with(|count| count.set(Some(0)));
    let committed = m.try_defer_physical_pages(1, base, end, &pages);
    let allocations = PROTECT_ALLOCATIONS.with(|count| count.replace(None)).unwrap();
    assert!(committed);
    assert_eq!(allocations, 0);
    assert!(m.deferred_physical_allocations_for_pid(1).eq(pages.iter().copied()));
    for page in pages { assert_eq!(m.physical_reference_count(page), 1); }
}

#[test]
fn failed_point_deferral_reservation_does_not_unlink_the_active_reference() {
    let mut m = manager();
    install(&mut m, 1, 201);
    m.register_pool_alias(1, 4096, 71, 811).unwrap();
    let original = m.find_active_physical_allocation_reference(1, 4096, 1).unwrap();
    let bytes = 16 * core::mem::size_of::<Option<(usize, usize)>>();
    FAIL_LOOKUP_BYTES.with(|fail| fail.set(bytes));
    let result = m.defer_active_physical_allocation(1, 4096, 1);
    assert!(result == Err(CapabilityError::InvalidArgument));
    assert_eq!(FAIL_LOOKUP_BYTES.with(|fail| fail.replace(0)), 0);
    assert!(m.find_active_physical_allocation_reference(1, 4096, 1) == Some(original));
    assert_eq!(m.deferred_physical_allocations_for_pid(1).count(), 0);
    assert_eq!(m.physical_reference_count(original), 1);
    assert!(m.defer_active_physical_allocation(1, 4096, 1) == Ok(original));
    assert_eq!(m.physical_reference_count(original), 1);
}

#[test]
fn replacement_slot_batches_share_the_owner_and_preserve_holes_on_failed_reservations() {
    let mut m = manager();
    install(&mut m, 1, 201); install(&mut m, 2, 202);
    m.share_address_space(2, 1).unwrap();
    let owner = m.find_entry_by_pid(1).unwrap();
    let start = owner.next_frame_slot;
    let limit = start + 64;
    assert_eq!(m.reserve_private_replacement_slots(2, 64, limit).unwrap(),
        (owner.root_node, owner.address_space, start));
    assert_eq!(m.find_entry_by_pid(1).unwrap().next_frame_slot, limit);
    m.recycle_private_frame_slots(2, start, 16);
    m.recycle_private_frame_slots(1, start + 32, 32);
    for count in [0, 33, usize::MAX] {
        assert_eq!(m.reserve_private_replacement_slots(2, count, limit), Err(CapabilityError::InvalidArgument));
        assert_eq!(m.find_entry_by_pid(1).unwrap().next_frame_slot, limit);
    }
    assert_eq!(m.reserve_private_replacement_slots(2, 16, limit).unwrap().2, start);
    assert_eq!(m.reserve_private_replacement_slots(1, 32, limit).unwrap().2, start + 32);
    assert_eq!(m.reserve_private_replacement_slot(2, limit), Err(CapabilityError::InvalidArgument));
    m.recycle_private_frame_slot(1, start + 16);
    m.recycle_private_frame_slot(2, start + 17);
    assert_eq!(m.reserve_private_replacement_slots(1, 2, limit).unwrap().2, start + 16);
}

#[test]
fn dma_capacity_tracks_the_shared_heap_and_frame_slots_without_reserving_them() {
    let mut m = manager();
    install(&mut m, 1, 201);
    install(&mut m, 2, 202);
    m.share_address_space(2, 1).unwrap();
    assert_eq!(m.remaining_heap_pages(3, 4096, 1024), Err(CapabilityError::InvalidArgument));
    assert_eq!(m.remaining_heap_pages(1, 0, 1024), Err(CapabilityError::InvalidArgument));
    assert_eq!(m.remaining_heap_pages(2, 4096, 1024), Ok(512));
    assert_eq!(m.remaining_heap_pages(1, 4096, 32), Ok(32));
    let (_, _, base, slot) = m.reserve_process_heap(2, 32, 4096, 1024).unwrap();
    assert_eq!((base, slot), (0x200000, 0));
    assert_eq!(m.remaining_heap_pages(1, 4096, 32), Ok(0));
    assert_eq!(m.remaining_heap_pages(2, 4096, 1024), Ok(480));
    m.reserve_process_heap(1, 480, 4096, 1024).unwrap();
    assert_eq!(m.remaining_heap_pages(2, 4096, 1024), Ok(0));
}

#[test]
fn failed_contiguous_dma_requests_do_not_consume_heap_or_frame_slots() {
    const PAGE: usize = 4096;
    const START: usize = 0x200000;
    const CAPACITY: usize = 16384;
    const FIRST: usize = 7;
    const LIMIT: usize = FIRST + CAPACITY;
    let mut m = manager();
    m.install_process(1, 0, 201, 31, 32, 33, 34, 1, 0, FIRST,
        START, START + CAPACITY * PAGE).unwrap();
    install(&mut m, 2, 202);
    m.share_address_space(2, 1).unwrap();

    // A failed WebKit allocation can be retried on multiple Vulkan memory
    // types. Each would fit on its own, but two would exhaust this heap.
    for size in [42_840_132usize, 42_844_160].repeat(3) {
        let pages = size.div_ceil(PAGE);
        let result = m.reserve_process_heap_with(2, pages, PAGE, LIMIT, 1, |bytes| {
            assert_eq!(bytes, 42_844_160);
            Err::<usize, _>(CapabilityError::IllegalOperation)
        });
        assert_eq!(result, Err(CapabilityError::IllegalOperation));
        assert_eq!(m.remaining_heap_pages(1, PAGE, LIMIT), Ok(CAPACITY));
    }
    let (grant, physical) = m.reserve_process_heap_with(2, CAPACITY, PAGE, LIMIT, 1, |bytes| {
        assert_eq!(bytes, CAPACITY * PAGE);
        Ok(123usize)
    }).unwrap();
    assert_eq!(grant, (31, 33, START, FIRST));
    assert_eq!(physical, 123);
    assert_eq!(m.remaining_heap_pages(2, PAGE, LIMIT), Ok(0));
}

#[test]
fn rejected_dma_ranges_never_call_the_physical_allocator() {
    let mut m = manager();
    install(&mut m, 1, 201);
    for (pid, pages, limit) in [(7, 1, 1), (1, 0, 1), (1, 2, 1),
                                (1, 513, 1024), (1, usize::MAX, usize::MAX)] {
        let result = m.reserve_process_heap_with(pid, pages, 4096, limit, 1, |_| {
            panic!("invalid range must not acquire physical pages")
        });
        assert_eq!(result, Err::<(_, usize), _>(CapabilityError::InvalidArgument));
    }
    assert_eq!(m.remaining_heap_pages(1, 4096, 1024), Ok(512));
}

#[test]
fn preferred_heap_alignment_keeps_exact_slots_shared_cursor_and_space_fallback() {
    let mut m = manager();
    install(&mut m, 1, 201);
    install(&mut m, 2, 202);
    m.share_address_space(2, 1).unwrap();
    let (_, _, small, first) = m.reserve_process_heap(1, 1, 4096, 4096).unwrap();
    assert_eq!(small, 0x200000);
    let (_, _, base, slot) = m.reserve_process_heap_preferred_alignment(2, 511, 4096, 4096, 1 << 21).unwrap();
    // The aligned location would exceed this fixture's four-MiB heap limit.
    assert_eq!(base, small + 4096);
    assert_eq!(slot, first + 1);
    let owner = m.find_entry_by_pid(1).unwrap();
    assert_eq!(owner.user_heap_next_va, base + 511 * 4096);
    assert_eq!(owner.next_frame_slot, first + 512);
    let before = (owner.user_heap_next_va, owner.next_frame_slot);
    for alignment in [0, 3] {
        assert!(m.reserve_process_heap_preferred_alignment(2, 1, 4096, 4096, alignment).is_err());
    }
    assert!(m.reserve_process_heap_preferred_alignment(2, usize::MAX, 1, usize::MAX, 1 << 21).is_err());
    let after = m.find_entry_by_pid(1).unwrap();
    assert_eq!((after.user_heap_next_va, after.next_frame_slot), before);
}

#[test]
fn preferred_heap_alignment_uses_no_slots_for_padding_and_falls_back_on_rounding_overflow() {
    let mut m = manager();
    install(&mut m, 1, 201);
    m.reserve_process_heap(1, 1, 4096, 4096).unwrap();
    let (_, _, base, slot) = m.reserve_process_heap_preferred_alignment(1, 1, 4096, 4096, 1 << 20).unwrap();
    assert_eq!(base, 0x300000);
    assert_eq!(slot, 1);
    let next = m.find_entry_by_pid(1).unwrap();
    assert_eq!(next.user_heap_next_va, base + 4096);
    assert_eq!(next.next_frame_slot, 2);
    m.install_process(3, 0, 203, 204, 205, 206, 207, 3, 0, 0,
        usize::MAX - 4095, usize::MAX).unwrap();
    let (_, _, base, slot) = m.reserve_process_heap_preferred_alignment(3, 1, 1, 4096, 1 << 21).unwrap();
    assert_eq!(base, usize::MAX - 4095);
    assert_eq!(slot, 0);
}

#[test]
fn batch_pool_registration_matches_individual_references_through_partial_retirement() {
    let base = 0x400000;
    let pages = 512;
    let first = 8192;
    let mut batch = manager();
    let mut scalar = manager();
    for m in [&mut batch, &mut scalar] {
        install(m, 1, 201);
        install(m, 2, 202);
        install(m, 3, 203);
        m.share_address_space(2, 1).unwrap();
        m.register_pool_alias(1, base + 7 * 4096, 800, 900).unwrap();
        m.register_pool_alias(3, 0x800000, 0, first + 8).unwrap();
    }
    for (pid, address, slot, physical, count) in [
        (0, base, 32, first, pages),
        (2, base + 1, 32, first, pages),
        (2, base, usize::MAX, first, pages),
        (2, base, 32, usize::MAX, pages),
        (2, base, 32, first, usize::MAX),
        (2, usize::MAX - 4095, 32, first, 1),
        (2, base, 32, first, 0),
    ] {
        assert!(batch.register_pool_page_run(pid, address, slot, physical, count).is_err());
    }
    assert!(batch.physical_pages_in_range(2, base, base + pages * 4096)
        == scalar.physical_pages_in_range(2, base, base + pages * 4096));
    batch.register_pool_page_run(2, base, 32, first, pages).unwrap();
    for offset in 0..pages {
        scalar.register_pool_alias(2, base + offset * 4096, 32 + offset, first + offset).unwrap();
    }
    for offset in 0..pages {
        let va = base + offset * 4096;
        let actual = batch.find_active_physical_allocation_reference(1, va, 1).unwrap();
        let expected = scalar.find_active_physical_allocation_reference(1, va, 1).unwrap();
        assert!(actual == expected);
        assert_eq!(batch.physical_reference_count(actual), 1 + usize::from(offset == 8));
    }
    for offset in [0, 8, 511] {
        let va = base + offset * 4096;
        for m in [&mut batch, &mut scalar] {
            m.defer_active_physical_allocation(2, va, 1).unwrap();
        }
    }
    assert!(batch.physical_pages_in_range(2, base, base + pages * 4096)
        == scalar.physical_pages_in_range(2, base, base + pages * 4096));
    assert!(batch.deferred_physical_allocations_for_pid(1)
        .eq(scalar.deferred_physical_allocations_for_pid(1)));
    assert!(batch.releasable_deferred_physical_allocations_for_pid(1)
        == scalar.releasable_deferred_physical_allocations_for_pid(1));
}

#[test]
fn retirement_page_order_matches_stable_snapshot_and_avoids_sort_scratch() {
    fn fields(pages: &[nanami_core::process::ProcessPhysicalAllocation]) -> Vec<(usize,usize,usize,bool)> {
        pages.iter().map(|p|(p.base_va,p.start_slot,p.base_page,p.owns_frame_cap)).collect()
    }
    fn old(m: &ProcessManager, pid: usize, start: usize, end: usize)
        -> Vec<nanami_core::process::ProcessPhysicalAllocation> {
        let mut pages: Vec<_> = m.private_page_reference_walk(pid,start,end)
            .map(|r|r.allocation).filter(|a| a.page_count==1 && a.base_va>=start && a.base_va<end
                && (a.base_va-start)%4096==0).collect();
        pages.sort_by_key(|a|a.base_va); pages.dedup_by_key(|a|a.base_va); pages
    }
    let mut m=manager(); install(&mut m,1,201); install(&mut m,2,202);
    m.share_address_space(2,1).unwrap();
    for page in 0..4096 { m.register_physical_allocation(1,(page+1)*4096,page,10000+page,1).unwrap(); }
    PROTECT_ALLOCATIONS.with(|count|count.set(Some(0)));
    let expected=old(&m,2,4096,4097*4096);
    let before=PROTECT_ALLOCATIONS.with(|count|count.replace(None).unwrap());
    PROTECT_ALLOCATIONS.with(|count|count.set(Some(0)));
    let actual=m.physical_pages_in_range(2,4096,4097*4096);
    let after=PROTECT_ALLOCATIONS.with(|count|count.replace(None).unwrap());
    assert_eq!(fields(&actual),fields(&expected));
    assert!(after<before,"old={before} new={after}");
    println!("RETIREMENT-PAGE-ORDER pages=4096 old-allocations={before} new-allocations={after}");
    // Disorder, duplicate VAs, pool/non-pool references, extents, alignment
    // relative to the requested start and current one-hop owner all keep the
    // previous stable newest-reference selection.
    for (index,va) in [4096,900*4096,100*4096,4097,usize::MAX,2*4096,900*4096].into_iter().enumerate() {
        m.register_pool_alias(1,va,5000+index,30000+index).unwrap();
    }
    m.register_physical_allocation(1,6000*4096,8000,40000,3).unwrap();
    for pid in [1,2,99] {
        for (start,end) in [(0,usize::MAX),(4096,4097*4096),(4097,10*4096),(4096,4096),(9000,1000),
            (899*4096,901*4096),(usize::MAX-4096,usize::MAX)] {
            assert_eq!(fields(&m.physical_pages_in_range(pid,start,end)),fields(&old(&m,pid,start,end)));
        }
    }
    let newest=m.physical_pages_in_range(1,900*4096,901*4096);
    assert_eq!(newest.len(),1); assert_eq!(newest[0].base_page,30006);
}

#[test]
fn optional_owner_lookup_allocation_failure_keeps_the_original_complete_walk() {
    for bytes in [384, 512] {
        let mut m = manager();
        install(&mut m, 1, 201);
        let base = 0x400000;
        m.register_pool_page_run(1, base, 0, 100000, 2048).unwrap();
        FAIL_LOOKUP_BYTES.with(|fail| fail.set(bytes));
        let allocation = m.find_active_physical_allocation_reference(1, base, 1).unwrap();
        assert_eq!(FAIL_LOOKUP_BYTES.with(|fail| fail.replace(0)), 0);
        assert_eq!(allocation.base_page, 100000);
        assert_eq!(m.physical_reference_count(allocation), 1);
        assert!(m.find_active_physical_allocation_reference(1, base, 1) == Some(allocation));
        assert!(m.find_active_physical_allocation_reference(1, base, 2).is_none());
    }
}

#[test]
fn fork_snapshot_keeps_exact_sparse_keys_and_the_newest_owner_after_hint_failure() {
    use nanami_core::process::{ForkOwner, ProcessPhysicalAllocation};
    let mut m = manager();
    for pid in 1..=3 { install(&mut m, pid, 200 + pid); }
    m.share_address_space(2, 1).unwrap();
    let base = 0x400000;
    for (slot, offset) in [0, 1, 0x3000, 0x5000, 0x3000, 0x2000].into_iter().enumerate() {
        m.register_pool_alias(1, base + offset, slot, 80000 + slot).unwrap();
    }
    m.register_pool_alias(3, base, 10, 300000).unwrap();
    m.register_pool_allocation(1, base + 0x1000, 12, 500000, 2).unwrap();
    let end = base + 0x5000;
    let expected = m.private_page_references(1, base, end);
    let bytes = size_of::<ForkOwner>();
    assert_eq!(bytes, 3 * size_of::<usize>());
    assert!(bytes < size_of::<ProcessPhysicalAllocation>());
    let mut candidates = vec![(base, 5), (base + 1, 1)];
    candidates.extend((1..=40).filter(|&i| i != 5).map(|i| (base + i * 4096, 5)));
    COUNT_LAYOUT.with(|count| count.set(Some((41 * bytes, 0))));
    let compact = m.fork_owners(2, &candidates);
    assert_eq!(COUNT_LAYOUT.with(|count| count.take()), Some((41 * bytes, 1)));
    assert_eq!(compact.len(), candidates.len());
    assert!(compact.iter().enumerate().all(|(i, slot)| {
        slot.allocation(&candidates).is_none_or(|_| slot.index() == i)
    }));
    assert!(compact.iter().filter_map(|slot| slot.allocation(&candidates))
        .eq(expected.iter().map(|row| row.allocation)));
    assert_eq!(expected.len(), 4);
    assert_eq!(expected[1].allocation.base_va, base + 1);
    assert_eq!(expected[3].allocation.base_page, 80004);
    FAIL_LOOKUP_BYTES.with(|fail| fail.set(41 * bytes));
    let pages = m.fork_owners(2, &candidates);
    assert_eq!(FAIL_LOOKUP_BYTES.with(|fail| fail.replace(0)), 0);
    assert_eq!(pages.len(), expected.len());
    assert!(pages.iter().filter_map(|slot| slot.allocation(&candidates))
        .eq(expected.iter().map(|row| row.allocation)));
    let keys = [(base, 1), (base + 0x1000, 5), (base + 0x3000, 7)];
    let subset = m.fork_owners(2, &keys);
    assert!(subset[1].allocation(&keys).is_none());
    assert!(subset.iter().filter_map(|slot| slot.allocation(&keys))
        .eq([expected[0].allocation, expected[3].allocation]));
    assert!(m.fork_owners(1, &[]).is_empty());
}

#[test]
fn fork_snapshot_preserves_frame_cap_ownership_and_full_slot_numbers_across_holes() {
    use nanami_core::process::ForkOwner;
    let mut m = manager();
    install(&mut m, 1, 200);
    let keys = [(4096, 5), (8192, 3), (12288, 1), (16384, 3)];
    m.register_pool_alias(1, 4096, 0, 300).unwrap();
    m.register_physical_allocation(1, 4096, usize::MAX - 1, 80001, 1).unwrap();
    m.register_physical_allocation(1, 12288, 5, 80002, 1).unwrap();
    m.register_pool_alias(1, 12288, usize::MAX - 2, 301).unwrap();
    m.register_physical_allocation(1, 16384, 0, 80003, 1).unwrap();
    for sparse in [false, true] {
        if sparse { FAIL_LOOKUP_BYTES.with(|f| f.set(keys.len() * size_of::<ForkOwner>())); }
        let owners = m.fork_owners(1, &keys);
        assert_eq!(FAIL_LOOKUP_BYTES.with(|f| f.replace(0)), 0);
        assert_eq!(owners.len(), if sparse { 3 } else { 4 });
        let rows = owners.iter().filter_map(|owner| owner.allocation(&keys))
            .map(|a| (a.base_va, a.start_slot, a.base_page, a.owns_frame_cap));
        assert!(rows.eq([(4096, usize::MAX - 1, 80001, true),
            (12288, usize::MAX - 2, 301, false), (16384, 0, 80003, true)]));
    }
}

#[test]
fn fork_snapshot_matches_stable_selection_for_reordered_owners_and_sparse_candidates() {
    let mut m = manager();
    install(&mut m, 1, 200);
    let va = |index: usize| (index / 127) * (1 << 33) + (1 + index % 127) * 4096;
    for slot in 0..3200 {
        let i = if slot < 1900 { slot } else { slot * 3571 % 2048 };
        m.register_pool_alias(1, va(i), slot, 80000 + slot).unwrap();
    }
    let latest = m.private_page_references(1, 0, usize::MAX);
    for step in [1, 2, 7, 1100] {
        let candidates = (0..2111).step_by(step).map(|i| (va(i), 5)).collect::<Vec<_>>();
        let expected = latest.iter().map(|r| r.allocation).filter(|a|
            candidates.binary_search_by_key(&a.base_va, |row| row.0).is_ok());
        PROTECT_ALLOCATIONS.with(|c| c.set(Some(0)));
        let snapshot = m.fork_owners(1, &candidates);
        assert_eq!(PROTECT_ALLOCATIONS.with(|c| c.take()), Some(1));
        assert!(snapshot.iter().filter_map(|slot| slot.allocation(&candidates)).eq(expected));
    }
}

#[test]
fn fork_reservation_filter_follows_the_vm_owner_and_only_excludes_exact_single_pages() {
    let mut m = manager();
    for pid in 1..=3 { install(&mut m, pid, 200 + pid); }
    m.share_address_space(2, 1).unwrap();
    let single = m.reserve_shared_memory(1, 1, usize::MAX).unwrap();
    let pair = m.reserve_shared_memory(2, 2, usize::MAX).unwrap();
    let reserved = m.single_page_reservations(2);
    assert!(reserved(single.base_va));
    assert!(!reserved(single.base_va + 1));
    assert!(!reserved(pair.base_va));
    assert!(!reserved(pair.base_va + 4096));
    assert!(!m.single_page_reservations(3)(single.base_va));
    m.recycle_shared_memory(1, single);
    assert!(!m.single_page_reservations(2)(single.base_va));
}

#[test]
fn page_ranges_keep_exact_owner_keys_duplicates_holes_and_limits() {
    let mut m = manager();
    install(&mut m, 1, 201);
    install(&mut m, 2, 202);
    m.share_address_space(2, 1).unwrap();
    for page in 0..16384 {
        m.register_pool_alias(1, 0x400000 + page * 4096, page, 100000 + page).unwrap();
    }
    let base = 0x401000;
    // Build the optional exact-key index once, as a large image's point
    // access does; small-range collection must not build it for small owners.
    assert!(m.find_active_physical_allocation_reference(2, 0x400000, 1).is_some());
    m.take_physical_page_range_visits();
    m.take_physical_page_point_visits();
    let pages = m.physical_pages_in_range(2, base, base + 16 * 4096);
    assert_eq!(pages.len(), 16);
    let unique = m.try_physical_pages_in_range(2, base, base + 16 * 4096, 16).unwrap();
    assert!(pages == unique);
    assert_eq!(m.take_physical_page_range_visits(), 0);
    let visits = m.take_physical_page_point_visits();
    assert!(visits < 256);
    println!("SMALL-RANGE-LOOKUP owner-pages=16384 two-queries=16+16 range-visits=0 point-visits={visits}");
    assert!(m.try_physical_pages_in_range(2, base, base + 16 * 4096, 15).is_none());
    // Newest duplicate selection belongs only to the ordinary snapshot API;
    // the bounded unique shortcut must decline ambiguous ownership.
    m.register_pool_alias(1, base + 7 * 4096, 20000, 300000).unwrap();
    let pages = m.physical_pages_in_range(2, base, base + 16 * 4096);
    assert_eq!(pages[7].base_page, 300000);
    assert!(m.try_physical_pages_in_range(2, base, base + 16 * 4096, 16).is_none());
    m.defer_active_physical_allocation(2, base + 7 * 4096, 1).unwrap();
    m.defer_active_physical_allocation(2, base + 4 * 4096, 1).unwrap();
    let pages = m.try_physical_pages_in_range(2, base, base + 16 * 4096, 15).unwrap();
    assert_eq!(pages.len(), 15);
    assert!(!pages.iter().any(|page| page.base_va == base + 4 * 4096));
    assert_eq!(pages[6].base_page, 100008);
    let empty = m.try_physical_pages_in_range(2, 0x100000, 0x110000, 0).unwrap();
    assert!(empty.is_empty());
}

#[test]
fn small_indexed_range_allocation_failure_falls_back_without_losing_ownership() {
    use nanami_core::process::ProcessPhysicalAllocation;
    let mut m = manager();
    install(&mut m, 1, 201);
    let base = 0x400000;
    m.register_pool_page_run(1, base, 0, 100000, 2048).unwrap();
    assert!(m.find_active_physical_allocation_reference(1, base, 1).is_some());
    m.take_physical_page_range_visits();
    FAIL_LOOKUP_BYTES.with(|fail| fail.set(16 * core::mem::size_of::<ProcessPhysicalAllocation>()));
    let pages = m.physical_pages_in_range(1, base, base + 16 * 4096);
    assert_eq!(FAIL_LOOKUP_BYTES.with(|fail| fail.replace(0)), 0);
    assert!(m.take_physical_page_range_visits() > 0);
    assert_eq!(pages.len(), 16);
    for (offset, page) in pages.iter().enumerate() {
        assert_eq!((page.base_va, page.start_slot, page.base_page),
            (base + offset * 4096, offset, 100000 + offset));
        assert_eq!(m.physical_reference_count(*page), 1);
    }
}

#[test]
fn small_unindexed_owner_keeps_the_original_walk_without_building_a_range_index() {
    let mut m = manager();
    install(&mut m, 1, 201);
    let base = 0x400000;
    m.register_pool_page_run(1, base, 0, 100000, 64).unwrap();
    m.take_physical_page_point_visits();
    m.take_physical_page_range_visits();
    let pages = m.physical_pages_in_range(1, base, base + 16 * 4096);
    assert_eq!(pages.len(), 16);
    assert_eq!(m.take_physical_page_point_visits(), 0);
    assert_eq!(m.take_physical_page_range_visits(), 64);
}

#[test]
fn indexed_range_snapshots_match_independent_walks_through_alias_duplicate_and_extent_churn() {
    let mut m = manager();
    for pid in 1..=3 { install(&mut m, pid, 200 + pid); }
    m.share_address_space(2, 1).unwrap();
    let base = 0x400000;
    m.register_pool_page_run(1, base, 0, 100000, 2048).unwrap();
    m.register_pool_page_run(3, base, 0, 200000, 2048).unwrap();
    assert!(m.find_active_physical_allocation_reference(1, base, 1).is_some());
    assert!(m.find_active_physical_allocation_reference(3, base, 1).is_some());
    let mut random = 71usize;
    for turn in 0..128 {
        random = random.wrapping_mul(1664525).wrapping_add(1013904223);
        let va = base + (random >> 8) % 256 * 4096;
        match turn % 6 {
            0 | 1 => { m.register_pool_alias(1, va, 10000 + turn, 300000 + turn).unwrap(); }
            2 => { let _ = m.defer_active_physical_allocation(2, va, 1); }
            3 => { let _ = m.release_physical_allocation_reference(1, va, 1); }
            4 => { m.register_physical_allocation(1, va, 20000 + turn, 400000 + turn, 2).unwrap(); }
            _ => { m.register_pool_alias(1, va + 1, 30000 + turn, 500000 + turn).unwrap(); }
        }
        for pid in [1, 2, 3, 99] {
            for offset in [0, 1] {
                let start = base + (random >> 17) % 256 * 4096 + offset;
                let end = start + (random >> 24) % 70 * 4096 + turn % 13;
                let rows: Vec<_> = m.private_page_reference_walk(pid, start, end)
                    .map(|r| r.allocation)
                    .filter(|page| page.page_count == 1 && page.base_va >= start && page.base_va < end
                        && (page.base_va - start) % 4096 == 0).collect();
                let mut expected = rows.clone();
                expected.sort_by_key(|page| page.base_va);
                expected.dedup_by_key(|page| page.base_va);
                assert!(m.physical_pages_in_range(pid, start, end) == expected);
                for limit in [0, 4, 64] {
                    let capacity = ((end - start + 4095) / 4096).min(limit);
                    let mut expected = rows.clone();
                    expected.sort_unstable_by_key(|page| page.base_va);
                    let expected = if expected.len() > capacity
                        || expected.windows(2).any(|pair| pair[0].base_va == pair[1].base_va)
                    { None } else { Some(expected) };
                    assert!(m.try_physical_pages_in_range(pid, start, end, limit) == expected);
                }
            }
        }
    }
}

#[test]
fn fresh_stack_slots_are_single_use_owner_shared_and_available_at_cursor_limit() {
    let mut m=manager();install(&mut m,1,201);install(&mut m,2,202);
    m.seal_capabilities(1).unwrap();
    m.reset_runtime_memory_for_exec(1,4096,0x200000,0x400000).unwrap();
    m.register_fresh_stack_mapping(1,202,0x4000000,64,100).unwrap();
    m.share_address_space(2,1).unwrap();
    let mut claim_probes = 0;
    for page in 0..64 {
        let va=0x4000000+page*4096;
        ProcessManager::take_lazy_mapping_probes();
        let token=m.take_fresh_stack_frame_slot(2,va,4096).unwrap();
        claim_probes += ProcessManager::take_lazy_mapping_probes();
        assert_eq!(token.into_parts(1,va),Some((202,204,100+page)));
        assert!(m.take_fresh_stack_frame_slot(1,va,4096).is_none());
        assert!(m.take_fresh_stack_frame_slot(2,va,4096).is_none());
    }
    println!("fresh stack 64 successful claim mapping probes: {claim_probes}");
    assert_eq!(claim_probes, 64);
    assert_eq!(m.find_entry_by_pid(1).unwrap().next_frame_slot,4096);
}

#[test]
fn fresh_stack_claim_does_not_reappear_when_backing_records_are_deferred_or_reused() {
    let mut m=manager();install(&mut m,1,201);
    m.seal_capabilities(1).unwrap();
    m.reset_runtime_memory_for_exec(1,128,0x200000,0x400000).unwrap();
    m.register_fresh_stack_mapping(1,202,0x4000000,64,32).unwrap();
    let va=0x4003000;
    assert_eq!(m.take_fresh_stack_frame_slot(1,va,4096).unwrap().into_parts(1,va),Some((202,204,35)));
    m.register_physical_allocation(1,va,35,700,1).unwrap();
    m.defer_active_physical_allocation(1,va,1).unwrap();
    m.take_deferred_physical_allocation(1,va,1).unwrap();
    m.register_physical_allocation(1,va,127,700,1).unwrap();
    assert!(m.take_fresh_stack_frame_slot(1,va,4096).is_none());
    // Legacy zero plans convey no fresh-root/unused-cap claim.
    m.register_lazy_mapping(1,0x5000000,1,97,nanami_core::process::ProcessLazyMappingKind::Zero).unwrap();
    assert!(m.take_fresh_stack_frame_slot(1,0x5000000,4096).is_none());
    assert!(m.take_fresh_stack_frame_slot(1,0x4001001,4096).is_none());
    assert!(m.take_fresh_stack_frame_slot(1,0x4001000,16).is_none());
    assert!(m.take_fresh_stack_frame_slot(1,0x4001000,4096).is_some());
    assert!(m.register_fresh_stack_mapping(1,202,0x6000000,65,200).is_ok());
    assert!(m.take_fresh_stack_frame_slot(1,0x6000000,4096).is_none());
    install(&mut m,1,501);
    m.seal_capabilities(1).unwrap();
    assert!(m.take_fresh_stack_frame_slot(1,0x4004000,4096).is_none());
}

#[test]
fn sealing_later_does_not_turn_untrusted_old_stack_slots_into_virgin_claims() {
    let mut m=manager();install(&mut m,1,201);
    m.reset_runtime_memory_for_exec(1,128,0x200000,0x400000).unwrap();
    m.register_fresh_stack_mapping(1,202,0x4000000,64,32).unwrap();
    assert!(m.take_fresh_stack_frame_slot(1,0x4000000,4096).is_none());
    m.seal_capabilities(1).unwrap();
    assert!(m.take_fresh_stack_frame_slot(1,0x4000000,4096).is_none());
}

#[test]
fn fixed_ranges_covering_auto_cursor_advance_it_within_existing_arena_bounds() {
    let mut m=manager();install(&mut m,1,201);install(&mut m,2,202);
    for (base,pages,wanted) in [(0x100000,1,0x200000),(0x300000,1,0x200000),
        (0x1ff000,2,0x201000),(0x201000,3,0x204000)] {
        m.reserve_process_heap_at(1,base,pages,4096,4096).unwrap();
        assert_eq!(m.find_entry_by_pid(1).unwrap().user_heap_next_va,wanted);
    }
    let (_,_,base,_)=m.reserve_process_heap(1,1,4096,4096).unwrap();
    assert_eq!(base,0x204000);
    m.share_address_space(2,1).unwrap();
    m.reserve_process_heap_at(2,0x204000,3,4096,4096).unwrap();
    assert_eq!(m.find_entry_by_pid(1).unwrap().user_heap_next_va,0x207000);
    let before=m.find_entry_by_pid(1).unwrap();
    assert!(m.reserve_process_heap_at(1,0x207000,4096,4096,8192).is_err());
    let after=m.find_entry_by_pid(1).unwrap();
    assert_eq!(before.user_heap_next_va,after.user_heap_next_va);
    assert_eq!(before.next_frame_slot,after.next_frame_slot);
    // Disjoint fixed mappings retain their existing address-space freedom.
    m.reserve_process_heap_at(1,0x500000,1,4096,8192).unwrap();
    assert_eq!(m.find_entry_by_pid(1).unwrap().user_heap_next_va,0x207000);
}

#[test]
fn lazy_mapping_plan_keeps_first_match_owner_and_malformed_cutoff_without_copying_kind() {
    use nanami_core::process::ProcessLazyMappingKind::{Image, Zero};
    let mut m = manager();
    for pid in [1, 2, 3] { install(&mut m, pid, 200 + pid); }
    m.share_address_space(3, 1).unwrap();
    m.register_lazy_mapping(2, 0x1000, 4, 70, Zero).unwrap();
    m.register_lazy_mapping(1, 0x2000, 3, 10,
        Image { image: b"metadata", elf: nanami_core::elf_loader::ElfImage }).unwrap();
    m.register_lazy_mapping(1, 0x3000, 1, 99, Zero).unwrap();
    m.register_lazy_mapping(1, 0x10000, usize::MAX, 100, Zero).unwrap();
    m.register_lazy_mapping(1, 0x20000, 1, 200, Zero).unwrap();
    for (pid, va, expected) in [(1, 0x3000, Some((1, 0x2000, 10))),
        (3, 0x4000, Some((1, 0x2000, 10))), (2, 0x3000, Some((0, 0x1000, 70))),
        (1, 0x5000, None), (1, 0x20000, None), (99, 0x3000, None)]
    {
        let plan = m.find_lazy_mapping_plan(pid, va);
        assert_eq!(plan, expected);
        if let Some((index, _, _)) = plan {
            // Physical accounting changes do not change lazy entry positions.
            m.register_physical_allocation(1, va, 500, 700, 1).unwrap();
            match (index, m.lazy_mapping_kind(index).unwrap()) {
                (1, Image { image, .. }) => assert_eq!(*image, b"metadata"),
                (0, Zero) => {},
                _ => panic!("wrong lazy kind"),
            }
        }
    }
}

#[test]
fn image_loop_plan_probes_preserve_physical_registration_and_owner_aliases() {
    use nanami_core::process::ProcessLazyMappingKind::Zero;
    let mut m = manager();
    for pid in [1, 2] { install(&mut m, pid, 200 + pid); }
    m.share_address_space(2, 1).unwrap();
    m.register_lazy_mapping(1, 0x10000, 64, 0, Zero).unwrap();
    ProcessManager::take_lazy_mapping_probes();
    let plan = m.uniform_lazy_mapping_plan(2, 0x10000, 0x50000).unwrap();
    let plans = [plan; 64];
    let probes = ProcessManager::take_lazy_mapping_probes();
    eprintln!("64 image pages plan probes={probes}");
    assert_eq!(probes, 1);
    assert!(plans.iter().all(|plan| *plan == plans[0]));
    for page in 0..64 {
        m.register_pool_allocation(1, 0x10000 + page * 4096, page, 700 + page, 1).unwrap();
        assert_eq!(m.find_lazy_mapping_plan(2, 0x10000 + page * 4096), Some(plans[page]));
    }
}

#[test]
fn uniform_lazy_plan_matches_independent_point_oracle_with_first_match_and_overflow() {
    use nanami_core::process::ProcessLazyMappingKind::Zero;
    let mut m = manager();
    for pid in [1, 2, 3] { install(&mut m, pid, 200 + pid); }
    m.share_address_space(3, 1).unwrap();
    for index in 0..47 {
        m.register_lazy_mapping(1 + index % 2, (1 + (index * 13) % 97) * 4096 + index % 3,
            1 + index % 7, index, Zero).unwrap();
    }
    m.register_lazy_mapping(1, 0x100000, usize::MAX, 0, Zero).unwrap();
    m.register_lazy_mapping(1, 0x200000, 64, 0, Zero).unwrap();
    let mut seed = 17u64;
    for _ in 0..3000 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let start = (seed >> 19) as usize % (600 * 4096);
        let end = start + (seed >> 39) as usize % (48 * 4096);
        for pid in [1, 2, 3, 99] {
            let first = m.linear_lazy_mapping_plan_for_test(pid, start);
            let expected = if start < end && first.is_some()
                && (start..end).step_by(4096).all(|va| m.linear_lazy_mapping_plan_for_test(pid, va) == first)
            { first } else { None };
            assert_eq!(m.uniform_lazy_mapping_plan(pid, start, end), expected, "{pid}/{start:#x}/{end:#x}");
        }
    }
    assert_eq!(m.uniform_lazy_mapping_plan(1, 8192, 4096), None);
    m.register_lazy_mapping(2, usize::MAX - 8191, 1, 9, Zero).unwrap();
    assert!(m.uniform_lazy_mapping_plan(2, usize::MAX - 8191, usize::MAX - 4095).is_some());
    assert_eq!(m.uniform_lazy_mapping_plan(2, usize::MAX - 8191, usize::MAX), None);
}

#[test]
fn preinstall_plan_declines_existing_frames_installed_owners_and_nonuniform_ranges() {
    use nanami_core::process::ProcessLazyMappingKind::Zero;
    let mut m = manager();
    m.ensure_vm_space_for_pid(77).unwrap();
    m.register_lazy_mapping(77, 0x10000, 64, 0, Zero).unwrap();
    let plan = m.preinstall_lazy_mapping_plan(77, 0x10000, 0x50000).unwrap();
    for rights in [7, 0, 1] {
        let vm = m.vm_space_mut(77).unwrap();
        vm.record_frame(0x4f000, 900).unwrap();
        vm.set_permissions(0x4f000, rights);
        if rights == 1 { vm.mark_mapping_uncertain(0x4f000); }
        assert_eq!(m.preinstall_lazy_mapping_plan(77, 0x10000, 0x50000), None);
        m.vm_space_mut(77).unwrap().forget_frame(0x4f000);
    }
    m.vm_space_mut(77).unwrap().record_frame(0x10001, 901).unwrap();
    assert_eq!(m.preinstall_lazy_mapping_plan(77, 0x10000, 0x50000), Some(plan));
    assert_eq!(m.preinstall_lazy_mapping_plan(77, 0x10000, 0x51000), None);
    assert_eq!(m.preinstall_lazy_mapping_plan(77, 0x10001, 0x50000), None);
    assert_eq!(m.preinstall_lazy_mapping_plan(77, 0x10000, 0x10000), None);
    assert_eq!(m.preinstall_lazy_mapping_plan(99, 0x10000, 0x50000), None);
    install(&mut m, 77, 277);
    assert_eq!(m.preinstall_lazy_mapping_plan(77, 0x10000, 0x50000), None);
    let mut overlap = manager();
    overlap.ensure_vm_space_for_pid(77).unwrap();
    overlap.register_lazy_mapping(77, 0x11000, 1, 100, Zero).unwrap();
    overlap.register_lazy_mapping(77, 0x10000, 64, 0, Zero).unwrap();
    assert_eq!(overlap.preinstall_lazy_mapping_plan(77, 0x10000, 0x50000), None);
}

#[test]
fn lazy_mapping_lookup_limits_probes_to_pid_bucket() {
    use nanami_core::process::{ProcessManager, ProcessLazyMappingKind::Zero};
    let mut m = manager();
    for round in 0..4 {
        for pid in 1..=128 {
            m.register_lazy_mapping(pid, (round + 1) * 0x10000, 2, round * 10, Zero).unwrap();
        }
    }
    ProcessManager::take_lazy_mapping_probes();
    assert_eq!(m.find_lazy_mapping_plan(127, 0x41000), Some((510, 0x40000, 30)));
    let probes = ProcessManager::take_lazy_mapping_probes();
    println!("lazy mapping 128 PID x 4 maps probes: {probes}");
    assert_eq!(probes, 8);
}

#[test]
fn repeated_frame_chunk_checks_reuse_verified_position() {
    let mut m = manager();
    for pid in 1..=128 { m.register_frame_chunk(pid, 0).unwrap(); }
    ProcessManager::take_frame_chunk_probes();
    for _ in 0..64 { assert!(m.has_frame_chunk(128, 0)); }
    let probes = ProcessManager::take_frame_chunk_probes();
    println!("64 repeated frame chunk checks among128 records probes: {probes}");
    assert_eq!(probes, 64);
}

#[test]
fn frame_chunk_hints_match_records_through_collisions_removal_exec_and_reuse() {
    let mut m = manager();
    for pid in [1, 2, 65, 129] { install(&mut m, pid, 400 + pid); }
    m.share_address_space(2, 1).unwrap();
    let pids = [0, 1, 2, 64, 65, 128, 129, 193];
    let chunks = [0, 1, 2, 64, 65, usize::MAX];
    let mut checks = 0;
    for step in 0..96 {
        let pid = pids[step % pids.len()];
        let chunk = chunks[(step / pids.len()) % chunks.len()];
        m.register_frame_chunk(pid, chunk).unwrap();
        m.register_frame_chunk(pid, chunk).unwrap();
        for pid in pids {
            let owner = m.memory_owner_pid(pid);
            for chunk in chunks {
                let expected = m.frame_chunk_indices(owner).any(|value| value == chunk);
                assert_eq!(m.has_frame_chunk(pid, chunk), expected);
                let copies = m.frame_chunk_indices(owner).filter(|value| *value == chunk).count();
                assert!(copies <= 1);
                checks += 1;
            }
        }
        if step % 7 == 6 { m.discard_process_artifacts(64, 0); }
        if step % 11 == 10 { m.reset_runtime_memory_for_exec(65, 0, 0, 0).unwrap(); }
        if step % 17 == 16 {
            m.mark_exited(129, 1, 0).unwrap(); m.reap_process(129, true).unwrap();
            install(&mut m, 129, 529);
        }
        if step % 19 == 18 { m.share_address_space(2, if step % 2 == 0 { 65 } else { 1 }).unwrap(); }
    }
    println!("frame chunk hint/record equivalence checks: {checks}");
}

#[test]
fn lazy_mapping_bucket_churn_matches_linear_first_match_and_cutoff() {
    use nanami_core::process::ProcessLazyMappingKind::{Image, Zero};
    let mut m = manager();
    for pid in [1, 2, 65, 66, 129] { install(&mut m, pid, 400 + pid); }
    m.share_address_space(2, 1).unwrap();
    let mut checks = 0;
    for round in 0..40 {
        for pid in [1, 65, 66, 129] {
            m.register_lazy_mapping(pid, 0x1000 + (round % 7) * 0x1000,
                if round % 17 == 16 { usize::MAX } else { 2 }, round,
                if round % 3 == 0 { Image { image: b"test", elf: nanami_core::elf_loader::ElfImage } } else { Zero }).unwrap();
        }
        for pid in [1, 2, 65, 66, 129, 193, 99] {
            for va in [0, 0x1000, 0x2000, 0x3500, 0x7000, 0x9000, usize::MAX] {
                assert_eq!(m.find_lazy_mapping_plan(pid, va), m.linear_lazy_mapping_plan_for_test(pid, va));
                checks += 1;
            }
        }
        if round % 4 == 3 { m.drop_image_lazy_mappings_for_pid(65); }
        if round % 7 == 6 { m.discard_process_artifacts(129, 0); }
        if round % 9 == 8 { m.reset_runtime_memory_for_exec(66, 0, 0, 0).unwrap(); }
    }
    // Query once more after final structural changes, then append/reuse.
    m.drop_image_lazy_mappings_for_pid(1);
    m.register_lazy_mapping(65, 0x50000, 1, 900, Zero).unwrap();
    for pid in [1, 2, 65, 66, 129, 193] {
        for va in [0x1000, 0x50000, usize::MAX] {
            assert_eq!(m.find_lazy_mapping_plan(pid, va), m.linear_lazy_mapping_plan_for_test(pid, va));
            checks += 1;
        }
    }
    m.mark_exited(65, 1, 0).unwrap();
    m.reap_process(65, true).unwrap();
    install(&mut m, 65, 965);
    m.register_lazy_mapping(65, 0x60000, 1, 950, Zero).unwrap();
    m.share_address_space(2, 66).unwrap();
    for pid in [1, 2, 65, 66, 129, 193] {
        for va in [0x1000, 0x50000, 0x60000, usize::MAX] {
            assert_eq!(m.find_lazy_mapping_plan(pid, va), m.linear_lazy_mapping_plan_for_test(pid, va));
            checks += 1;
        }
    }
    println!("lazy mapping ordered bucket/linear churn checks: {checks}");
}

#[test]
fn lazy_page_range_matches_point_queries_with_overlaps_unaligned_keys_and_memory_peers() {
    use nanami_core::process::ProcessLazyMappingKind::Zero;
    let mut m = manager();
    for pid in [1, 2, 3] { install(&mut m, pid, 200 + pid); }
    m.share_address_space(3, 1).unwrap();
    for i in 0..47 {
        m.register_lazy_mapping(1 + i % 2, (1 + (i * 13) % 97) * 4096 + i % 3,
            1 + i % 7, i, Zero).unwrap();
    }
    let mut seed = 17u64;
    for _ in 0..3000 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let start = ((seed >> 19) as usize % (128 * 4096)) & !1;
        let end = start + ((seed >> 39) as usize % (48 * 4096));
        for pid in [1, 2, 3, 99] {
            let expected = (start..end).step_by(4096)
                .any(|va| m.find_lazy_mapping(pid, va).is_some());
            assert_eq!(m.has_lazy_mapping_at_pages(pid, start, end), expected,
                "pid={pid} start={start:#x} end={end:#x}");
        }
    }
    assert!(!m.has_lazy_mapping_at_pages(1, 4096, 4096));
    assert!(!m.has_lazy_mapping_at_pages(1, 8192, 4096));
    assert!(!m.has_lazy_mapping_at_pages(99, 0, usize::MAX));
    assert!(m.has_lazy_mapping_at_pages(3, 0, usize::MAX));
}

#[test]
fn lazy_page_range_preserves_malformed_entry_cutoff_and_high_address_boundaries() {
    use nanami_core::process::ProcessLazyMappingKind::Zero;
    let mut m = manager();
    for pid in [1, 2] { install(&mut m, pid, 200 + pid); }
    m.register_lazy_mapping(2, usize::MAX, 1, 0, Zero).unwrap();
    m.register_lazy_mapping(1, 0x10000, 1, 0, Zero).unwrap();
    m.register_lazy_mapping(1, 0x20000, usize::MAX, 1, Zero).unwrap();
    m.register_lazy_mapping(1, 0x40000, 1, 2, Zero).unwrap();
    for (start, end) in [(0, 0x50000), (0x11000, 0x50000), (0x40000, 0x41000),
        (0x10001, 0x11001), (usize::MAX - 8192, usize::MAX)] {
        let expected = (start..end).step_by(4096)
            .any(|va| m.find_lazy_mapping(1, va).is_some());
        assert_eq!(m.has_lazy_mapping_at_pages(1, start, end), expected);
    }
    let mut m = manager();
    install(&mut m, 1, 201);
    m.register_lazy_mapping(1, usize::MAX - 8192, 1, 0, Zero).unwrap();
    for start in [usize::MAX - 12287, usize::MAX - 8192, usize::MAX - 4096] {
        assert_eq!(m.has_lazy_mapping_at_pages(1, start, usize::MAX),
            (start..usize::MAX).step_by(4096).any(|va| m.find_lazy_mapping(1, va).is_some()));
    }
    // This mapping overflows its end, so point lookup stops before later rows.
    m.register_lazy_mapping(1, usize::MAX - 1, 1, 1, Zero).unwrap();
    assert!(!m.has_lazy_mapping_at_pages(1, usize::MAX - 4096, usize::MAX));
}

#[test]
fn alpha_uses_its_actual_pcb_capability() {
    assert_eq!(manager().alpha_entry().pcb, 99);
}

#[test]
fn tasks_share_vm_and_allocation_metadata_without_duplicating_physical_ownership() {
    let mut manager = manager();
    install(&mut manager, 1, 201);
    install(&mut manager, 2, 202);
    manager.ensure_vm_space_for_pid(1).unwrap();
    manager.share_address_space(2, 1).unwrap();
    manager
        .vm_space_mut(2)
        .unwrap()
        .record_frame(0x1000, 0xabcd)
        .unwrap();
    manager.vm_space_mut(2).unwrap().set_permissions(0x1000, 0);
    assert_eq!(
        manager.vm_space_mut(1).unwrap().find_frame(0x1000),
        Some(0xabcd)
    );
    assert_eq!(manager.vm_space_mut(1).unwrap().permissions(0x1000), 0);
    manager
        .register_physical_allocation(2, 0x1000, 7, 100, 1)
        .unwrap();
    assert!(manager
        .find_active_physical_allocation_reference(1, 0x1000, 1)
        .is_some());
    assert_eq!(manager.releasable_physical_allocations_for_pid(1).len(), 1);
    assert_eq!(manager.releasable_physical_allocations_for_pid(2).len(), 0);
    assert!(manager.has_memory_peers(1));
    manager.mark_exited(1, 1, 0).unwrap();
    manager.defer_vm_reap(1);
    assert!(manager.memory_entry(2).unwrap().deferred_vm_reap);
    manager.mark_exited(2, 1, 0).unwrap();
    manager.reap_process(2, true).unwrap();
    assert!(!manager.has_memory_peers(1));
    assert_eq!(
        manager.vm_space_mut(1).unwrap().find_frame(0x1000),
        Some(0xabcd)
    );
}

#[test]
fn sparse_vm_walk_includes_retained_prot_none_backing_not_unpopulated_holes() {
    let mut vm = vm_space::VmSpace::new();
    for va in [0x1000, 0x4000, 0x9000] {
        vm.record_frame(va, va + 1).unwrap();
    }
    vm.set_permissions(0x4000, 0);
    assert_eq!(vm.backed_pages(0x2000, 0x9000), [(0x4000, 0)]);
}

#[test]
fn native_root_provenance_never_treats_kernel_or_other_slots_as_notifications() {
    let mut manager = manager();
    install(&mut manager, 1, 201);
    let types = manager.find_entry_by_pid(1).unwrap().root_types;
    assert!(types.is_notification(21));
    assert!(types.is_ipc(20));
    for slot in [0, 1, 2, 3, 7, 22, 40, 64, 255, 256, usize::MAX] {
        assert!(!types.is_notification(slot));
    }
    assert!(manager.root_types_mut(0).is_err());
    assert!(manager.root_types_mut(999).is_err());
}

#[test]
fn supervisor_pcb_directory_provenance_is_local_and_cleared_on_replacement() {
    use nanami_uapi::os::TASK_PCB_DIRECTORY_SLOT as SLOT;
    let mut manager = manager();
    install(&mut manager, 1, 201);
    install(&mut manager, 2, 202);
    let types = manager.root_types_mut(1).unwrap();
    types.notification(0);
    assert!(!types.occupied(0));
    assert!(!types.has_pcb_directory());
    types.record_pcb_directory();
    types.clear(0);
    assert!(!types.occupied(0));
    types.ipc(SLOT - 1);
    types.notification(SLOT + 1);
    assert!(types.has_pcb_directory() && types.occupied(SLOT));
    assert!(!types.is_ipc(SLOT) && !types.is_notification(SLOT));
    types.clear(SLOT);
    assert!(!types.has_pcb_directory() && !types.occupied(SLOT));
    types.record_pcb_directory();
    types.other(SLOT);
    assert!(!types.has_pcb_directory() && types.occupied(SLOT));
    assert!(types.is_ipc(SLOT - 1) && types.is_notification(SLOT + 1));
    assert!(!manager.root_types_mut(2).unwrap().has_pcb_directory());
}

#[test]
fn root_slot_overwrite_clears_notification_type_without_touching_adjacent_slots() {
    let mut manager = manager();
    install(&mut manager, 1, 201);
    let types = manager.root_types_mut(1).unwrap();
    for slot in [31, 32, 63, 64, 127, 128, 255] {
        types.notification(slot);
        assert!(types.is_notification(slot));
        types.other(slot);
        assert!(types.occupied(slot));
        assert!(!types.is_notification(slot));
        types.ipc(slot);
        assert!(types.is_ipc(slot));
        types.clear(slot);
        assert!(!types.occupied(slot));
    }
    assert!(types.is_notification(21));
    assert!(types.is_ipc(20));
    types.notification(256);
    assert!(!types.occupied(256));
    assert_eq!(core::mem::size_of_val(types), 64);
}

#[test]
fn exited_process_cannot_acquire_new_root_provenance() {
    let mut manager = manager();
    install(&mut manager, 1, 201);
    manager.mark_exited(1, 1, 0).unwrap();
    assert!(manager.root_types_mut(1).is_err());
}

#[test]
fn foreign_revocation_can_empty_a_known_slot_without_requiring_a_remove() {
    use std::cell::RefCell;
    let operations = RefCell::new(Vec::new());
    for known in [false, true] {
        operations.borrow_mut().clear();
        nanami_core::process::install_notification_alias(
            known,
            || {
                operations.borrow_mut().push("copy");
                Ok(())
            },
            || {
                operations.borrow_mut().push("remove");
                Err(CapabilityError::PermissionDenied)
            },
        )
        .unwrap();
        assert_eq!(*operations.borrow(), ["copy"]);
    }
}

#[test]
fn only_a_known_live_notification_is_removed_before_replacement() {
    use std::cell::RefCell;
    let occupied = RefCell::new(true);
    let operations = RefCell::new(Vec::new());
    nanami_core::process::install_notification_alias(
        true,
        || {
            operations.borrow_mut().push("copy");
            if *occupied.borrow() {
                return Err(CapabilityError::Fatal); // A9N INIT_FIRST conversion.
            }
            *occupied.borrow_mut() = true;
            Ok(())
        },
        || {
            operations.borrow_mut().push("remove");
            *occupied.borrow_mut() = false;
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(*operations.borrow(), ["copy", "remove", "copy"]);
}

#[test]
fn occupied_unverified_or_ipc_slot_is_never_deleted_by_notification_transfer() {
    nanami_core::process::install_notification_alias(
        false,
        || Err(CapabilityError::Fatal),
        || {
            panic!("notification API deleted another capability type");
        },
    )
    .unwrap_err();
}

#[test]
fn failed_notification_withdrawal_is_not_followed_by_another_copy() {
    let mut copies = 0;
    let result = nanami_core::process::install_notification_alias(
        true,
        || {
            copies += 1;
            Err(CapabilityError::Fatal)
        },
        || Err(CapabilityError::PermissionDenied),
    );
    assert_eq!(result, Err(CapabilityError::PermissionDenied));
    assert_eq!(copies, 1);
}

#[test]
fn uncertain_authority_keeps_process_backing_and_metadata_quarantined() {
    let mut manager = manager();
    install(&mut manager, 1, 201);
    manager.quarantine_resources(1).unwrap();
    manager.mark_exited(1, 0, 5).unwrap();
    assert!(manager.reap_process(1, true).is_err());
    assert!(manager.find_entry_by_pid(1).unwrap().resource_quarantined);
}

#[test]
fn platform_access_is_per_process_and_defaults_to_denied() {
    let mut manager = manager();
    install(&mut manager, 1, 201);
    install(&mut manager, 2, 202);
    assert_eq!(
        manager.entries().map(|entry| entry.pid).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    assert!(
        !manager
            .find_entry_by_pid(1)
            .unwrap()
            .platform_information_access
    );
    manager.set_platform_information_access(1, true).unwrap();
    assert!(
        manager
            .find_entry_by_pid(1)
            .unwrap()
            .platform_information_access
    );
    assert!(
        !manager
            .find_entry_by_pid(2)
            .unwrap()
            .platform_information_access
    );
    assert!(manager.set_platform_information_access(999, true).is_err());
    manager.set_platform_information_access(1, false).unwrap();
    assert!(
        !manager
            .find_entry_by_pid(1)
            .unwrap()
            .platform_information_access
    );
}

#[test]
fn affinity_diagnostic_requires_explicit_one() {
    assert_eq!(
        nanami_core::process::SAME_CORE_DIAGNOSTIC,
        option_env!("NANAMI_SAME_CORE_DIAGNOSTIC") == Some("1")
    );
}

#[test]
fn affinity_allocation_preserves_topology_and_normal_round_robin() {
    for core_count in [1, 2, 4, 64] {
        let mut manager = ProcessManager::new_alpha(1, 2, 99, 3, 4096, &[], core_count).unwrap();
        for index in 0..core_count * 3 {
            let expected = if nanami_core::process::SAME_CORE_DIAGNOSTIC || core_count == 1 {
                0
            } else {
                1 + index % (core_count - 1)
            };
            assert_eq!(manager.allocate_affinity(), expected);
            assert_eq!(manager.online_core_count(), core_count);
        }
        assert_eq!(manager.alpha_entry().affinity, 0);
    }
}

#[test]
fn full_worker_cycles_keep_the_creator_last_and_the_global_sequence_intact() {
    for cores in [2, 3, 4, 7, 64] {
        for supervisor in [0, cores / 2, cores - 1] {
            for home in 0..cores {
                let mut m = ProcessManager::new_alpha(1, 2, 99, 3, 4096, &[], cores).unwrap();
                m.install_process(3, 4, 203, 230, 231, 232, 0, 3, supervisor, 0, 4096, 8192).unwrap();
                m.initialize_guest_cpus(3, None).unwrap();
                assert_eq!(m.reserve_worker_cpu(3, supervisor), None);
                m.seal_capabilities(3).unwrap();
                m.remember_fork_home(3, home);
                if nanami_core::process::SAME_CORE_DIAGNOSTIC {
                    assert_eq!(m.reserve_worker_cpu(3, supervisor), None);
                    continue;
                }
                let mut order = Vec::new();
                for index in 0..cores * 2 {
                    let cpu = m.reserve_worker_cpu(3, supervisor).unwrap();
                    assert!(cpu < cores);
                    if index == 0 && home != supervisor {
                        assert_eq!(cpu, supervisor);
                        m.finish_fork_placement(3, |pcb, target| {
                            assert_eq!((pcb, target), (231, home));
                            Ok(())
                        });
                    }
                    order.push(cpu);
                }
                assert_eq!(order[cores - 1], home);
                assert_eq!(&order[..cores], &order[cores..]);
                // A pool can begin anywhere, e.g. just after a helper exits.
                for window in order.windows(cores) {
                    let mask = window.iter().fold(0usize, |bits, &cpu| bits | (1 << cpu));
                    assert_eq!(mask.count_ones() as usize, cores);
                }
                let consumed = 2 * cores - usize::from(home != supervisor);
                assert_eq!(m.allocate_affinity(), 1 + consumed % (cores - 1));
            }
        }
    }
}

#[test]
fn worker_cycles_are_private_to_each_creator_and_follow_its_cpu_set() {
    let mut m = manager();
    install(&mut m, 4, 204);
    for pid in [2, 3] {
        m.install_process(pid, 4, 200 + pid, 300 + pid, 400 + pid, 500 + pid,
            0, pid, 2, 0, 4096, 8192).unwrap();
        m.seal_capabilities(pid).unwrap();
        assert_eq!(m.reserve_worker_cpu(pid, 0), None); // fixed
        m.initialize_guest_cpus(pid, None).unwrap();
        m.remember_worker_placement(pid);
    }
    if nanami_core::process::SAME_CORE_DIAGNOSTIC { return; }
    assert_eq!(m.reserve_worker_cpu(2, 4), None);
    assert_eq!(m.reserve_worker_cpu(2, 0), Some(3));
    assert_eq!(m.reserve_worker_cpu(3, 0), Some(3));
    assert_eq!(m.burst_placement(4, 2, true, |_, _| Ok(())), Ok(true));
    assert_eq!(m.reserve_worker_cpu(2, 0), Some(0));
    assert_eq!(m.burst_placement(4, 2, false, |_, _| Ok(())), Ok(false));
    assert_eq!(m.reserve_worker_cpu(2, 0), Some(1));
    assert_eq!(m.supervised_affinity(4, 2, 6, |_, _| unreachable!()), Ok(6));
    assert_eq!(m.reserve_worker_cpu(2, 0), None);
    assert_eq!(m.supervised_affinity(4, 2, 15, |_, _| unreachable!()), Ok(15));
    assert_eq!(m.reserve_worker_cpu(2, 0), Some(3));
    assert_eq!(m.reserve_worker_cpu(3, 0), Some(0));
    m.mark_exited(2, 0, 0).unwrap();
    assert_eq!(m.reserve_worker_cpu(2, 0), None);
    m.quarantine_resources(3).unwrap();
    assert_eq!(m.reserve_worker_cpu(3, 0), None);
}

#[test]
fn only_an_unconstrained_local_worker_can_use_an_idle_cpu_hint() {
    use CapabilityError::*;
    let mut m = manager();
    // A nonzero home checks that locality follows the supervisor.
    m.install_process(4, 0, 204, 240, 241, 242, 0, 4, 2, 0, 4096, 8192).unwrap();
    install(&mut m, 2, 202);
    m.install_process(3, 4, 203, 230, 231, 232, 0, 3, 2, 0, 4096, 8192).unwrap();
    let stay = |_, _| panic!("must leave the task alone");
    assert_eq!(m.balance_local_worker(4, 3, 1, stay), Err(PermissionDenied));
    m.seal_capabilities(3).unwrap();
    // Fixed boot placement and private fork children are ineligible.
    m.balance_local_worker(4, 3, 1, stay).unwrap();
    m.initialize_guest_cpus(3, None).unwrap();
    m.balance_local_worker(4, 3, 1, stay).unwrap();
    m.remember_worker_placement(3);
    assert_eq!(m.balance_local_worker(2, 3, 1, stay), Err(PermissionDenied));
    for mask in [0, 4, 5, 16, 17, Word::MAX] {
        assert_eq!(m.balance_local_worker(4, 3, mask, stay), Err(InvalidArgument));
    }
    m.supervised_affinity(4, 3, 5, stay).unwrap();
    m.balance_local_worker(4, 3, 1, stay).unwrap();
    m.supervised_affinity(4, 3, 15, stay).unwrap();
    if nanami_core::process::SAME_CORE_DIAGNOSTIC {
        m.balance_local_worker(4, 3, 1, stay).unwrap();
        return;
    }

    assert_eq!(m.balance_local_worker(4, 3, 8, |_, _| Err(IllegalOperation)), Err(IllegalOperation));
    assert_eq!(m.find_entry_by_pid(3).unwrap().affinity, 2);
    m.balance_local_worker(4, 3, 8, |pcb, cpu| {
        assert_eq!((pcb, cpu), (231, 3));
        Ok(())
    }).unwrap();
    // No ping pong, no persistent narrowing, even during a temporary return.
    m.balance_local_worker(4, 3, 1, stay).unwrap();
    assert_eq!(m.find_entry_by_pid(3).unwrap().affinity, 3);
    assert_eq!(m.supervised_affinity(4, 3, 0, stay), Ok(15));
    assert_eq!(m.burst_placement(4, 3, true, |_, _| Ok(())), Ok(true));
    m.balance_local_worker(4, 3, 1, stay).unwrap();
    assert_eq!(m.burst_placement(4, 3, false, |_, _| Ok(())), Ok(false));
    assert_eq!(m.find_entry_by_pid(3).unwrap().affinity, 3);
}

#[test]
fn local_workers_can_leave_any_supervisor_on_a_full_word_cpu_set() {
    if nanami_core::process::SAME_CORE_DIAGNOSTIC { return; }
    for (local, other) in [(0, 63), (63, 0), (31, 32)] {
        let mut m = ProcessManager::new_alpha(1, 2, 99, 3, 4096, &[], 64).unwrap();
        m.install_process(4, 0, 204, 240, 241, 242, 0, 4, local, 0, 4096, 8192).unwrap();
        m.install_process(3, 4, 203, 230, 231, 232, 0, 3, local, 0, 4096, 8192).unwrap();
        m.seal_capabilities(3).unwrap();
        m.initialize_guest_cpus(3, None).unwrap();
        m.remember_worker_placement(3);
        m.balance_local_worker(4, 3, 1 << other, |_, cpu| {
            assert_eq!(cpu, other);
            Ok(())
        }).unwrap();
        assert_eq!(m.find_entry_by_pid(3).unwrap().affinity, other);
    }
}

#[test]
fn supervised_cpu_sets_require_the_native_owner_and_a_successful_transfer() {
    use CapabilityError::*;
    let mut m = manager();
    install(&mut m, 4, 204); // supervisor on CPU 0
    install(&mut m, 2, 202);
    m.install_process(3, 4, 203, 230, 231, 232, 0, 3, 0, 0, 4096, 8192).unwrap();
    m.initialize_guest_cpus(3, None).unwrap();
    assert_eq!(m.supervised_affinity(4, 3, 0, |_, _| unreachable!()), Err(PermissionDenied));
    m.seal_capabilities(3).unwrap();
    m.remember_fork_home(3, 2);
    assert_eq!(m.supervised_affinity(2, 3, 1, |_, _| unreachable!()), Err(PermissionDenied));
    assert_eq!(m.supervised_affinity(4, 3, 16, |_, _| unreachable!()), Err(InvalidArgument));
    assert_eq!(m.supervised_affinity(4, 3, 8, |_, _| Err(IllegalOperation)), Err(IllegalOperation));
    assert_eq!(m.supervised_affinity(4, 3, 0, |_, _| unreachable!()), Ok(15));
    let task = m.find_entry_by_pid(3).unwrap();
    assert_eq!((task.affinity, task.pending_fork_home()), (0, Some(2)));
    assert_eq!(m.supervised_affinity(4, 3, 24, |pcb, cpu| {
        assert_eq!((pcb, cpu), (231, 3));
        Ok(())
    }), Ok(8));
    m.finish_fork_placement(3, |_, _| unreachable!());
    m.prefer_supervisor_cpu(4, 3, |_, _| unreachable!()).unwrap();
    assert_eq!(m.burst_placement(4, 3, true, |_, _| unreachable!()), Ok(false));
    let task = m.find_entry_by_pid(3).unwrap();
    assert_eq!((task.affinity, task.pending_fork_home()), (3, None));
    assert_eq!(m.supervised_affinity(4, 3, Word::MAX, |_, _| unreachable!()), Ok(15));
    assert_eq!(m.burst_placement(4, 3, true, |_, _| Ok(())), Ok(true));
    assert_eq!(m.supervised_affinity(4, 3, 1, |_, _| unreachable!()), Ok(1));
    assert_eq!(m.burst_placement(4, 3, false, |_, _| unreachable!()), Ok(false));
}

#[test]
fn constrained_children_span_sparse_masks_and_explicit_boot_placement_stays_fixed() {
    for cores in [1, 4, 64] {
        let mut m = ProcessManager::new_alpha(1, 2, 99, 3, 4096, &[], cores).unwrap();
        install(&mut m, 4, 204);
        m.install_process(3, 4, 203, 230, 231, 232, 0, 3, 0, 0, 4096, 8192).unwrap();
        m.seal_capabilities(3).unwrap();
        assert_eq!(m.supervised_affinity(4, 3, 0, |_, _| unreachable!()), Ok(1));
        assert_eq!(m.supervised_affinity(4, 3, 2, |_, _| unreachable!()), Err(CapabilityError::InvalidArgument));
        m.initialize_guest_cpus(3, None).unwrap();
        let all = Word::MAX >> (64 - cores);
        assert_eq!(m.supervised_affinity(4, 3, 0, |_, _| unreachable!()), Ok(all));
        let parent = m.find_entry_by_pid(3).unwrap();
        assert_eq!(m.constrained_child_cpu(&parent, 11), None);
        if cores == 1 { continue; }
        let mask = 1 | (1 << (cores - 1));
        assert_eq!(m.supervised_affinity(4, 3, mask, |_, _| unreachable!()), Ok(mask));
        let parent = m.find_entry_by_pid(3).unwrap();
        for pid in [10, 11] {
            let cpu = m.constrained_child_cpu(&parent, pid).unwrap();
            assert_eq!(cpu, if pid == 10 { 0 } else { cores - 1 });
            m.install_process(pid, 4, 200+pid, 300+pid, 400+pid, 500+pid, 0, pid,
                cpu, 0, 4096, 8192).unwrap();
            m.seal_capabilities(pid).unwrap();
            m.initialize_guest_cpus(pid, Some(&parent)).unwrap();
            assert_eq!(m.supervised_affinity(4, pid, 0, |_, _| unreachable!()), Ok(mask));
        }
    }
}

#[test]
fn sealed_fork_moves_once_only_after_a_successful_pcb_update() {
    let mut m = ProcessManager::new_alpha(1, 2, 99, 3, 4096, &[], 4).unwrap();
    m.install_process(3, 0, 203, 204, 205, 206, 207, 3, 0, 0, 0x200000, 0x400000).unwrap();
    m.remember_fork_home(3, 1);
    m.finish_fork_placement(3, |_, _| unreachable!());
    m.seal_capabilities(3).unwrap();
    m.remember_fork_home(3, 4);
    m.finish_fork_placement(3, |_, _| unreachable!());
    assert_eq!(m.find_entry_by_pid(3).unwrap().pending_fork_home(), None);
    m.remember_fork_home(3, 2);
    assert_eq!(m.find_entry_by_pid(3).unwrap().pending_fork_home(), Some(2));
    m.finish_fork_placement(3, |pcb, home| {
        assert_eq!((pcb, home), (205, 2));
        Err(CapabilityError::InvalidArgument)
    });
    assert_eq!(m.active_core_mask(), 1);
    m.finish_fork_placement(3, |_, _| Ok(()));
    assert_eq!(m.active_core_mask(), 5);
    assert_eq!(m.find_entry_by_pid(3).unwrap().affinity, 2);
    assert_eq!(m.find_entry_by_pid(3).unwrap().pending_fork_home(), None);
    m.finish_fork_placement(3, |_, _| unreachable!());
}

#[test]
fn active_core_mask_uses_allocated_affinities_not_the_online_count() {
    let mut manager = manager();
    for pid in 1..=6 {
        let affinity = manager.allocate_affinity();
        let root = pid + 200;
        manager
            .install_process(
                pid,
                0,
                root,
                root + 1,
                root + 2,
                root + 3,
                root + 4,
                pid,
                affinity,
                0,
                0x200000,
                0x400000,
            )
            .unwrap();
    }
    let expected = if nanami_core::process::SAME_CORE_DIAGNOSTIC {
        1
    } else {
        0xf
    };
    assert_eq!(manager.active_core_mask(), expected);
    assert_eq!(manager.online_core_count(), 4);
}

fn install(manager: &mut ProcessManager, pid: usize, root: usize) {
    manager
        .install_process(
            pid,
            0,
            root,
            root + 1,
            root + 2,
            root + 3,
            root + 4,
            pid,
            pid % 4,
            0,
            0x200000,
            0x400000,
        )
        .unwrap();
}

#[test]
fn lookup_handles_out_of_order_install_replacement_missing_and_alpha() {
    let mut manager = manager();
    for pid in [55, 3, 901, 2, 16] {
        install(&mut manager, pid, pid + 200);
    }
    for pid in [2, 3, 16, 55, 901] {
        assert_eq!(manager.find_entry_by_pid(pid).unwrap().root_slot, pid + 200);
    }
    assert!(manager.find_entry_by_pid(54).is_none());
    assert!(manager.find_entry_by_pid(usize::MAX).is_none());
    assert_eq!(manager.find_entry_by_pid(0).unwrap().root_node, 1);
    install(&mut manager, 16, 987);
    assert_eq!(manager.find_entry_by_pid(16).unwrap().root_slot, 987);
    assert_eq!(manager.statistics().running, 5);
}

#[test]
fn process_entry_hints_cover_the_hot_set_without_lookup_allocation() {
    let mut manager = manager();
    for pid in (1..=64).rev() { install(&mut manager, pid, 200 + pid); }
    let entries: Vec<_> = manager.entries().filter(|entry| entry.pid != 0).collect();
    let mut old_comparisons = 0;
    for pid in 1..=64 {
        entries.binary_search_by_key(&pid, |entry| { old_comparisons += 1; entry.pid }).unwrap();
        assert!(manager.entry_hint_hit(pid));
    }
    PROTECT_ALLOCATIONS.with(|count| count.set(Some(0)));
    let mut correct = true;
    for pid in 1..=64 {
        correct &= manager.find_entry_by_pid(pid).unwrap().root_slot == 200 + pid;
        correct &= manager.memory_owner_pid(pid) == pid;
        correct &= manager.memory_root_node(pid) == Some(201 + pid);
    }
    let allocations = PROTECT_ALLOCATIONS.with(|count| count.replace(None).unwrap());
    assert!(correct);
    assert_eq!(allocations, 0);
    assert!(old_comparisons > 64 * 4);
    println!("PROCESS-ENTRY-HINTS entries=64 old-pid-comparisons={old_comparisons} verified-hits=64 lookup-allocations=0 metadata-bytes=512");
}

#[test]
fn process_vm_hints_cover_the_hot_set_without_lookup_allocation() {
    let mut manager = manager();
    for pid in (1..=64).rev() {
        install(&mut manager, pid, 200 + pid);
        manager.ensure_vm_space_for_pid(pid).unwrap();
        manager.vm_space_mut(pid).unwrap().record_frame(0x1000, pid).unwrap();
    }
    let sorted_pids: Vec<usize> = (1..=64).collect();
    let mut old_comparisons = 0;
    for pid in 1..=64 {
        sorted_pids.binary_search_by_key(&pid, |key| { old_comparisons += 1; *key }).unwrap();
        assert!(manager.vm_hint_hit(pid));
    }
    PROTECT_ALLOCATIONS.with(|count| count.set(Some(0)));
    let mut correct = true;
    for pid in 1..=64 {
        correct &= manager.vm_space(pid).unwrap().find_frame(0x1000) == Some(pid);
        correct &= manager.vm_space_mut(pid).unwrap().find_frame(0x1000) == Some(pid);
    }
    let allocations = PROTECT_ALLOCATIONS.with(|count| count.replace(None).unwrap());
    assert!(correct);
    assert_eq!(allocations, 0);
    assert!(old_comparisons > 64 * 4);
    println!("PROCESS-VM-HINTS entries=64 old-sorted-pid-comparisons={old_comparisons} verified-hits=64 lookup-allocations=0 metadata-bytes=512");
}

#[test]
fn vm_hints_preserve_owner_retarget_reset_and_exact_pid_row_cleanup() {
    let mut manager = manager();
    for pid in [129, 65, 2, 1, usize::MAX] {
        install(&mut manager, pid, if pid == usize::MAX { 777 } else { 200 + pid });
        manager.ensure_vm_space_for_pid(pid).unwrap();
        manager.vm_space_mut(pid).unwrap().record_frame(0x1000, pid).unwrap();
    }
    assert!(!manager.vm_hint_hit(129));
    assert!(manager.vm_hint_hit(1));
    assert!(manager.vm_space(193).is_none());
    manager.share_address_space(2, 65).unwrap();
    manager.vm_space_mut(2).unwrap().record_frame(0x2000, 777).unwrap();
    assert_eq!(manager.vm_space(65).unwrap().find_frame(0x2000), Some(777));
    manager.discard_process_artifacts(2, 202); // Remove row2, never its owner65.
    assert!(!manager.vm_hint_hit(2));
    assert_eq!(manager.vm_space(2).unwrap().find_frame(0x2000), Some(777));
    manager.ensure_vm_space_for_pid(2).unwrap();
    install(&mut manager, 2, 444); // New task data points back at its own empty row.
    assert_eq!(manager.vm_space(2).unwrap().find_frame(0x1000), None);
    manager.vm_space_mut(2).unwrap().record_frame(0x1000, 42).unwrap();
    manager.reset_runtime_memory_for_exec(2, 0, 0x200000, 0x400000).unwrap();
    assert!(manager.vm_hint_hit(2));
    assert_eq!(manager.vm_space(2).unwrap().find_frame(0x1000), None);
    manager.share_address_space(1, 65).unwrap();
    manager.mark_exited(65, 1, 0).unwrap();
    manager.reap_process(65, true).unwrap();
    assert!(manager.vm_space(1).is_none());
    install(&mut manager, 65, 888);
    manager.ensure_vm_space_for_pid(65).unwrap();
    manager.vm_space_mut(65).unwrap().record_frame(0x1000, 999).unwrap();
    assert_eq!(manager.vm_space(1).unwrap().find_frame(0x1000), Some(999));
    // Pre-install rows must work without ProcessEntry lookup succeeding.
    manager.ensure_vm_space_for_pid(77).unwrap();
    assert!(manager.find_entry_by_pid(77).is_none());
    manager.vm_space_mut(77).unwrap().record_frame(0x1000, 77).unwrap();
    manager.discard_process_artifacts(77, 3977);
    assert!(manager.vm_space(77).is_none());
    for turn in 1..=100 {
        let pid = 1024 + turn * 64 + 1;
        manager.ensure_vm_space_for_pid(pid).unwrap();
        manager.vm_space_mut(pid).unwrap().record_frame(0x1000, pid).unwrap();
        assert_eq!(manager.vm_space(pid).unwrap().find_frame(0x1000), Some(pid));
        assert_eq!(manager.vm_space(129).unwrap().find_frame(0x1000), Some(129));
        assert_eq!(manager.vm_space(usize::MAX).unwrap().find_frame(0x1000), Some(usize::MAX));
        manager.discard_process_artifacts(pid, 3000 + turn);
        assert!(manager.vm_space(pid).is_none());
    }
    assert_eq!(manager.vm_space(1).unwrap().find_frame(0x1000), Some(999));
    assert!(manager.vm_space(0).is_none()); // Bootstrap remains a separate tracker.
}

#[test]
fn process_entry_hint_collisions_shifts_replacement_and_dangling_owner_keep_exact_identity() {
    let mut manager = manager();
    let mut expected = std::collections::BTreeMap::new();
    for (pid, root) in [(129, 329), (1, 201), (66, 266), (2, 202), (65, 265), (usize::MAX, 777)] {
        install(&mut manager, pid, root);
        expected.insert(pid, root);
    }
    assert!(!manager.entry_hint_hit(129));
    assert!(manager.entry_hint_hit(65));
    for (&pid, &root) in &expected { assert_eq!(manager.find_entry_by_pid(pid).unwrap().root_slot, root); }
    install(&mut manager, 65, 999);
    expected.insert(65, 999);
    manager.share_address_space(2, 65).unwrap();
    assert_eq!(manager.memory_root_node(2), Some(1000));
    manager.mark_exited(65, 1, 0).unwrap();
    manager.reap_process(65, true).unwrap();
    expected.remove(&65);
    assert_eq!(manager.memory_root_node(2), None);
    assert!(manager.memory_context(2).is_none());
    assert!(manager.find_entry_by_pid(65).is_none());
    assert_eq!(manager.memory_owner_pid(2), 65);
    install(&mut manager, 65, 888);
    expected.insert(65, 888);
    assert_eq!(manager.memory_root_node(2), Some(889));
    for turn in 1..=100 {
        let pid = 1024 + turn * 64 + 1;
        install(&mut manager, pid, 2000 + turn);
        for (&saved, &root) in &expected { assert_eq!(manager.find_entry_by_pid(saved).unwrap().root_slot, root); }
        assert_eq!(manager.find_entry_by_pid(pid).unwrap().root_slot, 2000 + turn);
        assert!(manager.find_entry_by_pid(pid + 64).is_none());
        manager.mark_exited(pid, 1, 0).unwrap();
        manager.reap_process(pid, true).unwrap();
        assert!(manager.find_entry_by_pid(pid).is_none());
    }
    for pid in [2, 65, 1, 66, 129, usize::MAX] {
        manager.mark_exited(pid, 1, 0).unwrap();
        manager.reap_process(pid, true).unwrap();
        expected.remove(&pid);
        for (&saved, &root) in &expected { assert_eq!(manager.find_entry_by_pid(saved).unwrap().root_slot, root); }
    }
    assert_eq!(manager.statistics().running, 0);
    assert_eq!(manager.find_entry_by_pid(0).unwrap().root_node, 1);
}

#[test]
fn failed_vm_handoff_quarantines_siblings_but_not_another_owner() {
    let mut manager = manager();
    for pid in [7, 8, 31] { install(&mut manager, pid, 200 + pid); }
    manager.share_address_space(31, 7).unwrap();
    manager.quarantine_vm_group(7);
    for pid in [7, 31] {
        assert!(manager.find_entry_by_pid(pid).unwrap().resource_quarantined);
    }
    for pid in [0, 8] {
        assert!(!manager.find_entry_by_pid(pid).unwrap().resource_quarantined);
    }
}

#[test]
fn owner_reads_are_current_and_owned_entry_lookups_remain_snapshots() {
    let mut manager = manager();
    install(&mut manager, 31, 231);
    install(&mut manager, 7, 207);
    let before = manager.find_entry_by_pid(31).unwrap();
    assert_eq!(manager.memory_owner_pid(31), 31);
    manager.share_address_space(31, 7).unwrap();
    assert_eq!(manager.memory_owner_pid(31), 7);
    assert_eq!(before.memory_owner, 31);
    let shared = manager.find_entry_by_pid(31).unwrap();
    assert_eq!(shared.memory_owner, 7);
    install(&mut manager, 31, 999);
    assert_eq!(manager.memory_owner_pid(31), 31);
    assert_eq!(shared.root_slot, 231);
    assert_eq!(manager.find_entry_by_pid(31).unwrap().root_slot, 999);
    assert_eq!(manager.memory_owner_pid(usize::MAX), usize::MAX);
    assert_eq!(manager.memory_owner_pid(0), 0);
}

#[test]
fn reap_preserves_other_pid_and_vm_lookups_and_slot_reuse() {
    let mut manager = manager();
    for pid in [10, 7, 3, 8, 15] {
        install(&mut manager, pid, pid + 200);
        manager.ensure_vm_space_for_pid(pid).unwrap();
        manager
            .vm_space_mut(pid)
            .unwrap()
            .record_frame(0x1000, pid + 1234)
            .unwrap();
    }
    assert_eq!(
        manager.reap_process(7, true),
        Err(CapabilityError::IllegalOperation)
    );
    for pid in [7, 15, 3] {
        manager.mark_exited(pid, 1, 0).unwrap();
        assert!(manager.find_entry_by_pid(pid).unwrap().exited);
        manager.reap_process(pid, true).unwrap();
        assert!(manager.find_entry_by_pid(pid).is_none());
        assert!(manager.vm_space_mut(pid).is_none());
    }
    for pid in [8, 10] {
        assert_eq!(
            manager.vm_space_mut(pid).unwrap().find_frame(0x1000),
            Some(pid + 1234)
        );
        assert!(manager.find_entry_by_pid(pid).is_some());
    }
    assert_eq!(
        manager.reap_process(0, true),
        Err(CapabilityError::PermissionDenied)
    );
    let (pid, slot) = manager.alloc_process_slot().unwrap();
    install(&mut manager, pid, slot);
    manager.mark_exited(pid, 1, 0).unwrap();
    manager.reap_process(pid, true).unwrap();
    let (next_pid, next_slot) = manager.alloc_process_slot().unwrap();
    assert!(next_pid > pid);
    assert_eq!(slot, next_slot);
}

#[test]
fn exec_reset_and_failed_spawn_discard_do_not_change_other_spaces() {
    let mut manager = manager();
    for pid in [30, 10, 20] {
        install(&mut manager, pid, pid + 200);
        manager.ensure_vm_space_for_pid(pid).unwrap();
        manager
            .vm_space_mut(pid)
            .unwrap()
            .record_frame(4096, pid)
            .unwrap();
        // Repeated ensure must not reset an existing VM.
        manager.ensure_vm_space_for_pid(pid).unwrap();
    }
    manager
        .reset_runtime_memory_for_exec(20, 0, 0x200000, 0x400000)
        .unwrap();
    assert_eq!(manager.vm_space_mut(20).unwrap().find_frame(4096), None);
    manager.discard_process_artifacts(10, 210);
    assert!(manager.vm_space_mut(10).is_none());
    assert_eq!(manager.vm_space_mut(30).unwrap().find_frame(4096), Some(30));
    manager.ensure_vm_space_for_pid(5).unwrap();
    assert_eq!(manager.vm_space_mut(30).unwrap().find_frame(4096), Some(30));
}

#[test]
#[ignore = "host microbenchmark; excludes IPC and insertion/removal"]
fn process_lookup_benchmark() {
    use std::{hint::black_box, time::Instant};
    for count in [16, 64, 256, 1024] {
        let mut manager = manager();
        for pid in 1..=count {
            install(&mut manager, pid, pid + 200);
            manager.ensure_vm_space_for_pid(pid).unwrap();
        }
        let mut samples = Vec::new();
        for _ in 0..5 {
            let start = Instant::now();
            for i in 0..200_000 {
                let pid = black_box((i * 17) % count + 1);
                black_box(manager.find_entry_by_pid(pid).unwrap().address_space);
                black_box(manager.vm_space_mut(pid).unwrap());
            }
            samples.push(start.elapsed().as_nanos() / 200_000);
        }
        samples.sort();
        println!("{count} processes: {} ns per entry+VM lookup", samples[2]);
    }
}

#[test]
fn repeated_install_reap_and_reuse_preserve_lookup_invariants() {
    let mut manager = manager();
    let mut live = std::collections::BTreeMap::new();
    let mut random = 12345u64;
    for operation in 0..1000 {
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
        let pid = (random >> 32) as usize % 64 + 1;
        if operation % 3 == 0 && live.remove(&pid).is_some() {
            manager.mark_exited(pid, 1, 0).unwrap();
            manager.reap_process(pid, false).unwrap();
            assert!(manager.find_entry_by_pid(pid).is_none());
            assert!(manager.vm_space_mut(pid).is_none());
        } else {
            let root = operation + 200;
            install(&mut manager, pid, root);
            manager.ensure_vm_space_for_pid(pid).unwrap();
            manager
                .vm_space_mut(pid)
                .unwrap()
                .record_frame(4096, root)
                .unwrap();
            live.insert(pid, root);
        }
        assert_eq!(manager.statistics().running, live.len());
        for (&pid, &root) in &live {
            assert_eq!(manager.find_entry_by_pid(pid).unwrap().root_slot, root);
            assert_eq!(
                manager.vm_space_mut(pid).unwrap().find_frame(4096),
                Some(root)
            );
        }
    }
}

#[test]
fn only_a_distributed_fork_can_move_back_to_its_supervisor() {
    let mut m = manager();
    m.install_process(2, 0, 202, 204, 205, 206, 207, 2, 0, 0, 0x200000, 0x400000).unwrap();
    m.install_process(3, 2, 203, 214, 215, 216, 217, 3, 0, 0, 0x200000, 0x400000).unwrap();
    assert_eq!(m.prefer_supervisor_cpu(2, 3, |_, _| unreachable!()), Err(CapabilityError::PermissionDenied));
    m.seal_capabilities(3).unwrap();
    m.prefer_supervisor_cpu(2, 3, |_, _| unreachable!()).unwrap();
    m.remember_fork_home(3, 2);
    m.prefer_supervisor_cpu(2, 3, |_, _| unreachable!()).unwrap();
    assert_eq!(m.find_entry_by_pid(3).unwrap().pending_fork_home(), Some(2));
    m.finish_fork_placement(3, |_, _| Ok(()));
    assert_eq!(m.prefer_supervisor_cpu(0, 3, |_, _| unreachable!()), Err(CapabilityError::PermissionDenied));
    let failure = m.prefer_supervisor_cpu(2, 3, |pcb, cpu| {
        assert_eq!((pcb, cpu), (215, 0));
        Err(CapabilityError::InvalidArgument)
    });
    assert_eq!(failure, Err(CapabilityError::InvalidArgument));
    assert_eq!(m.find_entry_by_pid(3).unwrap().affinity, 2);
    m.prefer_supervisor_cpu(2, 3, |_, _| Ok(())).unwrap();
    assert_eq!(m.find_entry_by_pid(3).unwrap().affinity, 0);
    m.prefer_supervisor_cpu(2, 3, |_, _| unreachable!()).unwrap();
    m.finish_fork_placement(3, |_, _| unreachable!());
}

#[test]
fn distributed_placement_is_bound_to_a_live_child_and_its_reaper() {
    let mut m = manager();
    install(&mut m, 2, 202);
    install(&mut m, 4, 224);
    let child = |m: &mut ProcessManager| {
        m.install_process(3, 2, 213, 214, 215, 216, 217, 3, 2, 0, 0x200000, 0x400000).unwrap();
        m.seal_capabilities(3).unwrap();
    };
    let denied = Err(CapabilityError::PermissionDenied);
    child(&mut m);
    m.remember_fork_home(3, 1);
    m.finish_fork_placement(3, |_, _| Ok(()));
    assert_eq!(m.prefer_supervisor_cpu(4, 3, |_, _| unreachable!()), denied);
    m.mark_exited(3, 1, 0).unwrap();
    assert_eq!(m.prefer_supervisor_cpu(2, 3, |_, _| unreachable!()), denied);
    m.reap_process(3, true).unwrap();

    child(&mut m);
    m.prefer_supervisor_cpu(2, 3, |_, _| unreachable!()).unwrap();
    m.remember_fork_home(3, 1);
    m.finish_fork_placement(3, |_, _| Ok(()));
    m.quarantine_resources(3).unwrap();
    assert_eq!(m.prefer_supervisor_cpu(2, 3, |_, _| unreachable!()), denied);
    assert_eq!(m.find_entry_by_pid(3).unwrap().affinity, 1);
}

#[test]
fn temporary_worker_locality_restores_only_its_assigned_cpu() {
    let mut m = manager();
    install(&mut m, 4, 224);
    install(&mut m, 2, 222);
    m.install_process(3, 4, 213, 214, 215, 216, 217, 3, 2, 0, 0x200000, 0x400000).unwrap();
    let denied = Err(CapabilityError::PermissionDenied);
    m.remember_worker_placement(3);
    assert_eq!(m.burst_placement(4, 3, true, |_, _| unreachable!()), denied);
    m.seal_capabilities(3).unwrap();
    assert_eq!(m.burst_placement(4, 3, true, |_, _| unreachable!()), Ok(false));
    m.remember_worker_placement(3);
    assert_eq!(m.burst_placement(2, 3, true, |_, _| unreachable!()), denied);
    let fail = CapabilityError::InvalidArgument;
    assert_eq!(m.burst_placement(4, 3, true, |_, _| Err(fail)), Err(fail));
    assert_eq!(m.find_entry_by_pid(3).unwrap().affinity, 2);
    for _ in 0..2 {
        assert_eq!(m.burst_placement(4, 3, true, |pcb, cpu| {
            assert_eq!((pcb, cpu), (215, 0));
            Ok(())
        }), Ok(true));
        assert_eq!(m.burst_placement(4, 3, true, |_, _| unreachable!()), Ok(true));
        assert_eq!(m.burst_placement(4, 3, false, |_, _| Err(fail)), Err(fail));
        assert_eq!(m.find_entry_by_pid(3).unwrap().affinity, 0);
        assert_eq!(m.burst_placement(4, 3, false, |pcb, cpu| {
            assert_eq!((pcb, cpu), (215, 2));
            Ok(())
        }), Ok(false));
        assert_eq!(m.find_entry_by_pid(3).unwrap().affinity, 2);
        m.prefer_supervisor_cpu(4, 3, |_, _| unreachable!()).unwrap();
    }
    m.mark_exited(3, 0, 0).unwrap();
    assert_eq!(m.burst_placement(4, 3, true, |_, _| unreachable!()), denied);
}

#[test]
fn temporary_locality_preserves_a_fork_leaders_poll_policy() {
    let mut m = manager();
    install(&mut m, 4, 224);
    m.install_process(3, 4, 213, 214, 215, 216, 217, 3, 0, 0, 0x200000, 0x400000).unwrap();
    m.seal_capabilities(3).unwrap();
    m.remember_fork_home(3, 2);
    assert_eq!(m.burst_placement(4, 3, true, |_, _| unreachable!()), Ok(false));
    m.finish_fork_placement(3, |_, _| Ok(()));
    assert_eq!(m.burst_placement(4, 3, true, |_, _| Ok(())), Ok(true));
    assert_eq!(m.burst_placement(4, 3, false, |_, _| Ok(())), Ok(false));
    m.prefer_supervisor_cpu(4, 3, |_, _| Ok(())).unwrap();
    assert_eq!(m.find_entry_by_pid(3).unwrap().affinity, 0);
    assert_eq!(m.burst_placement(4, 3, true, |_, _| unreachable!()), Ok(false));
}
