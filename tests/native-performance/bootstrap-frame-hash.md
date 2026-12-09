# Exact hashing for Alpha bootstrap Frame metadata

The accepted normal execution profile (`pfn-words-fullphase-alpha.txt`) shows
repeated `StaticAvlTree<16384>` insertion, removal and rebalancing. Alpha uses
that allocation-free tracker after bootstrap as well: its temporary copy and
initialization windows repeatedly change exact VA/Frame pairs. It never asks
that Frame map for ordered traversal, predecessor or range queries.

`BootstrapVmSpace` now uses an allocation-free, fixed-array exact hash table
for **Frames only**. The independent 256-entry page-table AVL and eight-region
readiness hints are unchanged. Ordinary process `VmSpace` indexes are unchanged.
No mapping, permission, ownership, capability or IPC check is skipped, and the
MAP/UNMAP acknowledgement and temporary-pool reference sequences are unchanged.
This is Nanami userland, not a Kernel or Kernel ABI/types change.

Each bucket stores its complete VA, complete descriptor and explicit occupancy.
Zero, unaligned and full-width keys/values remain valid. Linear probing compares
the exact key. Backward-shift deletion keeps later collisions reachable without
tombstones or a growing side table. A full-table miss scans at most the existing
16,384 buckets and mutates nothing; an existing key can still be updated when
full. Removal makes capacity reusable. This preserves the old unique-key limit
rather than imposing a new one. Worst-case collision work is linear, not a
constant-time or real-time guarantee. No new unsafe code or heap allocation is
introduced. Copying a bootstrap tracker keeps independent metadata, as before.

## Correctness evidence

New same-source tests check zero capacity, singleton/full replacement, all
`usize` extremes, a wrapped full collision chain deleted at every position,
every insertion/deletion permutation of five mixed-home keys, and 90,000
mixed model operations across three key working sets. Capacity failures,
updates, clone reads, removal and refill are compared with an independent
`BTreeMap`. Existing bootstrap tests retain allocation-denial, full-capacity
readiness failure, tracker-copy independence and region-hint eviction coverage.

Release suites pass790 checks on AArch64 and815 on x86_64/Rosetta, with14
existing/opt-in benchmarks ignored each. They cover `vm-index`, `alpha-alter`, `alpha-private-pages`,
`core-process` and `physical-memory` on AArch64 and x86_64/Rosetta. Alpha builds
for both target architectures; x86 Booter embeds the exact frozen candidate
Alpha. Native and elapsed application evidence is recorded separately below.

The allocation-free bootstrap tracker shrinks from931,992 to407,664 bytes.
The optional host metadata-only churn test runs100,000 insert/find/remove
cycles at each working set. Old AVL versus current whole tracker totals are:

| Permanent entries | AVL | Current tracker |
| --- | ---: | ---: |
| 1,024 | 11.055 ms | 0.521 ms |
| 4,096 | 13.548 ms | 0.668 ms |
| 9,216 | 14.716 ms | 1.195 ms |
| 14,000 | 14.732 ms | 7.734 ms |

The current side includes page-table-readiness tracking; the old side is just
the AVL. This is not an IPC or application-speed comparison. Higher occupancy
increases hash probe/deletion work, visible in the final row. Every permanent
mapping is checked after churn, not just the temporary keys.

## Ordinary application comparison

Four uninstrumented4-CPU/4-GiB x86 TCG snapshot VMs run old/new/new/old, with
three stock Surf launches each. Guest packages, session, Xorg configuration,
Alter, Kernel and archive are unchanged. All twelve local HTTP/JavaScript,
title, HTTPS, EWMH response and browser-parent-wait gates pass.

| Median | Previous normal | Exact hash |
| --- | ---: | ---: |
| Window | 7365.730 ms | 6174.198 ms |
| First ping since launch | 8074.703 ms | 7035.615 ms |
| Document | 13475.369 ms | 12129.738 ms |
| HTTPS | 1993.340 ms | 1711.083 ms |
| Loaded event-loop RTT | 4.454 ms | 4.811 ms |

Window/document medians are about16.2%/10.0% lower within this cohort.
Loaded RTT median is worse by0.357 ms, while its maximum is lower
(28.147/15.770 ms). Initial RTT median is674.083/581.835 ms, but its maximum
is worse (730.850/983.014 ms). Post-HTTPS RTT median/max is106.485/133.045 ms
versus43.667/55.890 ms. All samples, cold starts and adverse results remain
in `bootstrap-hash-surf-analysis.json` and the four raw logs. Six launches per
variant come from only two independent VMs. These mixed results do not prove
universal responsiveness, complete painted-window timing, real-hardware input
latency or commercial-OS parity. The optimization goal remains active.

The real guest separately passes all six source/peer/wait/streamed-ELF/mmap/
cancellation fixtures and the file-mapping fixture (private writes, fork,
partial unmap/protection, signals, demand backing and fixed writable reuse).
The event-driven stock-Surf input observer passes all seven title/pixel gates;
its final QEMU framebuffer was independently inspected. These are functional
checks, not additional elapsed comparison samples. Their producers completed
and were collected, and the original guest sessions were restored with exact
readback. The input observer is documented separately in `surf-interactive.md`.

## Reproduction inputs

Previous Alpha/Booter SHA-256:
`4078d91cb5c3e119460cbfd1cfc5537dfbf738fe3cc2b89c98a9a9c2b36b26f9` /
`a34cbbad5da176aa2ca1ba55f5b1f1e0bd2183bb26e6e3fc46c95f3b818d3c5a`.
Candidate:
`68063be99250df9313b2094a6ba6927f58bbdad18bdee6b7402da5c5c9a46254` /
`a89b87285426159529dea7637e5c8ba4931cf03d0a9645b9ca0f8d1d600c4984`.
Alpha ELF shrinks from 1,827,816 to 1,302,736 bytes. This is an artifact-size
measurement, not a whole-system RSS or application-throughput result.

Evidence uses `out/vm-peers-8t4X3i/bootstrap-hash-*`. The injector changes only
the sole owned image's userland Booter between collected snapshot VM producers,
checking its exact bytes, embedded Alpha and unchanged Kernel/Alter readbacks.
No user image or USB device is opened. No build/test/profile or second VM
overlaps the normal elapsed cohort. Older owned generated binaries and duplicate
firmware are retired only after their producers/readers have been collected;
raw logs, source evidence and the current/previous accepted pairs are retained.
