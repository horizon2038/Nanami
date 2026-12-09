# Exact physical reference counts grouped by PFN word

The accepted normal execution profile still shows physical-reference index
updates and lookups during snapshot/fork/mapping lifecycle work. Single-page
keys previously occupied independent `(PFN, page_count)` hash entries even
when they described consecutive physical pages. The trial groups 64 adjacent
PFNs into one count word, retaining a full `usize` count per page. Larger
extent keys keep the preceding partitioned index and exact key semantics.

Each count word has an explicit presence bitmap: a present zero count is not
silently changed into absence. PFNs and counts retain their full original
width. There is no new mapping, process, RAM-size or reference-count limit.
Two ordinal hints compare the current complete word key and live presence
before use; counts themselves are always read from the current word. A freed
slot can be reused without making an old key hit another word's counts.

The 16 word-index partitions and 32-word storage chunks avoid a single growing
count-array allocation. Word slots remain stable and are recycled. Allocation
preflight for extent canonicalization reserves every missing index/chunk
before removing the original whole-extent reference. Failure may retain spare
metadata capacity, but publishes no counts or page references. A retry can
reuse that capacity. No borrowed index location survives mutation.

Active/deferred ownership, per-page COW, partial unmap, Frame validation and
source/VM permissions are unchanged. This is Nanami **userland Alpha** metadata;
Kernel, Kernel ABI/types and wire interfaces are not modified. The optional
`NANAMI_PFN_WORD_COUNTS=0` build control retains the preceding counting strategy.

## Correctness and storage checks

The new independent page model checks 30,000 operations, dense and scattered
PFNs, full-width boundary keys/counts, zero counts, collisions, growth, slot
reuse and empty-word reclamation. Existing ownership snapshots now include
the new page-count representation as well as the legacy extent index.
Old fixed hash-probe checks remain on extent keys or account for the word
hints' boundary reuse; they are not interpreted as application speed ratios.

Real allocator failures at word-index, chunk-directory and count-chunk
allocation keep the old unique extent and reservation intact, publish no page
aliases, and allow a complete successful 512-page retry.

Release suites pass 719 tests on AArch64 and 744 on x86_64/Rosetta, with nine
existing opt-in benchmarks ignored each. They cover `core-process`,
`alpha-private-pages`, `physical-memory`, `physical-allocation-index` and
`physical-allocator`. The core suite also passes 416 tests in Debug and 416
with the legacy strategy selected. The word-specific failure injection is
not applicable to that disabled strategy. Alpha cross-builds on both
architectures; the final x86 Alpha and Booter are frozen for guest comparison.

For 65,537 consecutive single-page keys, independently filled legacy indexes
reserve 6,816,256 bytes and the word representation 644,208 bytes. The latter's
largest individual allocation is 17,152 bytes. Counts agree for every key.
This is about 90.5% less **reference-count-table** storage in that dense model,
not a whole-Alpha heap, RSS or application speed claim. Scattered isolated
PFNs can waste unused count slots, so the reduction is not universal.

The real guest passes the source-cohort, live-source-peer, small-wait,
streamed-ELF, mmap-cohort and cancellation/reap fixtures. The separate file
mapping fixture passes, including private writes, fork, partial protection,
unmap, signals, demand backing and fixed writable reuse. Both VM producers
completed and were collected; the ordinary six-fixture session was restored
with exact readback. All guest runs use the sole owned snapshot image, not
a user's image or USB device.

Evidence is `out/vm-peers-8t4X3i/pfn-words-*`: source archive, host/control/Debug
logs, metadata-byte report, final build logs, guest logs and owned runners.
Execution-profile weights motivate the investigation but are not CPU time.
No practical/commercial-OS performance claim follows from these checks alone.

## Ordinary application comparison

Four uninstrumented snapshot VMs run old/new/new/old, three stock Surf
launches each, on four-CPU/4-GiB x86 TCG. No host build/test, second VM or
profiler overlaps the elapsed cohort. All twelve local HTTP/JavaScript,
title, HTTPS, EWMH response and browser-parent wait checks pass. Guest
packages, session and Xorg configuration are unchanged.

| Median | Previous normal | PFN words |
| --- | ---: | ---: |
| Window | 6713.094 ms | 6054.437 ms |
| First ping since launch | 7452.551 ms | 6647.631 ms |
| Document | 13074.057 ms | 11829.090 ms |
| HTTPS | 1816.483 ms | 1673.174 ms |
| Loaded event-loop RTT | 3.365 ms | 3.796 ms |

Window and document medians are about 9.8% and 9.5% lower in this cohort.
Loaded RTT median is worse by 0.431 ms, while its maximum is lower
(18.841/11.835 ms). Initial RTT median is 647.976/557.223 ms; post-HTTPS RTT
is 62.794/34.272 ms. Complete samples, including cold starts and outliers,
remain in `pfn-words-surf-analysis.json` and all four raw logs. Six launches
per variant come from only two independent VMs each. These mixed results
do not establish a universal responsiveness gain, physical input/paint
latency or real-hardware/commercial-OS parity.

Previous Alpha/Booter SHA-256:
`b1910891f7d10a2b9a820363bf44d0b7cd742dfd13233f91ad5c222a82488c1d` /
`83f7195362209685d1b6c9f9950d7c995a42e59ee0e58c09f6a1b07c2d906922`.
Candidate Alpha/Booter:
`4078d91cb5c3e119460cbfd1cfc5537dfbf738fe3cc2b89c98a9a9c2b36b26f9` /
`a34cbbad5da176aa2ca1ba55f5b1f1e0bd2183bb26e6e3fc46c95f3b818d3c5a`.
Alpha grows from 1,823,352 to 1,827,816 ELF bytes. Each injection validates
the exact Booter, embedded Alpha, unchanged Kernel and unchanged Alter;
only the userland Booter file is replaced. All four producers completed
and were collected, and the sole image retains the normal candidate.

The separate seven-stage stock Surf input/title/pixel gate also passes.
The final QEMU framebuffer screenshot was independently inspected. This is
functional XTest/X11 evidence, not unperturbed or physical input-to-display
timing; none of that probe's elapsed intervals is used in the table above.

A final host-only full-phase profile completes with 763,194 of 1,048,576
records used, no dropped translations, and all 567,192 populated rows
exported. Both boundaries have stop/paused/plugin acknowledgements. The VM
producer and exact-ELF fingerprint symbolizers completed and were collected
before the raw table was compressed to `pfn-words-fullphase.tsv.gz`; the
uncompressed duplicate was removed. Raw boundaries, serial/request logs and
guest report remain in `/private/tmp/nsp-743jahq4/`. These diagnostic weights
are not CPU-time shares or retired instructions. Per-page ownership-node
insertion, ownership lookup and backed-mapping protection remain prominent;
the optimization goal is not complete.
