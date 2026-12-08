# Probe the requested pages, not the unrelated owner prefix

The post-vDSO stock-Surf startup scope recorded 2,457 mmap handlers, with
2,725,897,000 inclusive local-counter ticks. This is elapsed handler work,
including service waits/descheduling, not CPU accounting. A separate normal
build with a TCG observer identified repeated userland Alpha page-range walks:
`page_nodes_in_range` and `page_references_reserved` dominate the matched Alpha
rows. The observer's translation table filled and dropped translations, so its
weights are diagnostic samples, not complete instruction totals or CPU time.

The existing exact-key ownership index already tracks owner, active/deferred
state, VA and extent size. Range consumers previously used it only for snapshots
of at most64 pages. Larger snapshots and borrowed source-admission walks still
scanned the owner's linked list, including unrelated retained DSO sources.

The new request-local plan reuses that index. It probes the aligned addresses
in a range only when the index is already complete, the owner has at least1,024
records and the query costs at most a quarter of the owner's record count
(with the existing64-page floor and a65,536-key work bound). Other queries keep
the linked-list path; these thresholds do not limit mappings, RAM or results.
No second per-page index, retained result vector or ownership record is added.

Every key is checked for ambiguity before yielding any result. Unique records
are returned in descending VA order, allowing the existing collector to reverse
without sorting scratch. Duplicate VAs retain the original chain order and
stable newest-reference deduplication. A small optional owner-summary index
counts unaligned one-page records in both ownership states; their presence
conservatively declines the page-grid shortcut. Allocation failure drops optional
acceleration, not ownership. Ordinary record insertion/removal maintains this
summary; deferral does not change its count.

The iterator does not keep a `RefCell` borrow across yields. An unrelated
read-only ownership query may activate/rehash another owner's index between
records. Ownership remains immutably borrowed, and each yielded record resolves
the full current key. Source admission still checks every Frame, reserved slot,
reference count and sharing bit. Target rights, COW, peer barriers, mapping
acknowledgements and uncertain-retirement behavior are unchanged. Only Nanami
userland Alpha changes; Kernel and ABI crates are untouched. The Alter ELF is
byte-identical to the preceding normal vDSO build.

`NANAMI_INDEXED_PAGE_RANGES=0` disables the newly extended consumers while
retaining the previously existing small snapshot shortcut. It is a comparison
switch, not a runtime policy or guest interface.

## Regression checks and host mechanism measurement

The final release suites pass627 tests each on x86_64/Rosetta and AArch64,
with four opt-in tests ignored per architecture. Targets are `core-process`,
`alpha-private-pages`, `alpha-shared-zero` and `alpha-copy-window`. The disabled
control passes all396 core-process tests. Coverage includes independent range
oracles, holes, duplicate VAs, unaligned records, overflow, deferral, recycled
nodes, owner removal, failed allocations, interleaved index activation and all
existing sharing/rights/retirement failure matrices. Both Alpha architectures
cross-build successfully. The unchanged x86_64 Alter release is also rebuilt
and hashed.

The opt-in `indexed_range_query_benchmark` performs1,000 borrowed queries against
32,768 synthetic one-page records. Old/new/new/old host runs use separately
frozen executables and no overlapping build/test/VM. They allocate no payload
RAM and make no native IPCs. Each old batch visits32,768,000 chain nodes.
Each new batch visits zero chain nodes, with66,000 /1,246,000 /4,870,000
exact-key bucket visits for16 /256 /1,024 queried pages respectively.

| Queried pages | Old median, ms | New median, ms |
| --- | ---: | ---: |
|16|163.9953545|0.3367915|
|256|167.1497705|6.0094790|
|1,024|163.2039580|31.0629375|

These are host metadata algorithm measurements, not browser speedups or
hardware latency. The QEMU snapshot run additionally passes all six existing
source-cohort, live-peer, small-wait, streamed-ELF, mmap-cohort and cancellation
fixtures, including private-write isolation and cancellation/reap cleanup.

Raw logs and owned runners are `out/vm-peers-8t4X3i/page-ranges-*`.
The preceding diagnostic scope and fingerprint-matched profile are
`vdso-startup-scope.log` and `vdso-startup-tcg.log`; the raw scope, profile,
boundary acknowledgements and serial evidence are also retained as
`page-ranges-before-*`. The exact old Alpha is recoverable from the retained
`vdso-booter.elf` (offset5,690,806, length1,813,168), with SHA256
`17cd409c24a8a8bbebec4fddc1cd101d4a4b405bab3c4b83fdc41052b42b9374`.
No guest-data image is deleted or modified outside the one owned
snapshot-testing copy.

## Stock Surf comparison

The same-source disabled/enabled builds run in old/new/new/old order, three
stock Surf launches per four-CPU/4-GiB x86_64 TCG VM. Only the embedded userland
Alpha differs. Both variants use the exact same Alter, timer, filesystem, guest
packages, configuration and Kernel. Before each snapshot VM, injected Booter
and Alter bytes are read back and hashed. No build, test, second VM or VM
profiler overlaps normal timing. All12 launches pass window discovery, EWMH
responses, local HTTP, JavaScript callback/title, HTTPS and cleanup. All cold
samples and outliers are retained. Six startup samples per variant come from
two VMs, not six independent boots; each variant has60 loaded replies.

| Elapsed median, ms | Disabled | Enabled |
| --- | ---: | ---: |
| Window visible |5977.3380|5578.9465|
| First event-loop reply since launch |6592.0180|6140.1785|
| Document/JavaScript title |11239.2140|10782.0900|
| HTTPS title/navigation |1572.1080|1507.5855|
| Initial event-loop RTT |472.0435|478.6015|
| Loaded event-loop RTT |3.2805|3.7285|
| Post-HTTPS event-loop RTT |17.2550|57.2790|

Window startup is6.67% shorter, document/title4.07% shorter and HTTPS title
4.10% shorter in this trial. Responsiveness is **not** uniformly improved:
loaded median and post-HTTPS RTT are worse. The latter's maxima are
62.607 /81.246ms. Loaded maxima are12.177 /8.415ms. The single post-title RTT
per navigation is not a steady-state rendering or input/paint measurement;
these observations are retained, not explained away or advertised as a win.
The broader practical-hardware and commercial-OS performance goal is unproven.

All window samples in producer order, ms:

- Disabled:8005.452 /5974.248 /5566.193 /7897.742 /5980.428 /5598.388.
- Enabled:7508.856 /5553.255 /5123.347 /7531.249 /5604.638 /5270.443.

Normal Alpha SHA256:
`640ca0163018c1db62f63121f2f881681327ad8f7108efcf90182db2ab77c9cd`.
Disabled Alpha:
`9ee80599c65d32870293ee7b6ff839fe4841eea2484d8c0316f3458c182cbede`.
Normal/disabled Booter:
`fc67cf3e1a77ea2b893c9b661557e50a20f8138b4e5026203be6de0f8f07a5d8` /
`6cca6cc977230b852bf111963e425551e070545d6843e33df3fb85011a228cc4`.
Unchanged Alter:
`421f346d56d9a1fb75228a94a3eadb187169f61fca595a6f1ec0f15e335ed33e`.
Unchanged Kernel:
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.
Raw normal results are `page-ranges-surf-{baseline,candidate}-{a,b}.log`,
`page-ranges-surf-abba.log` and `page-ranges-surf-analysis.json`.

After normal timing, another isolated snapshot VM captures the enabled build
with the same TCG observer protocol. HTTP/JS/title/HTTPS/EWMH guards all pass.
Full-TB-fingerprint attribution against the exact Alpha matches278 rows and
excludes19 mismatches. The observer again fills its translation table, dropping
502,227 phase translations: neither capture is complete CPU/instruction
accounting. The previous range-walk/collector functions no longer appear in
the matched top25; `free_physical` is now the largest matched Alpha entry,
followed by permission/frame bookkeeping. This is evidence that the targeted
work changed, not a second normal latency result. Raw profile, acknowledgements,
serial and attribution are retained as `page-ranges-after-tcg*`.
