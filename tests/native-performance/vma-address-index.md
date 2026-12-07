# Optional Alter VMA address index

The authoritative VMA vector retains its existing insertion and first-match
order. A separate, cache-dense vector of `(base, original slot)` keys accelerates
address and next-range queries once a table reaches 128 entries. The index is
usable only when all entries have valid, nonzero, nonoverlapping ranges. Legacy
overlaps and overflow/error ordering keep the old scanner. Removing the bad
entry can restore indexed operation without rebuilding the whole table.

Coverage starts with one binary search, then visits adjacent address keys;
it does not repeat a search or allocate an elimination bitmap for each range.
Logical mutations maintain the index before publishing a changed table.
CLONE_VM peers share the header, whereas ordinary fork copies independent
metadata. No caller retains an address ordinal across table mutation.

The index is optional metadata, not a new mapping limit. Allocation failure
falls back to legacy queries without failing an otherwise valid mapping or
fork. Small fresh tables allocate no index. Large fork adds one allocation
(four instead of three metadata allocations for the existing 512-entry test)
and copies the active keys. A key occupies two machine words; a 1,024-slot
index costs 16 KiB on the tested 64-bit targets. Removal still has vector
compaction costs; this change does not claim logarithmic mutations.

The design uses address locality and cursor traversal, also important in
Linux's [Maple Tree](https://docs.kernel.org/core-api/maple_tree.html), without
porting its concurrent B-tree into Alter's serialized event loop or sorting
legacy authoritative records. No Kernel/ABI, Alpha, Booter, cache budget,
default packages or image-size changes are involved.

## Query and compatibility checks

The host regression compares independent old scans with indexed queries
through shuffled insertion, incremental removal, stable bulk compaction,
clear/regrowth, shared headers and independent forks. It exercises duplicate
and overlapping bases, overflowing and zero-sized entries, optional allocation
failure/retry and independent copied invalid tables. A 4,096-entry coverage
walk uses one binary search and adjacent steps, with no bitmap allocation.
Point and next queries take at most 14 key comparisons in that test.

An opt-in `NANAMI_VMA_ADDRESS_DIAG=1` build runs three complete stock Surf
HTTP/JavaScript, HTTPS, ping and cleanup cycles in Debian. At its final
power-of-two checkpoint, all 131,072 reported queries against tables of at
least 128 entries used the index. Thus the disjoint-range precondition holds
in this observed workload; no legacy overlap semantics were relaxed. These
diagnostic runs are not latency measurements. The initial preliminary run is
discarded because its image-preparation session had not been explicitly
collected before VM launch; the accepted rerun starts only after preparation
termination and byte-for-byte injected-ELF verification.

The ignored Release host microbenchmark performs 100,000 varied point queries
per sample and compares the same records with an independent linear scan.
Each value below is the median of three samples, not IPC, syscall, whole-app
latency or real-hardware throughput. The test build also counts key probes.

| Entries | Legacy scan | Indexed query | Local speed ratio |
| --- | ---: | ---: | ---: |
| 128 | 6.290 ms | 2.168 ms | 2.90x |
| 1,024 | 31.851 ms | 2.284 ms | 13.95x |
| 4,096 | 122.539 ms | 2.758 ms | 44.44x |

The 32-entry control retains scanning, not an index. Reproduce the isolated
host comparison with `cargo test --manifest-path tests/native-performance/Cargo.toml
--test linux-mappings --release indexed_address_lookup_cost_against_legacy_scan
-- --ignored --nocapture --test-threads=1` using the project's pinned toolchain.

## Normal-build comparison identity

Owned APFS-cloned snapshots use identical rootfs data, four CPUs, 4 GiB, TCG,
AHCI and ordinary QEMU networking. The process and browser scopes each use
A/B/B/A order, with no simultaneous VM, host build or profiler. Each VM uses
snapshot writes; neither a user image nor a USB device is modified.

| Executable | SHA-256 |
| --- | --- |
| Kernel, unchanged | `42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887` |
| Alpha, unchanged | `32bc27a95e265cb131b8cd6269e3ab070cbd60ffb03fe3020e2698b94003a0c8` |
| Booter, unchanged | `d42ec4f510307fab536f716763716c1306a36b0bca25963f2f26a69c09e098f7` |
| Baseline Alter at `28fb87b` | `8d0bf1bd5429afc1138acb48d5a6908ec2b17f3d85e6aa1c9d344850eeb8b257` |
| Normal indexed Alter | `cd1e6b42f20a0ceb7fc39e8f4a424bf4692e2995c0bad67bf34f719dd7919a43` |

Raw producers, exact ELFs, image injection scripts, normal logs and private
temporary log-directory pointers are under `out/vma-index-Pz0t1I/`. The normal
candidate contains no enabled query diagnostic. Search-only ratios above do
not establish commercial-OS performance or adequate real-hardware latency.

## End-to-end observations

All four process VMs pass the fixed-work Debian process and inherited-FD
checks. Each table cell below is the median of six samples; fork batches
contain 16 children. These small processes do not exercise a large VMA index,
so the near-flat results are controls, not claimed process-creation gains.

| Work | Baseline | Indexed | Elapsed change |
| --- | ---: | ---: | ---: |
| 2,048 getpid calls | 103.355 ms | 102.890 ms | -0.45% |
| 16 fork/exit/waits | 112.645 ms | 115.051 ms | +2.14% |
| 16 fork/exec/waits | 292.445 ms | 294.960 ms | +0.86% |
| 24 inherited FDs, fork | 178.210 ms | 178.510 ms | +0.17% |
| 24 inherited FDs, fork/exec | 357.399 ms | 354.555 ms | -0.80% |

All four browser VMs pass three HTTP/JS callbacks, document-title checks,
HTTPS navigation, EWMH pings and child cleanup. Each startup/navigation row
has six samples per variant; the loaded ping row has ten replies per launch,
60 observations per variant, **not 60 independent VM trials**.

| Browser endpoint | Baseline median | Indexed median | Elapsed change |
| --- | ---: | ---: | ---: |
| Window mapped after launch | 10.260 s | 9.983 s | -2.71% |
| Local HTTP/JS document title | 21.935 s | 20.951 s | -4.48% |
| HTTPS document title after navigation | 2.295 s | 2.307 s | +0.52% |
| Initial window EWMH reply round trip | 1.768 s | 1.539 s | -12.94% |
| Loaded EWMH reply round trip | 6.199 ms | 7.107 ms | +14.66% |
| Post-HTTPS EWMH reply round trip | 42.503 ms | 54.096 ms | +27.28% |

The startup medians improve modestly, not by the isolated lookup ratios.
Loaded and post-HTTPS response medians do **not** improve. Loaded maxima are
801.715 / 782.189 ms, so a universal 100-ms input-readiness claim is false.
Window discovery/title/EWMH replies are not rendered-frame or input-to-paint
measurements. Session variation and external HTTPS networking remain; these
observations do not establish statistical significance or hardware parity.

Post-close free RAM is 2,839,268 / 2,831,932 KiB in the baseline VMs and
2,849,080 / 2,832,020 KiB in the candidates. This is not global/lifetime RSS or
an index-memory saving claim. The optimization is retained for bounded address
lookup work, allocation-free indexed coverage and the observed modest startup
benefit, not as a solution to all browser response stalls or fork overhead.

Final validation passes 3,143 native tests across 169 targets (21 intentionally
ignored), plus the explicitly invoked Release lookup microbenchmark. Release
cross-builds pass for x86_64 Linux, AArch64 Linux and x86_64 FreeBSD, the latter
checking the shared MappingTable implementation. The final x86_64 artifact
still matches the normal candidate hash above after validation. Kernel, Alpha
and Booter hashes remain unchanged.
