# Initial ELF mappings from the loader's working set

The dynamic loader commonly maps a whole DSO R, then remaps its LOAD segments.
Previously deferred snapshots required at least 256 KiB and eagerly installed
at least 64 KiB, even when the ELF headers and complete leading R-only LOAD
needed much less. Small uncached DSOs also bypassed the existing deferred
constructor altogether. This duplicated initial PTE work before segment remaps.

The prefix now comes from page-rounded program headers (at least one page) and
the complete leading R-only LOAD. Files of at least two pages can qualify;
cache retention/admission and source ownership budgets do not change. Uncached
whole-file reads use the same prefix through the existing constructor, without
introducing a source object or growing the cache. Initial RX/writable mappings,
offset/short reads and non-ELFs retain their previous paths. The comparison
control `NANAMI_EXACT_ELF_PREFIX=0` restores the previous admission/prefix policy.

This changes initial PTE publication, **not backing initialization**: the complete
file payload is still initialized, EOF padding is zero, and every page remains
independently owned. Subsequent accesses use the ordinary checked snapshot fault
path; RX segment remaps still request real executable mappings. Program-header
overflow/bounds, the existing 64-KiB header-table bound, all LOAD file bounds,
immutable-source admission, permissions, COW, stop/ACK, uncertainty and cleanup
remain enforced. Other mmap users may fault when reading the deferred suffix;
there is no claim that this policy improves every read pattern.

Kernel, Alpha, Booter, ABI crates, image size, standard packages, cache capacity
and payload-copy count are unchanged. No new persistent field, allocation cap,
CPU accounting or fixed waiting interval is introduced.

## Diagnostic basis

Two separate three-Surf diagnostic runs classify mmap work, then add nested
file stages. Both pass HTTP/JS/title/HTTPS and event-loop checks. Classification
records 5,732 small R-file calls / 4,644,022,000 ticks, 295 large R-file calls /
2,256,488,000, 2,722 writable-file calls / 2,139,965,000 and 2,721 executable-file
calls / 1,410,938,000. Anonymous COW/small/reservation classes account for
378,993,000 / 355,676,000 / 14,213,000 ticks respectively.

The separate nested run records file-alias 1,969 / 4,181,593,000 ticks,
file-remap 11,470 / 1,966,237,000, file-initialize 3,059 / 1,676,611,000,
file-source 5,028 / 1,213,082,000 and file-stat 11,525 / 259,504,000. Available
readonly grants already bypass POSIX for fstat; stat is not the dominant cost.
These are **inclusive raw local-counter units**, including IPC/descheduling,
not calibrated seconds or CPU accounting. Do not sum nested stages with their
parents or combine the two runs as one sample. Cross-CPU counter synchronization
is not established. Instrumentation was removed before every normal comparison.

Raw `mmap-classes*`, `mmap-stages*` files and `mmap-stages.patch` remain in
`out/vm-peers-8t4X3i/`. Diagnostic ELF hashes were
`0f44ad61989869632b7fcb02defb0f5b9b5ae32a324c34838ae5c34af0cfe846` and
`6a6a874f35cf9308fc65ac764ee50e224a4dce977a22c8ea331709355aef41b9`.

## Correctness and native fixed work

Serial x86_64/Rosetta host runs pass 210 cases, with three existing ignored,
across alter-image-cache, linux-deferred-mmap, linux-file-remap,
linux-file-snapshot and linux-private-memory. The compile-time opt-out also
passes 210/three ignored; AArch64 passes 178/three ignored. Tests cover small
file eligibility, page-rounded/cross-page headers, large leading R LOADs,
malformed/overflowing metadata, exact single constructor requests, complete
payload initialization, no cache growth, current remap identity/generation,
failure prefixes and existing COW/peer barriers.

An additional focused alpha-private-pages test on each host architecture runs the production constructor
with mocked Kernel effects over 2/3/8/16/32/65 initialized pages. It verifies
one-page, previous-floor and full eager prefixes, exact target PTE counts,
logical/hardware rights, deferred absence, complete bytes/zero padding,
per-page ownership and release. This is one test (190 filtered), not a claim
that the complete Alpha suite ran or that the Kernel was modified.

`tests/alter-linux/small-file-elf.c` is an optional static integer-only fixture,
not a default package. Six minimal ET_DYN files range from 8 KiB to 262,161
bytes. Alternate trials either remap RX before fork invalidates the reuse
proof or fork with a cold tail first. They execute an actual RX instruction
sequence, read after close/unlink, check EOF padding and private writes across
fork, then release everything. The standalone normal candidate passes all six.
It is a constructed ELF/mmap test, not dlopen; stock Debian Surf below separately
exercises the unmodified real dynamic loader and applications.

Build without host configuration or an interpreter:

```sh
clang --no-default-config --target=x86_64-unknown-linux-gnu -O2 \
  -ffreestanding -fno-stack-protector -fno-pic -mno-red-zone \
  -mno-sse -mno-sse2 -mno-mmx -nostdlib -static -no-pie -fuse-ld=lld \
  -Wl,-e,_start,--image-base=0x400000 -o /tmp/nanami-small-file-elf \
  tests/alter-linux/small-file-elf.c tests/alter-linux/signals-x86_64.S
```

Functional fixture SHA-256:
`88c569473c0536b6c5909995caf4916de5743997fa0c22a98aae1e262231f02b`.
Adding `-DSMALL_ELF_MAP_BENCH` produces the measured fixed-work fixture:
`b8b74cdba078e47f86123f65fd7afacc7f5a93593c47be61f8ddd0be03064c0f`.
It times 24 complete initial-R / fixed-RX / execute / unmap cycles per file,
excluding file creation and the later fork/COW checks. Those checks still run.

Two independent normal four-VM sequences run ABBA then BAAB in the same owned
4-CPU/4-GiB x86_64 TCG snapshot image. No profiler, host build/test or second VM
overlaps either comparison. All eight producers pass all six sizes and the
functional checks. Guest monotonic times are elapsed latency, not CPU time.

| File bytes; 24 cycles, median ms | First control | First candidate | Confirm control | Confirm candidate |
| --- | ---: | ---: | ---: | ---: |
| 8,192 | 16.0305 | 16.3740 | 16.8580 | 15.7990 |
| 12,288 | 17.0135 | 15.3330 | 16.8595 | 17.2130 |
| 32,768 | 15.7795 | 16.8830 | 17.0735 | 15.6240 |
| 65,536 | 17.5120 | 17.3450 | 17.3220 | 17.7350 |
| 131,072 | 20.7690 | 17.8530 | 19.3755 | 18.4370 |
| 262,161 | 23.9035 | 21.9515 | 23.7680 | 22.9375 |

Each median has only two VM observations. The 128-KiB phase is 14.04% / 4.84%
shorter and the largest phase 8.17% / 3.49% shorter. Smaller phases are mixed:
for example 32 KiB is 6.99% longer in the first sequence but 8.49% shorter in
the confirmation. Do not turn the favorable rows into an OS-wide multiplier or
claim a universal small-file win. `small-file-elf-bench-*` and
`small-file-elf-bench-confirm-*` logs retain every observation.

## Normal stock Surf

A separate normal ABBA sequence launches unmodified Surf three times per VM.
All twelve pass local HTTP, JavaScript acknowledgement/title, real HTTPS,
EWMH replies and child cleanup. Six observations per variant and 60 loaded
pings per variant include all cold starts/outliers. There are no overlapping
builds, tests, profilers or VMs.

| Median, ms | Control | Candidate |
| --- | ---: | ---: |
| Window | 6370.4000 | 6322.2045 |
| Document/title from launch | 12899.9960 | 12785.4265 |
| First ping from launch | 7256.4165 | 7197.1625 |
| Initial ping RTT | 920.3850 | 978.4220 |
| HTTPS navigation | 2067.7130 | 2084.1910 |
| Loaded ping RTT | 4.3535 | 3.9700 |

The window median is only 0.76% shorter; initial ping and HTTPS are longer.
Loaded ping median is 8.81% shorter but maxima remain 184.191 / 186.596 ms.
These observations do **not** establish substantially faster browser startup,
paint/input latency, commercial-OS parity or real-hardware usability.
`exact-elf-working-set-surf-*` preserves all raw results.

A preceding cached-only prototype (uncached files still required 256 KiB)
also ran normal ABBA, twelve successful stock launches. Its window median was
6332.7545 -> 6221.6195 ms, document 12864.8955 -> 12833.9160, first ping from
launch 7250.2660 -> 7081.7845, initial RTT 952.4455 -> 897.6635, HTTPS
1994.5020 -> 2092.4295 and loaded RTT 4.5715 -> 4.3225 (max 95.903 / 104.877).
The 23,146.672-ms control document outlier remains. This different executable
is not pooled with the final results. Its hash was
`080ea989f645f4407674700d8e973ff7a60d6882cd9a3571f212cc08715a2506`;
raw `exact-elf-prefix-surf-*` files preserve that superseded trial.

Frozen normal control:
`95678fe561d1ecf817db5d3406f16e7454f41d580c6df3f298cebbcdceebc3e3`.
Frozen normal candidate:
`3e53da95436a1f3427f7dac61e4e8fae11d07d2aced2466872e88542cebbedad`.
The first prototype build used unsupported const string matching; the first
host invocation also accidentally marked a usize-returning helper as a test.
Both compile failures remain logged separately; neither ran a measured guest.

Linux x86_64 and AArch64 release builds and the shared FreeBSD x86_64 release
build pass; this is not a FreeBSD guest test. Rebuilding the final normal
x86_64 Alter reproduces the candidate hash above. The final retained native
source/VM/fork/COW session passes source-cohort, shared-FD/VM mutation,
small-wait, sparse-ELF remap, two-mapper and 24 inherited-close/cancel/reap cases.
That correctness run is not pooled with the timing comparisons.

The owned snapshot-test image restores the combined regression session
(`2363ea280f92da3bd0138355e653a8646c5b16e87a2452c85d2441912e1c034e`)
and the exact normal candidate. Kernel readback remains
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`,
Booter remains
`ed4c86399ee3ec9398937714387cf60542e9cb4914b1907637fab1dacef47f60`.
No user image, physical USB or recovery metadata is written. After all owners
finish, the 280-MiB temporary host target, superseded/diagnostic executables
and duplicate fixture output are removed; source, raw logs, patches, hashes,
current/control artifacts and the one owned image are retained.
