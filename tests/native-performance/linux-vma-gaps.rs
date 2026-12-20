//! The real optional gap index and personality placement versus old scans.
use super::*;
const P: Word = 4096;

fn row(page: Word, pages: Word) -> ProcessMapping {
    ProcessMapping { base: page * P, size: pages * P, prot: 3, data_exempt: false, anonymous: true }
}

fn placement(table: &MappingTable, base: Word, bytes: Word, limit: Word, cursor: Word) -> Option<Word> {
    address_gap::private_first_fit_with(
        table.iter().map(|mapping| (mapping.base, mapping.size)), base, bytes, limit, cursor,
        |start, alignment| table.indexed_gap(start, bytes, limit, alignment),
    )
}

fn check(table: &MappingTable, seed: usize) {
    for query in 0..32 {
        let base = (1 + (seed * 79 + query * 137) % 1100) * P;
        for bytes in [P, 7 * P, 1 << 21, (1 << 21) + P] {
            for limit in [base, base + bytes, base + 19 * P, 8192 * P] {
                for cursor in [0, base + P, 12 * (1 << 21), Word::MAX] {
                    assert_eq!(placement(table, base, bytes, limit, cursor),
                        address_gap::private_first_fit(
                            table.iter().map(|mapping| (mapping.base, mapping.size)), base, bytes, limit, cursor,
                        ));
                }
            }
        }
    }
}

#[test]
fn indexed_holes_preserve_placement_through_shared_mutations_fork_and_slot_reuse() {
    let mut table = MappingTable::EMPTY;
    for page in 0..512 {
        assert!(table.push(row(1 + 2 * ((page * 197) % 512), 1)));
    }
    let alias = table;
    for step in 0..24 {
        if step % 3 == 0 {
            table.retain(|mapping| (mapping.base / P + step) % 13 != 0);
        } else {
            table.remove(step * 7 % table.len());
        }
        assert!(table.push(row(2048 + 3 * step, 1 + step % 2)));
        assert!(table.indexed_gap(P, P, 8192 * P, P).is_some());
        check(&alias, step);
        if step % 7 == 0 {
            let original = table.to_vec();
            let mut fork = MappingTable::EMPTY;
            assert!(fork.initialize_from(table));
            check(&fork, step + 1);
            fork.clear();
            check(&fork, 0);
            assert_eq!(&*table, original.as_slice());
            fork.release();
        }
    }
    table.clear();
    check(&alias, 0);
    table.release();
}

#[test]
fn unavailable_index_retains_legacy_overlap_and_overflow_semantics() {
    let mut table = MappingTable::EMPTY;
    for page in 0..256 {
        assert!(table.push(row(1 + page * 2, 1)));
    }
    for invalid in [row(1, 3), row(1024, 0),
        ProcessMapping { base: Word::MAX - P + 1, size: P, ..row(1, 1) }]
    {
        assert!(table.push(invalid));
        assert_eq!(table.indexed_gap(P, P, 8192 * P, P), None);
        check(&table, 5);
        table.remove(table.len() - 1);
        assert!(table.indexed_gap(P, P, 8192 * P, P).is_some());
    }
    table.release();
    for page in 0..127 {
        assert!(table.push(row(1 + page * 2, 1)));
    }
    // Fail only the optional address-key allocation; table growth succeeds.
    FAIL_NEXT_ALLOCATION.with(|fail| fail.set(true));
    assert!(table.push(row(1 + 127 * 2, 1)));
    FAIL_NEXT_ALLOCATION.with(|fail| fail.set(false));
    assert_eq!(table.indexed_gap(P, P, 8192 * P, P), None);
    check(&table, 9);
    table.release();
}

#[test]
fn indexed_gaps_are_bounded_allocation_free_and_honor_alignment_and_limit() {
    let mut table = MappingTable::EMPTY;
    for page in 0..4096 {
        assert!(table.push(row(4096 + 2 * ((page * 197) % 4096), 1)));
    }
    MappingTable::take_address_probes();
    let allocations = ALLOCATION_CALLS.with(Cell::get);
    assert_eq!(table.indexed_gap(P, P, Word::MAX, P), Some(Some(P)));
    assert!(MappingTable::take_address_probes() <= 16);
    assert_eq!(table.indexed_gap(16384 * P, P, Word::MAX, P), Some(Some(16384 * P)));
    assert!(MappingTable::take_address_probes() <= 16);
    assert_eq!(table.indexed_gap(4096 * P, 2 * P, Word::MAX, P), Some(Some(12287 * P)));
    assert!(MappingTable::take_address_probes() <= 4096 + 16);
    assert_eq!(ALLOCATION_CALLS.with(Cell::get), allocations);
    assert_eq!(table.indexed_gap(4096 * P, P, 4097 * P, P), Some(None));
    assert_eq!(table.indexed_gap(4096 * P, 1 << 21, 1 << 26, 1 << 21), Some(Some(24 * (1 << 21))));
    assert_eq!(table.indexed_gap(Word::MAX - P + 1, P, Word::MAX, P), Some(None));
    assert_eq!(table.indexed_gap(P, P, Word::MAX, 0), None);
    assert_eq!(table.indexed_gap(P, P, Word::MAX, 3), None);
    assert_eq!(table.indexed_gap(P + 1, P, Word::MAX, P), None);
    // Preferred aligned search can exhaust even though the unaligned legacy
    // placement still fits. Its failure must not suppress the second attempt.
    assert_eq!(table.indexed_gap(16384 * P, 1 << 21, 16384 * P, 1 << 21), Some(None));
    assert_eq!(table.indexed_gap(P, 1 << 21, 16384 * P, P), Some(Some(P)));
    table.release();
}

#[test]
#[ignore = "host timing, run explicitly without a concurrent VM"]
fn indexed_reservation_search_cost() {
    use std::{hint::black_box, time::Instant};
    for count in [128, 1024, 4096] {
        let mut table = MappingTable::EMPTY;
        for page in 0..count {
            assert!(table.push(row(4096 + 2 * ((page * 197) % count), 1)));
        }
        for indexed in [false, true, true, false] {
            let start = Instant::now();
            let mut checksum = 0;
            for query in 0..100_000 {
                let base = (1 + query % 1024) * P;
                let value = if indexed {
                    placement(black_box(&table), base, P, Word::MAX, 0)
                } else {
                    address_gap::private_first_fit(table.iter().map(|mapping| (mapping.base, mapping.size)),
                        base, P, Word::MAX, 0)
                };
                checksum ^= black_box(value).unwrap();
            }
            println!("VMAs={count} indexed={indexed} elapsed={:?} checksum={checksum}", start.elapsed());
        }
        table.release();
    }
}
