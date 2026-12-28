//! Index invariants, independent of the public-API baseline override harness.
#![allow(dead_code)]
extern crate alloc;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static FAIL_BYTES: Cell<usize> = const { Cell::new(0) };
}
fn fail_allocation(bytes: usize) -> bool {
    FAIL_BYTES.with(|fail| {
        if bytes != 0 && fail.get() == bytes {
            fail.set(0);
            true
        } else {
            false
        }
    })
}
struct TestAllocator;
unsafe impl GlobalAlloc for TestAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if fail_allocation(layout.size()) {
            return core::ptr::null_mut();
        }
        System.alloc(layout)
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if fail_allocation(size) {
            return core::ptr::null_mut();
        }
        System.realloc(pointer, layout, size)
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        System.dealloc(pointer, layout);
    }
}
#[global_allocator]
static ALLOCATOR: TestAllocator = TestAllocator;

mod production {
    include!("../../nanami/src/nanami_core/physical_allocator.rs");

    #[cfg(test)]
    mod tests {
        use super::*;
        const BASE: usize = 4096;

        fn status(result: Result<(), PhysicalAllocError>) -> u8 {
            match result {
                Ok(()) => 0,
                Err(PhysicalAllocError::InvalidArgument) => 1,
                Err(PhysicalAllocError::PermissionDenied) => 2,
                Err(PhysicalAllocError::OutOfMemory) => 3,
            }
        }

        fn linear_add_block(pool: &mut BuddyPool, mut base: usize, mut order: usize,
            probes: &mut usize) -> Result<(), PhysicalAllocError> {
            loop {
                while pool.free_lists.len() <= order { pool.free_lists.push(Vec::new()); }
                let count = block_pages(order)?;
                if base % count != 0 { return Err(PhysicalAllocError::InvalidArgument); }
                let buddy = base ^ count;
                let mut duplicate = false;
                let found = pool.free_lists[order].iter().position(|&page| {
                    *probes += 1;
                    duplicate |= page == base;
                    page == buddy
                });
                if let Some(index) = found {
                    pool.free_lists[order].swap_remove(index);
                    base = base.min(buddy);
                    order = order.checked_add(1).ok_or(PhysicalAllocError::InvalidArgument)?;
                } else {
                    if !duplicate { pool.free_lists[order].push(base); }
                    return Ok(());
                }
            }
        }

        fn linear_add_range(pool: &mut BuddyPool, mut base: usize, mut pages: usize,
            probes: &mut usize) -> Result<(), PhysicalAllocError> {
            while pages != 0 {
                let order = largest_aligned_order(base, pages)?;
                linear_add_block(pool, base, order, probes)?;
                let count = block_pages(order)?;
                base = base.checked_add(count).ok_or(PhysicalAllocError::InvalidArgument)?;
                pages -= count;
            }
            Ok(())
        }

        fn check_free_indexes(pool: &BuddyPool) {
            if pool.free_indexes.len() < usize::BITS as usize {
                assert_eq!(pool.indexed_orders >> pool.free_indexes.len(), 0);
            }
            for (order, index) in pool.free_indexes.iter().enumerate() {
                assert_eq!(index.active(), pool.indexed_orders & (1usize << order) != 0);
                if !index.active() { continue; }
                let pages = &pool.free_lists[order];
                index.assert_consistent(pages);
                for (position, &page) in pages.iter().enumerate() {
                    assert_eq!(index.find(pages, page), Some(position));
                }
            }
        }

        // Original complete preflight followed by a fresh first search.
        fn original_allocate(pool: &mut BuddyPool, base: usize, pages: usize)
            -> Result<(), PhysicalAllocError>
        {
            if pages == 0 { return Err(PhysicalAllocError::InvalidArgument); }
            let end = base.checked_add(pages).ok_or(PhysicalAllocError::InvalidArgument)?;
            let mut current = base;
            while current < end {
                let Some((order, _, block)) = pool.find_containing_block(current) else {
                    return Err(PhysicalAllocError::OutOfMemory);
                };
                let count = block_pages(order).map_err(|_| PhysicalAllocError::OutOfMemory)?;
                let limit = block.checked_add(count).ok_or(PhysicalAllocError::OutOfMemory)?;
                current = limit.min(end);
            }
            current = base;
            while current < end {
                let (order, index, block) = pool.find_containing_block(current)
                    .ok_or(PhysicalAllocError::OutOfMemory)?;
                let limit = block.checked_add(block_pages(order)?)
                    .ok_or(PhysicalAllocError::InvalidArgument)?;
                pool.free_lists[order].swap_remove(index);
                if block < current { linear_add_range(pool, block, current - block, &mut 0)?; }
                let allocated_end = limit.min(end);
                if allocated_end < limit { linear_add_range(pool, allocated_end, limit - allocated_end, &mut 0)?; }
                current = allocated_end;
            }
            Ok(())
        }

        #[test]
        fn buddy_range_preflight_and_mutation_match_original_exact_lists() {
            let pools = [
                vec![vec![100, 101], vec![102], vec![104]],
                vec![vec![0, 1, 1], vec![2], vec![4]],
                vec![vec![], vec![], vec![8, 0]],
                vec![vec![usize::MAX], vec![usize::MAX - 1]],
            ];
            let mut cases = 0;
            for lists in pools {
                for base in [0, 1, 3, 8, 99, 100, 101, 102, 105, usize::MAX - 1] {
                    for pages in [0, 1, 2, 3, 8, 16, usize::MAX] {
                        let mut actual = BuddyPool { free_lists: lists.clone(), ..BuddyPool::new() };
                        let mut expected = BuddyPool { free_lists: lists.clone(), ..BuddyPool::new() };
                        let before = actual.free_lists.clone();
                        let a = status(actual.allocate_range(base, pages));
                        let b = status(original_allocate(&mut expected, base, pages));
                        assert_eq!(a, b, "base={base} pages={pages}");
                        assert_eq!(actual.free_lists, expected.free_lists);
                        if a != 0 { assert_eq!(actual.free_lists, before); }
                        cases += 1;
                    }
                }
            }
            println!("BUDDY-VALIDATED exact-list-cases={cases}");
            let mut actual = BuddyPool::new();
            actual.add_range(BASE, 512).unwrap_or_else(|_| panic!("test region"));
            let mut expected = BuddyPool { free_lists: actual.free_lists.clone(), ..BuddyPool::new() };
            let mut live = Vec::new();
            let mut seed = 0x9a72_13f5u32;
            for step in 0..10_000 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                if seed % 3 == 0 && !live.is_empty() {
                    let (base, pages) = live.swap_remove(seed as usize % live.len());
                    assert_eq!(status(actual.add_range(base, pages)),
                        status(linear_add_range(&mut expected, base, pages, &mut 0)));
                } else {
                    let base = BASE + (seed as usize >> 4) % 512;
                    let pages = 1 + (seed as usize >> 15) % 32;
                    let result = status(actual.allocate_range(base, pages));
                    assert_eq!(result, status(original_allocate(&mut expected, base, pages)));
                    if result == 0 { live.push((base, pages)); }
                }
                assert_eq!(actual.free_lists, expected.free_lists, "step={step}");
                check_free_indexes(&actual);
            }
            println!("BUDDY-VALIDATED churn-steps=10000");
        }

        #[test]
        fn buddy_range_search_work_keeps_full_preflight_before_any_mutation() {
            let mut counts = Vec::new();
            for (base, pages) in [(105, 1), (100, 8), (100, 9)] {
                let mut pool = BuddyPool { free_lists: vec![vec![100, 101], vec![102], vec![104]], ..BuddyPool::new() };
                let before = pool.free_lists.clone();
                take_containing_searches();
                let result = status(pool.allocate_range(base, pages));
                counts.push(take_containing_searches());
                if pages == 9 {
                    assert_eq!(result, 3);
                    assert_eq!(pool.free_lists, before);
                } else {
                    assert_eq!(result, 0);
                }
            }
            println!("BUDDY-VALIDATED single/multi/hole-searches={counts:?}");
            assert_eq!(counts, [1, 7, 5]);
        }

        #[test]
        fn fragmented_free_blocks_keep_exact_lists_and_avoid_quadratic_merging_searches() {
            let mut pool = BuddyPool::new();
            let mut linear = BuddyPool::new();
            let blocks = 8192;
            let mut old_probes = 0;
            BLOCK_PROBES.store(0, core::sync::atomic::Ordering::Relaxed);
            for offset in 0..blocks {
                let page = BASE + offset * 2;
                assert!(pool.add_block(page, 0).is_ok());
                assert!(linear_add_block(&mut linear, page, 0, &mut old_probes).is_ok());
            }
            assert_eq!(pool.free_lists, linear.free_lists);
            assert!(pool.free_indexes[0].active());
            for offset in 0..blocks {
                let page = BASE + offset * 2 + 1;
                assert!(pool.add_block(page, 0).is_ok());
                assert!(linear_add_block(&mut linear, page, 0, &mut old_probes).is_ok());
                assert_eq!(pool.free_lists, linear.free_lists);
                if offset % 512 == 0 { check_free_indexes(&pool); }
            }
            let actual_probes = BLOCK_PROBES.swap(0, core::sync::atomic::Ordering::Relaxed);
            assert_eq!(pool.free_page_count(), blocks * 2);
            assert!(actual_probes * 16 < old_probes, "old={old_probes} new={actual_probes}");
            println!("BUDDY-FREE-INDEX blocks={blocks} old-probes={old_probes} new-probes={actual_probes}");
            check_free_indexes(&pool);
        }

        #[test]
        fn indexed_containing_searches_preserve_gaps_dense_positions_and_order() {
            let mut pool = BuddyPool::new();
            for page in 0..4096 { assert!(pool.add_block(BASE + page * 2, 0).is_ok()); }
            BLOCK_PROBES.store(0, core::sync::atomic::Ordering::Relaxed);
            let mut linear_probes = 0;
            for page in BASE..BASE + 8192 {
                let expected = pool.free_lists[0].iter().position(|&base| {
                    linear_probes += 1;
                    base == page
                }).map(|position| (0, position, page));
                assert_eq!(pool.find_containing_block(page), expected);
            }
            let probes = BLOCK_PROBES.swap(0, core::sync::atomic::Ordering::Relaxed);
            assert!(probes * 64 < linear_probes);
            println!("BUDDY-CONTAINING-INDEX queries=8192 old-probes={linear_probes} new-probes={probes}");
            for page in (0..4096).rev() {
                assert!(pool.allocate_range(BASE + page * 2, 1).is_ok());
                check_free_indexes(&pool);
            }
            assert_eq!(pool.free_page_count(), 0);
        }

        #[test]
        fn small_pool_churn_never_allocates_optional_lookup_metadata() {
            let mut pool = BuddyPool::new();
            assert!(pool.add_range(BASE, 4096).is_ok());
            let mut random = 7usize;
            for _ in 0..4000 {
                random = random.wrapping_mul(1664525).wrapping_add(1013904223);
                let page = BASE + random % 4096;
                assert!(pool.allocate_range(page, 1).is_ok());
                assert!(pool.add_range(page, 1).is_ok());
                assert!(pool.free_indexes.is_empty());
                assert_eq!(pool.indexed_orders, 0);
                assert_eq!(pool.free_page_count(), 4096);
            }
        }

        #[test]
        fn lazy_free_index_header_allocation_failure_keeps_the_original_vector() {
            let mut pool = BuddyPool::new();
            for page in 0..64 { assert!(pool.add_block(BASE + page * 2, 0).is_ok()); }
            assert!(pool.free_indexes.is_empty());
            crate::FAIL_BYTES.with(|fail| fail.set(core::mem::size_of::<FreeBlockIndex>()));
            assert!(pool.add_block(BASE + 128, 0).is_ok());
            assert_eq!(crate::FAIL_BYTES.with(|fail| fail.replace(0)), 0);
            assert!(pool.free_indexes.is_empty());
            assert_eq!(pool.indexed_orders, 0);
            assert_eq!(pool.free_page_count(), 65);
            assert!(pool.add_block(BASE + 130, 0).is_ok());
            assert_ne!(pool.indexed_orders, 0);
            check_free_indexes(&pool);
        }

        #[test]
        fn optional_free_block_index_failure_preserves_every_free_page_and_can_recover() {
            let mut pool = BuddyPool::new();
            for page in 0..64 { assert!(pool.add_block(BASE + page * 2, 0).is_ok()); }
            assert_eq!(pool.indexed_orders, 0);
            assert!(pool.free_indexes.is_empty());
            crate::FAIL_BYTES.with(|fail| fail.set(256 * core::mem::size_of::<usize>()));
            assert!(pool.add_block(BASE + 128, 0).is_ok());
            assert_eq!(crate::FAIL_BYTES.with(|fail| fail.replace(0)), 0);
            assert!(!pool.free_indexes[0].active());
            for page in 65..257 { assert!(pool.add_block(BASE + page * 2, 0).is_ok()); }
            assert!(pool.free_indexes[0].active());
            let mut capacity = 257;
            // Grow to exactly half the current bucket count, then fail the
            // next optional rehash without failing the dense vector growth.
            while capacity < 512 {
                assert!(pool.add_block(BASE + capacity * 2, 0).is_ok());
                capacity += 1;
            }
            crate::FAIL_BYTES.with(|fail| fail.set(2048 * core::mem::size_of::<usize>()));
            assert!(pool.add_block(BASE + capacity * 2, 0).is_ok());
            assert_eq!(crate::FAIL_BYTES.with(|fail| fail.replace(0)), 0);
            assert!(!pool.free_indexes[0].active());
            assert_eq!(pool.free_page_count(), 513);
            for page in (0..513).rev() {
                assert!(pool.allocate_range(BASE + page * 2, 1).is_ok());
            }
            assert_eq!(pool.free_page_count(), 0);
            for page in 0..128 { assert!(pool.add_block(BASE + page * 2, 0).is_ok()); }
            assert!(pool.free_indexes[0].active());
            check_free_indexes(&pool);
        }

        #[test]
        fn overflow_and_duplicate_legacy_blocks_fall_back_to_original_search_semantics() {
            let mut pool = BuddyPool::new();
            for page in 0..128 { assert!(pool.add_block(BASE + page * 2, 0).is_ok()); }
            assert!(pool.free_indexes[0].active());
            assert_eq!(status(pool.add_range(usize::MAX, 1)), 1);
            assert!(!pool.free_indexes[0].active());
            assert!(pool.find_containing_block(usize::MAX).is_none());
            for invalid in [BASE, usize::MAX] {
                let mut pool = BuddyPool::new();
                pool.free_lists.push((0..128).map(|page| BASE + page * 2).collect());
                pool.free_lists[0].push(invalid);
                let mut linear = BuddyPool { free_lists: pool.free_lists.clone(), ..BuddyPool::new() };
                assert_eq!(status(pool.add_block(BASE + 4096, 0)),
                    status(linear_add_block(&mut linear, BASE + 4096, 0, &mut 0)));
                assert!(!pool.free_indexes[0].active());
                assert_eq!(pool.free_lists, linear.free_lists);
            }
        }

        fn allocator(pages: usize) -> PhysicalAllocator {
            let mut allocator = PhysicalAllocator::new();
            assert!(allocator
                .add_region(BASE * PAGE_SIZE, pages * PAGE_SIZE, false, false)
                .is_ok());
            allocator
        }
        fn allocate(allocator: &mut PhysicalAllocator, page: usize, pages: usize) {
            assert!(allocator
                .allocate_at(page * PAGE_SIZE, pages * PAGE_SIZE, false)
                .is_ok());
        }
        fn release(allocator: &mut PhysicalAllocator, page: usize, pages: usize) {
            assert!(allocator.free(page * PAGE_SIZE, pages * PAGE_SIZE).is_ok());
        }
        fn check_index(allocator: &PhysicalAllocator) {
            let mut seen = vec![false; allocator.allocations.len()];
            let mut orders = [0; usize::BITS as usize + 1];
            for (bucket, &head) in allocator.allocation_buckets.iter().enumerate() {
                let mut link = head;
                while link != 0 {
                    let index = link as usize - 1;
                    assert!(!seen[index], "duplicate index or cyclic chain");
                    seen[index] = true;
                    let record = allocator.allocations[index];
                    let (prefix, order) = PhysicalAllocator::allocation_prefix(record).unwrap();
                    assert_eq!(allocator.prefix_bucket(prefix, order), bucket);
                    orders[order] += 1;
                    link = record.next;
                }
            }
            assert_eq!(allocator.allocation_orders, orders);
            let mask = orders.iter().enumerate().fold(0u128, |mask, (order, &count)| {
                if count == 0 { mask } else { mask | (1u128 << order) }
            });
            assert_eq!(allocator.allocation_orders_mask, mask);
            for (index, record) in allocator.allocations.iter().enumerate() {
                assert!(seen[index], "record absent from index");
                let expected = allocator.allocations.iter().position(|candidate| {
                    !candidate.reserved
                        && candidate.base_page == record.base_page
                        && candidate.page_count >= record.page_count
                });
                assert_eq!(
                    allocator
                        .find_exact_record(record.base_page, record.base_page + record.page_count),
                    expected
                );
            }
        }

        #[test]
        fn chain_links_use_existing_record_padding_without_an_allocation_limit() {
            assert_eq!(core::mem::size_of::<usize>(), 8);
            assert_eq!(core::mem::size_of::<AllocationRecord>(), 24);
            assert_eq!(PhysicalAllocator::record_link(0), Some(1));
            assert_eq!(
                PhysicalAllocator::record_link(u32::MAX as usize - 1),
                Some(u32::MAX)
            );
            assert_eq!(PhysicalAllocator::record_link(u32::MAX as usize), None);
            assert_eq!(PhysicalAllocator::record_link(usize::MAX), None);
            assert_eq!(MAX_INDEX_BYTES, 256 * 1024);
        }

        #[test]
        fn growth_and_interleaved_swap_removes_keep_every_record_indexed() {
            let mut allocator = allocator(2048);
            for page in BASE..BASE + 512 {
                allocate(&mut allocator, page, 1);
                check_index(&allocator);
            }
            assert_eq!(allocator.allocation_buckets.len(), 256);
            let mut random = 7u64;
            for _ in 0..512 {
                random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
                let index = (random >> 32) as usize % allocator.allocations.len();
                let record = allocator.allocations[index];
                release(&mut allocator, record.base_page, record.page_count);
                check_index(&allocator);
            }
            assert_eq!(allocator.memory_info().free_pages, 2048);
        }

        #[test]
        fn colliding_head_middle_tail_and_moved_records_remain_reachable() {
            let mut allocator = allocator(2048);
            // Keep one small bucket table while filling a deliberately long chain.
            allocator
                .allocation_buckets
                .resize(INITIAL_INDEX_BUCKETS, 0);
            let bucket = allocator.record_bucket(BASE);
            let pages: Vec<_> = (BASE..BASE + 2048)
                .filter(|&page| allocator.record_bucket(page) == bucket)
                .take(12)
                .collect();
            assert_eq!(pages.len(), 12);
            for &page in &pages {
                allocate(&mut allocator, page, 1);
            }
            check_index(&allocator);
            for offset in [5, 11, 0, 6, 3, 9, 1, 10, 2, 8, 4, 7] {
                release(&mut allocator, pages[offset], 1);
                check_index(&allocator);
            }
        }

        #[test]
        fn partial_splits_and_reserved_duplicates_preserve_index_and_accounting() {
            let mut allocator = allocator(64);
            for _ in 0..2 {
                assert!(allocator
                    .add_region((BASE + 128) * PAGE_SIZE, 8 * PAGE_SIZE, false, true)
                    .is_ok());
            }
            allocate(&mut allocator, BASE, 16);
            allocate(&mut allocator, BASE + 32, 8);
            release(&mut allocator, BASE + 4, 4);
            check_index(&allocator);
            assert!(allocator.free((BASE + 128) * PAGE_SIZE, PAGE_SIZE).is_err());
            assert!(allocator
                .free((BASE + 3) * PAGE_SIZE, 6 * PAGE_SIZE)
                .is_err());
            release(&mut allocator, BASE, 4);
            release(&mut allocator, BASE + 8, 8);
            release(&mut allocator, BASE + 32, 8);
            check_index(&allocator);
            assert_eq!(allocator.memory_info().free_pages, 64);
            assert_eq!(allocator.memory_info().total_pages, 80);
        }

        #[test]
        fn initial_index_allocation_failure_keeps_valid_allocation_and_fallback() {
            let mut allocator = allocator(128);
            allocator.allocations.reserve(128);
            crate::FAIL_BYTES.with(|fail| fail.set(INITIAL_INDEX_BUCKETS * 4));
            allocate(&mut allocator, BASE, 128);
            assert_eq!(crate::FAIL_BYTES.with(|fail| fail.get()), 0);
            assert!(allocator.allocation_buckets.is_empty());
            release(&mut allocator, BASE + 32, 32);
            check_index(&allocator);
            release(&mut allocator, BASE, 32);
            release(&mut allocator, BASE + 64, 64);
            assert_eq!(allocator.memory_info().free_pages, 128);
        }

        #[test]
        fn descending_releases_preserve_every_prefix_and_the_ram_ledger() {
            for device in [false, true] {
                let mut memory = allocator(4096);
                allocate(&mut memory, BASE + 64, 7);
                let start = BASE + if device { 8192 } else { 1024 };
                if device {
                    assert!(memory.add_region(start * PAGE_SIZE, 2048 * PAGE_SIZE, true, false).is_ok());
                }
                let pages = 1025;
                assert!(memory.allocate_at(start * PAGE_SIZE, pages * PAGE_SIZE, device).is_ok());
                for left in (0..pages).rev() {
                    release(&mut memory, start + left, 1);
                    check_index(&memory);
                    let info = memory.memory_info();
                    assert_eq!(info.total_pages, 4096);
                    assert_eq!(info.free_pages, 4096 - 7 - if device { 0 } else { left });
                    assert!(memory.free((start + left) * PAGE_SIZE, PAGE_SIZE).is_err());
                }
                release(&mut memory, BASE + 64, 7);
                check_index(&memory);
                assert_eq!(memory.memory_info().free_pages, 4096);
            }
        }

        #[test]
        fn removing_one_page_from_the_end_retries_an_absent_index() {
            let mut memory = allocator(512);
            memory.allocations.reserve(512);
            crate::FAIL_BYTES.with(|fail| fail.set(INITIAL_INDEX_BUCKETS * 4));
            allocate(&mut memory, BASE, 512);
            assert!(memory.allocation_buckets.is_empty());
            release(&mut memory, BASE + 511, 1);
            check_index(&memory);
            release(&mut memory, BASE, 511);
            assert_eq!(memory.memory_info().free_pages, 512);
        }

        #[test]
        fn growth_failure_keeps_old_chains_and_retries_on_next_allocation() {
            let mut allocator = allocator(256);
            allocator.allocations.reserve(256);
            for page in BASE..BASE + 127 {
                allocate(&mut allocator, page, 1);
            }
            crate::FAIL_BYTES.with(|fail| fail.set(INITIAL_INDEX_BUCKETS * 2 * 4));
            allocate(&mut allocator, BASE + 127, 1);
            assert_eq!(crate::FAIL_BYTES.with(|fail| fail.get()), 0);
            assert_eq!(allocator.allocation_buckets.len(), INITIAL_INDEX_BUCKETS);
            check_index(&allocator);
            allocate(&mut allocator, BASE + 128, 1);
            assert_eq!(
                allocator.allocation_buckets.len(),
                INITIAL_INDEX_BUCKETS * 2
            );
            check_index(&allocator);
            for page in BASE..BASE + 129 {
                release(&mut allocator, page, 1);
            }
            assert_eq!(allocator.memory_info().free_pages, 256);
        }

        #[test]
        fn an_absent_optional_index_rebuilds_all_live_records() {
            let mut allocator = allocator(64);
            for page in BASE..BASE + 16 {
                allocate(&mut allocator, page, 1);
            }
            allocator.allocation_buckets.clear();
            release(&mut allocator, BASE + 3, 1);
            allocate(&mut allocator, BASE + 32, 1);
            check_index(&allocator);
        }

        #[test]
        fn bucket_storage_is_bounded_without_rejecting_further_records() {
            let mut allocator = PhysicalAllocator::new();
            let count = MAX_INDEX_BYTES / core::mem::size_of::<u32>() * INDEX_BUCKET_LOAD + 1;
            for page in 0..count {
                allocator.push_record(AllocationRecord {
                    base_page: page,
                    page_count: 1,
                    is_device: false,
                    reserved: false,
                    next: 0,
                });
            }
            assert_eq!(allocator.allocations.len(), count);
            assert_eq!(
                allocator.allocation_buckets.capacity() * core::mem::size_of::<u32>(),
                MAX_INDEX_BYTES
            );
            let mut seen = vec![false; count];
            for &head in &allocator.allocation_buckets {
                let mut link = head;
                while link != 0 {
                    let index = link as usize - 1;
                    assert!(!seen[index]);
                    seen[index] = true;
                    link = allocator.allocations[index].next;
                }
            }
            assert!(seen.iter().all(|&seen| seen));
            for index in [0, count / 2, count - 1] {
                assert_eq!(allocator.find_exact_record(index, index + 1), Some(index));
            }
        }

        fn original_release_position(a: &PhysicalAllocator, base: usize, end: usize) -> Option<usize> {
            let contains = |r: &AllocationRecord| !r.reserved
                && base >= r.base_page && end <= r.base_page.wrapping_add(r.page_count);
            a.allocations.len().checked_sub(1).filter(|&i| contains(&a.allocations[i]))
                .or_else(|| {
                    if a.allocation_buckets.is_empty() { return None; }
                    a.allocations.iter().position(|r| r.base_page == base && contains(r))
                })
                .or_else(|| a.allocations.iter().position(contains))
        }

        fn actual_release_position(a: &PhysicalAllocator, base: usize, end: usize) -> Option<usize> {
            a.allocations.len().checked_sub(1).filter(|&i| {
                let r = a.allocations[i];
                !r.reserved && base >= r.base_page && end <= r.base_page.wrapping_add(r.page_count)
            }).or_else(|| match a.find_release_record(base, end) {
                Some(found) => found,
                None => a.find_exact_record(base, end).or_else(|| a.allocations.iter().position(|r|
                    !r.reserved && base >= r.base_page
                        && end <= r.base_page.wrapping_add(r.page_count))),
            })
        }

        #[test]
        fn interval_prefixes_preserve_original_release_selection_at_every_address_width() {
            let mut a = PhysicalAllocator::new();
            for bit in 1..usize::BITS {
                let boundary = 1usize << bit;
                for (base, count, reserved) in [(boundary - 1, 2, false),
                    (boundary - 1, 1, false), (boundary - 1, 3, true),
                    (boundary, 1, false)] {
                    a.push_record(AllocationRecord { base_page: base, page_count: count,
                        is_device: bit % 2 == 0, reserved, next: 0 });
                }
                for base in [boundary - 2, boundary - 1, boundary, boundary + 1] {
                    for count in [1, 2, 3] {
                        assert_eq!(actual_release_position(&a, base, base + count),
                            original_release_position(&a, base, base + count));
                    }
                }
                check_index(&a);
            }
            if INTERVAL_INDEX {
                assert_eq!(PhysicalAllocator::allocation_prefix(AllocationRecord {
                    base_page: (1usize << (usize::BITS - 1)) - 1, page_count: 2,
                    is_device: false, reserved: false, next: 0 }), Some((0, usize::BITS as usize)));
                assert!(a.allocation_orders_mask & (1u128 << usize::BITS) != 0);
            }
        }

        #[test]
        fn interval_index_matches_linear_selection_during_partial_release_and_slot_churn() {
            let mut a = allocator(32768);
            let mut live = Vec::new();
            let mut random = 0x8bad_f00du64;
            for iteration in 0..12000 {
                random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
                if live.is_empty() || random & 3 != 0 {
                    if let Ok(r) = a.allocate_any(((random >> 16) as usize % 128 + 1) * PAGE_SIZE) {
                        live.push((r.base_page, r.page_count));
                    }
                } else {
                    let slot = (random >> 24) as usize % live.len();
                    let (base, count) = live.swap_remove(slot);
                    let offset = (random >> 32) as usize % count;
                    let pages = 1 + (random >> 40) as usize % (count - offset);
                    assert_eq!(actual_release_position(&a, base + offset, base + offset + pages),
                        original_release_position(&a, base + offset, base + offset + pages));
                    release(&mut a, base + offset, pages);
                    if offset != 0 { live.push((base, offset)); }
                    if offset + pages < count { live.push((base + offset + pages, count - offset - pages)); }
                }
                for base in [BASE - 1, BASE + 16000, BASE + 32768] {
                    assert_eq!(actual_release_position(&a, base, base + 3),
                        original_release_position(&a, base, base + 3));
                }
                if iteration % 251 == 0 { check_index(&a); }
            }
            for (base, count) in live { release(&mut a, base, count); }
            check_index(&a);
            assert_eq!(a.memory_info().free_pages, 32768);
        }

        #[test]
        fn incomplete_interval_geometry_never_proves_absence_or_changes_record_selection() {
            let mut a = PhysicalAllocator::new();
            a.push_record(AllocationRecord { base_page: 32, page_count: 16,
                is_device: false, reserved: false, next: 0 });
            a.push_record(AllocationRecord { base_page: usize::MAX, page_count: 2,
                is_device: true, reserved: true, next: 0 });
            if INTERVAL_INDEX {
                assert!(!a.allocation_index_complete);
                assert!(a.find_release_record(34, 35).is_none());
            }
            assert_eq!(actual_release_position(&a, 34, 35), original_release_position(&a, 34, 35));
            assert_eq!(actual_release_position(&a, 17, 19), original_release_position(&a, 17, 19));
            a.allocation_buckets.clear();
            assert_eq!(actual_release_position(&a, 34, 35), original_release_position(&a, 34, 35));
        }

        #[test]
        #[ignore = "host index-query benchmark only; excludes capabilities, IPC and payload memory"]
        fn interior_allocation_query_benchmark() {
            use std::{hint::black_box, time::Instant};
            for records in [1024, 8192, 32768] {
                let mut a = PhysicalAllocator::new();
                for index in 0..records {
                    a.push_record(AllocationRecord { base_page: 4096 + index * 128,
                        page_count: 65 + index % 32, is_device: false, reserved: false, next: 0 });
                }
                let begin = Instant::now();
                let mut checksum = 0;
                for query in 0..20000 {
                    let slot = (query * 257) % (records - 1);
                    let base = 4096 + slot * 128 + 17;
                    checksum ^= actual_release_position(black_box(&a), base, base + 1).unwrap();
                }
                println!("interior-query-benchmark enabled={} records={} queries=20000 elapsed-ns={} checksum={}",
                    INTERVAL_INDEX, records, begin.elapsed().as_nanos(), black_box(checksum));
            }
        }
    }
}
