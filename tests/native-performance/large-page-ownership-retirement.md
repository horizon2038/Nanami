# Reuse the ownership index for larger page-snapshot retirement

Alpha already preflighted small ownership snapshots against its exact-key
index, but snapshots over64 pages fell back to an owner-chain prefix scan,
then a second chain traversal to defer or retire the selected records. A large
unrelated prefix could dominate a comparatively small munmap/mprotect cleanup.

The indexed path now admits larger snapshots when the owner is already fully
indexed, has at least1024 records, and the selected snapshot has no more than a
quarter of those records or65536 entries. These are shortcut work bounds, not
ownership, RAM or result limits; whole-owner, unindexed and expensive requests
keep the old chain path. There is no new index, persistent state, payload copy
or allocation in preflight. The existing64-position stack buffer stays fixed.

Every selected current owner/state/VA/extent key must be unique, strictly
ordered, fully field-equal to its snapshot and correctly linked before any
callback. The first64 stable node indices are retained; later records resolve
their current position during commit. No bucket, reference-index or owner-slot
location survives a mutation. Nodes cannot move or be inserted through the
exclusive ownership borrow. Reverse-snapshot callback order, last-reference
decisions, failed-record retention and the scalar fallback remain unchanged.
Deferral still reserves any new deferred-owner slot before editing links.

## Checks

The existing scalar-oracle regression now includes65/127/512/1024-page
snapshots, shuffled chains, outside aliases and release failures at0/7/63/64,
the last page and success. It compares exact owner chains, free-node order,
reference-index contents and lookup integrity, including later deferral,
failed cleanup, removal and slot reuse. Rejection coverage now exercises2/65/
257-entry stale, ambiguous, reordered and out-of-range snapshots without edits
or callbacks. Whole-owner and1024/1025-of4096 cost boundaries also pass.

An8192-record fixture removes or defers65/128/513/1024 old pages. The prior
preflight visits8192 chain nodes for every query; the indexed operation visits
zero chain nodes, with159/434/2365/4837 bucket-node visits for retirement and
159/435/2383/4925 for deferral. Optional lookup storage does not grow, including
with its next growth forced to fail. These are metadata work counts, not CPU
or application speed ratios; reference processing and actual release remain.

Single-threaded Release checks pass766 tests on AArch64 and791 on x86_64/Rosetta, with11 existing
opt-in tests ignored per architecture: VM-index76, core-process402, private
pages208, copy windows24, shared zero4 and physical memory52/77. Both Alpha
targets and x86 Booter build. The actual guest file-mapping fixture passes
fork/COW, threads, signals and demand-backed mappings. No Kernel or ABI change.

Baseline Alpha/Booter SHA-256: `9d142553cff72d6670308e5c30f98d6e6d1a62c19b8063c2a03fe32ff45c06fd` /
`79bc5db63c2ad7dcd124c671f49ba30a126772d1eff290e6ad543040d254279e`.
Candidate: `e498d633c6672df3d37c3b9ac876f0c15fb773d51dfd7f8ac240a4f3f105cd2b` /
`4339569dc1ec0a6def7a0052c99708221c8b47ac2cbb86ac531c513e3087f4b2`.
Sizes remain1823352 and7524880 bytes. Normal Alter remains
`c475900694d418dc04c5ae18161f43c9667847dd91bf623de49dd528ce3d3c01`;
archive and Kernel also remain byte-identical.

## Ordinary application comparison

Four isolated, uninstrumented4-CPU/4-GiB x86 TCG snapshot VMs run old/new/new/old,
three stock Surf launches each. All twelve local HTTP/JavaScript/title/HTTPS,
EWMH-ping and browser-parent termination/wait checks pass. Identical normal
Alter, session script, Xorg settings, archive and Kernel are read back before
boot; only the Booter embedding Alpha changes. Each variant has six launches
from two VMs, not six independent boots. All samples and outliers are retained.

| Median | Baseline | Candidate |
| --- | ---: | ---: |
| Window | 5429.673 ms | 5350.199 ms |
| First ping since launch | 5973.023 ms | 5871.329 ms |
| Document | 10571.517 ms | 10546.125 ms |
| HTTPS | 1453.082 ms | 1490.531 ms |
| Initial event-loop RTT | 443.847 ms | 475.518 ms |
| Loaded event-loop RTT, 60 samples each | 3.999 ms | 3.265 ms |
| Post-HTTPS event-loop RTT | 22.569 ms | 27.240 ms |

Window median is about1.5% lower and document nearly flat. HTTPS, initial RTT
and post-HTTPS RTT medians are worse; loaded RTT improves in this cohort, with
maxima19.968/5.744 ms. These small, noisy observations are not a substantial
whole-browser or real-hardware performance claim, nor general input/paint
latency. Practical/commercial-OS performance remains unproven.

Raw build, test, probe, native and ordinary-browser logs/runners use the
`out/vm-peers-8t4X3i/large-page-retire-*` prefix. Browser timing uses the single
owned snapshot-testing image, with no build/profiler/second VM overlapping.
All producers are terminal and collected; the normal candidate remains in
the owned image. No user image, USB or guest data is used as the writable test
image. Older generated Booters are retired only after completion, preserving
current/previous normal pairs, Alpha symbols and raw evidence; hashes, sizes
and rebuild requirements are in `large-page-retire-retired.txt`.
