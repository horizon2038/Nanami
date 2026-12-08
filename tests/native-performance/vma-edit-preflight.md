# Reuse address order for VMA edits

Alter's existing optional address index already certifies that a table has
nonzero, nonempty, nonoverflowing, disjoint ranges. Edit preflight now reuses
that proof and binary-searches the intersecting range instead of scanning
every VMA to count retained entries and boundary fragments. Protection
capacity retains the old conservative replacement count for mixed anonymous
and file origins. Actual fragment removal also uses indexed target lookup.

No additional index, cached proof, allocation, VMA reorder or ownership is
introduced. Small fresh/unindexed, overlapping and malformed tables retain
the original ordered scans, including prefix-overflow failures and the
first-covering-entry policy. Queries return values, not mutation-sensitive
iterators or saved ordinals. Reservation still occurs before hardware edits.
Unchanged-protection requests retain their existing no-replacement behavior.

The indexed *query* cost is O(log N + K) for N entries and K intersecting
entries. Vector removal, index maintenance and allocation can still cost
O(N); this is not a logarithmic-mprotect/munmap claim.

## Regression evidence

Two capacity tests compare independent legacy calculations through request
boundaries, holes and mixed origins at 128, 512 and 1024 entries. They check
unchanged allocation counts/generations, shared-header visibility, fallback
for overlap/overflow/zero-sized entries, and recovery after removing a bad
entry. A one-entry protection-capacity query uses 10/12/13 address comparisons
respectively, rather than visiting every VMA. These are query-work counts,
not whole-application speed ratios.

A third test checks partial and whole removal in shuffled 128/512-entry
tables against scalar removal. It compares exact surviving order and origin,
shared-table visibility, independent fork metadata and subsequent lookup.
Existing allocation-failure, overflow, overlap, protection, coverage, mutation
and permission regressions remain enabled. Release checks pass on AArch64
and x86_64/Rosetta: mappings 76 (six existing opt-in benchmarks ignored),
readiness 149 and VM-members 4, or 229 passing tests each. Linux and FreeBSD
Alter cross-build on both architectures. The real guest file-mapping fixture
passes, including fork/COW, threads, signals and demand-backed memory.

## Ordinary application comparison

Four single, uninstrumented snapshot VMs run old/new/new/old, three normal
stock Surf launches each, with four CPUs and 4 GiB x86 TCG. No build, profiler
or second VM overlaps the elapsed runs. All twelve local HTTP/JavaScript,
title, HTTPS, EWMH pings and browser-parent termination/wait checks pass.
Guest script and Xorg settings are unchanged.

| Median | Baseline | Candidate |
| --- | ---: | ---: |
| Window | 5501.286 ms | 5434.943 ms |
| First ping | 6033.571 ms | 5999.416 ms |
| Document | 10726.570 ms | 10593.770 ms |
| HTTPS | 1494.136 ms | 1498.900 ms |
| Loaded event-loop RTT, 60 samples each | 3.839 ms | 3.773 ms |

Loaded RTT maxima are 17.355/16.934 ms. Window and document medians are about
1.2% lower in this cohort; HTTPS is nearly flat. Six launches per variant do
not establish a large or real-hardware improvement. Initial and HTTPS-phase
ping distributions remain in the raw JSON and are not a general input/paint
latency claim. Practical/commercial-OS performance is not demonstrated.

Baseline Alter SHA-256: `be04f477381f3f103d220b8b5c814da78916e5c49a7166ef23191c6f4aa02798`.
Candidate: `c475900694d418dc04c5ae18161f43c9667847dd91bf623de49dd528ce3d3c01`.
ELF size decreases by 2600 bytes, from 1,193,576 to 1,190,976. Alpha, Booter,
archive and Kernel remain unchanged. Boot serial logs confirm ext2 mounts,
then the VFS system-list loads `/bin/alter-linux`; the boot manifest does
not start a stale initramfs Alter instead. Each injection has exact readback.

Evidence: `out/vm-peers-8t4X3i/vma-edit-*`, including build/host/native logs,
`vma-edit-probes.log`, four ordinary logs and `vma-edit-surf-analysis.json`.
Every producer is terminal and collected; the normal candidate remains in
the single owned image. No user image or USB is opened. Obsolete generated
Booter/test executables were retired only after their producers completed;
hashes and sizes are retained in `vma-edit-retired.txt`. Current/preceding
normal inputs, raw logs, the sole image and original archives are retained.
