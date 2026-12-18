//! The actual Alpha allocator, without installing it as the host global allocator.
#![allow(dead_code)]
use std::alloc::{alloc_zeroed, dealloc, GlobalAlloc, Layout};
#[path = "../../nanami/src/nanami_utils/heap.rs"]
mod heap;

struct Region {
    pointer: *mut u8,
    layout: Layout,
}
impl Region {
    fn new(size: usize) -> Self {
        let layout = Layout::from_size_align(size, 4096).unwrap();
        let pointer = unsafe { alloc_zeroed(layout) };
        assert!(!pointer.is_null());
        Self { pointer, layout }
    }
    fn allocator(&self) -> heap::LockedHeapAllocator {
        let allocator = heap::LockedHeapAllocator::new();
        unsafe {
            allocator.init(self.pointer as usize, self.layout.size());
        }
        allocator
    }
}
impl Drop for Region {
    fn drop(&mut self) {
        unsafe {
            dealloc(self.pointer, self.layout);
        }
    }
}

#[test]
fn alpha_reuses_released_fork_scratch_instead_of_exhausting_a_bump_heap() {
    let region = Region::new(256 * 1024);
    let allocator = region.allocator();
    assert!(allocator.is_initialized());
    let layout = Layout::from_size_align(20480, 4096).unwrap();
    for value in 0..20000 {
        unsafe {
            let pointer = allocator.alloc(layout);
            assert!(!pointer.is_null(), "allocation {value}");
            assert_eq!(pointer as usize % layout.align(), 0);
            pointer.write_bytes(value as u8, layout.size());
            assert_eq!(*pointer.add(layout.size() - 1), value as u8);
            allocator.dealloc(pointer, layout);
        }
    }
}

#[test]
fn alpha_realloc_preserves_data_and_failure_keeps_the_old_allocation_live() {
    let region = Region::new(256 * 1024);
    let allocator = region.allocator();
    let layout = Layout::from_size_align(300, 256).unwrap();
    unsafe {
        let pointer = allocator.alloc(layout);
        assert!(!pointer.is_null());
        pointer.write_bytes(0x39, layout.size());
        assert!(allocator.realloc(pointer, layout, 1024 * 1024).is_null());
        assert!((0..layout.size()).all(|index| *pointer.add(index) == 0x39));
        let grown = allocator.realloc(pointer, layout, 9000);
        assert!(!grown.is_null());
        assert_eq!(grown as usize % 256, 0);
        assert!((0..layout.size()).all(|index| *grown.add(index) == 0x39));
        let smaller = allocator.realloc(grown, Layout::from_size_align(9000, 256).unwrap(), 64);
        assert!(!smaller.is_null());
        assert!((0..64).all(|index| *smaller.add(index) == 0x39));
        allocator.dealloc(smaller, Layout::from_size_align(64, 256).unwrap());
    }
    assert!(unsafe { heap::LockedHeapAllocator::new().alloc(layout) }.is_null());
}

#[test]
fn alpha_can_expand_past_bootstrap_heap_without_recursive_allocation() {
    let bootstrap = Region::new(128 * 1024 * 1024);
    let allocator = bootstrap.allocator();
    let old = Layout::from_size_align(40 * 1024 * 1024, 16).unwrap();
    let other = Layout::from_size_align(24 * 1024 * 1024, 16).unwrap();
    unsafe {
        let first = allocator.alloc(old);
        let live = allocator.alloc(other);
        assert!(!first.is_null() && !live.is_null());
        first.write_bytes(0x39, old.size());
        live.write_bytes(0xa5, other.size());
        assert!(allocator.growth_bytes() >= 80 * 1024 * 1024);
        // Use exactly the page-rounded production request, not an oversized
        // test pool that could hide missing TLSF header/alignment headroom.
        let extension = Region::new(allocator.growth_bytes().div_ceil(4096) * 4096);
        assert!(allocator.extend(extension.pointer as usize, extension.layout.size()));
        // Exactly the 83,886,080-byte growth from the reported panic.
        let grown = allocator.realloc(first, old, 80 * 1024 * 1024);
        assert!(!grown.is_null());
        assert_eq!(*grown, 0x39);
        assert_eq!(*grown.add(old.size() - 1), 0x39);
        assert_eq!(*live.add(other.size() - 1), 0xa5);
        allocator.dealloc(grown, Layout::from_size_align(80 * 1024 * 1024, 16).unwrap());
        allocator.dealloc(live, other);
        assert_eq!(allocator.growth_bytes(), 0);
        assert!(!allocator.extend(0, 4096));
        assert!(!allocator.extend(extension.pointer as usize + 1, 4096));
        assert!(!allocator.extend(usize::MAX & !4095, 8192));
    }
}

#[test]
fn alpha_parallel_allocate_free_coalesces_without_overlapping_live_blocks() {
    let region = Region::new(1024 * 1024);
    let allocator = region.allocator();
    std::thread::scope(|scope| {
        for owner in 1..=4 {
            let allocator = &allocator;
            scope.spawn(move || {
                for turn in 0..2000 {
                    let layout = Layout::from_size_align(127 + turn % 2048, 256).unwrap();
                    unsafe {
                        let first = allocator.alloc(layout);
                        let second = allocator.alloc(layout);
                        assert!(!first.is_null() && !second.is_null() && first != second);
                        first.write_bytes(owner, layout.size());
                        second.write_bytes(owner + 4, layout.size());
                        std::thread::yield_now();
                        assert!((0..layout.size()).all(|index| *first.add(index) == owner));
                        assert!((0..layout.size()).all(|index| *second.add(index) == owner + 4));
                        allocator.dealloc(second, layout);
                        allocator.dealloc(first, layout);
                    }
                }
            });
        }
    });
    let large = Layout::from_size_align(900 * 1024, 4096).unwrap();
    unsafe {
        let pointer = allocator.alloc(large);
        assert!(!pointer.is_null(), "free blocks must coalesce");
        allocator.dealloc(pointer, large);
    }
}

#[test]
fn staged_growth_stops_on_relief_and_keeps_a_contiguous_realloc_pool() {
    const MIB: usize = 1024 * 1024;
    let base = Region::new(32 * MIB);
    let allocator = base.allocator();
    let layout = Layout::from_size_align(MIB, 16).unwrap();
    let mut live = Vec::new();
    unsafe {
        for _ in 0..15 {
            let p = allocator.alloc(layout);
            assert!(!p.is_null());
            live.push(p);
        }
        let mut prepared = 0;
        loop {
            let step = allocator.plan_growth(prepared);
            assert!(!step.publish);
            if step.map == 0 { break; }
            assert!(step.map <= MIB / 2);
            prepared += step.map;
        }
        assert_eq!(prepared, 4 * MIB);
        allocator.dealloc(live.pop().unwrap(), layout);
        assert_eq!(allocator.plan_growth(prepared).map, 0);
        for _ in 0..3 {
            let p = allocator.alloc(layout);
            assert!(!p.is_null());
            live.push(p);
        }
        let step = allocator.plan_growth(prepared);
        assert!(step.publish);
        assert_eq!(prepared + step.map, allocator.growth_bytes());
        let pool = Region::new((prepared + step.map).div_ceil(4096) * 4096);
        assert!(allocator.extend(pool.pointer as usize, pool.layout.size()));
        assert!(pool.layout.size() < 9 * MIB);
        let large = Layout::from_size_align(8 * MIB, 16).unwrap();
        let p = allocator.alloc(large);
        assert!(!p.is_null());
        allocator.dealloc(p, large);
        for p in live { allocator.dealloc(p, layout); }
    }
}
