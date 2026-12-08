# Separate hot cache ownership from cold ELF tables

`CachedImage` mixed four ownership words and LRU/publication state with a
792-byte `ElfMetadata`. It now occupies 48 bytes instead of 840 bytes on the
64-bit targets. The same fixed slot owns its cold ELF table in a separate
array. No per-image allocation, reference count, new guest copy, enlarged
snapshot budget or extra cache slot is introduced. Total `ImageCache` storage
remains 109,600 bytes; its 128 hot records occupy 6 KiB instead of 105 KiB.

Mmap hits retain the existing borrowed hot-record path. Exec/interpreter hits
use one indexed lookup to acquire the small ownership record and the owned
parsed table needed across native requests. Retirement and legacy growth no
longer select a structure containing a parsed table. This is a representation
and source-level copy reduction; the compiler may already eliminate dead
fields in some old ownership copies.

ELF-prefix queries now reuse the existing address-region candidate bitmap
instead of scanning all 128 records. Candidates still require the exact base,
current versioned identity, sufficient file size and live retirement state.
Missing/unsuitable metadata in an earlier candidate cannot hide a later match.
Slot invalidation/removal clears its cold metadata together with the hot key
and range indexes. Replacing a slot replaces its table. The previously added
uncertain-release quarantine remains irreversible and ineligible for reuse.

The differential test compares indexed prefix results with a linear oracle
through duplicate addresses, hash collisions, missing metadata, changing ELF
types, invalidation, removal, negative retirement and quarantine. It also
checks that snapshot hits return metadata belonging to the selected current
slot. The hot-record size is constrained to at most one 64-byte cache line.
The full host suite passes 3,220 tests (25 opt-in tests ignored). Image-cache
matrices pass 66 tests each in immutable mapped/unmapped modes, and all 69
with source streaming explicitly enabled. Alter/Linux builds for x86_64 and
AArch64; the shared FreeBSD loader builds. Kernel, Alpha, ABI crates, image
packages and default 64-MiB snapshot budget are unchanged.
The frozen candidate also passes the snapshot-only QEMU SysV constructor,
mixed-protection shared inheritance, concurrent mmap cohort and 32-MiB deferred
fixed-remap/fork/COW/EOF fixtures (`cache-hot-native*.log`). These are functional
checks, not additional browser timing samples.

## Uncontended host microbenchmark

`image-cache-hot-bench.rs` builds with `rustc --edition=2021 -O`, explicitly
setting `NANAMI_IMMUTABLE_SNAPSHOTS=1`. The baseline is the preceding retirement
fix with the same benchmark source. The candidate changes only the hot/cold
representation and indexed prefix query. Four terminal producers run in
baseline/candidate/candidate/baseline order without other builds/tests/VMs.
Each prints five rounds: one million current-identity hits, 200,000 LRU
replacement plans interleaved with hits, and one million exact-base prefix
queries across 128 synthetic dynamic ELF owners. No payload pages are allocated
or read. These are host algorithm timings, not native RPC or browser timings.

| Median of ten batches per policy | Baseline | Candidate |
| --- | ---: | ---: |
| One million identity hits | 3.676792 ms | 3.671521 ms |
| 200,000 replacement plans plus hits | 170.583396 ms | 170.212084 ms |
| One million ELF-prefix queries | 63.994625 ms | 8.810729 ms |

Only prefix lookup shows a meaningful measured improvement (about 7.26x).
There is no meaningful lookup/replacement latency claim from the other rows.
No slow sample is discarded; the candidate lookup maximum is 6.255042 ms.
Raw batches are retained in `out/vm-peers-8t4X3i/cache-hot-micro-*.log`.

## Stock Surf comparison

The uninstrumented comparison uses one owned image and four separate 4-CPU,
4-GiB x86_64 TCG snapshot VMs in baseline/candidate/candidate/baseline order,
three launches each. The exact native Alter bytes are injected and read back
between completed producers. No original image/USB writes, Kernel/Alpha changes,
diagnostic builds or overlapping heavy producers are part of this comparison.

Baseline ELF: `746a98c0ea042c48fb88c632ddf3f0a8caf484f19c82c53598ca0079d4261c15`.
Candidate ELF: `fdc2951b5ee791db1fadf83d661a40e7d32cf46abb8ee3c5adfddc10b317f240`.
Unchanged Kernel: `42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.
Unchanged Booter: `ed4c86399ee3ec9398937714387cf60542e9cb4914b1907637fab1dacef47f60`.

All twelve launches pass HTTP, JavaScript callback/title, HTTPS, EWMH replies
and child cleanup; there are no discarded runs or time samples.

| Median, six launches per policy | Baseline | Candidate |
| --- | ---: | ---: |
| Window | 10,032.467 ms | 9,941.011 ms |
| Local document / JavaScript title | 19,365.460 ms | 19,325.447 ms |
| HTTPS navigation | 2,254.698 ms | 2,141.274 ms |
| Initial browser EWMH reply | 1,217.734 ms | 1,286.025 ms |
| Loaded EWMH reply, 60 samples per policy | 4.1545 ms | 4.4715 ms |

Window differences are under 1% and document differences under 0.3%; they do
not establish a whole-browser startup gain. Loaded-reply maxima are 16.972 /
18.933 ms. The changed structure is retained for its smaller hot working set,
allocation-free layout and independently measured prefix-query reduction, not
described as a practical desktop-speed or responsiveness win. Surf startup
remains too slow; these results do not establish real-hardware performance or
commercial-OS parity.

Window samples in producer order:

- Baseline: 9218.022 / 10712.309 / 10078.704 / 9256.143 / 10678.522 / 9986.229 ms.
- Candidate: 9289.388 / 10313.996 / 10063.107 / 9285.405 / 11050.552 / 9818.915 ms.

Document/title samples in producer order:

- Baseline: 26182.510 / 19493.639 / 19196.405 / 16754.524 / 19237.280 / 19612.903 ms.
- Candidate: 17367.027 / 19648.477 / 19513.527 / 17488.715 / 19137.366 / 19898.176 ms.

Post-third-close free RAM is 2,840,480 / 2,839,824 KiB in the baseline VMs and
2,846,984 / 2,831,648 KiB in candidate VMs. There is no cache-budget increase.
Raw producer logs and injection runner are `cache-hot-surf-*` and
`run-cache-hot-surf.py` under the same owned evidence directory.
