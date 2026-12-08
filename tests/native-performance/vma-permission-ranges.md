# Bounded logical-permission misses

Alter already caches eight permission intervals per R/W/X bit. A miss used to
walk every denied VMA in the table, including unrelated DSOs. Mapping/backing
mutations invalidate those intervals, and buffers rotating through more than
eight separately permitted regions also miss repeatedly. Large browser VMA
sets therefore made an otherwise small copyin/copyout preflight scale linearly.

Reuse the existing optional address index: one binary search locates the
predecessor, then only intersecting successors are checked. An allowed proof
ends at the containing VMA or neighboring gap boundary, not at an unchecked
entry. Holes retain Alpha's authoritative backing validation. Overlapping,
malformed, allocation-failed and fresh small tables retain the original bitmap
scan, including empty/reversed query behavior. There is no new mapping limit.

Three denial counts select the query plan; they never establish permission.
For at most eight selected denials, the bitmap remains cheaper and can produce
a broader proof. This preserves the all-writable-table and sparse-denial fast
paths. The counts add three machine words per allocated shared table, no new
allocation. Push, scalar removal, stable compaction, clear and fork maintain
them alongside the existing denial bitmaps. CLONE_VM peers share the existing
header and mutation generation. Independent fork tables remain independent.

No guest bytes, backing references, COW checks, view validity, stop/ACK or PTE
authority are cached by the index. Every copy still uses its existing checked
transfer or authorized RAM lease. Kernel, Alpha, Booter, ABI crates, default
packages, image size and cache capacities are unchanged. No CPU accounting,
periodic waiting, clock interpolation or vDSO is introduced.

## Reproduction and scope

`NANAMI_INDEXED_ACCESS=0` keeps the former bitmap query plan for comparisons.
The release host fixture is
`cold_permission_check_cost_with_many_unrelated_denied_vmas` in linux-mappings.
Run it explicitly with `--ignored --exact --nocapture --test-threads=1` and
`NANAMI_VMA_BENCH_NO_COUNTS=1`: the latter removes **test-only** atomic visit
counters, not production checks. Earlier counted timing logs are not accepted
production-cost measurements. Each sample performs 20,000 permission queries;
five samples cover 128/1,024/4,096 entries with either forced generation misses
or an interval working set larger than the cache. These are lookup-only host
costs, not guest syscall, browser or hardware speed ratios.

The integer-only static guest fixture is optional, not a standard package:

```sh
clang --no-default-config --target=x86_64-unknown-linux-gnu -O2 \
  -ffreestanding -fno-stack-protector -fno-pic -mno-red-zone \
  -mno-sse -mno-sse2 -mno-mmx -nostdlib -static -no-pie -fuse-ld=lld \
  -Wl,-e,_start,--image-base=0x400000 -o /tmp/nanami-permission-lookups \
  tests/alter-linux/permission-lookups.c tests/alter-linux/signals-x86_64.S
```

It creates 128/512/1,024 readonly VMAs interspersed with 32 writable output
pages, then performs three samples of 4,096 actual clock_gettime syscalls per
size. Output pages occupy all existing lease sets so alias thrashing does not
dominate the intended logical-permission working set. It checks fresh monotonic
results, denial of readonly destinations, protection/revocation and whole-range
release. Setup and mutation checks are outside the timed loops. This fixture
does not remove syscall, HPET, guest-copy or IPC overhead.

Normal comparisons use the single owned four-CPU/4-GiB TCG image with snapshot
writes. No user image or USB is modified. There is no concurrent profiler,
host build/test or second VM. Each injected executable is read back and hashed.
Raw producer logs and scripts are in `out/vm-peers-8t4X3i/`; control and final
executables are retained there. Preliminary fixed-work runs and counted host
timings remain separate from final observations and are never pooled with them.

## Correctness and fixed-work observations

Serial release host tests pass 69 cases (five intentionally ignored) on both
x86_64/Rosetta and AArch64; the bitmap opt-out also passes 69/five on x86_64.
Independent reference scans check permissions at and across VMA/gap boundaries,
all R/W/X combinations and extra bits, shuffled order, mutations, independent
forks, shared headers, optional index allocation failure, overlaps, malformed
ranges, clear/reuse and sparse-denial plan selection. Existing COW and guest
lease authority are not replaced by these tests. Cross-release builds pass for
x86_64 Linux, AArch64 Linux and the shared x86_64 FreeBSD personality (not a
FreeBSD guest-runtime claim).

With test-only counters disabled, x86_64/Rosetta host medians for 20,000 forced
cold queries are 3.934834 / 0.382291 ms at 128 entries, 29.972458 / 0.398875 ms
at 1,024 and 121.907000 / 0.454125 ms at 4,096 (bitmap / indexed). Five samples
per cell, no overlapping build/test/VM. The much larger isolated search ratio
does not include guest syscall, native clock, checked-copy, PTE or IPC costs.

The final guest fixed-work ABBA gives the following elapsed medians. Each
variant has two VM trials and three samples per VM/size, **not six independent
VMs**. All four producers pass 36,864 clocks, readonly EFAULT, protection
revocation/recovery and complete release. There is no failure/outlier trimming.

| Readonly VMAs; 4,096 clock calls | Bitmap ms | Indexed ms | Change |
| --- | ---: | ---: | ---: |
| 128 | 239.3555 | 230.5630 | -3.67% |
| 512 | 253.0440 | 231.7245 | -8.43% |
| 1,024 | 272.8260 | 234.4210 | -14.08% |

The preceding separate ABBA used the same query algorithm before adding the
test-counter opt-out hooks. Its results (-3.38%, -11.00%, -15.21%) are retained
as preliminary evidence, not pooled with the final artifact's results above.

Final identities:

- Bitmap control at `fd75e57`: `3e53da95436a1f3427f7dac61e4e8fae11d07d2aced2466872e88542cebbedad`.
- Final indexed Alter: `70d91ce72d0b1c0993774b7aafbf0f08efd8e41567cd62c28ee6ff8332fc8fe7`.
- Guest fixture: `17205d236db711c6d4a3c2c8e7fede6175f279004ff8b8e412cfad3de652a0d0`.
- Final raw trials: `permission-lookups-confirm-{baseline,candidate}-{a,b}.log`.

The normal stock-Surf comparison is recorded separately below; fixed-work
permission improvements alone do not establish practical hardware latency or
commercial-OS parity.

## Normal stock Surf

A separate final ABBA uses unmodified Debian Surf, three launches per VM.
All twelve launches pass local HTTP, JavaScript acknowledgement/title, actual
HTTPS, EWMH replies and child cleanup. Six startup/navigation observations per
variant include both cold launches; 60 loaded pings per variant are ten replies
per launch, not 60 independent VM trials. The final artifacts are the same as
the fixed-work comparison above; there is no enabled query diagnostic.

| Elapsed median, ms | Bitmap | Indexed |
| --- | ---: | ---: |
| Window from launch | 6190.3565 | 6164.4455 |
| Document/title from launch | 12609.2435 | 12545.0350 |
| First ping from launch | 7039.5980 | 7058.5740 |
| Initial ping RTT | 821.8715 | 850.6520 |
| HTTPS navigation | 2048.1240 | 1967.5915 |
| Loaded ping RTT | 4.0640 | 4.4580 |
| Post-HTTPS ping RTT | 45.8460 | 46.2385 |

Window latency is only 0.42% shorter. Initial and loaded response medians are
worse; HTTPS is 3.93% shorter but includes external network variation. Loaded
maxima are 587.395 / 105.268 ms. These small trials do not establish a tail
latency win or universal sub-100-ms responsiveness. They do not measure rendered
frames or input-to-paint. The change removes linear logical-permission work,
not the dominant remaining browser startup and response costs; practical
hardware/commercial-OS parity is not established.

Raw complete trials are `indexed-access-surf-{baseline,candidate}-{a,b}.log`;
`analyze-indexed-access.py` retains every sample. The image's unchanged Kernel
and Booter read back as `42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`
and `ed4c86399ee3ec9398937714387cf60542e9cb4914b1907637fab1dacef47f60`.

One final normal snapshot also passes the restored six-fixture source-cohort,
live-source-peer, small-wait, streamed-ELF, mmap-cohort and mmap-cancellation
regression session (`indexed-access-regression.log`). The image is left with
the final candidate and the original combined session, whose SHA-256 is
`2363ea280f92da3bd0138355e653a8646c5b16e87a2452c85d2441912e1c034e`.

After every host build/test and VM producer is terminal and collected, the
owned temporary host target and superseded preliminary executable are removed
(about 266 MiB allocated). Current/control ELFs, the one owned image, source,
all raw logs and `indexed-access-retired.txt` remain; no user data is deleted.
