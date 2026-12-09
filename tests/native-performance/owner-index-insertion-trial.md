# Rejected owner-index insertion batching

Neither prototype is shipped. Both reduce repeated metadata searches, but
ordinary stock-Surf comparisons do not establish better startup or consistent
responsiveness. Production code is restored with apply_patch; only regression
tests and this result remain. Kernel/ABI sources and Git history are untouched.

## Measured target and proposed change

The [mapping-leaf observation](mmap-leaf-intervals.md) places 0.698172 seconds
inside snapshot alias construction and 0.639979 in source preparation during
one 8.077250-second diagnostic startup. Those are inclusive leaf intervals,
not exclusively index work or CPU time. They do not make owner-index lookups
the primary cause of all startup latency.

Alpha's user-level `PhysicalAllocations::insert_many` already borrows the PID
chain head once, but updates optional lookup-owner counts for every inserted
page. A request-local guard read the current indexed-owner count once and
published it once after the append. Unaligned-row counts were fetched lazily.
Individual nodes, full hash keys, per-page physical reference counts, prepend
order, COW and independent retirement stayed unchanged. No file-data copy,
Kernel operation, persistent field, ownership indirection or capacity change
was introduced. The guard retained no bucket ordinal across index growth.

Optional bucket-allocation failure discarded that owner's complete index,
including the newly indexed prefix, while preserving the authoritative chain
and every RAM reference. Other owners remained indexed. A focused 4,096-row
test counted 8,330 old index-slot probes versus 140 in the prototype. This is
metadata work, not a browser speed ratio, IPC count or measured CPU-time saving.

The first shape applied the guard to every `insert_many`, including the
single-element iterator used by ordinary allocation. The refinement kept the
original loop when the remaining iterator's lower size hint was zero, covering
single-page and unknown-length inputs. Only guaranteed multirow batches used
the guard. Its unknown-iterator regression preserved scalar probe count and
contents. This narrower scope was a hypothesis, not an established explanation
for the first shape's adverse timings.

## Separate normal comparisons

Each shape runs four fresh four-CPU/4-GiB x86 TCG snapshot VMs with three
unmodified Surf launches per VM. First shape uses A/B/B/A; the refinement uses
B/A/A/B. Do not pool different implementations into one comparison. Each
variant has six launches from two boots, not six independent machines.
No host build, test, profiler or second VM overlaps normal timing. All 24
launches pass HTTP/JavaScript/rendered acknowledgement, HTTPS navigation,
EWMH replies and browser-parent cleanup. All samples and maxima are retained.

| Median, ms | First old | First trial | Refined old | Refined trial |
| --- | ---: | ---: | ---: | ---: |
| Window | 5817.6085 | 6011.8015 | 5699.522 | 6002.257 |
| First reply since launch | 6371.6105 | 6556.564 | 6253.589 | 6560.5155 |
| Document/JavaScript complete | 11177.246 | 12095.472 | 11178.926 | 11512.130 |
| HTTPS navigation | 1702.499 | 1690.080 | 1716.1545 | 1669.502 |
| Initial event-loop RTT | 455.168 | 445.5285 | 447.9185 | 480.5975 |
| Loaded event-loop RTT | 4.797 | 4.230 | 5.353 | 4.9315 |
| Post-HTTPS RTT | 67.583 | 25.355 | 27.7345 | 60.277 |

First-shape window/document medians worsen about 3.34%/8.21%; refined medians
worsen about 5.31%/2.98%. Loaded replies improve in median, but the refined
loaded maximum grows 10.462 to 18.031 ms and post-HTTPS maximum 59.329 to
101.074 ms. The first shape's post-HTTPS maximum grows 76.639 to 200.957 ms.
These mixed results do not meet the startup/responsiveness objective.

Cold launches are retained. First-shape cold window old/trial samples are
7183.259/8270.541 and 7299.463/7832.803 ms. Refined cold windows are
7599.415/7250.373 and 8320.871/7675.356 ms. The first old document maximum is
20465.730 ms, rather than being excluded as an inconvenient outlier. Loaded
RTT has 60 samples per variant per shape. The observations do not prove a
specific instruction/cache cause or a real-hardware regression; they do not
justify accepting this as a practical optimization either.

## Functional checks and restoration

The first prototype passes 730 serial Release checks on each AArch64 and
x86_64/Rosetta, with 13 existing opt-in tests ignored. The final refinement
passes 732 on each, with the same 13 ignored. Both Alpha architectures and the
x86 Booter build. Separate actual x86 guest runs of each shape pass six
fixtures: file mapping, large-source peers, small wait, streamed ELF, mmap
cohort and cancellation. The mapping fixture intentionally exercises access
fault guards; their expected signals are not unhandled trial crashes.

Two retained regression tests compare registration with a scalar reference
over empty/1/64/257/4096 rows, indexed/unindexed owners, both allocation states,
duplicate VAs/PFNs, unaligned/extent records, recycled nodes and subsequent
find/take operations. They check complete owner lists and physical counts.
Injected optional-index growth failure preserves all records and peers, and
reactivation rebuilds an exact index. The tests do not require one particular
metadata storage size. Trial-only work-count/scalar-path assertions are not
kept as claims about restored production performance.

After withdrawing the runtime edits, both architectures pass 728 serial
Release checks: core-process 425, private pages 221 and VM-index 82, with 13
existing ignored tests. Production source before the test module matches the
preceding commit byte-for-byte. Rebuilt x86 Alpha is exactly
`2c572eba6b2bbd79da58fdc5f23d572a1e6a00f76becb39540a1555c3bdc5bdb`;
the matching rebuilt Booter is exactly
`c82be2a59b3158674c75666728427e340f283981af198b62438facf7f7764276`.

All VM/build/test producers terminate and are collected before restoring or
deleting their inputs. The sole owned `functional.img` restores original
Alpha/Booter/Alter/session by exact readback. Normal comparisons temporarily
use fixed CPU-info Alter `ad234f8d...`, the same embedded archive `971c4c75...`
and unchanged Kernel `42b3e543...`. Canonical Alpha `2c572eba...` and archive
`6440bbd1...` remain unchanged. No physical USB or hardware build-desktop image
is written; all guest writes are QEMU snapshots.

Evidence is under `out/vm-peers-8t4X3i/`: `owner-insert-{native,surf}-*`,
`owner-insert-bulk-{native,surf}-*`, both complete analysis JSON files, raw
producer/guest paths, `owner-insert-trial.patch` and
`owner-insert-bulk-final-trial.patch` relative to `aff24be`. Rejected payloads
and duplicate archives are retired with exact hashes in
`owner-insert-retired.json`; old runners require rebuilding those inputs.
The first Alpha/Booter hashes are `b41c901d...` / `a68d7b7b...`; refined hashes
are `27b61251...` / `837cbc30...`. Source, logs and all timing samples remain.

Removing repeated owner-count lookups alone is not an accepted startup fix.
Further work must distinguish construction's actual ownership, validation and
PTE work and reduce meaningful per-page work, rather than repeating this
count-caching design based only on its focused probe reduction. Practical
hardware and commercial-OS performance remain unproven.
