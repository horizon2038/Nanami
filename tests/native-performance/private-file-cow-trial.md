# Rejected writable file-snapshot COW trial

At `23e907f`, an experimental supervised Nanami request upgraded proven
immutable MAP_FIXED file aliases to logically writable COW pages. Hardware
leaves stayed readonly, or initialized and absent, until ordinary private-write
repair. No Kernel or Kernel ABI change was involved. The entire production
prototype and its service protocol were withdrawn after evaluation; the normal
Alpha/Booter/Alter artifacts are restored byte-for-byte.

`tests/alter-linux/file-cow-upgrade.c` remains an optional freestanding x86_64
guest probe, not a default image package. It tests64/256-page private file
extents with no stores, one store, alternating-page stores and all-page stores,
plus fork isolation. A second readonly alias must retain the original bytes;
FD close, unlink, partial EOF zeroes and partial/full unmap are checked. Timing
separates writable remap and first stores so deferring work cannot masquerade
as removing it. The synthetic ELF uses equal virtual/file offsets and is not
representative of every real DSO layout.

Point-only repair reduces the sparse remap time but makes the dense256-page
case about40ms versus approximately4.6ms for eager copying. Adaptive forward
copying bounds that regression, but the final bitmap-tagged pilot still takes
6.057ms for all-page remap-plus-stores, versus sparse1.854ms and no-store1.171ms.
These last figures are one candidate VM, not a performance distribution.
All native cohorts and the final restored accepted-build probe pass byte,
isolation and cleanup guards, including the existing file-mapping fixture.

The final normal browser comparison runs four isolated4-CPU/4-GiB TCG snapshot
VMs in control/candidate/candidate/control order, three stock Surf launches
each. Both variants use the same experimental Alpha/Booter; only the Alter
compile-time upgrade optout differs. No profiler, build, test or second VM
overlaps the timing runs. All12 window/HTTP/JavaScript/title/HTTPS/EWMH and
browser-parent termination/wait checks pass. Six samples per variant come from
two VMs, not six independent boots; all outliers remain.

| Median elapsed endpoint | Control | COW candidate |
| --- | ---: | ---: |
| Window |5433.566ms|5447.347ms|
| First event-loop reply since launch |5975.080ms|5983.299ms|
| Document title |10314.643ms|10494.520ms|
| HTTPS title |1530.143ms|1502.594ms|
| Initial ping RTT |440.043ms|462.984ms|
| Loaded ping RTT,60 each |3.785ms|3.721ms|
| Post-HTTPS ping RTT |27.309ms|22.303ms|

There is no demonstrated startup improvement. A separate diagnostic VM passes
all three browser sessions and observes501 upgrades/8665 pages, followed by
2084 write repairs totaling8665 copied pages;454 repairs use a batch. These
are whole-VM event counts, not startup-only work, unique lifetime RSS, CPU
accounting or a proved avoided-fault count. Diagnostic timings are excluded.
Most upgraded extents are small. Aggregate copied-page savings do not appear
in this workload, so the added fault and metadata machinery is not justified.

The prototype's x86_64 and AArch64 modeled core/private/VM suites each pass700
tests, with11 existing opt-in cases ignored, including invalid admission,
read-first/store faults, sparse/dense sequences, multiple extents, allocation
refusal and before/after-install MAP failure retention. Passing those checks
does not justify a slower implementation. The unrelated stale file-remap test
fixture is repaired to include the real mapping's `anonymous` field; its19
tests pass against restored production code.

Raw evidence and source archives remain under `out/vm-peers-8t4X3i/` with
`cow-remap-*`, `cow-adaptive-*` and `cow-bitmap-*` prefixes. The final prototype
source archive is `cow-bitmap-rejected-source.tar.gz`, based on `23e907f`.
After all producers terminate and are collected, obsolete trial ELFs and
duplicate OVMF variable files are removed; their hashes/sizes and rebuild
requirements are in `cow-trials-retired.json`. Logical bytes retired total
41,790,696; APFS sharing prevents treating that as guaranteed physical recovery.
Current/previous accepted binaries, one firmware representative, raw logs and
the single owned image remain. User images and USB data are untouched.

Practical hardware performance and commercial-OS parity remain unproven.
