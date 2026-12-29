#![allow(dead_code)]
extern crate alloc;
extern crate self as nanami_runtime;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/write_streams.rs"]
mod write_streams;
pub type Word = usize;
const LINUX_STACK_TOP: Word = nanami_uapi::alter::LINUX_STACK_TOP;
const LINUX_STACK_BYTES: Word = nanami_uapi::alter::LINUX_STACK_BYTES;
#[path = "../../nanami/servers/apps/alter/shared/src/common/abi.rs"]
mod abi;
// Exercise the former VMA ceiling as a workload size, not a production limit.
const ALTER_PROCESS_MAPPING_MAX: usize = 512;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

thread_local! {
    static FAIL_NEXT_ALLOCATION: Cell<bool> = const { Cell::new(false) };
    static FAIL_ALLOCATION_AFTER: Cell<Option<usize>> = const { Cell::new(None) };
    static ALLOCATION_CALLS: Cell<usize> = const { Cell::new(0) };
    static ZEROED_BYTES: Cell<usize> = const { Cell::new(0) };
}
struct TestAllocator;
fn allocation_fails() -> bool {
    if FAIL_NEXT_ALLOCATION.with(|fail| fail.replace(false)) {
        return true;
    }
    FAIL_ALLOCATION_AFTER.with(|fail| match fail.get() {
        Some(0) => {
            fail.set(None);
            true
        }
        Some(remaining) => {
            fail.set(Some(remaining - 1));
            false
        }
        None => false,
    })
}
unsafe impl GlobalAlloc for TestAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATION_CALLS.with(|calls| calls.set(calls.get() + 1));
        if allocation_fails() {
            return core::ptr::null_mut();
        }
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            unsafe { pointer.write_bytes(0xa5, layout.size()); }
        }
        pointer
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOCATION_CALLS.with(|calls| calls.set(calls.get() + 1));
        ZEROED_BYTES.with(|bytes| bytes.set(bytes.get() + layout.size()));
        if allocation_fails() {
            return core::ptr::null_mut();
        }
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }
    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        ALLOCATION_CALLS.with(|calls| calls.set(calls.get() + 1));
        if allocation_fails() {
            return core::ptr::null_mut();
        }
        unsafe { System.realloc(pointer, layout, size) }
    }
}
#[global_allocator]
static ALLOCATOR: TestAllocator = TestAllocator;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProcessMapping {
    base: Word,
    size: Word,
    prot: Word,
    data_exempt: bool, anonymous: bool,
}
impl ProcessMapping {
    const EMPTY: Self = Self {
        base: 0,
        size: 0,
        prot: 0,
        data_exempt: false, anonymous: false,
    };
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/mapping_table.rs"]
mod mapping_table;
use mapping_table::MappingTable;
const LINUX_PAGE_SIZE: usize = 4096;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/address_gap.rs"]
mod address_gap;
#[path = "linux-vma-index.rs"]
mod vma_index_tests;
#[path = "linux-vma-insert.rs"]
mod vma_insert_tests;
#[path = "linux-vma-gaps.rs"]
mod vma_gap_tests;

#[test]
fn reservation_history_is_shared_monotonic_and_independent_after_fork() {
    let mut table = MappingTable::EMPTY;
    assert_eq!(table.reservation_cursor(), 0);
    table.advance_reservation_cursor(0x1000);
    assert_eq!(table.reservation_cursor(), 0);
    assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false, base: 0x1000, size: 0x1000, prot: 1 }));
    let generation = table.generation();
    table.advance_reservation_cursor(0x400000);
    assert_eq!(table.generation(), generation);
    let alias = table;
    alias.advance_reservation_cursor(0x600000);
    table.advance_reservation_cursor(0x200000);
    assert_eq!(table.reservation_cursor(), 0x600000);
    let mut fork = MappingTable::EMPTY;
    assert!(fork.initialize_from(table));
    assert_eq!(fork.reservation_cursor(), 0x600000);
    fork.advance_reservation_cursor(0x800000);
    assert_eq!(table.reservation_cursor(), 0x600000);
    table.remove(0);
    table.clear();
    assert_eq!(alias.reservation_cursor(), 0x600000);
    table.release();
    assert_eq!(table.reservation_cursor(), 0);
    assert!(table.ensure());
    assert_eq!(table.reservation_cursor(), 0);
    table.release();
    fork.release();
}

#[test]
fn anonymous_origin_survives_protection_splits_fork_and_adjacent_file_mappings() {
    let mut runtime = Runtime::new();
    assert!(runtime.add_anonymous_mapping(1, 0x1000, 0x3000, 3));
    assert!(runtime.add_mapping(1, 0x4000, 0x3000, 3));
    assert_eq!(runtime.process.mappings.len(), 2);
    assert!(runtime.protect_mapping(1, 0x2000, 0x4000, 1));
    for address in (0x1000..0x7000).step_by(4096) {
        let mapping = runtime.mapping_at(1, address).unwrap();
        assert_eq!(mapping.anonymous, address < 0x4000);
        assert_eq!(mapping.prot, if (0x2000..0x6000).contains(&address) { 1 } else { 3 });
    }
    let mut child = MappingTable::EMPTY;
    assert!(child.initialize_from(runtime.process.mappings));
    assert!(runtime.remove_mapping(1, 0x2000, 0x1000));
    assert!(runtime.add_mapping(1, 0x2000, 0x1000, 1));
    assert!(!runtime.mapping_at(1, 0x2000).unwrap().anonymous);
    assert!(child.iter().any(|mapping| mapping.anonymous
        && mapping.base <= 0x2000 && mapping.base + mapping.size > 0x2000));
    runtime.process.mappings.release();
    child.release();
}

#[test]
fn permission_interval_proofs_skip_scans_and_stop_at_denied_neighbors() {
    let mut table = MappingTable::EMPTY;
    for index in 0..256 {
        assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false, base: 0x1000 + index * 0x1000, size: 0x1000, prot: 1 }));
    }
    assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false, base: 0xa00000, size: 0x1000, prot: 0 }));
    MappingTable::take_access_entry_visits();
    MappingTable::take_address_probes();
    assert!(table.access_allowed(0x800000, 0x800010, 2));
    if option_env!("NANAMI_INDEXED_ACCESS") == Some("0") {
        assert_eq!(MappingTable::take_access_entry_visits(), 257);
    } else {
        assert_eq!(MappingTable::take_access_entry_visits(), 1);
        assert!(MappingTable::take_address_probes() < 12);
    }
    for offset in 0..10_000 {
        let base = 0x700000 + offset;
        assert!(table.access_allowed(base, base + 64, 2));
    }
    assert_eq!(MappingTable::take_access_entry_visits(), 0);
    assert!(!table.access_allowed(0x100fff, 0x101001, 2));
    assert!(!table.access_allowed(0x9fffff, 0xa00001, 2));
    // Independent R/W proofs also serve combined requests. Acquiring a tighter
    // combined proof may reduce cache coverage, never widen permission.
    assert!(table.access_allowed(0x800000, 0x800008, 1));
    MappingTable::take_access_entry_visits();
    assert!(table.access_allowed(0x800000, 0x800008, 3));
    assert_eq!(MappingTable::take_access_entry_visits(), 0);
    assert!(!table.access_allowed(0x1000, 0x1008, 3));
    table.release();
}

#[test]
fn permission_working_set_keeps_alternating_stack_heap_and_dso_proofs() {
    let mut table = MappingTable::EMPTY;
    for region in 0..8 {
        for row in 0..128 {
            assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false,
                base: 0x1000 + region * 0x100000 + row * 4096, size: 4096, prot: 0 }));
        }
    }
    for region in 0..8 {
        let base = 0x90000 + region * 0x100000;
        assert!(table.access_allowed(base, base + 64, 3));
    }
    MappingTable::take_access_entry_visits();
    for _ in 0..10000 {
        for region in 0..8 {
            let base = 0x90000 + region * 0x100000;
            assert!(table.access_allowed(base, base + 64, 3));
        }
    }
    assert_eq!(MappingTable::take_access_entry_visits(), 0);
    // Every CLONE_VM alias shares mutation generations, including a warmed
    // slot other than the most recently populated interval.
    let mut shared = table;
    assert!(shared.push(ProcessMapping { data_exempt: false, anonymous: false, base: 0x90000, size: 4096, prot: 1 }));
    assert!(!table.access_allowed(0x90000, 0x90040, 2));
    assert!(table.access_allowed(0x90000, 0x90040, 1));
    for region in 1..8 {
        let base = 0x90000 + region * 0x100000;
        assert!(table.access_allowed(base, base + 64, 3));
    }
    table.release();
}

#[test]
fn shared_permission_proofs_expire_on_mutation_and_do_not_cross_fork_or_reuse() {
    let mut table = MappingTable::EMPTY;
    assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false, base: 0x1000, size: 0x1000, prot: 3 }));
    assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false, base: 0x8000, size: 0x1000, prot: 0 }));
    let alias = table;
    assert!(alias.access_allowed(0x1000, 0x1008, 2));
    let mut fork = MappingTable::EMPTY;
    assert!(fork.initialize_from(table));
    table.remove(0);
    assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false, base: 0x1000, size: 0x1000, prot: 1 }));
    assert!(!alias.access_allowed(0x1000, 0x1008, 2));
    assert!(fork.access_allowed(0x1000, 0x1008, 2));
    table.clear();
    // Untracked holes retain their ordinary Alpha checked-copy validation.
    assert!(alias.access_allowed(0x8000, 0x8008, 7));
    assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false, base: 0x8000, size: 0x1000, prot: 0 }));
    assert!(!alias.access_allowed(0x8000, 0x8008, 7));
    table.release();
    assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false, base: 0x1000, size: 0x1000, prot: 0 }));
    assert!(!table.access_allowed(0x1000, 0x1008, 2));
    assert!(fork.access_allowed(0x1000, 0x1008, 2));
    table.release();
    fork.release();
}

#[test]
fn permission_index_matches_full_scan_through_shared_mutations_and_fork() {
    let mut table = MappingTable::EMPTY;
    let alias = table;
    assert!(alias.access_allowed(1, usize::MAX, 7));
    for index in 0..ALTER_PROCESS_MAPPING_MAX {
        assert!(table.push(ProcessMapping {
            base: if index % 29 == 0 { usize::MAX - 100 } else { 1 + (index % 91) * 31 },
            size: index % 137,
            prot: index % 16,
            data_exempt: false, anonymous: false,
        }));
    }
    let alias = table;
    let mut fork = MappingTable::EMPTY;
    assert!(fork.initialize_from(table));
    let original = fork.to_vec();
    let mut seed = 0x13579bdu64;
    for step in 0..1200 {
        for permission in 0..18 {
            for (base, bytes) in [(1, 1), (33, 31), (1, 4096), (usize::MAX - 140, 139)] {
                let end = base + bytes;
                let expected = table.iter().all(|mapping| {
                    mapping.base == 0 || mapping.base >= end
                        || mapping.base.saturating_add(mapping.size) <= base
                        || mapping.prot & permission == permission
                });
                assert_eq!(alias.access_allowed(base, end, permission), expected,
                    "step={step} permission={permission} base={base}");
            }
        }
        assert_eq!(&*fork, original.as_slice());
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        if step % 197 == 0 {
            table.clear();
        } else if !table.is_empty() && (step % 3 != 0 || table.len() == ALTER_PROCESS_MAPPING_MAX) {
            table.remove(seed as usize % table.len());
        } else {
            assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false,
                base: 1 + seed as usize % 4096,
                size: (seed >> 13) as usize % 8192,
                prot: (seed >> 29) as usize % 16,
            }));
        }
    }
    table.release();
    fork.release();
}

#[test]
fn fresh_dirty_table_exposes_only_initialized_entries_and_empty_permissions() {
    let before = ZEROED_BYTES.with(Cell::get);
    let mut table = MappingTable::EMPTY;
    assert!(table.ensure());
    let zeroed = ZEROED_BYTES.with(Cell::get) - before;
    assert!(table.is_empty());
    assert_ne!(table.generation(), 0);
    for permission in 0..18 {
        assert!(table.access_allowed(1, usize::MAX, permission));
    }
    assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false, base: 4096, size: 4096, prot: 7 }));
    let alias = table;
    assert_eq!(&*alias, &[ProcessMapping { data_exempt: false, anonymous: false, base: 4096, size: 4096, prot: 7 }]);
    assert!(alias.access_allowed(4096, 8192, 7));
    table.clear();
    assert!(alias.is_empty());
    assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false, base: 8192, size: 4096, prot: 0 }));
    assert!(!alias.access_allowed(8192, 12288, 1));
    table.remove(0);
    assert!(alias.is_empty());
    assert!(alias.access_allowed(1, usize::MAX, 7));
    table.release();
    println!("fresh-table allocator-zeroed-bytes={zeroed}");
}

fn legacy_add(entries: &mut Vec<ProcessMapping>, base: Word, size: Word, prot: Word) -> bool {
    if base == 0 || size == 0 { return false; }
    let Some(mut end) = base.checked_add(size) else { return false; };
    let mut base = base;
    let mut i = 0;
    while i < entries.len() {
        let mapping = entries[i];
        if mapping.base != 0 && mapping.prot == prot {
            let Some(mapping_end) = mapping.base.checked_add(mapping.size) else { return false; };
            if base <= mapping_end && mapping.base <= end {
                base = base.min(mapping.base);
                end = end.max(mapping_end);
                entries.remove(i);
                continue;
            }
        }
        i += 1;
    }
    if entries.len() == ALTER_PROCESS_MAPPING_MAX { return false; }
    entries.push(ProcessMapping { data_exempt: false, anonymous: false, base, size: end - base, prot });
    true
}

fn legacy_reset(entries: &mut Vec<ProcessMapping>, base: Word, size: Word, prot: Word) -> bool {
    let mut i = 0;
    while i < entries.len() {
        let mapping = entries[i];
        if mapping.base != 0 {
            let Some(mapping_end) = mapping.base.checked_add(mapping.size) else { return false; };
            let Some(end) = base.checked_add(size) else { return false; };
            if base <= mapping_end && mapping.base <= end {
                entries.remove(i);
                continue;
            }
        }
        i += 1;
    }
    if !legacy_add(entries, base, size, prot) {
        return false;
    }
    entries.last_mut().unwrap().anonymous = true;
    entries.last_mut().unwrap().data_exempt = true;
    true
}

#[test]
fn stack_reset_matches_legacy_order_errors_permissions_and_aliases() {
    let mut seed = 0x87654321u64;
    for case in 0..512 {
        let mut r = Runtime::new();
        let mut expected = Vec::new();
        for index in 0..(case % 73) {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let mapping = ProcessMapping {
                base: if index % 23 == 17 { usize::MAX - 10 } else { 1 + seed as usize % 64 * 4096 },
                size: if index % 23 == 17 { 100 } else { (seed >> 17) as usize % 8 * 4096 },
                prot: (seed >> 29) as usize % 8,
                data_exempt: false, anonymous: false,
            };
            assert!(r.process.mappings.push(mapping)); expected.push(mapping);
        }
        let alias = r.process.mappings;
        let was_allocated = alias.generation() != 0;
        let base = if case % 31 == 0 { usize::MAX - 10 } else { case % 64 * 4096 };
        let size = if case % 31 == 0 { 100 } else { case % 16 * 4096 };
        let success = legacy_reset(&mut expected, base, size, case % 8);
        assert_eq!(r.reset_stack_mapping(1, base, size, case % 8), success, "case={case}");
        assert_eq!(&*r.process.mappings, expected.as_slice(), "case={case}");
        if was_allocated { assert_eq!(&*alias, expected.as_slice()); }
        for permission in 0..18 {
            let expected_access = expected.iter().all(|m| m.base >= 0x40000
                || m.base.saturating_add(m.size) <= 1 || m.prot & permission == permission);
            assert_eq!(r.process.mappings.access_allowed(1, 0x40000, permission), expected_access);
        }
        r.process.mappings.release();
    }
    // Earlier removals must survive a later malformed mapping; the suffix
    // must remain in place even when it also touches the replacement range.
    let mut r = Runtime::new();
    let entries = [ProcessMapping { data_exempt: false, anonymous: false, base: 4096, size: 4096, prot: 1 },
        ProcessMapping { data_exempt: false, anonymous: false, base: usize::MAX - 10, size: 100, prot: 0 },
        ProcessMapping { data_exempt: false, anonymous: false, base: 8192, size: 4096, prot: 7 }];
    for mapping in entries { assert!(r.process.mappings.push(mapping)); }
    assert!(!r.reset_stack_mapping(1, 4096, 16384, 3));
    assert_eq!(&*r.process.mappings, &entries[1..]);
    r.process.mappings.release();
}

#[test]
fn full_stack_reset_avoids_repeated_tail_moves() {
    let mut r = Runtime::new();
    for index in 0..ALTER_PROCESS_MAPPING_MAX {
        assert!(r.process.mappings.push(ProcessMapping { data_exempt: false, anonymous: false, base: 4096 * (index + 1), size: 4096, prot: index % 8 }));
    }
    MappingTable::take_entry_moves();
    assert!(r.reset_stack_mapping(1, 4096, 4096 * ALTER_PROCESS_MAPPING_MAX, 3));
    let moves = MappingTable::take_entry_moves();
    assert_eq!(&*r.process.mappings, &[ProcessMapping { data_exempt: true, anonymous: true, base: 4096, size: 4096 * ALTER_PROCESS_MAPPING_MAX, prot: 3 }]);
    r.process.mappings.release();
    println!("full-stack-reset entry-moves={moves}");
}

#[test]
fn coalesce_matches_legacy_order_partial_failure_permissions_and_shared_alias() {
    let mut seed = 0x12345678u64;
    for case in 0..512 {
        let mut r = Runtime::new();
        let mut expected = Vec::new();
        for index in 0..(case % 73) {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let entry = ProcessMapping {
                base: if index % 19 == 0 { usize::MAX - 10 } else { 1 + (seed as usize % 64) * 4096 },
                size: if index % 19 == 0 { 100 } else { ((seed >> 17) as usize % 8) * 4096 },
                prot: (seed >> 29) as usize % 8,
                data_exempt: false, anonymous: false,
            };
            assert!(r.process.mappings.push(entry)); expected.push(entry);
        }
        let alias = r.process.mappings;
        let generation = alias.generation();
        let base = if case % 31 == 0 { usize::MAX - 10 } else { 1 + case % 64 * 4096 };
        let size = if case % 31 == 0 { 100 } else { (1 + case % 16) * 4096 };
        let prot = case % 8;
        let success = legacy_add(&mut expected, base, size, prot);
        assert_eq!(r.add_mapping(1, base, size, prot), success, "case={case}");
        assert_eq!(&*r.process.mappings, expected.as_slice(), "case={case}");
        if generation != 0 {
            assert_eq!(&*alias, expected.as_slice());
        }
        for permission in 0..18 {
            let expected_access = expected.iter().all(|m| m.base >= 0x40000
                || m.base.saturating_add(m.size) <= 1 || m.prot & permission == permission);
            assert_eq!(r.process.mappings.access_allowed(1, 0x40000, permission), expected_access);
        }
        r.process.mappings.release();
    }
}

#[test]
fn coalescing_a_full_table_preserves_extent_without_repeated_tail_moves() {
    let mut r = Runtime::new();
    for index in 0..ALTER_PROCESS_MAPPING_MAX {
        assert!(r.process.mappings.push(ProcessMapping { data_exempt: false, anonymous: false, base: 4096 * (index + 1), size: 4096, prot: 3 }));
    }
    MappingTable::take_entry_moves();
    assert!(r.add_mapping(1, 4096, 4096 * ALTER_PROCESS_MAPPING_MAX, 3));
    let moves = MappingTable::take_entry_moves();
    assert_eq!(&*r.process.mappings, &[ProcessMapping { data_exempt: false, anonymous: false, base: 4096, size: 4096 * ALTER_PROCESS_MAPPING_MAX, prot: 3 }]);
    r.process.mappings.release();
    println!("full-table coalesce entry-moves={moves}");
}

#[test]
fn permission_index_removes_every_position_across_word_boundaries() {
    for removed in 0..ALTER_PROCESS_MAPPING_MAX {
        let mut table = MappingTable::EMPTY;
        for index in 0..ALTER_PROCESS_MAPPING_MAX {
            assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false, base: 4096 * (index + 1), size: 4096, prot: index % 8 }));
        }
        table.remove(removed);
        assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false, base: 4096 * 1024, size: 4096, prot: 0 }));
        for mapping in table.iter() {
            for permission in 0..8 {
                assert_eq!(table.access_allowed(mapping.base, mapping.base + mapping.size, permission),
                    mapping.prot & permission == permission, "removed={removed}");
            }
        }
        table.release();
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/page_window.rs"]
mod read_window;

#[test]
fn mapping_generations_follow_shared_vm_mutations_but_not_fork_snapshots() {
    let mut source = MappingTable::EMPTY;
    assert_eq!(source.generation(), 0);
    assert!(source.push(ProcessMapping { data_exempt: false, anonymous: false,
        base: 4096,
        size: 4096,
        prot: 3
    }));
    let first = source.generation();
    assert_ne!(first, 0);
    let layout = source.layout_generation();
    assert_ne!(layout, 0);
    let alias = source;
    let mut fork = MappingTable::EMPTY;
    assert!(fork.initialize_from(source));
    assert_ne!(fork.generation(), first);
    assert_ne!(fork.layout_generation(), layout);
    source.invalidate_views();
    assert_ne!(source.generation(), first);
    assert_eq!(alias.generation(), source.generation());
    assert_eq!(alias.layout_generation(), layout);
    let mapping = source[0];
    source.remove(0);
    assert_ne!(alias.layout_generation(), layout);
    let removed = alias.layout_generation();
    assert!(source.push(mapping));
    assert_ne!(alias.layout_generation(), removed);
    let second = source.generation();
    let second_layout = source.layout_generation();
    source.clear();
    assert_ne!(source.generation(), second);
    assert_ne!(source.layout_generation(), second_layout);
    let old = source.generation();
    source.release();
    assert!(source.ensure());
    assert_ne!(source.generation(), old);
    source.release();
    fork.release();
}
struct ManagedProcess {
    mappings: MappingTable,
    vm_group: Word,
}
struct Runtime {
    process: ManagedProcess,
    child: ManagedProcess,
    read_window: read_window::ReadWindow,
    zero_tail_support: Cell<Option<bool>>,
    zero_prefix_support: Cell<Option<bool>>,
    large_fault_support: Cell<Option<bool>>,
    shared: bool,
    fresh_page_support: Cell<Option<bool>>,
    anonymous_writes: write_streams::WriteStreams,
}
impl Runtime {
    fn file_io_mapping_changed(&mut self, _: Word, _: Word, _: Word, _: Word) {}

    fn new() -> Self {
        Self {
            process: ManagedProcess {
                mappings: MappingTable::EMPTY,
                vm_group: 1,
            },
            child: ManagedProcess {
                mappings: MappingTable::EMPTY,
                vm_group: 2,
            },
            read_window: read_window::ReadWindow::new(),
            zero_tail_support: Cell::new(None),
            zero_prefix_support: Cell::new(None),
            large_fault_support: Cell::new(None),
            shared: false,
            fresh_page_support: Cell::new(None),
            anonymous_writes: write_streams::WriteStreams::new(),
        }
    }
    fn vm_group(&self, pid: Word) -> Word { self.managed_process(pid).unwrap().vm_group }
    fn managed_process(&self, pid: Word) -> Option<&ManagedProcess> {
        match pid {
            1 => Some(&self.process),
            2 => Some(&self.child),
            _ => None,
        }
    }
    fn managed_process_mut(&mut self, pid: Word) -> Option<&mut ManagedProcess> {
        match pid {
            1 => Some(&mut self.process),
            2 => Some(&mut self.child),
            _ => None,
        }
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        if !self.child.mappings.same_storage(self.process.mappings) {
            self.child.mappings.release();
        }
        self.process.mappings.release();
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/mappings.rs"]
mod mappings;

#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/anonymous_fault.rs"]
mod anonymous_fault;
#[path = "../../nanami/src/nanami_core/alpha/stack_population.rs"]
mod stack_population;
thread_local! {
    static STACK_PROTECT_CALLS: std::cell::RefCell<Vec<(Word, Word, Word, Word)>> = const {
        std::cell::RefCell::new(Vec::new())
    };
    static STACK_PROTECT_FAIL: Cell<bool> = const { Cell::new(false) };
    static STACK_QUIESCE_FAIL: Cell<bool> = const { Cell::new(false) };
    static STACK_QUIESCED: Cell<bool> = const { Cell::new(false) };
}
const EIO: i32 = 5;
const EFAULT: i32 = 14;
const ESRCH: i32 = 3;
pub const OS_MEMORY_RESIDENCY_PAGES: usize = Word::BITS as usize;
thread_local! { static DEMAND_RESIDENCY: Cell<Word> = const { Cell::new(0) }; }
pub fn request_process_memory_residency(_: Word, _: Word, _: usize) -> Result<Word, ()> {
    Ok(DEMAND_RESIDENCY.with(Cell::get))
}
mod guest_views {
    pub(super) fn invalidate_range(_: &super::Runtime, _: super::Word, base: usize, size: usize) {
        assert_eq!(super::STACK_QUIESCED.get(), size != 4096);
        if size == 4096 {
            assert_eq!(base, super::EXPECTED_PAGE.get());
        } else if let Some(start) = super::PREFIX_BASE.get() {
            assert_eq!(base, start);
            assert_eq!(base + size, super::EXPECTED_PAGE.get() + 4096);
        } else {
            assert_eq!((base + size) % (1 << 21), 0);
        }
        assert_eq!(size, super::EXPECTED_INVALIDATION.get());
    }
    pub(super) fn invalidate(runtime: &super::Runtime, pid: super::Word) {
        if let Some(process) = runtime.managed_process(pid) { process.mappings.invalidate_views(); }
    }
}
mod private_memory {
    use super::*;
    pub fn mark_shared(r: &mut Runtime, pid: Word) {
        assert_eq!(pid, 1);
        r.shared = true;
    }
    pub fn has_active_peer(runtime: &Runtime, pid: Word, group: Word) -> bool {
        assert_eq!(runtime.vm_group(pid), group);
        pid == 1 && group == runtime.child.vm_group
    }
    pub fn with_vm_quiescence<T>(_: &Runtime, _: Word, operation: impl FnOnce() -> Result<T, i32>)
        -> Result<T, i32>
    {
        if STACK_QUIESCE_FAIL.with(Cell::get) { return Err(EIO); }
        STACK_QUIESCED.with(|state| state.set(true));
        let result = operation();
        STACK_QUIESCED.with(|state| state.set(false));
        result
    }
}
pub fn request_process_mapping_protect(pid: Word, base: Word, bytes: Word, prot: Word)
    -> Result<(), ()>
{
    assert!(STACK_QUIESCED.with(Cell::get));
    STACK_PROTECT_CALLS.with(|calls| calls.borrow_mut().push((pid, base, bytes, prot)));
    if STACK_PROTECT_FAIL.with(Cell::get) { Err(()) } else { Ok(()) }
}

#[test]
fn peer_mappings_and_adjacent_coalescing_keep_the_inflight_fault_sample() {
    let mut r = Runtime::new();
    let base = 0x20_000;
    assert!(r.add_anonymous_mapping(1, base, 4096, 3));
    r.child.mappings = r.process.mappings;
    r.child.vm_group = 1;
    let table = r.process.mappings;
    table.remember_single_page(base);
    // Another thread makes an adjacent allocation before the first fault.
    assert!(r.add_anonymous_mapping(2, base + 4096, 4096, 3));
    r.child.mappings.remember_single_page(base + 4096);
    assert!(r.add_anonymous_mapping(2, base + 0x10000, 4096, 3));
    assert!(r.remove_mapping(2, base + 0x10000, 4096));
    assert!(r.remove_mapping(2, base + 4096, 4096));
    table.record_single_page_fault(base + 4096);
    assert!(!table.take_single_page_prefault());
    table.record_single_page_fault(base);
    assert!(table.take_single_page_prefault());
    assert!(!table.take_single_page_prefault());
}

#[test]
fn reused_addresses_and_idle_samples_do_not_prefault_a_new_burst() {
    let mut r = Runtime::new();
    let base = 0x20_000;
    assert!(r.add_anonymous_mapping(1, base, 4096, 3));
    let table = r.process.mappings;
    table.remember_single_page(base);
    assert!(r.remove_mapping(1, base, 4096));
    assert!(r.add_anonymous_mapping(1, base, 4096, 3));
    table.record_single_page_fault(base);
    assert!(!table.take_single_page_prefault());

    table.remember_single_page(base);
    for _ in 0..10 {
        assert!(r.add_anonymous_mapping(1, base + 8192, 4096, 3));
        assert!(r.remove_mapping(1, base + 8192, 4096));
    }
    table.record_single_page_fault(base);
    assert!(!table.take_single_page_prefault());
    table.remember_single_page(base);
    assert!(r.protect_mapping(1, base, 4096, 1));
    assert!(r.protect_mapping(1, base, 4096, 3));
    table.record_single_page_fault(base);
    assert!(!table.take_single_page_prefault());
}

#[test]
fn single_page_prefaults_resample_across_unmaps_and_stop_on_a_cold_reservation() {
    let mut table = MappingTable::EMPTY;
    let page = ProcessMapping { base: 0x10000, size: 4096, prot: 3, anonymous: true, data_exempt: false };
    assert!(!table.take_single_page_prefault());
    for eager in [1, 3, 7, 15, 31, 31] {
        assert!(table.push(page));
        table.remember_single_page(page.base);
        let peer = table;
        peer.record_anonymous_write(page.base + 4096);
        assert!(!table.take_single_page_prefault());
        peer.record_anonymous_write(page.base);
        peer.record_anonymous_write(page.base); // A queued second fault is not another sample.
        let mut fork = MappingTable::EMPTY;
        assert!(fork.initialize_from(table));
        assert!(!fork.take_single_page_prefault());
        fork.release();
        table.remove(0);
        for _ in 0..eager {
            assert!(table.take_single_page_prefault());
            assert!(table.push(page));
            table.remove(0);
        }
        assert!(!table.take_single_page_prefault());
    }
    assert!(table.push(page));
    table.remember_single_page(page.base);
    table.remove(0);
    assert!(table.push(page));
    table.record_single_page_fault(page.base);
    assert!(!table.take_single_page_prefault());
    table.remember_single_page(page.base);
    table.record_single_page_fault(page.base);
    assert!(table.take_single_page_prefault());
    assert!(!table.take_single_page_prefault());
    table.release();
}

#[cfg(target_arch = "x86_64")]
#[test]
fn single_page_prefaults_learn_only_from_repaired_faults_and_reset_on_clear() {
    let mut r = Runtime::new();
    let base = 0x10000;
    assert!(r.add_anonymous_mapping(1, base, 4096, 3));
    let mut table = r.process.mappings;
    table.remember_single_page(base);
    STACK_PROTECT_FAIL.set(true);
    assert!(!anonymous_fault::materialize_anonymous_fault(&r, 1, base, 4));
    STACK_PROTECT_FAIL.set(false);
    assert!(!table.take_single_page_prefault());
    assert!(anonymous_fault::materialize_anonymous_fault(&r, 1, base + 4095, 4));
    assert!(table.take_single_page_prefault());
    table.remember_single_page(base);
    assert!(anonymous_fault::materialize_anonymous_fault(&r, 1, base, 6));
    table.clear();
    assert!(!table.take_single_page_prefault());
}

#[test]
fn anonymous_reservations_fault_high_pages_and_do_not_fault_files_or_denied_rights() {
    let mut runtime = Runtime::new();
    let base = 1usize << 32;
    let bytes = 128usize << 30;
    assert!(runtime.add_anonymous_mapping(1, base, bytes, 3));
    STACK_PROTECT_CALLS.with_borrow_mut(Vec::clear);
    let address = base + bytes - 1;
    assert_eq!(anonymous_fault::materialize_anonymous_fault(&runtime, 1, address, 6),
        cfg!(target_arch = "x86_64"));
    STACK_PROTECT_CALLS.with_borrow(|calls| {
        if cfg!(target_arch = "x86_64") { assert_eq!(calls.as_slice(), [(1, address & !4095, 4096, 3)]); }
    });
    assert!(!anonymous_fault::materialize_anonymous_fault(&runtime, 1, address, 7));
    assert!(!anonymous_fault::materialize_anonymous_fault(&runtime, 1, address, 20));
    assert!(runtime.protect_mapping(1, base, bytes, 0));
    assert!(!anonymous_fault::materialize_anonymous_fault(&runtime, 1, address, 4));
    assert!(runtime.add_mapping(1, base + bytes, 4096, 3));
    assert!(!anonymous_fault::materialize_anonymous_fault(&runtime, 1, base + bytes, 4));
}

#[test]
fn anonymous_checked_copy_populates_missing_pages_only_after_quiescence_and_logical_validation() {
    let mut runtime = Runtime::new();
    let base = 1usize << 32;
    assert!(runtime.add_anonymous_mapping(1, base, 3 * 4096, 3));
    STACK_PROTECT_CALLS.with_borrow_mut(Vec::clear);
    DEMAND_RESIDENCY.with(|resident| resident.set(2));
    assert_eq!(anonymous_fault::prepare(&runtime, 1, base + 4095, 4098, 2), Ok(true));
    STACK_PROTECT_CALLS.with_borrow(|calls|
        assert_eq!(calls.as_slice(), [(1, base, 4096, 3), (1, base + 8192, 4096, 3)]));
    STACK_PROTECT_CALLS.with_borrow_mut(Vec::clear);
    STACK_QUIESCE_FAIL.with(|fail| fail.set(true));
    assert_eq!(anonymous_fault::prepare(&runtime, 1, base, 1, 1), Err(EIO));
    STACK_QUIESCE_FAIL.with(|fail| fail.set(false));
    assert!(runtime.protect_mapping(1, base, 4096, 0));
    assert_eq!(anonymous_fault::prepare(&runtime, 1, base, 1, 1), Ok(false));
    STACK_PROTECT_CALLS.with_borrow(|calls| assert!(calls.is_empty()));
    DEMAND_RESIDENCY.with(|resident| resident.set(0));
}

#[test]
fn demand_anonymous_faults_enforce_range_access_and_fault_kind_before_alpha() {
    let mut r = Runtime::new();
    for prot in 0..16 {
        r.process.mappings.clear();
        assert!(r.add_mapping(1, 0x4000000, 0x40000, prot));
        for address in [0x3ffffff, 0x4000000, 0x4001fff, 0x403ffff, 0x4040000] {
            for code in 0..128 {
                STACK_PROTECT_CALLS.with(|calls| calls.borrow_mut().clear());
                let generation = r.process.mappings.generation();
                let required = if code & 16 != 0 { 4 } else if code & 2 != 0 { 2 } else { 1 };
                let expected = cfg!(target_arch = "x86_64")
                    && (0x4000000..0x4040000).contains(&address)
                    && code & !0x16 == 0 && prot <= 7 && prot & required != 0;
                assert_eq!(anonymous_fault::materialize_anonymous_fault(&r, 1, address, code), expected);
                STACK_PROTECT_CALLS.with(|calls| {
                    let calls = calls.borrow();
                    assert_eq!(calls.len(), usize::from(expected));
                    if expected { assert_eq!(calls[0], (1, address & !4095, 4096, prot)); }
                });
                assert_eq!(r.process.mappings.generation() != generation, expected);
            }
        }
    }
}

#[test]
fn linux_stack_accepts_wc_stack_probe_below_old_256_kib_boundary() {
    let mut runtime = Runtime::new();
    let base = LINUX_STACK_TOP - LINUX_STACK_BYTES;
    assert!(runtime.add_mapping(1, base, LINUX_STACK_BYTES, 3));
    STACK_PROTECT_CALLS.with(|calls| calls.borrow_mut().clear());
    assert_eq!(anonymous_fault::materialize_anonymous_fault(&runtime, 1, 0x3fff838, 4), cfg!(target_arch = "x86_64"));
    assert!(!anonymous_fault::materialize_anonymous_fault(&runtime, 1, base - 1, 4));
    assert!(!anonymous_fault::materialize_anonymous_fault(&runtime, 1, LINUX_STACK_TOP, 4));
    let (native_base, native_pages) = stack_population::layout(false, 0x4000000, 64);
    assert_eq!((native_base, native_pages), (0x4000000, 64));
    assert_eq!(stack_population::layout(true, native_base, native_pages), (base, LINUX_STACK_BYTES / 4096));
}

#[test]
fn demand_stack_keeps_holes_denied_overlaps_unknown_owners_and_failed_requests_safe() {
    let mut r = Runtime::new();
    assert!(r.add_mapping(1, 0x4000000, 0x40000, 3));
    for pid in [2, 999] {
        assert!(!anonymous_fault::materialize_anonymous_fault(&r, pid, 0x4000000, 6));
    }
    assert!(r.remove_mapping(1, 0x4001000, 4096));
    assert!(!anonymous_fault::materialize_anonymous_fault(&r, 1, 0x4001001, 6));
    assert!(r.process.mappings.push(ProcessMapping { data_exempt: false, anonymous: false, base: 0x4000000, size: 4096, prot: 0 }));
    assert!(!anonymous_fault::materialize_anonymous_fault(&r, 1, 0x4000001, 6));
    let before = r.process.mappings.to_vec();
    STACK_PROTECT_FAIL.with(|fail| fail.set(true));
    assert!(!anonymous_fault::materialize_anonymous_fault(&r, 1, 0x4002001, 6));
    assert_eq!(&*r.process.mappings, before.as_slice());
    STACK_PROTECT_FAIL.with(|fail| fail.set(false));
    assert_eq!(anonymous_fault::materialize_anonymous_fault(&r, 1, 0x4002001, 6), cfg!(target_arch = "x86_64"));
}

#[test]
fn raw_stack_population_keeps_reservation_and_initial_tail_with_legacy_optout() {
    for reserved in [0, 1, 3, 4, 31, 32, 33, 64, 512] {
        assert_eq!(stack_population::first_page(false, reserved), 0);
        let first = stack_population::first_page(true, reserved);
        let enabled = cfg!(target_arch = "x86_64") && option_env!("NANAMI_LAZY_RAW_STACK") != Some("0");
        assert_eq!(reserved - first, if enabled { reserved.min(32) } else { reserved });
        assert_eq!(stack_population::initial_permissions(true), if enabled { 3 } else { 7 });
        assert_eq!(stack_population::initial_permissions(false), 7);
    }
}

#[test]
fn exec_stack_tail_requires_sealed_raw_guest_and_keeps_full_reservation_policy() {
    for reserved in [0, 1, 3, 4, 31, 32, 33, 64, 512] {
        for sealed in [false, true] {
            for ipc in [false, true] {
                let first = stack_population::exec_first_page(sealed, ipc, reserved);
                let demand = cfg!(target_arch = "x86_64") && sealed && !ipc
                    && option_env!("NANAMI_LAZY_RAW_STACK") != Some("0");
                assert_eq!(reserved - first, if demand { reserved.min(32) } else { reserved });
            }
        }
    }
}

#[test]
fn demand_stack_cannot_publish_or_invalidate_views_when_peer_stop_fails() {
    let mut r = Runtime::new();
    assert!(r.add_mapping(1, 0x4000000, 0x40000, 3));
    STACK_PROTECT_CALLS.with(|calls| calls.borrow_mut().clear());
    let generation = r.process.mappings.generation();
    STACK_QUIESCE_FAIL.with(|fail| fail.set(true));
    assert!(!anonymous_fault::materialize_anonymous_fault(&r, 1, 0x4000000, 6));
    assert_eq!(r.process.mappings.generation(), generation);
    STACK_PROTECT_CALLS.with(|calls| assert!(calls.borrow().is_empty()));
    STACK_QUIESCE_FAIL.with(|fail| fail.set(false));
    assert_eq!(anonymous_fault::materialize_anonymous_fault(&r, 1, 0x4000000, 6), cfg!(target_arch = "x86_64"));
    assert!(!STACK_QUIESCED.with(Cell::get));
}

#[derive(Default)]
struct LeaseEffects {
    grants: usize,
}
impl read_window::LeaseEffects for LeaseEffects {
    fn grant(&mut self, _: Word, _: Word, _: Word) -> Result<(), read_window::GrantError> {
        self.grants += 1;
        Ok(())
    }
    fn release(&mut self, _: Word) -> Result<(), ()> {
        Ok(())
    }
}
impl read_window::Effects for LeaseEffects {
    fn read(&mut self, _: Word, _: Word, destination: &mut [core::mem::MaybeUninit<u8>]) {
        for byte in destination {
            byte.write(7);
        }
    }
}
fn cached_read(r: &Runtime, pid: Word, address: Word, effects: &mut LeaseEffects) -> bool {
    if !r.memory_access_allowed(pid, address, 1, 1) {
        return false;
    }
    let process = r.managed_process(pid).unwrap();
    r.read_window.copy_into(
        process.vm_group,
        process.mappings.generation(),
        pid,
        address,
        &mut [core::mem::MaybeUninit::uninit(); 1],
        effects,
    )
}

#[test]
fn metadata_edits_revalidate_cached_input_after_protection_and_replacement() {
    let mut r = Runtime::new();
    let mut effects = LeaseEffects::default();
    assert!(r.add_mapping(1, 0x10000, 8192, 3));
    assert!(cached_read(&r, 1, 0x10000, &mut effects));
    let generation = r.process.mappings.generation();
    for page in 0..128 {
        let base = 0x100000 + page * 8192;
        assert!(r.add_mapping(1, base, 4096, 3));
        assert!(r.protect_mapping(1, base, 4096, 1));
        assert!(r.remove_mapping(1, base, 4096));
        assert!(cached_read(&r, 1, 0x10000, &mut effects));
    }
    assert_ne!(r.process.mappings.generation(), generation);
    let previous = effects.grants;
    assert!(r.protect_mapping(1, 0x10000, 4096, 0));
    assert!(!cached_read(&r, 1, 0x10000, &mut effects));
    assert!(r.protect_mapping(1, 0x10000, 4096, 3));
    assert!(cached_read(&r, 1, 0x10000, &mut effects));
    assert_eq!(effects.grants, previous + 1);
    assert!(r.remove_mapping(1, 0x10000, 4096));
    assert!(r.add_mapping(1, 0x10000, 4096, 3));
    assert!(cached_read(&r, 1, 0x10000, &mut effects));
    assert_eq!(effects.grants, previous + 2);
}

#[test]
fn vm_peer_and_pre_pte_failure_invalidation_do_not_depend_on_metadata_changes() {
    let mut r = Runtime::new();
    let mut effects = LeaseEffects::default();
    assert!(r.add_mapping(1, 0x10000, 4096, 3));
    assert!(cached_read(&r, 1, 0x10000, &mut effects));
    r.child.mappings = r.process.mappings;
    r.child.vm_group = r.process.vm_group;
    assert!(cached_read(&r, 2, 0x10000, &mut effects));
    assert_eq!(effects.grants, 1);
    let generation = r.process.mappings.generation();
    // Called before the fallible hardware operation. Even if it fails and
    // leaves logical metadata unchanged, no old alias may satisfy the retry.
    r.child.mappings.invalidate_views();
    assert_ne!(r.process.mappings.generation(), generation);
    assert_eq!(r.mapping_prot(1, 0x10000, 4096), Some(3));
    assert!(cached_read(&r, 1, 0x10000, &mut effects));
    assert_eq!(effects.grants, 2);
    assert!(r.protect_mapping(2, 0x10000, 4096, 1));
    assert!(cached_read(&r, 1, 0x10000, &mut effects));
    assert_eq!(effects.grants, 3);
}

#[test]
fn resetting_a_touching_stack_invalidates_its_whole_removed_entry() {
    let mut r = Runtime::new();
    let mut effects = LeaseEffects::default();
    assert!(r.add_mapping(1, 0x10000, 0x3000, 3));
    assert!(cached_read(&r, 1, 0x10000, &mut effects));
    assert!(r.reset_stack_mapping(1, 0x13000, 4096, 3));
    assert_eq!(r.mapping_at(1, 0x10000), None);
    assert!(cached_read(&r, 1, 0x10000, &mut effects));
    assert_eq!(
        effects.grants, 2,
        "removed metadata requires fresh Alpha validation"
    );
}

#[test]
fn ordinary_fork_copies_only_live_vmas_into_independent_storage() {
    let mut r = Runtime::new();
    for index in 0..ALTER_PROCESS_MAPPING_MAX {
        assert!(r.add_mapping(1, 0x10000 + index * 8192, 4096, index % 8));
    }
    let before = ALLOCATION_CALLS.with(Cell::get);
    assert!(r.inherit_mappings(1, 2));
    // Header, entries, permission bitmap and the optional large-table index.
    assert_eq!(ALLOCATION_CALLS.with(Cell::get) - before, 4);
    assert_eq!(&*r.process.mappings, &*r.child.mappings);
    assert!(!r.process.mappings.same_storage(r.child.mappings));
    assert_eq!(r.child.mappings.capacity(), ALTER_PROCESS_MAPPING_MAX);
    assert!(r.protect_mapping(2, 0x10000, 4096, 3));
    assert_eq!(r.mapping_prot(1, 0x10000, 4096), Some(0));
    assert_eq!(r.mapping_prot(2, 0x10000, 4096), Some(3));
    r.child.mappings.clear();
    assert_eq!(r.process.mappings.len(), ALTER_PROCESS_MAPPING_MAX);
    r.child.mappings.release();
    assert!(r.inherit_mappings(1, 2));
    r.process.mappings.release();
    assert_eq!(r.child.mappings.len(), ALTER_PROCESS_MAPPING_MAX);
}

#[test]
fn fork_preserves_unsorted_overlapping_vma_policy_and_order() {
    let mut r = Runtime::new();
    for (base, size, prot) in [(0x9000, 4096, 3), (0x1000, 16384, 1), (0x3000, 4096, 0)] {
        assert!(r.process.mappings.push(ProcessMapping { data_exempt: false, anonymous: false, base, size, prot }));
    }
    assert!(r.inherit_mappings(1, 2));
    assert_eq!(&*r.process.mappings, &*r.child.mappings);
    for base in (0x1000..0xb000).step_by(4096) {
        for permission in [1, 2, 3, 4] {
            assert_eq!(
                r.memory_access_allowed(1, base, 4096, permission),
                r.memory_access_allowed(2, base, 4096, permission)
            );
        }
    }
}

#[test]
fn empty_fork_stays_lazy_and_invalid_or_shared_destinations_are_unchanged() {
    let mut r = Runtime::new();
    let before = ALLOCATION_CALLS.with(Cell::get);
    assert!(r.inherit_mappings(1, 2));
    assert_eq!(ALLOCATION_CALLS.with(Cell::get), before);
    assert!(!r.inherit_mappings(999, 2));
    assert!(!r.inherit_mappings(1, 999));
    assert!(r.child.mappings.ensure());
    assert!(!r.inherit_mappings(1, 2));
    r.child.mappings.release();
    assert!(r.add_mapping(1, 0x1000, 4096, 0));
    assert!(!r.inherit_mappings(1, 1));
    assert!(r.add_mapping(2, 0x9000, 4096, 3));
    assert!(!r.inherit_mappings(1, 2));
    assert_eq!(r.mapping_prot(2, 0x9000, 4096), Some(3));
    r.child.mappings.release();
    r.child.mappings = r.process.mappings;
    r.child.mappings.clear();
    assert!(!r.inherit_mappings(1, 2));
    assert!(r.process.mappings.is_empty());
}

#[test]
fn failed_fork_table_allocation_preserves_parent_and_allows_retry() {
    for failed_allocation in 0..3 {
        let mut r = Runtime::new();
        assert!(r.add_mapping(1, 0x1000, 4096, 0));
        FAIL_ALLOCATION_AFTER.with(|fail| fail.set(Some(failed_allocation)));
        let inherited = r.inherit_mappings(1, 2);
        FAIL_ALLOCATION_AFTER.with(|fail| fail.set(None));
        assert!(!inherited);
        assert!(r.child.mappings.is_empty());
        assert_eq!(r.mapping_prot(1, 0x1000, 4096), Some(0));
        assert!(r.inherit_mappings(1, 2));
        assert!(!r.process.mappings.same_storage(r.child.mappings));
        assert!(!r.memory_access_allowed(2, 0x1000, 1, 1));
    }
}

#[test]
fn copyin_copyout_checks_cover_prot_none_and_crossing_vma_boundaries() {
    let mut runtime = Runtime::new();
    assert!(runtime.add_mapping(1, 0x1000, 0x3000, 3));
    assert!(runtime.protect_mapping(1, 0x2000, 0x1000, 0));
    assert!(runtime.memory_access_allowed(1, 0x1000, 0x1000, 2));
    assert!(!runtime.memory_access_allowed(1, 0x2000, 4, 1));
    assert!(!runtime.memory_access_allowed(1, 0x1fff, 2, 1));
    assert!(!runtime.memory_access_allowed(1, usize::MAX, 2, 1));
    assert!(runtime.protect_mapping(1, 0x2000, 0x1000, 1));
    assert!(runtime.memory_access_allowed(1, 0x2000, 4, 1));
    assert!(!runtime.memory_access_allowed(1, 0x2000, 4, 2));
}

#[test]
fn mapping_table_is_lazy_and_does_not_expand_process_snapshots_or_server_stack() {
    assert_eq!(
        core::mem::size_of::<MappingTable>(),
        core::mem::size_of::<Word>()
    );
    let mut runtime = Runtime::new();
    assert!(runtime.process.mappings.is_empty());
    assert!(runtime.add_mapping(1, 0x1000, 0x1000, 3));
    assert_eq!(runtime.process.mappings.len(), 1);
    assert!(runtime.process.mappings.capacity() >= 1);
    assert!(runtime.process.mappings.capacity() < ALTER_PROCESS_MAPPING_MAX);
    runtime.process.mappings.release();
    assert!(runtime.process.mappings.is_empty());
    runtime.process.mappings.release();
    assert!(runtime.add_mapping(1, 0x3000, 0x1000, 3));
}

#[test]
fn vma_growth_is_shared_and_both_allocation_failures_preserve_live_metadata() {
    for failed_allocation in [0, 1] {
        let mut table = MappingTable::EMPTY;
        for index in 0..512 {
            assert!(table.push(ProcessMapping {
                base: 0x1000 + index * 0x2000, size: 0x1000, prot: index % 8, data_exempt: false, anonymous: false,
            }));
        }
        let alias = table;
        let generation = table.generation();
        let original = table.to_vec();
        FAIL_ALLOCATION_AFTER.with(|fail| fail.set(Some(failed_allocation)));
        let added = table.push(ProcessMapping { base: 0x1000000, size: 4096, prot: 0, data_exempt: false, anonymous: false });
        FAIL_ALLOCATION_AFTER.with(|fail| fail.set(None));
        assert!(!added);
        assert_eq!(&*alias, original.as_slice());
        assert_eq!(alias.generation(), generation);
        assert!(table.push(ProcessMapping { base: 0x1000000, size: 4096, prot: 0, data_exempt: false, anonymous: false }));
        assert_eq!(alias.len(), 513);
        assert!(!alias.access_allowed(0x1000000, 0x1000001, 1));
        table.remove(512);
        assert!(alias.access_allowed(0x1000000, 0x1000001, 1));
        table.release();
    }
}

#[test]
fn coverage_and_bulk_removal_include_high_bitmap_words_and_allow_low_memory_fallback() {
    let mut runtime = Runtime::new();
    for index in 0..1100 {
        assert!(runtime.process.mappings.push(ProcessMapping {
            base: 4096 + index * 4096, size: 4096, prot: index % 8, data_exempt: false, anonymous: false,
        }));
    }
    FAIL_NEXT_ALLOCATION.with(|fail| fail.set(true));
    let covered = runtime.has_mapping(1, 4096, 1100 * 4096);
    FAIL_NEXT_ALLOCATION.with(|fail| fail.set(false));
    assert!(covered);
    // No access mask can hide a denied VMA beyond the former 512-entry bound.
    assert!(!runtime.memory_access_allowed(1, 4096 * 1025, 1, 1));
    assert!(runtime.remove_mapping(1, 4096, 1100 * 4096));
    assert!(runtime.process.mappings.is_empty());
}

#[test]
fn many_shared_objects_can_split_and_reprotect_more_than_512_vmas() {
    let mut runtime = Runtime::new();
    // A DSO first reserves its entire extent, then replaces individual LOAD
    // segments and protects RELRO. Surviving VMAs must not cap library count.
    for library in 0..180 {
        let base = 0x100000 + library * 0x10000;
        assert!(runtime.add_mapping(1, base, 0x8000, 1), "library={library}");
        assert!(runtime.protect_mapping(1, base + 0x1000, 0x3000, 5), "library={library}");
        assert!(runtime.protect_mapping(1, base + 0x6000, 0x2000, 3), "library={library}");
        assert!(runtime.protect_mapping(1, base + 0x6000, 0x1000, 1), "library={library}");
    }
    assert!(runtime.process.mappings.len() > 512);
    assert!(runtime.inherit_mappings(1, 2));
    for library in 0..180 {
        let base = 0x100000 + library * 0x10000;
        assert_eq!(runtime.mapping_prot(2, base + 0x1000, 0x3000), Some(5));
        assert!(!runtime.memory_access_allowed(2, base + 0x6000, 1, 2));
        assert!(runtime.memory_access_allowed(2, base + 0x7000, 1, 2));
        assert!(runtime.remove_mapping(1, base, 0x8000));
    }
    assert!(runtime.process.mappings.is_empty());
    assert!(runtime.child.mappings.len() > 512);
}

#[test]
fn editor_sized_fragmented_vmas_survive_capacity_failure_and_reuse() {
    let mut runtime = Runtime::new();
    assert!(ALTER_PROCESS_MAPPING_MAX >= 128);
    for index in 0..ALTER_PROCESS_MAPPING_MAX {
        assert!(runtime.add_mapping(1, 0x1000 + index * 0x2000, 0x1000, 3));
    }
    FAIL_NEXT_ALLOCATION.with(|fail| fail.set(true));
    let added = runtime.add_mapping(1, 0x1000000, 0x1000, 3);
    FAIL_NEXT_ALLOCATION.with(|fail| fail.set(false));
    assert!(!added);
    for index in 0..ALTER_PROCESS_MAPPING_MAX {
        assert!(runtime.has_mapping(1, 0x1000 + index * 0x2000, 0x1000));
    }
    assert!(runtime.remove_mapping(1, 0x1000, 0x1000));
    assert!(runtime.add_mapping(1, 0x1000000, 0x1000, 3));
    assert!(!runtime.has_mapping(1, 0x1000, 0x1000));
}

#[test]
fn adjacent_ranges_coalesce_and_partial_unmap_preserves_both_sides() {
    let mut runtime = Runtime::new();
    for base in [0x1000, 0x3000, 0x2000] {
        assert!(runtime.add_mapping(1, base, 0x1000, 3));
    }
    assert_eq!(
        runtime
            .process
            .mappings
            .iter()
            .filter(|mapping| mapping.base != 0)
            .count(),
        1
    );
    assert!(runtime.remove_mapping(1, 0x2000, 0x1000));
    assert!(runtime.has_mapping(1, 0x1000, 0x1000));
    assert!(runtime.has_mapping(1, 0x3000, 0x1000));
    assert!(!runtime.has_mapping(1, 0x2000, 0x1000));
    assert!(!runtime.add_mapping(1, Word::MAX - 1, 4096, 3));
    assert!(!runtime.add_mapping(999, 0x1000, 4096, 3));
}

#[test]
fn protection_capacity_failure_leaves_original_vma_unchanged() {
    let mut runtime = Runtime::new();
    assert!(runtime.add_mapping(1, 0x1000, 0x3000, 3));
    for index in 1..ALTER_PROCESS_MAPPING_MAX {
        assert!(runtime.add_mapping(1, 0x10000 + index * 0x2000, 0x1000, 3));
    }
    for protect in [false, true] {
        FAIL_NEXT_ALLOCATION.with(|fail| fail.set(true));
        let result = if protect {
            runtime.protect_mapping(1, 0x2000, 0x1000, 0)
        } else {
            runtime.can_protect_mapping(1, 0x2000, 0x1000)
        };
        FAIL_NEXT_ALLOCATION.with(|fail| fail.set(false));
        assert!(!result);
    }
    assert_eq!(runtime.mapping_prot(1, 0x1000, 0x3000), Some(3));
    assert!(runtime.protect_mapping(1, 0x1000, 0x3000, 1));
    assert_eq!(runtime.mapping_prot(1, 0x1000, 0x3000), Some(1));
}

#[test]
fn removal_keeps_first_covering_entry_policy_for_unsorted_overlaps() {
    for protect in [false, true] {
        let mut r = Runtime::new();
        for (base, size, prot) in [
            (0x9000, 0x1000, 3),
            (0x3000, 0x2000, 1),
            (0x1000, 0x3000, 3),
            (0x4000, 0x3000, 4),
        ] {
            assert!(r.process.mappings.push(ProcessMapping { data_exempt: false, anonymous: false, base, size, prot }));
        }
        // Removal follows the first covering entry at each cursor: first the
        // 0x1000 entry, then 0x3000, then 0x4000. The overlapping part of the
        // last entry before that cursor remains, as in the original algorithm.
        if protect {
            assert!(r.protect_mapping(1, 0x2000, 0x4000, 0));
        } else {
            assert!(r.remove_mapping(1, 0x2000, 0x4000));
        }
        let mut expected = vec![
            ProcessMapping { data_exempt: false, anonymous: false, base: 0x9000, size: 0x1000, prot: 3 },
            ProcessMapping { data_exempt: false, anonymous: false, base: 0x1000, size: 0x1000, prot: 3 },
            ProcessMapping { data_exempt: false, anonymous: false, base: 0x3000, size: 0x1000, prot: 1 },
            ProcessMapping { data_exempt: false, anonymous: false, base: 0x4000, size: 0x1000, prot: 4 },
            ProcessMapping { data_exempt: false, anonymous: false, base: 0x6000, size: 0x1000, prot: 4 },
        ];
        if protect {
            expected.push(ProcessMapping { data_exempt: false, anonymous: false, base: 0x2000, size: 0x4000, prot: 0 });
        }
        assert_eq!(&*r.process.mappings, expected.as_slice());
    }
}

#[test]
fn compact_prefix_has_no_empty_entries_after_split_remove_merge_and_reset() {
    let mut r = Runtime::new();
    assert!(r.add_mapping(1, 0x1000, 0x5000, 3));
    assert!(r.protect_mapping(1, 0x3000, 0x1000, 1));
    assert_eq!(r.process.mappings.len(), 3);
    assert!(r.process.mappings.iter().all(|mapping| mapping.base != 0));
    assert!(r.remove_mapping(1, 0x3000, 0x1000));
    assert_eq!(r.process.mappings.len(), 2);
    assert!(r.add_mapping(1, 0x3000, 0x1000, 3));
    assert_eq!(r.process.mappings.len(), 1);
    assert_eq!(r.mapping_prot(1, 0x1000, 0x5000), Some(3));
    r.process.mappings.clear();
    assert!(r.process.mappings.is_empty());
    assert!(r.add_mapping(1, 0xa000, 0x1000, 1));
    assert_eq!(r.process.mappings.len(), 1);
    assert!(!r.has_mapping(1, 0x1000, 0x1000));
}

fn scalar_remove_entries(entries: &mut Vec<ProcessMapping>, base: Word, end: Word) -> bool {
    let mut cursor = base;
    while cursor < end {
        let mut selected = None;
        for (index, mapping) in entries.iter().enumerate() {
            if mapping.base == 0 { continue; }
            let Some(stop) = mapping.base.checked_add(mapping.size) else { return false; };
            if mapping.base <= cursor && cursor < stop { selected = Some((index,*mapping,stop)); break; }
        }
        let Some((index,mapping,stop)) = selected else { return false; };
        let next = stop.min(end);
        let left = cursor-mapping.base;
        let right = stop-next;
        if left != 0 && right != 0 && entries.len() == ALTER_PROCESS_MAPPING_MAX { return false; }
        entries.remove(index);
        if left != 0 { entries.push(ProcessMapping { data_exempt: false, anonymous: mapping.anonymous,base:mapping.base,size:left,prot:mapping.prot}); }
        if right != 0 { entries.push(ProcessMapping { data_exempt: false, anonymous: mapping.anonymous,base:next,size:right,prot:mapping.prot}); }
        cursor=next;
    }
    true
}

#[test]
fn indexed_fragment_removal_preserves_scalar_order_origin_aliases_and_fork() {
    let mut random = 0x3c0f_19a7u64;
    for count in [128, 512] {
        for case in 0..16 {
            let mut r = Runtime::new();
            let mut entries: Vec<_> = (0..count).map(|index| ProcessMapping {
                base: 0x10000 + index * 8192, size: 8192, prot: index % 8,
                data_exempt: false, anonymous: index & 1 != 0,
            }).collect();
            for index in (1..entries.len()).rev() {
                random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
                entries.swap(index, (random >> 32) as usize % (index + 1));
            }
            for &mapping in &entries {
                assert!(r.process.mappings.push(mapping));
            }
            let alias = r.process.mappings;
            let mut fork = MappingTable::EMPTY;
            assert!(fork.initialize_from(alias));
            let base = 0x10000 + (case + count / 2) * 8192 + if case & 1 == 0 { 123 } else { 0 };
            let end = base + 16 * 8192 - if case & 2 == 0 { 77 } else { 0 };
            let mut expected = entries.clone();
            assert!(scalar_remove_entries(&mut expected, base, end));
            assert!(r.remove_mapping(1, base, end - base));
            assert_eq!(&*alias, expected.as_slice());
            assert_eq!(&*fork, entries.as_slice());
            for address in (base - 1..=end + 1).step_by(4096) {
                let scalar = expected.iter().copied().find(|mapping|
                    mapping.base <= address && address < mapping.base + mapping.size);
                assert_eq!(r.mapping_at(1, address), scalar);
            }
            fork.release();
        }
    }
}

#[test]
fn whole_vma_removal_compacts_once_and_keeps_shared_length_without_allocating() {
    for count in [3,8,64,128,ALTER_PROCESS_MAPPING_MAX] {
        let mut r=Runtime::new();
        for index in 0..count {
            assert!(r.process.mappings.push(ProcessMapping { data_exempt: false, anonymous: false,base:4096*(index+1),size:4096,prot:index%8}));
        }
        let alias=r.process.mappings;
        let generation=alias.generation();
        MappingTable::take_entry_moves();
        let allocations=ALLOCATION_CALLS.with(Cell::get);
        assert!(r.remove_mapping(1,4096,count*4096));
        assert_eq!(ALLOCATION_CALLS.with(Cell::get),allocations);
        assert_eq!(MappingTable::take_entry_moves(),count-1);
        assert!(alias.is_empty());
        assert_ne!(alias.generation(),generation);
        assert!(!r.has_mapping(1,4096,4));
    }
}

#[test]
fn whole_vma_removal_keeps_unselected_overlaps_and_surviving_permission_bits() {
    let mut r=Runtime::new();
    let entries=[
        ProcessMapping { data_exempt: false, anonymous: false,base:0x1000,size:4096,prot:3},
        ProcessMapping { data_exempt: false, anonymous: false,base:0x1000,size:2048,prot:0},
        ProcessMapping { data_exempt: false, anonymous: false,base:0x2000,size:4096,prot:1},
        ProcessMapping { data_exempt: false, anonymous: false,base:0x9000,size:4096,prot:4},
        ProcessMapping { data_exempt: false, anonymous: false,base:0x3000,size:4096,prot:5},
    ];
    for mapping in entries { assert!(r.process.mappings.push(mapping)); }
    let mut expected=entries.to_vec();
    assert!(scalar_remove_entries(&mut expected,0x1000,0x4000));
    assert!(r.remove_mapping(1,0x1000,0x3000));
    assert_eq!(&*r.process.mappings,expected.as_slice());
    assert!(!r.memory_access_allowed(1,0x1000,4,1));
    assert!(!r.memory_access_allowed(1,0x9000,4,2));
    assert!(r.memory_access_allowed(1,0x9000,4,4));
}

#[test]
fn whole_and_partial_vma_removal_match_scalar_order_for_shuffled_overlapping_tables() {
    let mut random=0x11335577u64;
    for case in 0..512 {
        let mut r=Runtime::new();
        let mut entries:Vec<_>=(0..16).map(|index| ProcessMapping { data_exempt: false, anonymous: false,base:0x1000+index*4096,size:4096,prot:index%8}).collect();
        for index in (1..entries.len()).rev() {
            random=random.wrapping_mul(6364136223846793005).wrapping_add(1);
            entries.swap(index,(random>>32) as usize%(index+1));
        }
        if case%2==0 {
            for offset in 0..4 { entries.insert(offset*3,ProcessMapping { data_exempt: false, anonymous: false,base:0x2000+offset*4096,size:8192,prot:offset}); }
        }
        for &mapping in &entries { assert!(r.process.mappings.push(mapping)); }
        let base=0x1000+(case%6)*4096+if case%3==0 {123} else {0};
        let end=0x1000+(10+case%7)*4096-if case%5==0 {77} else {0};
        let mut expected=entries;
        assert!(scalar_remove_entries(&mut expected,base,end));
        assert!(r.remove_mapping(1,base,end-base));
        assert_eq!(&*r.process.mappings,expected.as_slice());
        for page in 1..=16 { for permission in [1,2,4] {
            assert_eq!(r.memory_access_allowed(1,page*4096,4,permission),uncached_access_allowed(&r,page*4096,4,permission));
        }}
    }
}

#[test]
fn clone_vm_alias_observes_length_changes_and_cannot_use_stale_permissions() {
    let mut r = Runtime::new();
    assert!(r.add_mapping(1, 0x1000, 0x3000, 3));
    let mut shared = r.process.mappings;
    assert!(shared.same_storage(r.process.mappings));
    // Verify access before changing shared VMA metadata.
    assert!(r.memory_access_allowed(1, 0x2000, 4, 1));
    assert!(r.memory_access_allowed(1, 0x2000, 4, 2));
    assert!(r.protect_mapping(1, 0x2000, 0x1000, 0));
    assert_eq!(shared.len(), 3);
    assert!(!r.memory_access_allowed(1, 0x2000, 4, 1));
    shared.clear();
    assert!(r.process.mappings.is_empty());
    assert!(shared.push(ProcessMapping { data_exempt: false, anonymous: false,
        base: 0x8000,
        size: 0x1000,
        prot: 1
    }));
    assert_eq!(r.mapping_prot(1, 0x8000, 0x1000), Some(1));
    assert!(!r.memory_access_allowed(1, 0x8000, 4, 2));
}

#[test]
fn permission_checks_reject_neighboring_denied_vmas() {
    let mut r = Runtime::new();
    assert!(r.add_mapping(1, 0x1000, 0x1000, 0));
    assert!(r.add_mapping(1, 0x9000, 0x1000, 1));
    assert!(r.add_mapping(1, 0xb000, 0x1000, 0));
    for _ in 0..10 {
        assert!(r.memory_access_allowed(1, 0x2000, 0x7000, 2));
        assert!(!r.memory_access_allowed(1, 0x1fff, 2, 2));
        assert!(!r.memory_access_allowed(1, 0x8fff, 2, 2));
        assert!(r.memory_access_allowed(1, 0x9000, 0x2000, 1));
        assert!(!r.memory_access_allowed(1, 0xafff, 2, 1));
        // Read permission alone cannot authorize a combined read/write request.
        assert!(!r.memory_access_allowed(1, 0x9000, 4, 3));
    }
}

#[test]
fn new_unbacked_prot_none_reservations_revoke_prior_access() {
    let mut r = Runtime::new();
    assert!(r.add_mapping(1, 0x1000, 0x1000, 3));
    assert!(r.memory_access_allowed(1, 0x8000, 8, 1));
    assert!(r.memory_access_allowed(1, 0x8000, 8, 2));
    // No physical Frame is involved: personality policy must still reject it.
    assert!(r.add_mapping(1, 0x8000, 0x1000, 0));
    assert!(!r.memory_access_allowed(1, 0x8000, 8, 1));
    assert!(!r.memory_access_allowed(1, 0x8000, 8, 2));
    assert!(r.protect_mapping(1, 0x8000, 0x1000, 3));
    assert!(r.memory_access_allowed(1, 0x8000, 8, 2));
    assert!(r.protect_mapping(1, 0x8000, 0x1000, 1));
    assert!(!r.memory_access_allowed(1, 0x8000, 8, 2));
}

#[test]
fn shared_clear_push_and_release_cannot_retain_old_permissions() {
    let mut r = Runtime::new();
    assert!(r.add_mapping(1, 0x1000, 0x1000, 3));
    assert!(r.memory_access_allowed(1, 0x1000, 8, 2));
    let mut shared = r.process.mappings;
    shared.clear();
    assert!(shared.push(ProcessMapping { data_exempt: false, anonymous: false,
        base: 0x1000,
        size: 0x1000,
        prot: 0
    }));
    assert!(!r.memory_access_allowed(1, 0x1000, 8, 2));
    assert!(r.remove_mapping(1, 0x1000, 0x1000));
    assert!(r.memory_access_allowed(1, 0x1000, 8, 2));
    r.process.mappings.release();
    assert!(r.add_mapping(1, 0x1000, 0x1000, 0));
    assert!(!r.memory_access_allowed(1, 0x1000, 8, 2));
}

#[test]
fn access_policy_is_vm_local() {
    let mut first = Runtime::new();
    let mut second = Runtime::new();
    assert!(first.add_mapping(1, 0x1000, 0x1000, 3));
    assert!(second.add_mapping(1, 0x1000, 0x1000, 0));
    for _ in 0..10 {
        assert!(first.memory_access_allowed(1, 0x1000, 8, 2));
        assert!(!second.memory_access_allowed(1, 0x1000, 8, 2));
    }
    assert!(!first.memory_access_allowed(999, 0x1000, 8, 2));
    assert!(first.memory_access_allowed(999, usize::MAX, 0, 2));
}

fn reference_coverage(r: &Runtime, base: Word, size: Word, uniform: bool) -> (Option<Word>, usize) {
    let mut visits = 0;
    let result = (|| {
        if base == 0 || size == 0 { return None; }
        let end = base.checked_add(size)?;
        let mut cursor = base;
        let mut prot = None;
        while cursor < end {
            let mut found = false;
            for mapping in r.process.mappings.iter() {
                visits += 1;
                if mapping.base == 0 { continue; }
                let stop = mapping.base.checked_add(mapping.size)?;
                if mapping.base <= cursor && cursor < stop {
                    if uniform && prot.is_some_and(|old| old != mapping.prot) { return None; }
                    prot = Some(mapping.prot);
                    cursor = stop.min(end);
                    found = true;
                    break;
                }
            }
            if !found { return None; }
        }
        Some(if uniform { prot? } else { 0 })
    })();
    (result, visits)
}

#[test]
fn protection_preflight_walks_coverage_once_without_allocation_or_mutation() {
    for count in [1, 8, 64, 128, ALTER_PROCESS_MAPPING_MAX] {
        let mut r = Runtime::new();
        for index in 0..count { assert!(r.process.mappings.push(ProcessMapping { data_exempt: false, anonymous: false, base: 0x1000 + index * 4096, size: 4096, prot: 3 })); }
        for prot in [1, 3] {
            mappings::take_coverage_visits();
            assert!(r.has_mapping(1, 0x1000, count * 4096));
            let old = if r.mapping_prot(1, 0x1000, count * 4096) == Some(prot) { Some(false) }
                else { r.can_protect_mapping(1, 0x1000, count * 4096).then_some(true) };
            let old_visits = mappings::take_coverage_visits();
            let generation = r.process.mappings.generation(); let allocations = ALLOCATION_CALLS.with(Cell::get);
            assert_eq!(r.mapping_protection_needed(1, 0x1000, count * 4096, prot), old);
            assert_eq!(ALLOCATION_CALLS.with(Cell::get), allocations);
            assert_eq!(r.process.mappings.generation(), generation);
            assert_eq!(mappings::take_coverage_visits(), count);
            assert_eq!(old_visits, count * if prot == 3 { 2 } else { 3 });
            println!("PROTECT-PREFLIGHT pages={count} prot={prot} visits={old_visits}->{count}");
        }
    }
}

#[test]
fn protection_preflight_matches_separate_queries_through_unsorted_overlaps_and_overflow() {
    let mut r = Runtime::new(); let mut random = 0x5fd92817u64;
    for step in 0..1000 {
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
        if step % 3 == 0 && !r.process.mappings.is_empty() { r.process.mappings.remove((random >> 32) as usize % r.process.mappings.len()); }
        if step % 71 == 0 { r.process.mappings.clear(); }
        if r.process.mappings.len() < 64 {
            let overflow = step % 37 == 0;
            assert!(r.process.mappings.push(ProcessMapping {
                base: if overflow { Word::MAX - 2 } else { 0x1000 + ((random >> 32) as usize % 32) * 4096 },
                size: if overflow { 4 } else { ((random >> 24) as usize % 8) * 4096 },
                prot: (random >> 16) as usize & 7,
                data_exempt: false, anonymous: false,
            }));
        }
        for offset in 0..40 {
            let base = offset * 4096 + step % 3; let size = step % 9 * 4096 + step % 2;
            for prot in [0, 1, 3, 7] {
                let old = if !r.has_mapping(1, base, size) { None }
                    else if r.mapping_prot(1, base, size) == Some(prot) { Some(false) }
                    else { r.can_protect_mapping(1, base, size).then_some(true) };
                assert_eq!(r.mapping_protection_needed(1, base, size, prot), old);
            }
        }
    }
}

#[test]
fn protected_publication_matches_legacy_remove_add_and_keeps_noop_capacity_rules() {
    for sample in 0..160 {
        let mut actual = Runtime::new(); let mut expected = Runtime::new();
        for i in 0..12 {
            let mapping = ProcessMapping { data_exempt: false, anonymous: false, base: 0x1000 + ((i * 7 + sample) % 13) * 4096, size: (i % 4 + 1) * 4096, prot: (i + sample) & 7 };
            assert!(actual.process.mappings.push(mapping)); assert!(expected.process.mappings.push(mapping));
        }
        let base = 0x1000 + sample % 14 * 4096; let size = (sample % 7 + 1) * 4096; let prot = sample & 7;
        let old = if expected.mapping_prot(1, base, size) == Some(prot) { true }
            else if !expected.can_protect_mapping(1, base, size) { false }
            else { expected.remove_mapping(1, base, size) && expected.add_mapping(1, base, size, prot) };
        assert_eq!(actual.protect_mapping(1, base, size, prot), old);
        assert_eq!(&*actual.process.mappings, &*expected.process.mappings);
    }
    let mut r = Runtime::new();
    assert!(r.process.mappings.push(ProcessMapping { data_exempt: false, anonymous: false, base: 4096, size: 4096, prot: 3 }));
    assert!(r.process.mappings.push(ProcessMapping { data_exempt: false, anonymous: false, base: Word::MAX - 2, size: 4, prot: 1 }));
    assert_eq!(r.mapping_protection_needed(1, 4096, 4096, 3), Some(false));
    assert_eq!(r.mapping_protection_needed(1, 4096, 4096, 1), None);
}

#[test]
fn coverage_cursor_eliminates_passed_vmas_without_allocating_or_changing_table() {
    for count in [1, 8, 64, 128, ALTER_PROCESS_MAPPING_MAX] {
        let mut r = Runtime::new();
        for index in 0..count {
            assert!(r.process.mappings.push(ProcessMapping { data_exempt: false, anonymous: false, base: 0x1000 + index*4096, size: 4096, prot: 3 }));
        }
        let generation = r.process.mappings.generation();
        for uniform in [false, true] {
            let (expected, old_visits) = reference_coverage(&r, 0x1000, count*4096, uniform);
            assert_eq!(old_visits, count*(count+1)/2);
            mappings::take_coverage_visits();
            let allocations = ALLOCATION_CALLS.with(Cell::get);
            let result = if uniform { r.mapping_prot(1,0x1000,count*4096) } else { r.has_mapping(1,0x1000,count*4096).then_some(0) };
            assert_eq!(ALLOCATION_CALLS.with(Cell::get), allocations);
            assert_eq!(result, expected);
            assert_eq!(mappings::take_coverage_visits(), count);
            assert_eq!(r.process.mappings.generation(), generation);
            assert_eq!(r.process.mappings.len(), count);
        }
    }
}

#[test]
fn coverage_cursor_matches_old_walk_for_unsorted_overlaps_holes_and_mutations() {
    let mut r = Runtime::new();
    let mut random = 0x19111977u64;
    for step in 0..2000 {
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
        if step % 3 == 0 && !r.process.mappings.is_empty() { r.process.mappings.remove((random >> 32) as usize % r.process.mappings.len()); }
        if step % 71 == 0 { r.process.mappings.clear(); }
        if r.process.mappings.len() < 64 {
            assert!(r.process.mappings.push(ProcessMapping { data_exempt: false, anonymous: false,
                base: 0x1000 + ((random >> 32) as usize % 32)*4096,
                size: ((random >> 24) as usize % 8)*4096,
                prot: (random >> 16) as usize & 7,
            }));
        }
        for offset in 0..40 {
            let base = offset*4096 + (step % 3);
            let size = (step % 9)*4096 + (step % 2);
            assert_eq!(r.has_mapping(1,base,size), reference_coverage(&r,base,size,false).0.is_some());
            assert_eq!(r.mapping_prot(1,base,size), reference_coverage(&r,base,size,true).0);
        }
    }
}

#[test]
fn coverage_cursor_keeps_legacy_overflow_and_first_covering_entry_order() {
    for entries in [
        [(usize::MAX-1,4,1),(0x1000,8192,3),(0x2000,8192,1)],
        [(0x1000,8192,3),(usize::MAX-1,4,1),(0x2000,8192,1)],
        [(0x2000,8192,1),(0x1000,8192,3),(usize::MAX-1,4,1)],
    ] {
        let mut r = Runtime::new();
        for (base,size,prot) in entries { assert!(r.process.mappings.push(ProcessMapping { data_exempt: false, anonymous: false,base,size,prot})); }
        for (base,size) in [(0,1),(0x1000,0),(0x1000,4096),(0x1000,12288),(0x2000,8192),(usize::MAX,2)] {
            assert_eq!(r.has_mapping(1,base,size),reference_coverage(&r,base,size,false).0.is_some());
            assert_eq!(r.mapping_prot(1,base,size),reference_coverage(&r,base,size,true).0);
        }
    }
}

fn uncached_access_allowed(r: &Runtime, base: Word, bytes: Word, permission: Word) -> bool {
    let Some(end) = base.checked_add(bytes) else {
        return false;
    };
    if bytes == 0 {
        return true;
    }
    r.process.mappings.iter().all(|mapping| {
        mapping.base == 0
            || mapping.base >= end
            || mapping.base.saturating_add(mapping.size) <= base
            || mapping.prot & permission == permission
    })
}

#[test]
fn permission_checks_match_the_original_predicate_for_overlapping_unsorted_vmas() {
    let mut r = Runtime::new();
    let mut random = 0x1977u64;
    for step in 0..5000 {
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
        if step % 3 == 0 && !r.process.mappings.is_empty() {
            r.process
                .mappings
                .remove((random >> 32) as usize % r.process.mappings.len());
        }
        if step % 71 == 0 {
            r.process.mappings.clear();
        }
        if r.process.mappings.len() < 64 {
            assert!(r.process.mappings.push(ProcessMapping { data_exempt: false, anonymous: false,
                base: 0x1000 + ((random >> 32) as usize % 32) * 4096,
                size: (1 + ((random >> 24) as usize % 8)) * 4096,
                prot: (random >> 16) as usize & 7,
            }));
        }
        for offset in 0..48 {
            let base = offset * 4096 + 4095;
            for permission in [1, 2, 3, 4, 0] {
                assert_eq!(
                    r.memory_access_allowed(1, base, 2, permission),
                    uncached_access_allowed(&r, base, 2, permission)
                );
            }
        }
    }
}

#[test]
fn mixed_vma_operations_match_an_independent_page_permission_model() {
    let mut r = Runtime::new();
    let mut pages = [None; 64];
    let mut random = 17u64;
    for _ in 0..5000 {
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
        let page = (random >> 32) as usize % pages.len();
        let base = 0x10000 + page * 4096;
        match (random >> 8) % 3 {
            0 if pages[page].is_none() => {
                assert!(r.add_mapping(1, base, 4096, 3));
                pages[page] = Some(3);
            }
            1 if pages[page].is_some() => {
                let prot = [0, 1, 3][(random >> 16) as usize % 3];
                assert!(r.protect_mapping(1, base, 4096, prot));
                pages[page] = Some(prot);
            }
            2 if pages[page].is_some() => {
                assert!(r.remove_mapping(1, base, 4096));
                pages[page] = None;
            }
            _ => {}
        }
        assert!(r.process.mappings.iter().all(|mapping| mapping.base != 0));
        assert!(r.process.mappings.len() <= pages.len());
        for (page, expected) in pages.iter().enumerate() {
            let base = 0x10000 + page * 4096;
            assert_eq!(r.has_mapping(1, base, 4096), expected.is_some());
            assert_eq!(r.mapping_prot(1, base, 4096), *expected);
            for permission in [1, 2] {
                assert_eq!(
                    r.memory_access_allowed(1, base, 4, permission),
                    expected.is_none_or(|prot| prot & permission == permission)
                );
            }
        }
    }
}

#[test]
#[ignore = "host microbenchmark of Alter-only VMA bookkeeping; no IPC"]
fn permission_check_cost_at_normal_and_fragmented_vma_counts() {
    use std::{hint::black_box, time::Instant};
    for count in [8, 32, 128] {
        let mut runtime = Runtime::new();
        for index in 0..count {
            assert!(runtime.add_mapping(1, 0x10000 + index * 0x2000, 0x1000, 3));
        }
        for (use_runtime, label) in [(false, "reference"), (true, "runtime")] {
            for sample in 0..3 {
                let begin = Instant::now();
                for index in 0..500_000 {
                    let address = 0x10000 + (index % count) * 0x2000;
                    let allowed = if use_runtime {
                        black_box(&runtime).memory_access_allowed(
                            black_box(1),
                            black_box(address),
                            4,
                            2,
                        )
                    } else {
                        uncached_access_allowed(black_box(&runtime), black_box(address), 4, 2)
                    };
                    assert!(allowed);
                }
                println!(
                    "ALTER-VMA-PERF mode={} mappings={} sample={} checks=500000 ns={}",
                    label,
                    count,
                    sample,
                    begin.elapsed().as_nanos()
                );
            }
        }
    }
}

#[test]
#[ignore = "host fixed-work permission lookup benchmark; no IPC or guest latency"]
fn cold_permission_check_cost_with_many_unrelated_denied_vmas() {
    use std::{hint::black_box, time::Instant};
    for count in [128, 1024, 4096] {
        let mut table = MappingTable::EMPTY;
        for index in 0..count {
            assert!(table.push(ProcessMapping { data_exempt: false, anonymous: false,
                base: 0x10000 + index * 8192, size: 4096,
                prot: if index % 4 == 0 { 3 } else { 1 },
            }));
        }
        for cold in [true, false] {
            for sample in 0..5 {
                let begin = Instant::now();
                for query in 0..20_000 {
                    if cold { table.invalidate_views(); }
                    let address = 0x10000 + (query * 4 % count) * 8192;
                    assert!(black_box(&table).access_allowed(
                        black_box(address), black_box(address + 16), black_box(2)));
                }
                println!("ALTER-ACCESS-PERF indexed={} mappings={} cold={} sample={} checks=20000 ns={}",
                    option_env!("NANAMI_INDEXED_ACCESS") != Some("0"), count, cold, sample,
                    begin.elapsed().as_nanos());
            }
        }
        table.release();
    }
}

#[test]
#[ignore = "host microbenchmark of fork VMA inheritance; no IPC or page copying"]
fn fork_table_copy_versus_repeated_mapping_registration() {
    use std::{hint::black_box, time::Instant};
    for count in [8, 32, 128, ALTER_PROCESS_MAPPING_MAX] {
        let mut r = Runtime::new();
        for index in 0..count {
            assert!(r.add_mapping(1, 0x10000 + index * 8192, 4096, index % 8));
        }
        for use_copy in [false, true] {
            for sample in 0..3 {
                let before = Instant::now();
                for _ in 0..256 {
                    if use_copy {
                        assert!(black_box(&mut r).inherit_mappings(1, 2));
                    } else {
                        let parent = r.process.mappings;
                        for mapping in parent.iter() {
                            assert!(black_box(&mut r).add_mapping(
                                2,
                                mapping.base,
                                mapping.size,
                                mapping.prot
                            ));
                        }
                    }
                    assert_eq!(r.process.mappings.len(), r.child.mappings.len());
                    r.child.mappings.release();
                }
                println!(
                    "FORK-VMA-PERF copy={} mappings={} sample={} forks=256 ns={}",
                    use_copy,
                    count,
                    sample,
                    before.elapsed().as_nanos()
                );
            }
        }
    }
}

#[test]
fn permission_publication_preserves_mixed_origins_and_ignores_touching_neighbors() {
    for count in [0, 256] {
        let mut r = Runtime::new();
        for i in 0..count {
            assert!(r.add_mapping(1, 0x100000 + i * 8192, 4096, 1));
        }
        assert!(r.add_mapping(1, 0x1000, 0x2000, 1));
        assert!(r.add_anonymous_mapping(1, 0x3000, 0x2000, 1));
        assert!(r.add_mapping(1, 0x5000, 0x2000, 1));
        assert!(r.protect_mapping(1, 0x2000, 0x3000, 3));
        assert!(r.protect_mapping(1, 0x3000, 0x2000, 5));
        for (page, prot, anonymous) in [
            (1, 1, false), (2, 3, false), (3, 5, true),
            (4, 5, true), (5, 1, false), (6, 1, false),
        ] {
            let mapping = r.mapping_at(1, page * 4096).unwrap();
            assert_eq!((mapping.prot, mapping.anonymous), (prot, anonymous));
        }
    }
}

#[test]
fn whole_unmap_updates_shared_views_locks_and_charges_but_not_a_fork() {
    const PAGE: usize = 4096;
    for (count, remove) in [(16, 16), (160, 75)] {
        let mut r = Runtime::new();
        for i in 1..=count {
            assert!(r.add_anonymous_mapping(1, i * 2 * PAGE, PAGE, 3));
        }
        let base = remove * 2 * PAGE;
        let peer = r.process.mappings;
        assert!(r.process.mappings.set_page_lock(base - 2 * PAGE, base + PAGE, true));
        assert!(r.inherit_mappings(1, 2));
        let old = peer.layout_generation();
        assert!(r.remove_mapping(1, base, PAGE));
        assert_ne!(peer.layout_generation(), old);
        assert_eq!(peer.data_bytes(), ((count - 1) * PAGE) as u128);
        assert!(peer.has_page_lock(base - 2 * PAGE, base - PAGE));
        assert!(!peer.has_page_lock(base, base + PAGE));
        assert!(peer.lookup_address(base).is_none());
        assert!(r.has_mapping(2, base, PAGE));
        assert!(!r.remove_mapping(1, base, PAGE));
        assert!(r.add_anonymous_mapping(1, base, PAGE, 1));
        assert_eq!(peer.lookup_address(base).unwrap().prot, 1);
        assert!(!peer.has_page_lock(base, base + PAGE));
    }
}

#[test]
fn exact_tail_cannot_bypass_overflow_or_earlier_overlap() {
    let mut r = Runtime::new();
    let last = ProcessMapping { base: 0x2000, size: 4096, prot: 3, anonymous: true, data_exempt: false };
    assert!(r.process.mappings.push(ProcessMapping { base: Word::MAX, ..last }));
    assert!(r.process.mappings.push(last));
    assert!(!r.remove_mapping(1, last.base, last.size));
    assert_eq!(r.process.mappings.len(), 2);
    r.process.mappings.clear();
    assert!(r.process.mappings.push(ProcessMapping { base: 4096, size: 8192, prot: 1, ..last }));
    assert!(r.process.mappings.push(last));
    assert!(r.remove_mapping(1, last.base, last.size));
    assert_eq!(r.mapping_at(1, 4096).unwrap().size, 4096);
    assert_eq!(r.mapping_at(1, last.base), Some(last));
}

#[test]
fn lock_lifetime_tracks_vm_and_real_unmaps_only() {
    const PAGE: usize = 4096;
    let mut r = Runtime::new();
    assert!(r.add_anonymous_mapping(1, PAGE, 10 * PAGE, 3));
    let peer = r.process.mappings;
    for (a, b) in [(7, 10), (1, 3), (5, 8), (2, 6), (3, 6)] {
        assert!(r.process.mappings.set_page_lock(a * PAGE, b * PAGE, true));
    }
    assert!(!peer.has_page_lock(10 * PAGE, 11 * PAGE));
    assert!(r.inherit_mappings(1, 2));
    assert!(!r.child.mappings.has_page_lock(PAGE, 11 * PAGE));
    assert!(r.protect_mapping(1, 2 * PAGE, 4 * PAGE, 1));
    assert!(r.process.mappings.set_page_lock(3 * PAGE, 5 * PAGE, false));
    assert!(r.remove_mapping(1, 7 * PAGE, PAGE));
    assert!(r.add_anonymous_mapping(1, 7 * PAGE, PAGE, 3));
    for i in 1..=10 {
        assert_eq!(peer.has_page_lock(i * PAGE + 7, i * PAGE + 8), !matches!(i, 3|4|7|10));
    }
    r.process.mappings.clear();
    assert!(!peer.has_page_lock(PAGE, 11 * PAGE));
}

#[test]
fn dense_anonymous_write_history_is_shared_bounded_and_reset_on_layout_change() {
    let mut table = MappingTable::EMPTY;
    let base = 0x100000;
    let cluster = nanami_uapi::os::OS_PRIVATE_WRITE_CLUSTER_PAGES * 4096;
    let len = cluster * 4;
    let first = table.plan_anonymous(base, len, 3);
    assert!(!first.populate());
    assert!(table.push(ProcessMapping { data_exempt: false, anonymous: true, base, size: len, prot: 3 }));
    table.published_anonymous(first);
    let peer = table;
    for page in [base, base + 4096, base + cluster, base - 4096, base + len] {
        peer.record_anonymous_write(page);
    }
    assert!(!table.plan_anonymous(base + len, len, 3).populate());
    peer.record_anonymous_write(base + cluster * 2);
    assert!(!table.plan_anonymous(base + len + 4096, len, 3).populate());
    assert!(!table.plan_anonymous(base + len, len, 7).populate());
    assert!(!table.plan_anonymous(base + len, len * 2, 3).populate());
    let mut fork = MappingTable::EMPTY;
    assert!(fork.initialize_from(table));
    assert!(!fork.plan_anonymous(base + len, len, 3).populate());
    fork.release();
    for index in 1..=4 {
        let start = base + index * len;
        let plan = table.plan_anonymous(start, len, 3);
        assert_eq!(plan.populate(), index < 4);
        assert!(table.push(ProcessMapping { data_exempt: false, anonymous: true, base: start, size: len, prot: 3 }));
        table.published_anonymous(plan);
        for bit in 0..4 { peer.record_anonymous_write(start + bit * cluster); }
    }
    assert!(table.plan_anonymous(base + 5 * len, len, 3).populate());
    table.remove(4);
    assert!(!table.plan_anonymous(base + 5 * len, len, 3).populate());
    table.release();
}

#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/large_fault.rs"]
mod large_fault;
thread_local! {
    static LARGE_SUPPORT: Cell<Result<bool, ()>> = const { Cell::new(Ok(true)) };
    static LARGE_SUPPORT_CALLS: Cell<usize> = const { Cell::new(0) };
    static LARGE_REPLY: Cell<Result<bool, ()>> = const { Cell::new(Ok(true)) };
    static LARGE_CALLS: Cell<usize> = const { Cell::new(0) };
}
pub fn request_process_large_fault_supported() -> Result<bool, ()> {
    LARGE_SUPPORT_CALLS.set(LARGE_SUPPORT_CALLS.get() + 1);
    LARGE_SUPPORT.get()
}
pub fn request_process_large_fault(pid: Word, page: Word, write: bool) -> Result<bool, ()> {
    assert!(STACK_QUIESCED.get());
    assert_eq!((pid, page), (1, 0x201000));
    assert_eq!(write, EXPECT_WRITE.get());
    LARGE_CALLS.set(LARGE_CALLS.get() + 1);
    LARGE_REPLY.get()
}

#[test]
#[cfg(target_arch = "x86_64")]
fn activation_probes_once_and_commits_a_bounded_hint_in_the_new_layout() {
    use large_fault::LARGE_PAGE as N;
    for reply in [Err(()), Ok(false), Ok(true)] {
        LARGE_SUPPORT.set(reply);
        LARGE_SUPPORT_CALLS.set(0);
        let mut r = Runtime::new();
        assert!(r.add_anonymous_mapping(1, N, 4 * N, 0));
        assert!(r.protect_mapping(1, 2 * N, 2 * N, 3));
        let table = r.process.mappings;
        for _ in 0..2 { assert_eq!(large_fault::supported(&r), reply == Ok(true)); }
        assert_eq!(LARGE_SUPPORT_CALLS.get(), 1);
        assert!(!r.shared);
        assert!(!table.take_first_touch(2 * N, N));
        if reply == Ok(true) {
            large_fault::remember(&mut r, 1, 2 * N, 4 * N).unwrap();
            assert!(r.shared);
            assert!(!table.take_first_touch(N, N));
            assert!(!table.take_first_touch(4 * N, N));
            assert!(table.take_first_touch(2 * N, N));
            assert!(!table.take_first_touch(2 * N, N));
            assert!(r.protect_mapping(1, 3 * N, N, 0));
            assert!(!table.take_first_touch(3 * N, N));
        }
    }
    LARGE_SUPPORT.set(Ok(true));
}

#[test]
#[cfg(target_arch = "x86_64")]
fn large_first_touch_only_retries_a_proven_decline_and_discards_stale_hints() {
    use large_fault::{try_large_fault, LARGE_PAGE as N};
    for (reply, expected) in [(Ok(true), Some(true)), (Ok(false), None), (Err(()), Some(false))] {
        let mut r = Runtime::new();
        assert!(r.add_anonymous_mapping(1, N, 3 * N, 3));
        let table = r.process.mappings;
        r.child.mappings = table;
        table.remember_first_touch(N, 4 * N);
        LARGE_REPLY.set(reply);
        LARGE_CALLS.set(0);
        for (address, code) in [(N - 1, 6), (4 * N, 6), (N, 7), (N, 20)] {
            assert_eq!(try_large_fault(&r, 1, address, code), None);
        }
        assert_eq!(try_large_fault(&r, 1, N + 4123, 6), expected);
        assert_eq!(try_large_fault(&r, 2, N + 4096, 4), None);
        assert_eq!(LARGE_CALLS.get(), 1);
        assert_eq!(r.anonymous_writes.get(1, 1).map(|tip| tip.page), (reply == Ok(true)).then_some(N + 4096));
        assert!(!STACK_QUIESCED.get());
        assert!(r.remove_mapping(1, 3 * N, N));
        assert!(r.add_anonymous_mapping(1, 3 * N, N, 3));
        assert!(!table.take_first_touch(3 * N, N));
    }
}

thread_local! {
    static EXPECTED_INVALIDATION: Cell<usize> = const { Cell::new(1 << 21) };
    static EXPECT_WRITE: Cell<bool> = const { Cell::new(true) };
    static EXPECTED_PAGE: Cell<Word> = const { Cell::new(0) };
    static SINGLE_CALLS: Cell<usize> = const { Cell::new(0) };
    static SINGLE_PROBES: Cell<usize> = const { Cell::new(0) };
    static PREFIX_BASE: Cell<Option<Word>> = const { Cell::new(None) };
    static PREFIX_PROBES: Cell<usize> = const { Cell::new(0) };
}
pub fn request_process_fresh_anonymous_fault_supported() -> Result<bool, ()> {
    assert!(!STACK_QUIESCED.get());
    SINGLE_PROBES.set(SINGLE_PROBES.get() + 1);
    Ok(true)
}
pub fn request_process_try_fresh_anonymous_fault(pid: Word, page: Word) -> Result<bool, ()> {
    assert!(!STACK_QUIESCED.get());
    assert_eq!((pid, page), (1, EXPECTED_PAGE.get()));
    SINGLE_CALLS.set(SINGLE_CALLS.get() + 1);
    LARGE_REPLY.get()
}
pub fn request_process_zero_tail_supported() -> Result<bool, ()> { Ok(true) }
pub fn request_process_zero_prefix_supported() -> Result<bool, ()> {
    assert!(!STACK_QUIESCED.get());
    PREFIX_PROBES.set(PREFIX_PROBES.get() + 1);
    Ok(true)
}
pub fn request_process_zero_prefix(pid: Word, page: Word) -> Result<bool, ()> {
    assert!(STACK_QUIESCED.get());
    assert_eq!((pid, page), (1, EXPECTED_PAGE.get()));
    LARGE_CALLS.set(LARGE_CALLS.get() + 1);
    LARGE_REPLY.get()
}
pub fn request_process_zero_tail(pid: Word, page: Word) -> Result<bool, ()> {
    assert!(STACK_QUIESCED.get());
    assert_eq!(pid, 1);
    assert_eq!(page, 0x201000);
    LARGE_CALLS.set(LARGE_CALLS.get() + 1);
    LARGE_REPLY.get()
}

#[test]
#[cfg(target_arch = "x86_64")]
fn adjacent_reads_consume_the_tail_once_even_on_uncertain_replies() {
    use large_fault::{try_large_fault, LARGE_PAGE as N};
    for (reply, expected) in [(Ok(true), Some(true)), (Ok(false), None), (Err(()), Some(false))] {
        let mut r = Runtime::new();
        assert!(r.add_anonymous_mapping(1, N, N, 3));
        let table = r.process.mappings;
        table.remember_first_touch(N, 2 * N);
        LARGE_REPLY.set(reply);
        LARGE_CALLS.set(0);
        SINGLE_CALLS.set(0);
        EXPECTED_PAGE.set(N);
        EXPECTED_INVALIDATION.set(4096);
        assert_eq!(try_large_fault(&r, 1, N + 17, 4), expected);
        assert_eq!(SINGLE_CALLS.get(), 1);
        EXPECTED_INVALIDATION.set(N - 4096);
        assert_eq!(try_large_fault(&r, 1, N, 4), None);
        assert_eq!(LARGE_CALLS.get(), 0);
        assert_eq!(try_large_fault(&r, 1, N + 4123, 4), expected);
        assert_eq!(try_large_fault(&r, 1, N + 4123, 4), None);
        assert_eq!(SINGLE_CALLS.get(), 1);
        assert_eq!(LARGE_CALLS.get(), 1);
        assert_eq!(r.anonymous_writes.get(1, 1).map(|tip| tip.page), None);
        assert!(!STACK_QUIESCED.get());
        EXPECTED_INVALIDATION.set(N);
        EXPECT_WRITE.set(false);
        r.zero_tail_support.set(Some(false));
        table.remember_first_touch(N, 2 * N);
        assert_eq!(try_large_fault(&r, 1, N + 4123, 4), expected);
        assert_eq!(LARGE_CALLS.get(), 2);
        EXPECT_WRITE.set(true);
        r.process.mappings.release();
    }
}

#[test]
fn read_ahead_requires_adjacent_faults_and_expires_with_the_mapping() {
    let mut r = Runtime::new();
    let n = large_fault::LARGE_PAGE;
    assert!(r.add_anonymous_mapping(1, n, 2 * n, 3));
    let table = r.process.mappings;
    table.remember_first_touch(n, 3*n);
    assert_eq!(table.take_read_extent(n, n), Some(n..n + 4096));
    assert_eq!(table.take_read_extent(n+8192, n), Some(n + 8192..n + 12288));
    assert_eq!(table.take_read_extent(n+4096, n), None);
    assert_eq!(table.take_read_extent(n+12288, n), Some(n + 12288..2 * n));
    assert_eq!(table.take_read_extent(2*n, n), Some(2 * n..3 * n));
    assert_eq!(table.take_read_extent(3*n, n), None);
    table.remember_first_touch(n, 3*n);
    assert_eq!(table.take_read_extent(n, n), Some(n..n + 4096));
    assert!(r.remove_mapping(1, 2*n, n));
    assert_eq!(table.take_read_extent(n+4096, n), None);
    r.process.mappings.release();
}

#[test]
#[cfg(target_arch = "x86_64")]
fn a_descending_pair_invalidates_only_the_prefix_and_does_not_replay_a_lost_reply() {
    use large_fault::{try_large_fault, LARGE_PAGE as N};
    for (reply, expected) in [(Ok(true), Some(true)), (Ok(false), None), (Err(()), Some(false))] {
        let mut r = Runtime::new();
        assert!(r.add_anonymous_mapping(1, N, N, 3));
        let table = r.process.mappings;
        LARGE_CALLS.set(0);
        PREFIX_PROBES.set(0);
        for round in 0..3 {
            if round == 2 { r.zero_prefix_support.set(Some(false)); }
            table.remember_first_touch(N, 2 * N);
            LARGE_REPLY.set(Ok(true));
            EXPECTED_PAGE.set(2 * N - 4096);
            EXPECTED_INVALIDATION.set(4096);
            assert_eq!(try_large_fault(&r, 1, 2 * N - 1, 4), Some(true));
            assert_eq!(PREFIX_PROBES.get(), usize::from(round > 0));
            LARGE_REPLY.set(reply);
            EXPECTED_PAGE.set(2 * N - 8192);
            EXPECTED_INVALIDATION.set(N - 4096);
            PREFIX_BASE.set(Some(N));
            let result = try_large_fault(&r, 1, 2 * N - 4097, 4);
            assert_eq!(result, if round == 2 { None } else { expected });
            assert_eq!(try_large_fault(&r, 1, 2 * N - 4097, 4), None);
            assert_eq!(LARGE_CALLS.get(), (round + 1).min(2));
            assert!(!STACK_QUIESCED.get());
        }
        PREFIX_BASE.set(None);
        EXPECTED_INVALIDATION.set(N);
    }
}

#[test]
fn first_touch_tracks_four_interleaved_readers_in_either_direction() {
    let mut r = Runtime::new();
    let n = large_fault::LARGE_PAGE;
    assert!(r.add_anonymous_mapping(1, n, 4 * n, 3));
    let table = r.process.mappings;
    for mask in 0..16 {
        table.remember_first_touch(n, 5 * n);
        let mut used = vec![false; 4 * n / 4096];
        let mut proposals = 0;
        for offset in (0..n).step_by(4096) {
            for i in [2, 0, 3, 1] {
                let low = (i + 1) * n;
                let high = low + n;
                let page = if mask & (1 << i) == 0 { low + offset } else { high - 4096 - offset };
                if used[(page - n) / 4096] { continue; }
                let range = table.take_read_extent(page, n).unwrap();
                assert!(low <= range.start && range.contains(&page) && range.end <= high);
                let offered = &mut used[(range.start - n) / 4096..(range.end - n) / 4096];
                assert!(!offered.contains(&true));
                offered.fill(true);
                proposals += 1;
            }
        }
        assert!(used.iter().all(|&bit| bit));
        assert!(proposals <= 8, "directions {mask:b}");
    }
}

#[test]
fn interleaved_readers_consume_disjoint_tails_once() {
    let mut r = Runtime::new();
    let n = large_fault::LARGE_PAGE;
    assert!(r.add_anonymous_mapping(1, n, 4 * n, 3));
    let table = r.process.mappings;
    let peer = table;
    table.remember_first_touch(n, 5 * n);
    for i in [3, 1, 4, 2] {
        assert_eq!(table.take_read_extent(i * n, n), Some(i * n..i * n + 4096));
        assert!(!peer.take_first_touch(i * n, n));
    }
    for i in [2, 4, 1, 3] {
        assert_eq!(peer.take_read_extent(i * n + 4096, n), Some(i * n + 4096..(i + 1) * n));
        assert_eq!(table.take_read_extent(i * n + 8192, n), None);
        assert!(!table.take_first_touch(i * n, n));
    }
    table.remember_first_touch(n, 5 * n);
    assert!(peer.take_first_touch(3 * n, n));
    assert_eq!(table.take_read_extent(n, n), Some(n..n + 4096));
    assert!(r.remove_mapping(1, 2 * n, n));
    assert_eq!(peer.take_read_extent(n + 4096, n), None);
    assert_eq!(peer.take_read_extent(4 * n, n), None);
    r.process.mappings.release();
}

#[test]
fn adjacent_large_reservations_keep_distinct_read_positions_across_peer_edits() {
    let mut r = Runtime::new();
    let n = large_fault::LARGE_PAGE;
    assert!(r.add_anonymous_mapping(1, n, n, 3));
    let table = r.process.mappings;
    r.child.mappings = table;
    r.child.vm_group = 1;
    table.remember_first_touch(n, 2 * n);
    assert_eq!(table.take_read_extent(n, n), Some(n..n + 4096));
    for i in [3, 4, 2] {
        assert!(r.add_anonymous_mapping(2, i * n, n, 3));
        r.child.mappings.remember_first_touch(i * n, (i + 1) * n);
        assert_eq!(table.take_read_extent(i * n, n), Some(i * n..i * n + 4096));
    }
    assert_eq!(table.len(), 1);
    let mut fork = MappingTable::EMPTY;
    assert!(fork.initialize_from(table));
    assert_eq!(fork.take_read_extent(n + 4096, n), None);
    fork.release();

    // Replacing the already consumed page must also discard the proposal
    // for the rest of that reservation. Its neighbors keep their progress.
    assert!(r.remove_mapping(2, 3 * n, 4096));
    assert!(r.add_anonymous_mapping(2, 3 * n, 4096, 3));
    assert_eq!(table.take_read_extent(3 * n + 4096, n), None);
    for i in [2, 1, 4] {
        assert_eq!(r.child.mappings.take_read_extent(i * n + 4096, n), Some(i * n + 4096..(i + 1) * n));
        assert_eq!(table.take_read_extent(i * n + 4096, n), None);
    }
}

#[test]
fn protection_changes_retire_old_read_positions_before_a_new_reservation() {
    let mut r = Runtime::new();
    let n = large_fault::LARGE_PAGE;
    assert!(r.add_anonymous_mapping(1, n, 3 * n, 3));
    let table = r.process.mappings;
    table.remember_first_touch(n, 4 * n);
    assert_eq!(table.take_read_extent(3 * n, n), Some(3 * n..3 * n + 4096));
    assert!(r.protect_mapping(1, n, n, 1));
    assert!(r.protect_mapping(1, n, n, 3));
    assert!(!table.take_first_touch(n, n));
    assert!(r.add_anonymous_mapping(1, 5 * n, n, 3));
    table.remember_first_touch(5 * n, 6 * n);
    assert_eq!(table.take_read_extent(3 * n + 4096, n), None);
    assert!(!table.take_first_touch(2 * n, n));
    assert!(table.take_first_touch(5 * n, n));
}

#[test]
fn a_fifth_large_reservation_evicts_one_hint_and_reuses_empty_slots() {
    let mut r = Runtime::new();
    let n = large_fault::LARGE_PAGE;
    for i in 1..=5 {
        assert!(r.add_anonymous_mapping(1, i * n, n, 3));
        r.process.mappings.remember_first_touch(i * n, (i + 1) * n);
    }
    let table = r.process.mappings;
    assert!(!table.take_first_touch(n, n));
    assert!(table.take_first_touch(4 * n, n));
    assert!(r.remove_mapping(1, 4 * n, n));
    assert!(r.add_anonymous_mapping(1, 9 * n, n, 3));
    table.remember_first_touch(9 * n, 10 * n);
    for i in [9, 5, 2, 3] {
        assert!(table.take_first_touch(i * n, n));
        assert!(!table.take_first_touch(i * n, n));
    }
}

#[test]
fn first_touch_slot_pressure_discards_prefixes_without_replaying_them() {
    let mut r = Runtime::new();
    let n = large_fault::LARGE_PAGE;
    assert!(r.add_anonymous_mapping(1, n, 9 * n, 3));
    let table = r.process.mappings;
    table.remember_first_touch(n, 10 * n);
    for i in [2, 4, 6, 8] {
        assert!(table.take_first_touch(i * n, n));
    }
    assert_eq!(table.take_read_extent(7 * n, n), None);
    for i in [1, 3, 5, 9] {
        assert_eq!(table.take_read_extent(i * n, n), Some(i * n..i * n + 4096));
    }
    for i in 1..=9 { assert!(!table.take_first_touch(i * n, n)); }
    table.remember_first_touch(6 * n, 6 * n + 8192);
    assert_eq!(table.take_read_extent(n + 4096, n), None);
    assert_eq!(table.take_read_extent(6 * n + 1, n), None);
    assert!(!table.take_first_touch(6 * n, n));
    assert_eq!(table.take_read_extent(6 * n, n), Some(6 * n..6 * n + 4096));
    assert_eq!(table.take_read_extent(6 * n + 4096, n), Some(6 * n + 4096..6 * n + 8192));
    assert_eq!(table.take_read_extent(6 * n + 8192, n), None);
    r.process.mappings.release();
}

#[test]
fn four_sparse_streams_leave_space_for_every_direction_and_never_repeat_a_page() {
    let mut r = Runtime::new();
    let n = large_fault::LARGE_PAGE;
    assert!(r.add_anonymous_mapping(1, n, 4 * n, 3));
    let table = r.process.mappings;
    for mask in 0..16 {
        for read in [true, false] {
            for i in 1..=4 { table.remember_first_touch(i * n, (i + 1) * n); }
            for offset in (0..n).step_by(16 * 4096) {
                for i in [2, 0, 3, 1] {
                    let low = (i + 1) * n;
                    let forward = mask & (1 << i) == 0;
                    let page = low + if forward { offset } else { n - 4096 - offset };
                    if read {
                        assert_eq!(table.take_read_extent(page, n), Some(page..page + 4096),
                            "directions {mask:b} worker {i} offset {offset}");
                    } else {
                        assert!(table.take_write_page(page, n),
                            "directions {mask:b} worker {i} offset {offset}");
                    }
                    assert!(!table.take_write_page(page, n));
                    assert_eq!(table.take_read_extent(page, n), None);
                }
            }
        }
    }
    r.process.mappings.release();
}

#[test]
fn descending_gaps_require_two_adjacent_reads_before_proposing_a_prefix() {
    let mut r = Runtime::new();
    let n = large_fault::LARGE_PAGE;
    assert!(r.add_anonymous_mapping(1, n, n, 3));
    let table = r.process.mappings;
    let last = 2 * n - 4096;
    let lower = last - 16 * 4096;
    for write in [false, true] {
        table.remember_first_touch(n, 2 * n);
        assert_eq!(table.take_read_extent(last, n), Some(last..2 * n));
        if write {
            assert!(table.take_write_page(lower, n));
            assert_eq!(table.take_read_extent(lower - 4096, n), Some(lower - 4096..lower));
            assert_eq!(table.take_read_extent(lower - 8192, n), Some(n..lower - 4096));
        } else {
            assert_eq!(table.take_read_extent(lower, n), Some(lower..lower + 4096));
            assert_eq!(table.take_read_extent(lower - 4096, n), Some(n..lower));
        }
        assert_eq!(table.take_read_extent(lower, n), None);
        assert!(!table.take_write_page(n, n));
        assert!(!table.take_first_touch(n, n));
    }
    r.process.mappings.release();
}

#[test]
fn a_first_touch_hint_never_offers_the_same_page_twice() {
    let mut r = Runtime::new();
    let n = large_fault::LARGE_PAGE;
    let pages = 10 * n / 4096;
    assert!(r.add_anonymous_mapping(1, n, 10 * n, 3));
    let table = r.process.mappings;
    let mut seed = 37_u32;
    let mut used = vec![false; pages];
    for round in 0..64 {
        used.fill(false);
        let end = pages - round;
        table.remember_first_touch(n, n + end * 4096);
        for _ in 0..128 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let page = n + (seed as usize % pages) * 4096;
            let base = page & !(n - 1);
            let (start, bytes) = if round % 2 == 1 && seed & (1 << 23) != 0 {
                if !table.take_write_page(page, n) { continue; }
                (page, 4096)
            } else if seed & (1 << 21) == 0 {
                if !table.take_first_touch(base, n) { continue; }
                (base, n)
            } else {
                let Some(range) = table.take_read_extent(page, n) else { continue; };
                assert!(range.contains(&page) && base <= range.start && range.end <= base + n);
                assert!((range.start == page && (range.len() == 4096 || range.end == base + n))
                    || (range.start == base && range.end == page + 4096));
                (range.start, range.len())
            };
            let from = (start - n) / 4096;
            let to = from + bytes / 4096;
            assert!(from < to && to <= end);
            assert!(!used[from..to].contains(&true));
            used[from..to].fill(true);
        }
    }
    r.process.mappings.release();
}

#[test]
#[cfg(target_arch = "x86_64")]
fn isolated_reads_only_request_fresh_pages_with_current_rw_access_and_a_live_hint() {
    use large_fault::{try_large_fault, LARGE_PAGE as N};
    let mut r = Runtime::new();
    assert!(r.add_anonymous_mapping(1, N, N, 3));
    let table = r.process.mappings;
    SINGLE_CALLS.set(0);
    SINGLE_PROBES.set(0);
    LARGE_REPLY.set(Ok(true));
    EXPECTED_INVALIDATION.set(4096);
    assert_eq!(try_large_fault(&r, 1, N, 4), None);
    table.remember_first_touch(N, 2*N);
    for (page, code) in [(N-1, 4), (N, 5), (N, 20), (2*N, 4)] {
        assert_eq!(try_large_fault(&r, 1, page, code), None);
    }
    assert_eq!(SINGLE_PROBES.get(), 0);
    for page in [N, N + 64*4096, 2*N - 4096] {
        EXPECTED_PAGE.set(page);
        assert_eq!(try_large_fault(&r, 1, page + 4095, 4), Some(true));
        assert_eq!(try_large_fault(&r, 1, page, 4), None);
        assert!(!STACK_QUIESCED.get());
    }
    assert_eq!(SINGLE_PROBES.get(), 1);
    assert_eq!(SINGLE_CALLS.get(), 3);
    assert_eq!(r.anonymous_writes.get(1, 1).map(|tip| tip.page), None);

    // A single fresh page does not require a successful VM stop.
    // A second adjacent read covers a whole tail and still does.
    table.remember_first_touch(N, 2*N);
    EXPECTED_PAGE.set(N);
    STACK_QUIESCE_FAIL.set(true);
    assert_eq!(try_large_fault(&r, 1, N, 4), Some(true));
    assert_eq!(try_large_fault(&r, 1, N + 4096, 4), Some(false));
    STACK_QUIESCE_FAIL.set(false);
    table.remember_first_touch(N, 2*N);
    r.fresh_page_support.set(Some(false));
    assert_eq!(try_large_fault(&r, 1, N, 4), None);
    r.fresh_page_support.set(None);
    assert!(r.remove_mapping(1, N, N));
    assert!(r.add_anonymous_mapping(1, N, N, 1));
    table.remember_first_touch(N, 2*N);
    assert_eq!(try_large_fault(&r, 1, N, 4), None);
    assert_eq!(SINGLE_CALLS.get(), 4);
    assert_eq!(SINGLE_PROBES.get(), 1);
    EXPECTED_INVALIDATION.set(N);
    r.process.mappings.release();
}

#[test]
#[cfg(target_arch = "x86_64")]
fn shared_vm_first_write_preserves_the_rest_of_the_leaf_for_a_read() {
    use large_fault::{try_large_fault, LARGE_PAGE as N};
    for (reply, expected) in [(Ok(true), Some(true)), (Ok(false), None), (Err(()), Some(false))] {
        let mut r = Runtime::new();
        assert!(r.add_anonymous_mapping(1, N, N, 3));
        r.child.vm_group = r.process.vm_group;
        let table = r.process.mappings;
        table.remember_first_touch(N, 2 * N);
        LARGE_REPLY.set(reply);
        SINGLE_CALLS.set(0);
        LARGE_CALLS.set(0);
        EXPECTED_PAGE.set(N);
        EXPECTED_INVALIDATION.set(4096);
        STACK_QUIESCE_FAIL.set(true);
        assert_eq!(try_large_fault(&r, 1, N + 3, 6), expected);
        assert_eq!(r.anonymous_writes.get(1, 1).map(|tip| tip.page),
            (reply == Ok(true)).then_some(N));
        assert_eq!(try_large_fault(&r, 1, N + 3, 6), None);
        assert_eq!(try_large_fault(&r, 1, N + 3, 4), None);
        assert_eq!(try_large_fault(&r, 1, N + 4096, 6), None);
        assert_eq!(SINGLE_CALLS.get(), 1);
        EXPECTED_PAGE.set(2 * N - 4096);
        assert_eq!(try_large_fault(&r, 1, 2 * N - 1, 4), expected);
        assert_eq!(SINGLE_CALLS.get(), 2);
        assert_eq!(LARGE_CALLS.get(), 0);
        STACK_QUIESCE_FAIL.set(false);
        EXPECTED_INVALIDATION.set(N);
        r.process.mappings.release();
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn strided_writes_can_use_one_page_but_keep_adjacent_writes_for_runs() {
    use large_fault::{try_large_fault, LARGE_PAGE as N};
    for dir in [false, true] {
        for (reply, expected) in [(Ok(true), Some(true)), (Ok(false), None), (Err(()), Some(false))] {
            let mut r = Runtime::new();
            assert!(r.add_anonymous_mapping(1, N, N, 3));
            r.child.vm_group = r.process.vm_group;
            let table = r.process.mappings;
            table.remember_first_touch(N, 2 * N);
            let page = |i: usize| if dir { 2 * N - (i + 1) * 4096 } else { N + i * 4096 };
            LARGE_REPLY.set(Ok(true));
            SINGLE_CALLS.set(0);
            LARGE_CALLS.set(0);
            EXPECTED_PAGE.set(page(0));
            EXPECTED_INVALIDATION.set(4096);
            STACK_QUIESCE_FAIL.set(true);
            assert_eq!(try_large_fault(&r, 1, page(0), 6), Some(true));
            assert_eq!(try_large_fault(&r, 1, page(1), 6), None);
            assert_eq!(SINGLE_CALLS.get(), 1);
            LARGE_REPLY.set(reply);
            EXPECTED_PAGE.set(page(16));
            assert_eq!(try_large_fault(&r, 1, page(16), 6), expected);
            assert_eq!(try_large_fault(&r, 1, page(16), 6), None);
            assert_eq!(try_large_fault(&r, 1, page(16), 4), None);
            assert_eq!(r.anonymous_writes.get(1, 1).unwrap().page,
                if reply == Ok(true) { page(16) } else { page(0) });
            assert_eq!(SINGLE_CALLS.get(), 2);
            assert_eq!(LARGE_CALLS.get(), 0);
            STACK_QUIESCE_FAIL.set(false);
            EXPECTED_INVALIDATION.set(N);
            r.process.mappings.release();
        }
    }
}

#[test]
#[cfg(target_arch = "x86_64")]
fn shared_vm_large_fault_still_stops_peers_when_the_point_protocol_is_unavailable() {
    use large_fault::{try_large_fault, LARGE_PAGE as N};
    let mut r = Runtime::new();
    assert!(r.add_anonymous_mapping(1, N, N, 3));
    r.child.vm_group = r.process.vm_group;
    r.fresh_page_support.set(Some(false));
    r.process.mappings.remember_first_touch(N, 2 * N);
    SINGLE_CALLS.set(0);
    STACK_QUIESCE_FAIL.set(true);
    assert_eq!(try_large_fault(&r, 1, N, 6), Some(false));
    STACK_QUIESCE_FAIL.set(false);
    assert_eq!(SINGLE_CALLS.get(), 0);
    assert_eq!(try_large_fault(&r, 1, N, 6), None);
    r.process.mappings.release();
}

#[test]
fn data_limit_tracks_private_writable_bytes_across_class_boundaries() {
    let mut r = Runtime::new();
    let p = 4096;
    assert!(r.reset_stack_mapping(1, 8 * p, 2 * p, 3));
    assert!(r.add_anonymous_mapping(1, 7 * p, p, 3));
    assert!(r.add_file_mapping(1, 6 * p, p, 3, true));
    assert!(r.add_mapping(1, 4 * p, 2 * p, 3));
    let vm = r.process.mappings;
    assert_eq!(vm.data_bytes(), 3 * p as u128);
    assert_eq!(vm.len(), 4);
    assert!(r.protect_mapping(1, 5 * p, 4 * p, 1));
    assert_eq!(vm.data_bytes(), p as u128);
    assert!(!vm.permits_data_range([3 * p - 1, Word::MAX], 4 * p, 6 * p, false));
    assert!(vm.permits_data_range([3 * p, Word::MAX], 4 * p, 6 * p, false));
    assert!(!vm.permits_data_range([3 * p, Word::MAX], 4 * p, 6 * p, true));
    assert!(r.protect_mapping(1, 5 * p, 4 * p, 3));
    assert_eq!(vm.data_bytes(), 3 * p as u128);
    assert!(vm.permits_data_range([p, p], 4 * p, p, true));
    assert!(!vm.permits_data_range([p, p], 6 * p, p, true));
    assert!(r.inherit_mappings(1, 2));
    let fork = r.child.mappings;
    assert_eq!(fork.data_bytes(), vm.data_bytes());
    assert!(!fork.within_data_limit([p, p], 0));
    assert!(fork.permits_data_growth([p, p], 0));
    assert!(r.remove_mapping(1, 4 * p, 6 * p));
    assert_eq!(vm.data_bytes(), 0);
    assert_eq!(fork.data_bytes(), 3 * p as u128);
    assert!(fork.permits_data_growth([0, 4 * p], p));
    assert!(!fork.permits_data_growth([0, 4 * p - 1], p));
    r.child.mappings.clear();
    assert_eq!(fork.data_bytes(), 0);
}

#[test]
fn data_limit_topology_matches_an_independent_page_model() {
    let mut r = Runtime::new();
    let mut pages = [None; 256];
    let mut seed = 0xbad5eed_u64;
    let p = 4096;
    for _ in 0..5000 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let i = (seed >> 24) as usize % pages.len();
        let va = (i + 1) * p;
        let prot = (seed >> 38) as usize & 7;
        let shared = seed & 16 != 0;
        match pages[i] {
            None => {
                assert!(r.add_file_mapping(1, va, p, prot, shared));
                pages[i] = Some((shared, prot));
            }
            Some(_) if seed & 1 != 0 => {
                assert!(r.remove_mapping(1, va, p));
                pages[i] = None;
            }
            Some((shared, _)) => {
                assert!(r.protect_mapping(1, va, p, prot));
                pages[i] = Some((shared, prot));
            }
        }
        let expected = pages.iter().filter(|page| matches!(page, Some((false, prot)) if prot & 2 != 0)).count() * p;
        let vm = r.process.mappings;
        assert_eq!(vm.data_bytes(), expected as u128);
        let limit = [expected + 3 * p; 2];
        let end = (i + 8).min(pages.len());
        let charged = pages[i..end].iter().filter(|v| matches!(v, Some((false, prot)) if prot & 2 != 0)).count();
        assert_eq!(vm.permits_data_range(limit, va, (end - i) * p, true), end - i - charged <= 3);
    }
}

#[test]
fn data_class_boundaries_reserve_both_protection_fragments() {
    for count in [2, 256] {
        let mut r = Runtime::new();
        let p = 4096;
        for page in 0..count {
            assert!(r.add_file_mapping(1, p + page * 2 * p, 2 * p, 1, page % 2 != 0));
        }
        let vm = r.process.mappings;
        let end = 2 * count * p;
        if let Some(capacity) = vm.indexed_edit_capacity(2 * p, end, true) {
            assert_eq!(capacity, count + 2);
        }
        assert!(r.can_protect_mapping(1, 2 * p, end - 2 * p));
        assert!(vm.capacity() >= count + 2);
        assert!(r.protect_mapping(1, 2 * p, end - 2 * p, 3));
        assert_eq!(vm.len(), count + 2);
        assert_eq!(vm.data_bytes(), ((count - 1) * p) as u128);
    }
}
