//! Indexed queries compared with independent legacy scans through mutations.
use super::*;

fn legacy_edit_capacity(table: &MappingTable, base: Word, end: Word, protection: bool) -> Option<usize> {
    let mut required = usize::from(protection);
    let mut kind = None;
    let mut mixed = false;
    let mut overlaps = 0;
    for mapping in table.iter().filter(|mapping| mapping.base != 0) {
        let stop = mapping.base.checked_add(mapping.size)?;
        if stop <= base || mapping.base >= end {
            required += 1;
        } else {
            overlaps += 1;
            mixed |= kind.is_some_and(|previous| previous != mapping.anonymous);
            kind = Some(mapping.anonymous);
            required += usize::from(mapping.base < base) + usize::from(stop > end);
        }
    }
    if protection && mixed {
        required += overlaps - 1;
    }
    Some(required)
}

#[test]
fn indexed_edit_capacity_matches_legacy_counts_without_copies_or_allocation() {
    for count in [128, 512, 1024] {
        let mut table = MappingTable::EMPTY;
        for index in (0..count).rev() {
            assert!(table.push(ProcessMapping { base: 0x10000 + index * 0x3000,
                size: 0x2000, prot: index % 8, data_exempt: false, anonymous: index & 1 != 0 }));
        }
        let alias = table;
        let allocations = ALLOCATION_CALLS.with(Cell::get);
        let generation = table.generation();
        for index in [0, 1, count / 2, count - 1, count] {
            let address = 0x10000 + index * 0x3000;
            for offset in [0, 1, 0x1000, 0x1fff, 0x2000, 0x2fff] {
                let base = address + offset;
                for end in [base + 1, base + 0x1000, base + 0x9000, Word::MAX] {
                    for protection in [false, true] {
                        assert_eq!(alias.indexed_edit_capacity(base, end, protection),
                            legacy_edit_capacity(&table, base, end, protection),
                            "count={count} base={base:#x} end={end:#x} protection={protection}");
                    }
                }
            }
        }
        assert_eq!(ALLOCATION_CALLS.with(Cell::get), allocations);
        assert_eq!(table.generation(), generation);
        MappingTable::take_address_probes();
        let base = 0x10000 + (count / 2) * 0x3000 + 1;
        assert_eq!(alias.indexed_edit_capacity(base, base + 1, true), Some(count + 2));
        let probes = MappingTable::take_address_probes();
        assert!(probes <= count.ilog2() as usize + 4, "{count} entries: {probes} probes");
        println!("VMA-EDIT-CAPACITY entries={count} single-fragment-probes={probes}");
        for (base, end) in [(0, 0), (0x2000, 0x1000), (Word::MAX, Word::MAX)] {
            assert_eq!(alias.indexed_edit_capacity(base, end, false), None);
        }
        for bad in [ProcessMapping { base: Word::MAX - 4096, size: 0, prot: 3, data_exempt: false, anonymous: false },
            ProcessMapping { base: 0x10000, size: 0x1000, prot: 3, data_exempt: false, anonymous: false },
            ProcessMapping { base: Word::MAX - 2, size: 4, prot: 3, data_exempt: false, anonymous: false }]
        {
            assert!(table.push(bad));
            assert_eq!(alias.indexed_edit_capacity(base, base + 1, true), None);
            table.remove(table.len() - 1);
            assert_eq!(alias.indexed_edit_capacity(base, base + 1, true), Some(count + 2));
        }
        table.release();
    }
}

#[test]
fn indexed_edit_capacity_falls_back_for_small_and_unallocated_tables() {
    let mut table = MappingTable::EMPTY;
    assert_eq!(table.indexed_edit_capacity(1, 2, true), None);
    for index in 0..16 {
        assert!(table.push(row(index)));
    }
    assert_eq!(table.indexed_edit_capacity(0x1000, 0x2000, true), None);
    table.release();
}

fn row(page: usize) -> ProcessMapping {
    ProcessMapping {
        base: 0x1000 + page * 0x2000,
        size: 4096,
        prot: page & 7,
        data_exempt: false, anonymous: page & 1 != 0,
    }
}
fn reference_at(table: &MappingTable, address: Word) -> Option<ProcessMapping> {
    table.iter().copied().find(|mapping| {
        mapping.base != 0 && address >= mapping.base && address - mapping.base < mapping.size
    })
}
fn reference_next(table: &MappingTable, address: Word, end: Word) -> Option<ProcessMapping> {
    table
        .iter()
        .copied()
        .filter(|mapping| {
            mapping.base != 0
                && mapping.base < end
                && mapping.base.saturating_add(mapping.size) > address
        })
        .min_by_key(|mapping| mapping.base)
}
fn check(table: &MappingTable, seed: usize) {
    for query in 0..32 {
        let address = 0x1000 + ((query * 79 + seed * 31) % 1024) * 4096;
        assert_eq!(table.lookup_address(address), reference_at(table, address));
        for end in [address, address.saturating_add(7 * 4096), Word::MAX, 1] {
            assert_eq!(
                table.next_address(address, end),
                reference_next(table, address, end)
            );
            for bits in [0, 1, 2, 7] {
                let expected_access = table.iter().all(|mapping| mapping.base == 0
                    || mapping.base >= end || mapping.base.saturating_add(mapping.size) <= address
                    || mapping.prot & bits == bits);
                assert_eq!(table.access_allowed(address, end, bits), expected_access,
                    "access seed={seed} address={address:#x} end={end:#x} bits={bits}");
                let expected = table.iter().any(|mapping| mapping.base < end
                    && mapping.base.checked_add(mapping.size).is_some_and(|stop| address < stop)
                    && mapping.prot & bits == bits);
                assert_eq!(table.any_checked_overlap(address, end, |mapping| mapping.prot & bits == bits), expected);
            }
        }
    }
    for address in [0, 1, Word::MAX - 1, Word::MAX] {
        assert_eq!(table.lookup_address(address), reference_at(table, address));
        assert_eq!(
            table.next_address(address, Word::MAX),
            reference_next(table, address, Word::MAX)
        );
    }
}

#[test]
fn indexed_permission_proofs_bound_holes_and_survive_alias_mutations() {
    let mut table = MappingTable::EMPTY;
    for index in (0..512).rev() {
        assert!(table.push(ProcessMapping { base: 0x10000 + index * 0x3000,
            size: 0x2000, prot: index % 8, data_exempt: false, anonymous: false }));
    }
    let alias = table;
    let allocations = ALLOCATION_CALLS.with(Cell::get);
    let generation = table.generation();
    // Exercise every boundary from either side, including cross-VMA requests,
    // holes, combined rights and the empty/reversed legacy query fallback.
    for index in 0..512 {
        let address = 0x10000 + index * 0x3000;
        for offset in [0, 1, 0x1fff, 0x2000, 0x2fff] {
            let base = address + offset;
            for bytes in [1, 2, 0x1000, 0x3001] {
                for permission in 0..16 {
                    let end = base + bytes;
                    let expected = table.iter().all(|mapping| mapping.base >= end
                        || mapping.base.saturating_add(mapping.size) <= base
                        || mapping.prot & permission == permission);
                    assert_eq!(alias.access_allowed(base, end, permission), expected,
                        "index={index} offset={offset} bytes={bytes} permission={permission}");
                }
            }
        }
    }
    assert_eq!(ALLOCATION_CALLS.with(Cell::get), allocations);
    assert_eq!(table.generation(), generation);
    // An allowed gap proof cannot survive a peer inserting a denied mapping.
    let hole = 0x10000 + 37 * 0x3000 + 0x2000;
    assert!(alias.access_allowed(hole, hole + 16, 7));
    let mut fork = MappingTable::EMPTY;
    assert!(fork.initialize_from(table));
    assert!(table.push(ProcessMapping { base: hole, size: 4096, prot: 0, data_exempt: false, anonymous: false }));
    assert!(!alias.access_allowed(hole, hole + 16, 7));
    assert!(fork.access_allowed(hole, hole + 16, 7));
    table.remove(table.len() - 1);
    assert!(alias.access_allowed(hole, hole + 16, 7));
    table.clear();
    assert!(alias.access_allowed(0, Word::MAX, 7));
    table.release();
    fork.release();
}

#[test]
fn sparse_denials_keep_broad_permission_proofs_without_address_searches() {
    let mut table = MappingTable::EMPTY;
    for index in 0..256 {
        assert!(table.push(ProcessMapping { base: 0x10000 + index * 8192,
            size: 4096, prot: 3, data_exempt: false, anonymous: false }));
    }
    MappingTable::take_access_entry_visits();
    MappingTable::take_address_probes();
    for index in 0..256 {
        let base = 0x10000 + index * 8192;
        assert!(table.access_allowed(base, base + 16, 3));
    }
    assert_eq!(MappingTable::take_access_entry_visits(), 0);
    assert_eq!(MappingTable::take_address_probes(), 0);
    // Sparse forbidden neighbors still delimit the broad proof exactly.
    assert!(table.push(ProcessMapping { base: 0x4000, size: 4096, prot: 0, data_exempt: false, anonymous: false }));
    assert!(table.access_allowed(0x10000, 0x10010, 3));
    assert_eq!(MappingTable::take_access_entry_visits(), 1);
    assert_eq!(MappingTable::take_address_probes(), 0);
    assert!(!table.access_allowed(0x4000, 0x4001, 1));
    table.release();
}

#[test]
fn permission_query_plan_tracks_push_remove_compaction_clear_and_fork() {
    fn check(table: &MappingTable) {
        for permission in [1, 2, 3, 4, 7] {
            // A fresh small fork deliberately allocates no address index,
            // even when its larger parent still retains optional index space.
            let available = table.indexed_at(0x70000000).is_some();
            table.invalidate_views();
            MappingTable::take_address_probes();
            assert!(table.access_allowed(0x70000000, 0x70000010, permission));
            let denied = table.iter().map(|mapping|
                (0..3).filter(|bit| permission & (1 << bit) != 0
                    && mapping.prot & (1 << bit) == 0).count()).sum::<usize>();
            let indexed = available && denied > 8 && option_env!("NANAMI_INDEXED_ACCESS") != Some("0");
            assert_eq!(MappingTable::take_address_probes() != 0, indexed);
        }
    }
    let mut table = MappingTable::EMPTY;
    for index in 0..256 {
        assert!(table.push(ProcessMapping { base: 0x10000 + index * 8192,
            size: 4096, prot: index % 8, data_exempt: false, anonymous: false }));
    }
    let alias = table;
    for step in 0..128 {
        check(&alias);
        table.remove((step * 17) % table.len());
    }
    // Stable compaction updates hints after its first scalar removal as well.
    table.retain(|mapping| mapping.prot == 7 || mapping.base % 32768 == 0);
    check(&alias);
    let mut fork = MappingTable::EMPTY;
    assert!(fork.initialize_from(table));
    check(&fork);
    table.clear();
    for index in 0..128 {
        assert!(table.push(ProcessMapping { base: 0x10000 + index * 8192,
            size: 4096, prot: if index < 3 { 0 } else { 7 }, data_exempt: false, anonymous: false }));
    }
    check(&alias);
    check(&fork);
    table.release();
    fork.release();
}

#[test]
fn address_queries_preserve_raw_order_through_shared_growth_compaction_and_fork() {
    let mut table = MappingTable::EMPTY;
    for index in 0..512 {
        assert!(table.push(row((index * 197) % 512)));
    }
    let alias = table;
    let mut random = 0x184455937u64;
    for step in 0..400 {
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
        if step == 191 {
            table.clear();
        }
        if step % 7 == 0 {
            table.retain(|mapping| (mapping.base / 4096 + step) % 5 != 0);
        } else if !table.is_empty() {
            table.remove((random >> 32) as usize % table.len());
        }
        let page = (random >> 24) as usize % 1024;
        if reference_at(&table, row(page).base).is_none() {
            assert!(table.push(row(page)));
        }
        assert!(table.indexed_at(row(page).base).is_some());
        check(&table, step);
        check(&alias, step);
        if step % 31 == 0 {
            let original = table.to_vec();
            let mut fork = MappingTable::EMPTY;
            assert!(fork.initialize_from(table));
            check(&fork, step);
            fork.clear();
            assert_eq!(&*table, original.as_slice());
            fork.release();
        }
    }
    table.release();
}

#[test]
fn overlapping_and_invalid_ranges_fall_back_and_removal_recovers_the_index() {
    let mut table = MappingTable::EMPTY;
    for index in 0..256 {
        assert!(table.push(row(index)));
    }
    for mapping in [
        ProcessMapping {
            base: 0x1001,
            size: 0x8000,
            prot: 7,
            data_exempt: false, anonymous: false,
        },
        row(17),
        ProcessMapping {
            base: Word::MAX - 100,
            size: 200,
            prot: 3,
            data_exempt: false, anonymous: true,
        },
        ProcessMapping {
            base: 0x900000,
            size: 0,
            prot: 0,
            data_exempt: false, anonymous: false,
        },
    ] {
        assert!(table.push(mapping));
        assert!(table.indexed_at(0x1000).is_none());
        check(&table, mapping.prot);
        let mut fork = MappingTable::EMPTY;
        assert!(fork.initialize_from(table));
        assert!(fork.indexed_at(0x1000).is_none());
        check(&fork, mapping.prot);
        fork.release();
        table.remove(table.len() - 1);
        assert!(table.indexed_at(0x1000).is_some());
    }
    assert!(table.push(ProcessMapping {
        base: Word::MAX - 100,
        size: 100,
        prot: 1,
        data_exempt: false, anonymous: false
    }));
    assert!(table.indexed_at(Word::MAX - 1).is_some());
    check(&table, 0);
    table.release();
}

#[test]
fn optional_index_allocation_failure_keeps_mapping_growth_and_fork_valid() {
    let mut table = MappingTable::EMPTY;
    for index in 0..127 {
        assert!(table.push(row(index)));
    }
    FAIL_NEXT_ALLOCATION.with(|fail| fail.set(true));
    assert!(table.push(row(127)));
    FAIL_NEXT_ALLOCATION.with(|fail| fail.set(false));
    assert!(table.indexed_at(0x1000).is_none());
    check(&table, 0);
    let generation = table.generation();
    assert!(table.reserve(128));
    assert_eq!(table.generation(), generation);
    assert!(table.indexed_at(0x1000).is_some());
    let mut fork = MappingTable::EMPTY;
    FAIL_ALLOCATION_AFTER.with(|fail| fail.set(Some(3)));
    assert!(fork.initialize_from(table));
    FAIL_ALLOCATION_AFTER.with(|fail| fail.set(None));
    assert!(fork.indexed_at(0x1000).is_none());
    assert_eq!(&*fork, &*table);
    check(&fork, 1);
    fork.release();
    table.release();
}

#[test]
fn large_address_queries_use_logarithmic_probes_and_no_query_allocations() {
    let mut table = MappingTable::EMPTY;
    for page in 0..4096 {
        assert!(table.push(row(page)));
    }
    let allocations = ALLOCATION_CALLS.with(Cell::get);
    for page in [0, 2048, 4095, 4096] {
        MappingTable::take_address_probes();
        assert_eq!(
            table.lookup_address(row(page).base),
            reference_at(&table, row(page).base)
        );
        assert!(MappingTable::take_address_probes() <= 14);
        MappingTable::take_address_probes();
        assert_eq!(
            table.next_address(row(page).base + 4096, Word::MAX),
            reference_next(&table, row(page).base + 4096, Word::MAX)
        );
        assert!(MappingTable::take_address_probes() <= 14);
    }
    assert_eq!(ALLOCATION_CALLS.with(Cell::get), allocations);
    table.release();
}

#[test]
fn backing_range_predicates_visit_only_overlaps_without_allocations_or_epoch_changes() {
    let mut table = MappingTable::EMPTY;
    for page in 0..4096 {
        assert!(table.push(row(page)));
    }
    let allocations = ALLOCATION_CALLS.with(Cell::get);
    let generation = table.generation();
    for page in [0, 2048, 4095, 4096] {
        let base = row(page).base;
        MappingTable::take_address_probes();
        let mut visits = 0;
        assert!(!table.any_checked_overlap(base, base + 4096, |mapping| {
            visits += 1;
            mapping.size >= 1 << 21
        }));
        assert!(MappingTable::take_address_probes() <= 16);
        assert_eq!(visits, usize::from(page < 4096));
    }
    let base = row(2000).base;
    MappingTable::take_address_probes();
    let mut visits = 0;
    assert!(!table.any_checked_overlap(base, row(2008).base, |_| { visits += 1; false }));
    assert_eq!(visits, 8);
    assert!(MappingTable::take_address_probes() <= 23);
    assert_eq!(table.generation(), generation);
    assert_eq!(ALLOCATION_CALLS.with(Cell::get), allocations);
    table.release();
}

#[test]
fn backing_range_predicates_include_a_huge_predecessor_and_preserve_degenerate_fallbacks() {
    let mut table = MappingTable::EMPTY;
    for page in 0..256 {
        assert!(table.push(ProcessMapping { base: 0x400000 + page * (4 << 20),
            size: 2 << 20, prot: page & 7, data_exempt: false, anonymous: false }));
    }
    let base = table[127].base + 4096;
    assert!(table.any_checked_overlap(base, base + 4096, |mapping| mapping.size >= 1 << 21));
    assert!(!table.any_checked_overlap(base + (2 << 20), base + (2 << 20) + 4096, |_| true));
    for mapping in [ProcessMapping { base: 1, size: 1 << 30, prot: 0, data_exempt: false, anonymous: false },
        ProcessMapping { base: base + 17, size: 0, prot: 0, data_exempt: false, anonymous: false },
        ProcessMapping { base: Word::MAX - 1, size: 4, prot: 0, data_exempt: false, anonymous: false }]
    {
        assert!(table.push(mapping));
        for (start, end) in [(base, base + 4096), (Word::MAX - 1, Word::MAX), (base + 18, base)] {
            let expected = table.iter().any(|row| row.base < end
                && row.base.checked_add(row.size).is_some_and(|stop| start < stop) && row.prot & 2 == 0);
            assert_eq!(table.any_checked_overlap(start, end, |row| row.prot & 2 == 0), expected);
        }
        table.remove(table.len() - 1);
    }
    table.release();
}

#[test]
fn large_coverage_walk_uses_one_search_then_adjacent_entries_without_bitmap_allocation() {
    let mut runtime = Runtime::new();
    for index in 0..4096 {
        assert!(runtime.process.mappings.push(ProcessMapping {
            base: 0x1000 + ((index * 197) % 4096) * 4096,
            size: 4096,
            prot: 3,
            data_exempt: false, anonymous: false,
        }));
    }
    let allocations = ALLOCATION_CALLS.with(Cell::get);
    MappingTable::take_address_probes();
    FAIL_NEXT_ALLOCATION.with(|fail| fail.set(true));
    let covered = runtime.has_mapping(1, 0x1000, 4096 * 4096);
    FAIL_NEXT_ALLOCATION.with(|fail| fail.set(false));
    assert!(covered);
    assert!(MappingTable::take_address_probes() <= 4096 + 14);
    assert_eq!(ALLOCATION_CALLS.with(Cell::get), allocations);
    assert_eq!(runtime.mapping_prot(1, 0x1000, 4096 * 4096), Some(3));
    runtime.process.mappings.release();
}

#[test]
fn large_coverage_preserves_legacy_overlap_and_overflow_error_order() {
    for bad_slot in [None, Some(0), Some(97), Some(256)] {
        let mut runtime = Runtime::new();
        for slot in 0..=256 {
            if bad_slot == Some(slot) {
                assert!(runtime.process.mappings.push(ProcessMapping {
                    base: Word::MAX - 2,
                    size: 4,
                    prot: 1,
                    data_exempt: false, anonymous: false,
                }));
            }
            if slot < 256 {
                assert!(runtime.process.mappings.push(ProcessMapping {
                    base: 0x1000 + ((slot * 197) % 256) * 4096,
                    size: 4096,
                    prot: slot % 8,
                    data_exempt: false, anonymous: false,
                }));
            }
        }
        for overlap in [false, true] {
            if overlap {
                assert!(runtime.process.mappings.push(ProcessMapping {
                    base: 0x1800,
                    size: 8 * 4096,
                    prot: 7,
                    data_exempt: false, anonymous: false,
                }));
            }
            for query in 0..64 {
                let base = 0x1000 + ((query * 179) % 256) * 4096 + query % 3;
                let size = ((query * 47) % 256) * 4096;
                assert_eq!(
                    runtime.has_mapping(1, base, size),
                    reference_coverage(&runtime, base, size, false).0.is_some()
                );
                assert_eq!(
                    runtime.mapping_prot(1, base, size),
                    reference_coverage(&runtime, base, size, true).0
                );
            }
        }
        runtime.process.mappings.release();
    }
}

#[test]
fn bulk_removal_of_bad_entries_restores_the_index_without_reordering_or_allocation() {
    let mut table = MappingTable::EMPTY;
    assert!(table.push(ProcessMapping {
        prot: 99,
        ..row(17)
    }));
    for index in 0..256 {
        assert!(table.push(row((index * 197) % 256)));
    }
    assert!(table.push(ProcessMapping {
        base: Word::MAX - 2,
        size: 4,
        prot: 99,
        data_exempt: false, anonymous: false
    }));
    assert!(table.push(ProcessMapping {
        base: 0x1001,
        size: 0x7000,
        prot: 99,
        data_exempt: false, anonymous: true
    }));
    assert!(table.indexed_at(0x1000).is_none());
    let expected: Vec<_> = table
        .iter()
        .copied()
        .filter(|mapping| mapping.prot != 99)
        .collect();
    let original_len = table.len();
    let mut callbacks = 0;
    let allocations = ALLOCATION_CALLS.with(Cell::get);
    table.retain(|mapping| {
        callbacks += 1;
        mapping.prot != 99
    });
    assert_eq!(ALLOCATION_CALLS.with(Cell::get), allocations);
    assert_eq!(callbacks, original_len);
    assert_eq!(&*table, expected.as_slice());
    assert!(table.indexed_at(0x1000).is_some());
    check(&table, 0);
    table.release();
}

#[test]
#[ignore = "host-only VMA lookup microbenchmark, not syscall or browser latency"]
fn indexed_address_lookup_cost_against_legacy_scan() {
    use std::{hint::black_box, time::Instant};
    for count in [32, 128, 1024, 4096] {
        let mut table = MappingTable::EMPTY;
        for index in 0..count {
            assert!(table.push(row((index * 197) % count)));
        }
        for sample in 0..3 {
            for indexed in [false, true] {
                let begin = Instant::now();
                for query in 0..100_000 {
                    let address = row((query * 179) % count).base;
                    let found = if indexed {
                        black_box(&table).lookup_address(black_box(address))
                    } else {
                        reference_at(black_box(&table), black_box(address))
                    };
                    assert_eq!(black_box(found).unwrap().base, address);
                }
                println!(
                    "VMA-ADDRESS-PERF indexed={} mappings={} sample={} queries=100000 ns={}",
                    indexed,
                    count,
                    sample,
                    begin.elapsed().as_nanos()
                );
            }
        }
        table.release();
    }
}
