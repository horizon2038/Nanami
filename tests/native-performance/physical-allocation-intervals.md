# Index interior physical-allocation releases

The preceding normal-Alpha TCG capture identifies `free_physical` as its largest
fingerprint-matched Alpha function. Inspecting the hot instruction at0x56980
in the exact `640ca016...` ELF locates the24-byte allocation-record scan in
the inlined physical allocator, not the buddy free lists or delegation check.
The existing hash index finds only an allocation's exact first PFN. Returning
one page from the interior of an older extent misses that index and searches
the whole allocation vector, repeatedly passing unrelated long-lived records.
The raw capture and attribution remain `page-ranges-after-tcg*` under
`out/vm-peers-8t4X3i/`. Translation-table saturation makes those diagnostic
weights incomplete; they are not CPU-time or retired-instruction accounting.

## Structure and invariants

Reuse the existing bucket allocation and each record's existing32-bit intrusive
link. A record is indexed once, by the smallest binary address prefix covering
its complete PFN interval. XOR of its first and last PFNs determines the prefix
width. A query probes the currently populated widths, then checks actual
record bounds and reserved state. Prefix/hash equality alone never permits
release. A64-bit allocator has at most65 widths, including a full-width prefix
which safely shifts to zero. No per-page index, per-interval tree node or new
payload copy is introduced. Allocation records remain24 bytes.

Fixed-width counters and a mask track populated prefix sizes. The allocator
still tries its newest vector record first, then the lowest-index exact-base
match, then the lowest-index containing match. This preserves duplicate,
overlap, device/normal-pool and swap-remove selection semantics. Record removal,
partial splitting, moved-vector entries and table growth update the same links
and width counts. The original reservation, range/alignment checks, ownership
gates and buddy coalescing remain unchanged.

A complete index can also prove absence without scanning. Malformed/unencodable
records disable that proof; an unavailable optional index retains the previous
fallback. Initial index allocation failure does not reject a valid allocation.
Growth failure keeps existing chains and indexes new records in the old table.
A successful later growth rebuilds all live records. The existing256-KiB bucket
budget and optional link encoding do not limit guest memory or allocation
counts. `NANAMI_INTERVAL_ALLOCATIONS=0` selects the prior exact-base strategy.
Only Nanami userland Alpha changes; Kernel, ABI crates and the Alter ELF do not.

## Validation

Release host suites pass713 tests on x86_64/Rosetta and688 on AArch64, with
seven opt-in tests ignored on each architecture. Targets are
`physical-allocation-index`, `physical-allocator`, `physical-memory`,
`core-process` and `alpha-private-pages`. The disabled control passes all37
allocator/index tests. Independent selection oracles exercise every address
width, holes, exact/containing priority, overlaps and reserved duplicates.
A12,000-operation partial-release/reallocation workload checks the indexed
choice against the original vector-selection order. Existing page-model,
pool-order, allocation-failure, collision, growth/rebuild, bounded-index and
sharing/retirement matrices continue to pass.

The physical-memory harness needed the production `VmTracker` trait's existing
ordinary-RAM `frame_mapping_allowed` default. Updating that mock only restores
the real trait API; no production mapping permission check is relaxed. Initial
compile failures and intermediate logs are retained separately from final
passing `interval-final-host-{x86,arm}.log` results. Alpha cross-builds pass on
both architectures.

The allocator/index targets also pass all37 tests in an x86_64 Debug build
(three opt-in cases ignored), including overflow-sensitive boundary cases.

The opt-in query benchmark uses frozen same-source disabled/enabled host
executables in old/new/new/old order. Each batch makes20,000 interior lookup
queries, with no native IPC, capability operation, RAM payload or release.
Its disjoint synthetic65–96-page extents share one prefix width; it is not a
worst-case multi-width or overlapping-record workload. Checksums agree in
every run. No build, test or VM overlaps the host measurement.

| Live extents | Disabled median, ms | Enabled median, ms |
| --- | ---: | ---: |
|1,024|6.5748960|0.3838335|
|8,192|49.3177085|0.7250415|
|32,768|195.2779795|0.7266250|

These are metadata lookup measurements, not browser or hardware speedups.
Raw evidence, frozen userland artifacts and owned VM runners are
`out/vm-peers-8t4X3i/interval-*`.

The normal snapshot guest passes all six source-cohort, live-source-peer,
small-wait, streamed-ELF, mmap-cohort and cancellation/reap fixtures. These
exercise private-write isolation and ownership recovery during concurrency,
not merely successful lookup results (`interval-six-fixture.log`, status0).

## Stock Surf comparison

Compare the preceding committed normal Alpha against the new normal build,
not against the optional disabled strategy's additional bookkeeping. All other
services, Kernel, Alter ELF, guest packages and configuration are identical.
Four four-CPU/4-GiB x86_64 TCG snapshot VMs run old/new/new/old, with three stock
Surf launches each. Injected userland Booter/Alter bytes are read back and
hashed between terminal producers. No host build/test, second VM or VM
profiler overlaps normal timing. All12 launches pass window discovery,
HTTP/JavaScript callback/title, HTTPS, EWMH responses and cleanup. Every cold
sample and outlier is retained. Six startup observations per variant come
from two VMs, not six independent boots; each variant has60 loaded replies.

| Elapsed median, ms | Previous normal | Interval index |
| --- | ---: | ---: |
| Window visible |5553.3965|5489.5915|
| First event-loop reply since launch |6116.7445|6019.1765|
| Document/JavaScript title |10857.4240|10786.3220|
| HTTPS title/navigation |1457.3340|1528.2845|
| Initial event-loop RTT |423.6900|455.0315|
| Loaded event-loop RTT |3.8370|3.9200|
| Post-HTTPS event-loop RTT |61.8540|13.7020|

The roughly1.15% window and0.65% document differences do not establish a
substantial whole-browser startup improvement. HTTPS title/navigation and
initial/loaded response medians are worse. Post-HTTPS median improves, but its
worst RTT is worse (68.946 /105.290ms). Loaded maxima are6.778 /7.517ms.
One post-title reply per navigation is not steady-state rendering or input/
paint latency. No universal responsiveness or real-hardware/commercial-OS
performance claim follows from this small trial.

Window samples in producer order, ms:

- Previous:7774.266 /5519.807 /5302.277 /7570.728 /5586.986 /5195.530.
- Interval:7461.428 /5523.645 /5216.259 /7538.466 /5455.538 /5147.345.

Normal Alpha SHA256:
`138e0f7ac931cd6058a1107af726b4c29cdeb2047e30cb045bb3784dc058ab4c`.
Its Booter:
`d66f8ce221e9ad88ba0df5ec9fed5c905c12b73a241cd7cbc8be2cace2bc3ad2`.
Previous normal Alpha/Booter:
`640ca0163018c1db62f63121f2f881681327ad8f7108efcf90182db2ab77c9cd` /
`fc67cf3e1a77ea2b893c9b661557e50a20f8138b4e5026203be6de0f8f07a5d8`.
The same-source disabled Alpha cross-built as a strategy check is
`e0478baa8e4ddc6c0df30950d20af836e66033ca330f9a6b4078179a671a676a`;
the host benchmark uses that strategy, not this guest ELF. It is not the
normal-browser baseline. Unchanged Alter/Kernel are
`421f346d56d9a1fb75228a94a3eadb187169f61fca595a6f1ec0f15e335ed33e` /
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.
Raw normal logs and analysis are `interval-surf-{baseline,candidate}-{a,b}.log`,
`interval-surf-abba.log` and `interval-surf-analysis.json`.

After normal timing, a separate diagnostic VM runs the new normal Alpha with
the preceding TCG observer protocol. HTTP/JS/title/HTTPS/EWMH guards all pass.
Exact-ELF full-TB attribution matches279 rows and excludes22 mismatches; the
translation table again saturates, dropping500,120 phase translations. The
old allocation-record scan is no longer among the matched hot rows, and the
new prefix-query function is observed. Permission and Frame bookkeeping now
lead the matched Alpha list. This confirms the changed path, not complete CPU
accounting, a whole-instruction reduction percentage or a hardware speedup.
Raw profile, boundary acknowledgements, serial and attribution are retained
as `interval-after-tcg*`; diagnostic elapsed times are excluded above.
