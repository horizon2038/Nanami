# Mapping-protection rollback metadata

The preceding exact-ELF stock-Surf profile still places backed-protection
metadata traversal among Alpha's prominent diagnostic weights. A sparse
protection request traversed Frame, permission and uncertainty metadata once
just to count rollback capacity, then again to populate that rollback array.
Each rollback row was a40-byte `(VA, Option<Frame>, old_rights, deferred)` tuple.

The implementation counts dense Frame-presence bits and aligned scalar keys directly.
The count includes PROT_NONE, deferred and uncertain backing, just as the old
callback's aligned-VA filter did. It does not prove access, PTE presence,
ownership or current permissions. The actual snapshot still traverses current
Frame/permission/uncertainty metadata, and all authorization checks remain.
No result is retained across requests or mutations, and no new index is kept.

Rollback rows now occupy24 bytes. Only the two booleans use previously zero
bits in the request-local page-aligned VA. Frame descriptors and old rights
remain separate full-width words; no capability descriptor or ABI bit is
modified. `None` and `Some(0)` remain distinct, and even full-width old rights
are preserved. The private constructor asserts page alignment. Every forward
and reverse consumer decodes the exact original tuple before use. Four inline
rows still require no heap; larger snapshots retain the original Vec policy,
iteration order, prefix rollback and capability acknowledgement behavior.

This does not skip page initialization, memory ownership, COW protection,
uncertain-PTE cleanup or table preparation. Kernel, ABI/types, wire protocols
and ordinary Alter code are unchanged. An additional same-rights shortcut was
investigated but not implemented: Alter already filters such requests, and
fault-driven single-page requests must still populate their backing.

## Regression evidence

The production-row roundtrip test covers every flag combination, zero/full-
width Frame values, `None`/`Some(0)`, all three-bit rights plus exceptional
full-width rights, zero VA and the top aligned VA. Its size assertion proves
three complete words, not truncated payloads.

The count query is compared with an independent `BTreeMap` through dense-to-
sparse mutations, holes, unaligned keys and unaligned range bounds, empty and
reversed ranges, zero/default/mixed rights, uncertainty and deferred backing.
It succeeds with all allocation requests denied, without point Frame/sharing
or permission queries. This count remains capacity information only.

A real allocator failure at the64-row/1536-byte reserve leaves dense and
sparse backing, holes, logical rights, ownership, all PTEs and uncertainty
unchanged, before copy-window invalidation. The failure is consumed and a
complete retry succeeds. Existing regressions exercise failure before/after
PTE mutation, first/middle/last-page rollback, mixed inline rows, deferred
tails, COW writes, sparse128-GiB spans and device provenance.

Release suites `core-process`, `alpha-private-pages` and `vm-index` pass423,
219 and82 tests per architecture, on AArch64 and x86_64/Rosetta. Alpha builds
for both supported target architectures; the exact frozen x86 candidate is
embedded in Booter. Evidence uses `out/vm-peers-8t4X3i/protect-compact-*`.

The optional host-only capacity-count benchmark runs256 counts on dense
backing with mixed permissions and uncertainty. At4096 pages, the old metadata
walk takes6.337 ms total and direct count0.042 ms; at65,536 pages,93.750 ms and
0.453 ms. These exclude actual protection, IPC, PTE work and guest execution,
and are not application speed ratios. The snapshot payload itself is40%
smaller per retained page, not a40% whole-system memory claim.

Previous Alpha/Booter SHA-256:
`68063be99250df9313b2094a6ba6927f58bbdad18bdee6b7402da5c5c9a46254` /
`a89b87285426159529dea7637e5c8ba4931cf03d0a9645b9ca0f8d1d600c4984`.
Candidate:
`2c572eba6b2bbd79da58fdc5f23d572a1e6a00f76becb39540a1555c3bdc5bdb` /
`c82be2a59b3158674c75666728427e340f283981af198b62438facf7f7764276`.
Alpha shrinks from1,302,736 to1,302,520 ELF bytes. The sole owned image is used
with snapshot writes; user images and USB devices are not opened. The injector
checks both variants' embedded Alpha, exact Booter and unchanged Kernel/Alter.

## Ordinary application comparison

Four uninstrumented4-CPU/4-GiB x86 TCG snapshot VMs run old/new/new/old,
three stock Surf launches per VM. No build/test, profiler or second VM overlaps
the elapsed cohort. All12 local HTTP/JavaScript, title, HTTPS, EWMH response
and browser-parent-wait gates pass. Packages, scripts, Xorg, Alter, Kernel and
archive are identical. Both variants' Alpha/Booter bytes are checked before
boot, not inferred from a path or timestamp.

| Median | Previous normal | Compact rollback/count |
| --- | ---: | ---: |
| Window | 6370.020 ms | 6289.290 ms |
| First ping since launch | 6951.917 ms | 6875.398 ms |
| Document | 11903.027 ms | 11360.498 ms |
| HTTPS | 1694.510 ms | 1731.949 ms |
| Loaded event-loop RTT | 4.703 ms | 4.204 ms |

Window/document medians are lower by about1.3%/4.6%, but these are small,
mixed elapsed observations, not proof of a general speedup. Initial response
RTT median/max is498.020/606.485 ms versus578.343/1114.441 ms: worse in the
candidate, including both cold document observations. Loaded RTT maximum is
10.830/10.567 ms; post-HTTPS RTT median/max is90.848/273.326 ms versus
48.654/93.966 ms. HTTPS itself is slower at the median. All samples, including
the old4.678-second HTTPS outlier, remain in
`protect-compact-surf-analysis.json` and the four raw logs. Six launches per
variant come from only two independent VMs. No claim of real-hardware input
latency, complete painted-window performance or commercial-OS parity follows.
The definite storage/count-work reductions do not complete the full goal.

The confirmation reverses the order to new/old/old/new, with the same normal
inputs and three launches per VM. All twelve gates pass again. No samples from
the first sequence are silently replaced or dropped.

| Median | Confirm previous | Confirm candidate |
| --- | ---: | ---: |
| Window | 6489.548 ms | 6437.273 ms |
| First ping since launch | 7165.103 ms | 7025.920 ms |
| Document | 12645.586 ms | 11910.438 ms |
| HTTPS | 1824.559 ms | 1752.424 ms |
| Loaded event-loop RTT | 4.872 ms | 4.342 ms |

Document/loaded-RTT medians are lower in both orders; startup-window changes
remain small (about1.3%/0.8%). Confirmation initial RTT median/max is
559.187/666.476 ms versus569.427/725.608 ms: still worse. Loaded maximum is
worse10.702 ->16.756 ms. Post-HTTPS RTT median/max is58.441/116.039 ms versus
51.046/112.616 ms. Raw confirmation samples remain in
`protect-compact-confirm-surf-analysis.json` and its four logs. The acceptance
is for smaller rollback storage and cheaper capacity counting, accompanied
by repeated document/loaded-response observations, not a universal latency
guarantee. There are only four independent VMs per variant across both orders.

The real guest separately passes the six source/peer/wait/streamed-ELF/mmap/
cancellation fixtures and the file-mapping fixture. Stock Surf passes all
seven input/title/pixel stages, with its normal indicators enabled; the
independent final framebuffer shows the purple navigation marker. Those
observer elapsed fields are functional intervals, not additional product
timings. Every producer completed and was collected, and original sessions
were restored with exact readback. The functional framebuffer remains in
`/private/tmp/nsp-g85geidl/clang-finished.png`.

## Refreshed execution capture and cleanup

The accepted-source capture is `protect-compact-fullphase.log`, with raw
serial/guest/request/boundary evidence in `/private/tmp/nsp-8e09mgkk/`.
Both boundaries have stop, paused, plugin and resume acknowledgements. The
complete/valid table uses763,513 of1,048,576 entries, drops no translations
and exports all563,320 populated rows. Both exact-ELF whole-TB-fingerprint
symbolizers complete after the VM producer, sequentially to avoid overlapping
their host memory demand. All producers/readers are collected before verified
compression. The table is retained as `protect-compact-fullphase.tsv.gz`,
compared byte-for-byte against the original before removing that duplicate.

Ownership-node insertion/lookup, remaining backed-protection snapshot traversal,
PID/VM lookup and Frame conversion remain prominent in Alpha. Alter still
shows readiness/FD/UNIX queries and clock/event work. These TB-entry and
translated-slot diagnostic weights are not CPU time or retired instructions;
different activity or totals are not treated as an elapsed speed ratio. This
scope ends at browser-parent wait, not full WebKit descendant teardown. The
full optimization goal remains active, including real-hardware responsiveness.

`protect-compact-retired.json` records two superseded binaries and twelve
identical firmware copies,10,929,656 logical bytes removed. Current/previous
accepted pairs, normal Alter, the sole owned image, a firmware representative
and all logs/source evidence remain. Historical saved-ELF runners need a
rebuild. Logical file sizes do not establish recovered APFS physical space.
