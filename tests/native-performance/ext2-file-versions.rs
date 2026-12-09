extern crate alloc;
#[path = "../../nanami/servers/core-services/ext2-server/src/file_versions.rs"]
mod file_versions;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static ALLOCATIONS: Cell<(Option<usize>, usize)> = const { Cell::new((None, 0)) };
}

struct Allocator;

fn fail_allocation() -> bool {
    ALLOCATIONS.try_with(|state| {
        let (budget, calls) = state.get();
        state.set((budget.map(|left| left.saturating_sub(1)), calls + 1));
        budget == Some(0)
    }).unwrap_or(false)
}

unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if fail_allocation() {
            core::ptr::null_mut()
        } else {
            System.alloc(layout)
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if fail_allocation() {
            core::ptr::null_mut()
        } else {
            System.alloc_zeroed(layout)
        }
    }

    unsafe fn realloc(&self, address: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if fail_allocation() {
            core::ptr::null_mut()
        } else {
            System.realloc(address, layout, size)
        }
    }

    unsafe fn dealloc(&self, address: *mut u8, layout: Layout) {
        System.dealloc(address, layout);
    }
}

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

fn budget(value: Option<usize>) {
    ALLOCATIONS.with(|state| state.set((value, 0)));
}

fn finish_budget() -> usize {
    ALLOCATIONS.with(|state| state.replace((None, 0)).1)
}

#[test]
fn directory_and_token_block_allocation_failures_decline_only_the_optional_identity() {
    for failure_after in [0, 1] {
        let mut versions = file_versions::Versions::new();
        budget(Some(failure_after));
        let failed = versions.get(u32::MAX);
        let calls = finish_budget();
        assert_eq!(failed, 0);
        assert_eq!(calls, failure_after + 1);
        // Neither failed reservation consumes or publishes a token.
        assert_eq!(versions.get(u32::MAX), 1);
        assert_eq!(versions.get(0), 2);
        assert_eq!(versions.get(u32::MAX), 1);
    }
}

#[test]
fn failed_growth_preserves_old_tokens_and_existing_blocks_need_no_allocations() {
    let mut versions = file_versions::Versions::new();
    let original = versions.get(7);
    budget(Some(0));
    let failed = versions.get(1 << 31);
    let calls = finish_budget();
    assert_eq!(failed, 0);
    assert_eq!(calls, 1);
    budget(Some(0));
    let hit = versions.get(7);
    let neighbor = versions.get(8);
    versions.invalidate(7);
    versions.invalidate(u32::MAX);
    let changed = versions.get(7);
    let calls = finish_budget();
    assert_eq!(calls, 0);
    assert_eq!(hit, original);
    assert_eq!(neighbor, original + 1);
    assert_eq!(changed, neighbor + 1);
    assert_eq!(versions.get(1 << 31), changed + 1);
}
