# Indexed backing-range predicates

Private-write preparation and protection edits used separate full VMA scans to
ask whether an interval might contain large backing or nonwritable backing.
They now reuse the existing optional address-order index. A binary search finds
the predecessor, then only intersecting successors reach the pure predicate.
There is no extra index, persistent field, payload copy or query allocation.

The index is eligible only when all entries are valid and disjoint. Small,
overlapping, malformed and allocation-failed tables retain the exact previous
checked-end scan. The query does not sort the legacy entries, change a VM epoch
or retain an address ordinal across mutation. Callback predicates do not mutate
the table or any shared alias.

This only accelerates a conservative preflight. It does not infer private RAM
ownership from VMAs, omit Alpha's COW/rights checks, skip peer quiescence, revive
page-view leases or change Kernel behavior. Existing zero-size and overflow
handling in each caller is unchanged.

## Validation

`linux-mappings` passes 66 tests (four host timing cases ignored) and
`linux-private-memory` passes 40 tests. The actual production index is checked
against independent scans through growth, compaction, shared-table mutation,
fork, overlaps, malformed extents and index-allocation failures.

With 4,096 VMAs, a one-page query takes at most 16 address probes and evaluates
at most one VMA predicate, rather than traversing 4,096 entries. An eight-entry
span evaluates exactly eight predicates and takes at most 23 probes. Both
queries leave allocation counters and metadata generation unchanged. Huge
predecessors, holes, zero-length records and overflowing records have explicit
checks. These are bookkeeping/operation-count results, not an application-wide
or real-hardware speedup claim.

The native baseline containing this change is
`6ef8d70f2b751eb405d0ff511f29adb02f8bfb76b9358fb8f49be1ecdb904cd2`.
It passes both normal three-launch Surf comparison VMs and the cache-prefill,
whole-file mmap, two-mapper and 24 cancellation/inherited-close native checks.
The unchanged Kernel is
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`;
Booter embedding the same Alpha is
`b2dbf6c22e841df40fa006302b41ad8a76d10372c5561486e5bb3aea29ab7fe6`.
