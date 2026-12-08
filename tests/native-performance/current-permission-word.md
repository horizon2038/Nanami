# Keep the current packed permission word directly accessible

The preceding exact-Alpha TCG startup capture identifies repeated permission
updates among the largest matched userland functions. The observer drops
translations when its table fills; its weights locate work, not CPU time or
complete instruction counts. No Kernel or ABI change is involved here.

`PagePermissions` already packs revoked R/W/X bits for 64 pages into three
bitplanes, with separate scalar exceptions. Sequential mapping still searched
the same BTree word for each point update and its immediate observation.
It now keeps one promoted word's current planes directly in the object.
This adds 32 fixed bytes per VM, not another per-page allocation or index.

The current word is authoritative logical state, not a cached access decision.
Its existing BTree key remains present, but its payload can lag. Point and
range readers always substitute the current planes. Moving to another promoted
word writes through the old existing key without allocating; absent words do
not evict it. Promotion, complete-word replacement and removal maintain this
invariant. No BTree pointer survives mutation, and no interior mutability is
introduced. Sparse promotion thresholds and exceptional rights stay unchanged.

Public permission updates remain synchronous, including deferred-pending and
readonly-backing maintenance. Current Frames, uncertain mappings, device
provenance, mapping acknowledgements, COW and peer-retirement checks are not
skipped or deferred. `NANAMI_HOT_PERMISSION_WORD=0` restores direct packed-word
tree access for comparison; it is not a guest interface or runtime policy.

## Correctness and mechanism checks

The release host suites pass 782 tests on x86_64/Rosetta and 757 on AArch64,
with 11 opt-in tests ignored on each. Targets are `alpha-copy-window`,
`alpha-private-pages`, `alpha-shared-zero`, `core-process`, `physical-memory`
and `vm-index`. Both native Alpha architectures cross-build successfully.
The disabled control also passes all 677 tests in `alpha-private-pages`,
`core-process` and `vm-index` (11 ignored).

Three new tests exercise current-word reads before any observer flush,
eviction, bulk replacement/removal, unaligned and exceptional keys, default
rights, maximum keys and 4,000 mixed updates against an independent BTreeMap.
They check point, ordered range, permitted-access, exact-rights and immutable
range queries. One explicitly verifies that the tree payload differs from
the authoritative planes, so it actually exercises the writeback state.

An isolated new/disabled/disabled/new host microbenchmark uses frozen binaries,
524,288 set/get pairs per case, and identical checksums. It makes no guest IPC,
allocates no guest payload, and is not a browser or hardware latency result.

| Access pattern | Direct tree median, ms | Current word median, ms |
| --- | ---: | ---: |
| Sequential, 1 word |4.3232285|3.5473755|
| Sequential, 256 words |11.4077500|3.7212290|
| Alternating, 2 words |4.9916880|5.2730415|
| Alternating, 256 words |11.8638960|12.5042920|

Sequential metadata updates improve; alternating words regress by about 5.6%
and 5.4%. Those negative cases are retained, not described as wins. Raw logs,
normal Alpha ELF and owned runners use
`out/vm-peers-8t4X3i/permission-word-*`.

## Stock Surf comparison

The previous committed normal Alpha and the new normal build run in
old/new/new/old order, three stock Surf launches per four-CPU/4-GiB x86_64 TCG
snapshot VM. Kernel, Alter ELF, services, guest packages and configuration are
identical. Injected Booter and Alter bytes are read back and hashed between
terminal producers. No build/test, second VM or profiler overlaps normal
timing. All 12 launches pass window discovery, HTTP/JavaScript callback/title,
HTTPS, EWMH responses and cleanup. Six startup samples per variant come from
two VMs, not six independent boots; each variant has 60 loaded replies.

| Elapsed median, ms | Previous normal | Current word |
| --- | ---: | ---: |
| Window visible |5580.8595|5488.3295|
| First event-loop reply since launch |6121.0515|6034.9995|
| Document/JavaScript title |10793.1630|10719.8465|
| HTTPS title/navigation |1508.2245|1555.7890|
| Initial event-loop RTT |439.8430|498.8190|
| Loaded event-loop RTT |3.8055|3.6310|
| Post-HTTPS event-loop RTT |33.1575|25.8420|

The window difference is about 1.66%, document/title about 0.68%. This small
trial does not establish a substantial browser startup improvement. HTTPS
title/navigation and initial response medians are worse. Loaded maxima are
6.875 /6.823 ms; post-HTTPS maxima are 120.195 /61.569 ms. A post-title reply is
not steady-state rendering or input/paint latency. The practical-hardware and
commercial-OS performance goal remains unproven.

All window samples in producer order, ms:

- Previous: 7653.732 /5532.885 /5196.723 /7718.949 /5628.834 /5279.057.
- Current: 7384.734 /5512.686 /5154.843 /7403.055 /5463.973 /5188.356.

Normal Alpha SHA256:
`9e9bdadf943d7b6b72eb57248fa46c993508bb672d1939d12682b90b32de5d0a`.
Its Booter:
`a2a809e2ff9269cb0a924dbe2df6ec8d20fcb8ab802bca1e493d539242c7b7e5`.
Previous normal Alpha/Booter:
`138e0f7ac931cd6058a1107af726b4c29cdeb2047e30cb045bb3784dc058ab4c` /
`d66f8ce221e9ad88ba0df5ec9fed5c905c12b73a241cd7cbc8be2cace2bc3ad2`.
Unchanged Alter/Kernel:
`421f346d56d9a1fb75228a94a3eadb187169f61fca595a6f1ec0f15e335ed33e` /
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.
Raw normal logs and analysis are `permission-word-surf-{baseline,candidate}-{a,b}.log`,
`permission-word-surf-comparison.log` and `permission-word-surf-analysis.json`.

The candidate also passes all six native source-cohort, live-source-peer,
small-wait, streamed-ELF, mmap-cohort and cancellation/reap fixtures in a
separate snapshot VM (`permission-word-six-fixture.log`). Private-write
isolation and ownership cleanup remain checked, not just successful startup.

After normal timing, a separate diagnostic VM captures the new normal Alpha
with the preceding TCG observer protocol. Its HTTP/JS/title/HTTPS/EWMH guards
pass, and the normal Alter and three-launch session are restored and hashed
after producer completion. Full-TB-fingerprint attribution against the exact
Alpha matches 269 rows and excludes 22 mismatches. The translation table again
saturates, dropping 496,687 phase translations. `PagePermissions::set` is no
longer the leading matched function; readonly-backing maintenance now leads.
This confirms the changed path, not complete CPU/instruction accounting or a
hardware speedup. Raw profile, acknowledged phase boundaries, serial and
attribution are retained as `permission-word-after-tcg*`.

Once all associated producers terminate and are collected, the temporary host
target, unused disabled Alpha/host benchmark executables and duplicate media
readbacks are retired with sizes and SHA256s in `permission-word-retired.txt`.
Current/previous normal artifacts, recovery evidence and the sole owned image
are retained. No user image, USB filesystem or guest data is removed.
