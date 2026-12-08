# Skip impossible VMA coalescing scans

`add_mapping_kind` previously scanned every active VMA on every insertion to
look for same-permission/same-anonymous-kind ranges touching the new extent.
Even a disjoint insertion with no possible merge ran `retain` over the whole
table; a full table first ran another merge/capacity preflight scan.

The existing optional address index can prove a negative without that walk.
Query the original extent with inclusive touch at both ends: for a validated
nonzero base, `[base - 1, saturating(end + 1))` covers the old closed-boundary
comparison. A valid nonempty existing range cannot start at `Word::MAX`, so
saturation preserves the rightmost boundary. An indexed **negative** means no
entry can start expansion: the ordinary push is exactly the result of retain
removing nothing. Capacity growth, index maintenance and generation publication
remain in push. No new allocation, index, cache or process field is introduced.

An indexed positive keeps the entire original insertion-order algorithm.
It must not be replaced by address-ordered coalescing or a fixed-point merge:
an earlier entry skipped before a later leftward expansion is not revisited.
Malformed/overlapping tables, unavailable optional metadata and fresh small
tables likewise retain the original scan and partial-error prefix. Inserting
a different-kind overlap can still disable the index; this does not silently
reject or normalize legacy metadata. Optional metadata failure may lose
acceleration, never a valid mapping. `NANAMI_INDEXED_VMA_INSERT=0` opts out.

Only serialized userland metadata lookup changes. There is no new permission,
backing/COW/lease authority, PTE omission, source reuse or reduction of guest
bytes initialized. Kernel, Alpha, Booter, ABI crates, standard packages, image
size and allocation limits are unchanged. No CPU accounting or waiting policy
is introduced.

## Correctness

The serial release host target `linux-mappings` passes 73 cases (six
intentionally ignored) on x86_64/Rosetta and AArch64. The legacy-insert
opt-out also passes 73/six on x86_64. The new independent Vec-based old-order
reference covers 1,024 large shuffled tables and subsequent mutations, both
touching boundaries, overlaps, anonymous/file differences, permission values,
gaps, empty/overflowing input and valid ranges ending at `Word::MAX`.
Additional cases check transitive insertion-order behavior, retained prefixes
on malformed-entry errors, alias/fork behavior, small-table scanning and
mandatory versus optional allocation failures. A 4,096-entry no-merge insert
visits zero retain predicates instead of 4,096. The no-merge query uses at most
14 probes; ordinary push/index maintenance still runs. There is no allocation
after ordinary capacity preflight. Independent forks do
not share metadata; CLONE_VM-style aliases still observe the shared header.

## Host fixed work

The ignored release fixture is
`vma_insert_tests::disjoint_vma_registration_cost_without_coalescing`.
Run explicitly with `--ignored --exact --nocapture --test-threads=1` and
`NANAMI_VMA_BENCH_NO_COUNTS=1` to remove test-only atomic probe/retain counters.
Five samples perform 1,024 actual metadata registrations each, in eight
128-insert batches with reserved capacity. Retirement is outside the timed
scope; normal push/index/generation maintenance remains inside. Reported table
size is the initial prefix, not a constant size throughout each batch. Capacity
preflight for the upcoming batch may already prepare the optional index for
the 32-entry prefix. That row is not evidence of accelerating a fresh small
table that has never requested larger capacity.

| Initial entries; 1,024 insertions, x86_64/Rosetta median ms | Legacy | Indexed negative |
| --- | ---: | ---: |
| 32 | 0.146708 | 0.027333 |
| 128 | 0.227332 | 0.029627 |
| 1,024 | 0.957918 | 0.039875 |
| 4,096 | 3.556000 | 0.044084 |

These are metadata-only host costs, not syscall, page allocation, browser or
hardware speed ratios. There is no overlapping build, test or VM during the
measurements. AArch64 raw observations are also retained separately.

## Guest fixed work

`tests/alter-linux/vma-registration.c` is an optional integer-only static
fixture, not a standard package. Build using the pinned cross compiler:

```sh
clang --no-default-config --target=x86_64-unknown-linux-gnu -O2 \
  -ffreestanding -fno-stack-protector -fno-pic -mno-red-zone \
  -mno-sse -mno-sse2 -mno-mmx -nostdlib -static -no-pie -fuse-ld=lld \
  -Wl,-e,_start,--image-base=0x400000 -o /tmp/nanami-vma-registration \
  tests/alter-linux/vma-registration.c tests/alter-linux/signals-x86_64.S
```

It creates 128/1,024/4,096 readonly prefix VMAs and times 128 new one-page RW
anonymous mappings per sample, three samples per size. Prefix setup, cleanup,
zero-byte checks, independent writes, a bridge touching both neighbors,
protection revocation/recovery and private fork checks are outside the timed
scope. The same bytes/pages are initialized with the same hardware permissions
in both versions. No readonly population is substituted for writable backing.

An ordinary ABBA uses the one owned four-CPU/4-GiB x86_64 TCG image with snapshot
writes, never user images or a USB. Each injected ELF is read back and hashed.
No profiler, second VM or host build/test overlaps any normal comparison.
All four producers pass every batch and functional check. Each cell contains
six samples from two VMs, not six independent VM trials; no outliers are removed.

| Readonly prefix; 128 mmap calls, elapsed median ms | Control | Candidate | Change |
| --- | ---: | ---: | ---: |
| 128 | 19.7005 | 20.4615 | +3.86% |
| 1,024 | 21.0040 | 19.6325 | -6.53% |
| 4,096 | 27.6945 | 23.5690 | -14.90% |

The small prefix is worse in this trial; this is not a universal mmap win.
Large-table bounded lookup work improves, but neither these constructed
workloads nor isolated host ratios establish practical browser/hardware speed.

Identities and raw evidence in `out/vm-peers-8t4X3i/`:

- Control at `2114bc2`: `70d91ce72d0b1c0993774b7aafbf0f08efd8e41567cd62c28ee6ff8332fc8fe7`.
- Normal candidate: `c0d10983ff2b496e1b25409ccfb0b55e35ad6566d4603e9e97b9e448390405a9`.
- Guest fixture: `4b97874570647e203a0a41ca89813ea16760bfd99e4bfc58e0b4e78aff413ef5`.
- Native trials: `vma-registration-{baseline,candidate}-{a,b}.log`.
- Uncounted host trials: `indexed-insert-{control-,}uncounted-bench-{x86,arm}.log`.

## Workload use, separate from latency

An opt-in `NANAMI_VMA_INSERT_DIAG=1` build runs boot plus three complete stock
Surf cycles with successful HTTP/JS callbacks, document titles, HTTPS, EWMH and
cleanup. At the largest reported power-of-two checkpoint, 16,384 calls include
10,644 indexed negatives, 2,979 indexed positives and 2,761 unavailable-index
fallbacks. The current table has 751 entries at that checkpoint. Thus the
no-merge optimization is used in the observed real workload, not only the
constructed benchmark. The checkpoint is cumulative across guest processes,
not a final whole-run total or CPU accounting. Unreported trailing calls are
not extrapolated. Diagnostic elapsed times are not performance evidence.

The diagnostic ELF is `8684166c0df66cbd5c4ce83b3ba971bb9177f5c0628d787a758e79f7da244bd4`;
`indexed-insert-diagnostic-surf.log` records the producer log directory and
`indexed-insert-diagnostic-producer.log` confirms all three cycles passed.
The source and raw logs remain after retiring the superseded diagnostic
executable. Every normal comparison disables the diagnostic and uses the
normal candidate hash listed above.

## Normal stock Surf comparison

A separate final ABBA launches unmodified Debian Surf three times per VM.
All twelve launches pass local HTTP, JavaScript callback/title, actual HTTPS,
EWMH replies and child cleanup. Both cold launches per variant and all outliers
remain included. There are six startup/navigation observations and 60 loaded
ping replies per variant (ten per launch), not 60 independent VM trials.
The same frozen normal ELFs are used as in the native fixed-work comparison.
No profiler, host build/test, diagnostic or second VM overlaps these trials.

| Elapsed median, ms | Previous version | Indexed insertion |
| --- | ---: | ---: |
| Window from launch | 6130.2655 | 6204.4595 |
| Document/title from launch | 12690.8830 | 12574.8415 |
| First ping from launch | 7034.1860 | 7073.0955 |
| Initial ping RTT | 963.8715 | 936.1340 |
| HTTPS navigation | 2091.9445 | 2052.0980 |
| Loaded ping RTT | 4.2650 | 4.5870 |
| Post-HTTPS ping RTT | 45.3310 | 51.0135 |

Window latency is 1.21% longer, loaded response 7.55% longer and post-HTTPS
response also longer. Loaded maxima are 108.117 / 189.064 ms, and initial ping
maxima 1033.160 / 1897.380 ms. Thus these observations do **not** show improved
whole-browser startup, typical responsiveness or tail latency. Slightly lower
document/HTTPS medians do not change that assessment; HTTPS includes external
network variation. The small trial does not establish a causal regression or
statistical significance either. Window/title/EWMH endpoints do not measure
rendered frames or input-to-paint.

The optimization bounds no-merge metadata work and improves the large-prefix
fixed mmap workload, not the dominant remaining browser costs. Practical
hardware/commercial-OS responsiveness is not established. Complete raw trials
are `indexed-insert-surf-{baseline,candidate}-{a,b}.log`; the analyzer is
`analyze-indexed-insert.py`. Diagnostic observations are excluded.

## Final verification and generated-output retirement

Release cross-builds pass for x86_64 Linux, AArch64 Linux and the shared
x86_64 FreeBSD personality (not a FreeBSD guest-runtime claim). A final normal
snapshot also passes the existing source-cohort, live-source-peer, small-wait,
streamed-ELF, mmap-cohort and mmap-cancellation regression session; every fixture
reports PASS and status zero in `indexed-insert-regression.log`.

The canonical x86_64 output, frozen candidate and image `/bin/alter-linux` all
match the normal candidate SHA above. The original combined session is restored
with SHA `2363ea280f92da3bd0138355e653a8646c5b16e87a2452c85d2441912e1c034e`.
Image Kernel and Booter still read back as
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887` and
`ed4c86399ee3ec9398937714387cf60542e9cb4914b1907637fab1dacef47f60`.

After all owned build/test/VM producers terminate and are collected, the
temporary host target and diagnostic ELF are retired (about 266 MiB allocated).
Source, normal/control ELFs, the one owned image and raw evidence remain.
`indexed-insert-diagnostic-serial.log` archives the raw classification counters;
`indexed-insert-retired.txt` records exact retired targets and identities.
No user image, USB or recovery data is deleted.
