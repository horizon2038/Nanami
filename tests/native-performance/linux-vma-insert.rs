//! Indexed no-merge admission must preserve the exact legacy insertion order.
use super::*;

fn reference_add(entries: &mut Vec<ProcessMapping>, mut base: Word, size: Word,
    prot: Word, anonymous: bool) -> bool {
    if base == 0 || size == 0 { return false; }
    let Some(mut end) = base.checked_add(size) else { return false; };
    let mut index = 0;
    while index < entries.len() {
        let mapping = entries[index];
        if mapping.base != 0 && mapping.prot == prot && mapping.anonymous == anonymous {
            let Some(stop) = mapping.base.checked_add(mapping.size) else { return false; };
            if base <= stop && mapping.base <= end {
                base = base.min(mapping.base);
                end = end.max(stop);
                entries.remove(index);
                continue;
            }
        }
        index += 1;
    }
    entries.push(ProcessMapping { base, size: end - base, prot, data_exempt: false, anonymous });
    true
}

fn add(runtime: &mut Runtime, base: Word, size: Word, prot: Word, anonymous: bool) -> bool {
    if anonymous { runtime.add_anonymous_mapping(1, base, size, prot) }
    else { runtime.add_mapping(1, base, size, prot) }
}

fn row(index: usize) -> ProcessMapping {
    ProcessMapping { base: 0x10000 + index * 0x4000, size: 4096,
        prot: index % 8, data_exempt: false, anonymous: index % 3 == 0 }
}

#[test]
fn indexed_insertion_matches_legacy_at_touch_overlap_gap_and_word_boundaries() {
    for case in 0..1024 {
        let mut runtime = Runtime::new();
        let mut expected = Vec::new();
        for index in 0..256 {
            let mapping = row(index * 197 % 256);
            assert!(runtime.process.mappings.push(mapping));
            expected.push(mapping);
        }
        // A valid extent ending at Word::MAX is still indexable.
        let tail = ProcessMapping { base: Word::MAX - 4096, size: 4096, prot: 3, data_exempt: false, anonymous: true };
        assert!(runtime.process.mappings.push(tail)); expected.push(tail);
        let alias = runtime.process.mappings;
        let selected = row(case % 256);
        let (base, size) = match case % 16 {
            0 => (selected.base - 4096, 4096),
            1 => (selected.base + 4096, 4096),
            2 => (selected.base + 4097, 4095),
            3 => (selected.base + 1, 4094),
            4 => (selected.base - 1, 4098),
            5 => (selected.base + 8192, 4096),
            6 => (1, selected.base + 4096),
            7 => (Word::MAX - 8192, 4096),
            8 => (Word::MAX - 1, 1),
            9 => (Word::MAX - 2, 3),
            10 => (0, 4096),
            11 => (selected.base, 0),
            _ => (selected.base, (case % 8 + 1) * 8192),
        };
        let prot = if case % 4 == 0 { selected.prot } else { (case >> 2) % 16 };
        let anonymous = case % 2 == 0;
        let result = reference_add(&mut expected, base, size, prot, anonymous);
        assert_eq!(add(&mut runtime, base, size, prot, anonymous), result, "case={case}");
        assert_eq!(&*alias, expected.as_slice(), "case={case}");
        // An inserted different-kind overlap may disable the optional index.
        // The next mutation must still agree with the independent old scan.
        let next = reference_add(&mut expected, 0x70000000, 4096, case % 8, true);
        assert_eq!(runtime.add_anonymous_mapping(1, 0x70000000, 4096, case % 8), next);
        assert_eq!(&*alias, expected.as_slice(), "next case={case}");
    }
}

#[test]
fn indexed_positive_keeps_order_dependent_coalescing_and_malformed_error_prefixes() {
    for bad in [false, true] {
        let mut runtime = Runtime::new();
        let mut expected = Vec::new();
        for mapping in [
            ProcessMapping { base: 0x1000, size: 4096, prot: 3, data_exempt: false, anonymous: false },
            ProcessMapping { base: 0x2000, size: 4096, prot: 3, data_exempt: false, anonymous: false },
        ] {
            assert!(runtime.process.mappings.push(mapping)); expected.push(mapping);
        }
        for index in 0..256 {
            let mapping = row(index);
            assert!(runtime.process.mappings.push(mapping)); expected.push(mapping);
        }
        if bad {
            let mapping = ProcessMapping { base: Word::MAX - 10, size: 100, prot: 3, data_exempt: false, anonymous: false };
            assert!(runtime.process.mappings.push(mapping)); expected.push(mapping);
        }
        let result = reference_add(&mut expected, 0x3000, 4096, 3, false);
        assert_eq!(runtime.add_mapping(1, 0x3000, 4096, 3), result);
        assert_eq!(&*runtime.process.mappings, expected.as_slice());
        // The earlier first page is not revisited after a later range expands
        // the query leftwards. Sorting/coalescing to a fixed point is different.
        assert_eq!(runtime.process.mappings[0].base, 0x1000);
        assert_eq!(runtime.process.mappings[0].size, 4096);
    }
}

#[test]
fn no_merge_insertion_avoids_unrelated_predicates_and_query_allocations() {
    let mut small = Runtime::new();
    for index in 0..32 { assert!(small.process.mappings.push(row(index))); }
    MappingTable::take_retain_entry_visits();
    assert!(small.add_mapping(1, 0x70000000, 4096, 3));
    assert_eq!(MappingTable::take_retain_entry_visits(), 32);
    let mut runtime = Runtime::new();
    for index in 0..4096 { assert!(runtime.process.mappings.push(row(index))); }
    assert!(runtime.process.mappings.reserve(4097));
    let alias = runtime.process.mappings;
    let generation = alias.generation();
    let allocations = ALLOCATION_CALLS.with(Cell::get);
    MappingTable::take_retain_entry_visits();
    MappingTable::take_address_probes();
    assert!(runtime.add_mapping(1, 0x70000000, 4096, 3));
    let visits = MappingTable::take_retain_entry_visits();
    let probes = MappingTable::take_address_probes();
    if option_env!("NANAMI_INDEXED_VMA_INSERT") == Some("0") { assert_eq!(visits, 4096); }
    else { assert_eq!(visits, 0); assert!(probes <= 14); }
    assert_eq!(ALLOCATION_CALLS.with(Cell::get), allocations);
    assert_ne!(alias.generation(), generation);
    assert_eq!(alias.last().unwrap().base, 0x70000000);
}

#[test]
fn insertion_retains_alias_fork_and_optional_metadata_failure_semantics() {
    let mut runtime = Runtime::new();
    for index in 0..127 { assert!(runtime.process.mappings.push(row(index))); }
    FAIL_NEXT_ALLOCATION.with(|flag| flag.set(true));
    assert!(runtime.process.mappings.push(row(127)));
    FAIL_NEXT_ALLOCATION.with(|flag| flag.set(false));
    assert!(runtime.process.mappings.indexed_at(0x10000).is_none());
    let alias = runtime.process.mappings;
    let mut expected = alias.to_vec();
    assert!(reference_add(&mut expected, 0x70000000, 4096, 3, false));
    assert!(runtime.add_mapping(1, 0x70000000, 4096, 3));
    assert_eq!(&*alias, expected.as_slice());
    assert!(runtime.inherit_mappings(1, 2));
    let fork = runtime.child.mappings.to_vec();
    assert!(reference_add(&mut expected, 0x70001000, 4096, 3, false));
    assert!(runtime.add_mapping(1, 0x70001000, 4096, 3));
    assert_eq!(&*alias, expected.as_slice());
    assert_eq!(&*runtime.child.mappings, fork.as_slice());
    runtime.child.mappings.release();
    runtime.child.mappings = runtime.process.mappings;
    assert!(reference_add(&mut expected, 0x71000000, 4096, 1, true));
    assert!(runtime.add_anonymous_mapping(2, 0x71000000, 4096, 1));
    assert_eq!(&*runtime.process.mappings, expected.as_slice());
    // Both mandatory growth failures leave all entries and proof generations
    // unchanged. Failing the optional index alone may only lose acceleration.
    for failure in 0..3 {
        let mut full = Runtime::new();
        for index in 0..512 { assert!(full.process.mappings.push(row(index))); }
        assert_eq!(full.process.mappings.len(), full.process.mappings.capacity());
        let before = full.process.mappings.to_vec();
        let generation = full.process.mappings.generation();
        FAIL_ALLOCATION_AFTER.with(|flag| flag.set(Some(failure)));
        let result = full.add_mapping(1, 0x70000000, 4096, 3);
        FAIL_ALLOCATION_AFTER.with(|flag| flag.set(None));
        assert_eq!(result, failure == 2);
        if !result {
            assert_eq!(&*full.process.mappings, before.as_slice());
            assert_eq!(full.process.mappings.generation(), generation);
        } else {
            assert_eq!(&full.process.mappings[..512], before.as_slice());
            assert_eq!(full.process.mappings.len(), 513);
        }
    }
}

#[test]
#[ignore = "host metadata insertion benchmark, no IPC, PTEs or guest latency"]
fn disjoint_vma_registration_cost_without_coalescing() {
    use std::{hint::black_box, time::Instant};
    for count in [32, 128, 1024, 4096] {
        let mut runtime = Runtime::new();
        for index in 0..count { assert!(runtime.process.mappings.push(row(index))); }
        assert!(runtime.process.mappings.reserve(count + 128));
        for sample in 0..5 {
            let mut elapsed = 0;
            for _ in 0..8 {
                let begin = Instant::now();
                for index in 0..128 {
                    let base = 0x70000000 + index * 8192;
                    assert!(black_box(&mut runtime).add_mapping(1, black_box(base), 4096, 3));
                }
                elapsed += begin.elapsed().as_nanos();
                // Retire outside the measured registration scope. The index
                // and live prefix return to the same shape for every batch.
                for _ in 0..128 {
                    let last = runtime.process.mappings.len() - 1;
                    runtime.process.mappings.remove(last);
                }
            }
            println!("ALTER-INSERT-PERF indexed={} initial={} sample={} inserts=1024 ns={}",
                option_env!("NANAMI_INDEXED_VMA_INSERT") != Some("0"), count, sample, elapsed);
        }
    }
}
