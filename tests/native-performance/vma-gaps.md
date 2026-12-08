# Indexed automatic mmap placement

Alter's automatic private reservations now reuse the existing optional VMA
address index. One binary search finds the only possible overlapping
predecessor, then the search visits conflicting successors until the first
fitting hole. A future VMA beyond the candidate interval ends the query;
unrelated earlier/later records are not scanned. Query cost is O(log n + k),
where k is the conflicting successor prefix, rather than a full-table walk.
There is no new index, payload copy, retained metadata, allocation or VMA limit.

Both file/PROT_NONE reservations and resident anonymous automatic mmap use
this path. The preferred 2-MiB-aligned attempt still falls back to ordinary
first fit when it cannot satisfy the request. Reservation history is only a
starting hint, never proof that a hole is free. MAP_FIXED remains unchanged.
`NANAMI_INDEXED_GAPS=0` retains the old search for comparison.

Fresh small tables without an index, invalid/overlapping tables, failed
optional-index allocation and unusable alignment retain the original scanner.
In particular, a malformed
entry anywhere in the table keeps its legacy error ordering, rather than
being hidden behind an indexed early success. Address ordinals never survive
a table mutation. CLONE_VM peers consult the shared current table; fork has
an independent index. Empty-table queries allocate nothing.

## Regression coverage

The production query is checked against the old unordered scanner through
shuffled insertion, removal, stable compaction, shared aliases, independent
fork copies, clear/regrowth, alignment/limit exhaustion and arithmetic
overflow. Allocation-failure injection disables only the optional index.
Before/after-table queries over 4,096 VMAs take at most 16 key/record probes
and allocate nothing; a dense conflict chain retains a bounded successor walk.

The integer-only `tests/alter-linux/vma-gaps.c` native fixture creates 512
disjoint VMAs, then interleaves readonly file and resident anonymous mmap,
checks the large allocation's alignment, and verifies every data marker
through unrelated unmap/index compaction. QEMU passes three rounds, alongside
the existing thread and readonly fork/COW/parked-peer fixtures.

Host regressions pass 3,165 tests across 171 targets (25 opt-in cases ignored).
Linux x86_64/AArch64 and shared FreeBSD x86_64 release builds pass. The Kernel,
A9N ABI, Alpha, Booter, cache budget and guest packages are unchanged. No host
build or test runs during normal timing VMs.

## Normal comparison identity

Four normal four-CPU/4-GiB x86_64 TCG/AHCI snapshot VMs run A/B/B/A, three
stock Surf launches each. Only Alter differs. HTTP/JavaScript callback/title,
HTTPS, EWMH and child cleanup are checked. Original user images and USB
devices are not used or changed. The three existing owned verification images
are reused, not multiplied for each iteration.

| Executable | SHA-256 |
| --- | --- |
| Unchanged Kernel, extracted from both images | `42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887` |
| Same Booter/Alpha embedding, extracted from both images | `b2dbf6c22e841df40fa006302b41ad8a76d10372c5561486e5bb3aea29ab7fe6` |
| Baseline Alter | `32e708db768b71906410719d153c816cd2b9950e7b09e837635b5f8d3cda19bb` |
| Indexed-gap Alter | `46b8f795ebd628d1e024bd984a88f6387a4625032167bc84cff1e2fb9a8ba452` |

All twelve launches pass. Each row below uses six launches per build, except
loaded EWMH replies (60 samples per build, not 60 independent VM trials).

| Median | Baseline | Indexed gap |
| --- | ---: | ---: |
| Window | 12.1130975 s | 11.339997 s |
| First reply since launch | 14.657092 s | 13.073092 s |
| Local document / JavaScript title | 25.1503515 s | 23.362987 s |
| HTTPS navigation | 2.582546 s | 2.8415095 s |
| Initial window reply round trip | 1.6157415 s | 1.9094325 s |
| Loaded reply round trip | 5.049 ms | 3.9705 ms |
| Post-HTTPS reply round trip | 114.792 ms | 143.5325 ms |

Window observations, in run order:

- Baseline: 11.326846 / 11.749296 / 10.950520 / 52.872144 / 12.476899 / 13.778685 s.
- Indexed gap: 10.213163 / 11.512747 / 11.167247 / 12.344814 / 33.026311 / 10.553797 s.

Document observations, in run order:

- Baseline: 23.718466 / 24.107516 / 24.995553 / 64.213697 / 30.806513 / 25.305150 s.
- Indexed gap: 39.307730 / 22.662399 / 21.813496 / 23.607039 / 48.968881 / 23.118935 s.

The startup/document medians improve 6.38%/7.11%, but both variants have large
outliers, retained above rather than excluded. Loaded-reply maxima are
3,240.833 / 863.383 ms; second-scale stalls are not solved. The initial
window-reply and post-HTTPS medians regress. These observations do not prove
statistical significance, practical hardware latency or commercial-OS parity.
The change is retained for bounded lookup work without extra metadata/copies,
not described as a general cure for browser stalls.

## Isolated host query cost

After all comparison VMs and host builds/tests terminate, an explicit Release
test runs 100,000 varied hole queries in legacy/indexed/indexed/legacy order.
The table is identical for both paths; each cell is the median of two runs.
The test build counts indexed key probes, while the legacy scan is uncounted.
This measures only bookkeeping, not MAP operations, IPC, startup or hardware.

| VMAs | Legacy | Indexed |
| --- | ---: | ---: |
| 128 | 14.9554 ms | 1.7512 ms |
| 1,024 | 107.6441 ms | 2.3400 ms |
| 4,096 | 447.9100 ms | 2.6856 ms |

Reproduce with `cargo test --manifest-path tests/native-performance/Cargo.toml
--release --test linux-mappings indexed_reservation_search_cost -- --ignored
--nocapture --test-threads=1` under the pinned toolchain. The earlier
`gap-micro.log` pilot overlapped a host regression suite; use the isolated
`gap-micro-final.log`, not that pilot, for the numbers above.

Raw producers, preparation scripts and frozen ELFs are under
`out/vm-peers-8t4X3i/`, prefixed `gap-`. These trials replace that directory's
owned image contents after the older VM-membership comparison; its frozen
ELFs/logs still identify the older measurements. Superseded images and
regenerable build caches are disposable; USB recovery metadata is not.
