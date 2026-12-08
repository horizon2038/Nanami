# Retire confirmed-absent shared metadata by word

Alpha's shared-mapping teardown previously repeated presence, permission and
tree-removal queries for every page, even for opaque immutable sources and
deferred aliases with no PTEs. It now retires complete aligned 64-page words
directly when the existing Frame, current permission and deferred bitmaps prove
the same absence predicate as `frame_may_be_present`. No index, capacity, cache,
allocation, mapping call or Kernel change is added.

Uncertain mappings, device pages, aligned exceptional permissions, contradictory
sparse records and incomplete words retain scalar teardown. Unaligned legacy
metadata survives. The permission query honors an unflushed promoted word;
removing another word cannot discard that current state. Only the successful
reverse-order suffix advances. A failed scalar UNMAP retains the prefix, its
uncertainty and all physical references for retry. Capability and RAM-reference
cleanup still follows the ordinary path after mapping retirement.

## Checks and local work comparison

Release suites on AArch64 and x86_64/Rosetta pass respectively 762 and 787 tests,
with 11 existing opt-in tests ignored per architecture. These include VM-index
(76), core-process/shared-memory lifecycle (400), private pages (206), copy
windows (24), shared zero (4) and physical memory (52/77). New tests compare
exact scalar metadata state, denied allocation, zero point queries, fallback
without edits, unrelated hot permissions, partial words and failed UNMAP/retry.
Both Alpha targets and the x86 Booter build. The real guest file-mapping fixture
also passes, including fork/COW, threads, signals and demand-backed memory.

The standalone benchmark compiles production `VmSpace` without `cfg(test)`:

```sh
rustc --edition=2021 -C opt-level=3 tests/native-performance/absent-frame-word-bench.rs \
  -o /tmp/absent-frame-word-bench
/tmp/absent-frame-word-bench
```

Four interleaved samples per variant measure initialized metadata teardown only.
At 1024 pages the scalar/word medians are 55.146/3.980 microseconds on AArch64
and 30.917/3.355 on x86_64/Rosetta; at 16384 pages, 693.104/48.625 and
885.563/62.626 respectively. All samples, including the scalar ARM outlier,
are retained. AddressSanitizer also passes this standalone fixture. These are
not guest, IPC, TLB, physical-reference cleanup or whole-application ratios.

## Ordinary browser comparison

Four isolated, uninstrumented 4-CPU/4-GiB x86 TCG snapshot VMs run old/new/new/old,
three stock Surf launches each. All twelve HTTP/JavaScript/title/HTTPS,
EWMH-ping and browser-parent termination/wait checks pass. The same normal
Alter, session script, Xorg settings, archive and Kernel are used throughout;
only the EFI Booter embedding Alpha changes, with exact readback before boot.

| Median | Baseline | Candidate |
| --- | ---: | ---: |
| Window | 5432.764 ms | 5477.911 ms |
| First ping | 5967.612 ms | 6002.172 ms |
| Document | 10684.227 ms | 10508.175 ms |
| HTTPS | 1509.905 ms | 1531.439 ms |
| Loaded event-loop RTT, 60 samples each | 4.011 ms | 3.907 ms |

Window and HTTPS medians are slightly worse; document is about 1.6% lower.
Loaded RTT maxima are 9.689/16.357 ms. This small, noisy cohort demonstrates
neither a substantial browser gain nor practical real-hardware performance.
Initial and HTTPS-phase ping distributions remain in the raw JSON; they are
not a general input/paint latency claim.

A separate pre-change `syscall-scope` capture ranks mmap highest among counted
personality handlers (2457 calls); this guided investigation rather than
serving as a before/after timer. Its local-counter identity/rate is unverified,
and handler spans include RPC descheduling and omit fault/post-dispatch work.
It is not CPU accounting, calibrated CPU time or complete launch attribution.

Baseline Alpha/Booter SHA-256: `f4ef37df11c58ad3d391ccdc3d8ca005531572e152293191418ee5ea3bf02e81` /
`88b46ff1b89041982fa3ff748454920376ed4b096f2221391c7850dd217999c3`.
Candidate: `9d142553cff72d6670308e5c30f98d6e6d1a62c19b8063c2a03fe32ff45c06fd` /
`79bc5db63c2ad7dcd124c671f49ba30a126772d1eff290e6ad543040d254279e`.
Normal Alter remains `c475900694d418dc04c5ae18161f43c9667847dd91bf623de49dd528ce3d3c01`.

Evidence is under `out/vm-peers-8t4X3i/absent-word-*` and `elapsed-startup-*`.
The scope packet remains in `/private/tmp/nsp-rbszjtw1/scope.bin`. Producers
are terminal and collected. The single owned image retains the normal candidate;
no user image or USB is opened. Raw logs and current/previous normal inputs
remain; obsolete generated diagnostics are recorded in `absent-word-retired.txt`.
