# Avoid impossible writable-COW repairs

Readonly image/file snapshots mark a VM as privately shared. That does not
mean a fault on a logically writable page can require COW. A writable upgrade
of a readonly snapshot already detaches it before publishing WRITE. Private
fork and writable zero-COW construction are the paths which can leave writable
VMAs with private shared backing.

Permission-checked copyout already uses `vm_writable_private_shared` to make
this distinction. CPU write-fault repair now uses the same existing proof,
instead of the broader `vm_private_shared` marker. No additional lookup table,
field, cached page identity, payload copy, allocation limit or native request
is introduced. Kernel, Alpha, Booter, ABI crates, retention budgets, standard
packages and image sizes are unchanged.

This is only a negative admission check. Once writable sharing is possible,
the complete existing stop/ACK, view invalidation and authoritative
`DETACH_POPULATE` operation remain. Non-write faults, denied logical rights,
file-owned errors and unrelated faults retain their previous routing. Fork
and zero-COW admission mark every member of the VM, including existing peers;
CLONE_VM membership carries the marker and exec resets it with the old VM.

## Native regression and focused comparison

`tests/alter-linux/fault-peers.c` is an optional static, integer-only fixture.
Three CLONE_VM readers do bounded work while the main thread first stores into
512 missing private anonymous pages. Stores precede zero-padding checks so a
read fault cannot accidentally pre-populate the writable page. Only after that
phase does the main thread introduce an unaligned 1-MiB zero-COW mapping and
write its cold pages. All three readers must observe both sets of values.
The mapping sizes/addresses exclude genuine 2-MiB leaves in the tested ranges.

Four sequential 4-CPU, 4-GiB x86_64 TCG snapshot VMs run control/candidate/
candidate/control in the same owned image. No host build, test, profiler or
second VM overlaps measurement. All four runs pass, including clear-child-tid
joins and unmapping after all readers finish. The guest monotonic endpoints
are elapsed latency, not CPU accounting.

| Missing-page phase | Control | Candidate |
| --- | ---: | ---: |
| A, ms | 255.520 | 165.317 |
| B, ms | 227.334 | 161.549 |
| Median, ms | 241.427 | 163.433 |

This particular phase is 32.31% shorter (1.48 times faster). It excludes thread
creation and reservation. It is not an OS-wide or browser-startup multiplier.
The subsequent zero-COW construction/write phase is 14.118/14.540 ms for the
control and 16.183/15.420 ms for the candidate; these observations do not show
a COW speedup. Its barrier and byte-coherence checks still pass.

Frozen control: `4bc1bc7b31fd75cf8f9215322ecae139cb39fb5d18e6797749a73d9fbf7ab723`.
Frozen normal candidate: `15a0181b3523c7ae443aab8bb2e8196cb03906a61a1b7482d418165b53ad39a3`.
Measured fixture: `15d3c694322eba61a5c3a1b5c90c831bddb9f312b028c517b78ae0af356afda4`.
Raw `write-proof-peers-*` evidence is under `out/vm-peers-8t4X3i/`.

## Normal stock Surf comparison

A separate normal control/candidate/candidate/control sequence launches stock
Surf three times per VM. All twelve launches pass HTTP, JavaScript callback/
title, HTTPS navigation, EWMH replies and child cleanup. The same no-overlap,
snapshot/readback and unmodified Kernel/Booter rules apply.

| Median | Control | Candidate |
| --- | ---: | ---: |
| Window, six observations each | 6212.8200 ms | 6150.0825 ms |
| Document/title, six each | 12772.3985 ms | 12662.6965 ms |
| First ping from launch, six each | 7190.1415 ms | 7047.4335 ms |
| Initial ping RTT, six each | 903.3935 ms | 941.8065 ms |
| HTTPS navigation, six each | 2034.5110 ms | 2010.3830 ms |
| Loaded ping RTT, 60 each | 4.6550 ms | 4.4745 ms |

The window median is only 1.01% shorter, and initial ping RTT is longer. This
sequence does not establish a general startup or steady-response improvement,
nor commercial-OS-class or real-hardware responsiveness. Loaded maxima remain
105.535/101.567 ms. The 23,024.405-ms control document observation is retained,
not removed as an outlier. Window samples in producer order, milliseconds:

- Control: 8163.698 / 6032.080 / 6036.199 / 7992.669 / 6389.441 / 5925.663.
- Candidate: 8080.192 / 6155.203 / 5994.913 / 7893.364 / 6144.962 / 5994.045.

Raw `write-proof-surf-*` logs preserve all measurements. The focused native
fault result above and these browser results are separate workloads, not one
combined speedup. No diagnostic build contributes to either normal comparison.

## Building the optional fixture

Build without an interpreter or host configuration:

```sh
clang --no-default-config --target=x86_64-unknown-linux-gnu -O2 \
  -ffreestanding -fno-stack-protector -fno-pic -mno-red-zone \
  -mno-sse -mno-sse2 -mno-mmx -nostdlib -static -no-pie -fuse-ld=lld \
  -Wl,-e,_start,--image-base=0x400000 -o /tmp/nanami-fault-peers \
  tests/alter-linux/fault-peers.c tests/alter-linux/signals-x86_64.S \
  tests/alter-linux/threads-x86_64.S
```

The first fixture build accidentally retained PT_INTERP and failed before the
workload. Its ELF/log and two linker-command errors are retained separately;
they are not timing samples. The static fixture is the one measured above.

## Rejected extra-query prototype

A preceding prototype queried Alpha before stopping active peers. A negative
answer avoided a redundant stop/resume pass, but real COW also gained another
RPC. It and its configuration switch are removed, not enabled by default.

Its normal four-VM, twelve-launch stock Surf comparison passed HTTP, JavaScript
callback/title, HTTPS, EWMH replies and cleanup. Window median was
6033.8075 -> 6101.3090 ms; document/title 12328.9830 -> 12638.7875 ms; HTTPS
2035.2055 -> 2075.5325 ms. Loaded EWMH replies were 4.640 -> 4.386 ms, with
maxima 107.891 -> 33.004 ms. These mixed observations do not establish better
ordinary browser responsiveness. No sample was discarded or replaced.

The separate early peer fixture had zero-COW present before the missing-page
phase. Its two control missing intervals were 208.545/237.318 ms versus
205.276/204.674 ms with the query; COW intervals were 13.924/13.888 versus
14.441/14.547 ms. Do not pool those samples with the final admission-transition
fixture. Raw `fault-query-surf-*`, `fault-peers-static-*` and
`fault-query-rejected.patch` preserve this rejected work.

## Diagnostic basis and host checks

A fresh, instrumented three-launch run after concurrent-source coalescing
still records 13,471 mmap calls / 12,155,256,000 ticks, 16,530 memory faults /
6,954,930,000 ticks and 566,257 post-dispatch events / 4,413,981,000 ticks.
The 1,203 instrumented snapshot aliases cover 4,066,926,592 requested bytes /
3,976,940,000 ticks. These are global **inclusive raw counter units**, including
RPC waits/descheduling, not calibrated seconds, physical I/O or exclusive CPU
time. Nested alias measurements must not be added to the syscall total.
Diagnostic executable:
`224f004070652e12de4680cf32032d1326f67a69382a368ec8ccf0c5866865b1`.
Raw `post-cohort-profile-*` files preserve this diagnosis; none of these timings
is pooled with normal comparisons.

Six related host suites run with `--test-threads=1`: x86_64/Rosetta passes
161 cases with four existing ignored cases; AArch64 passes 148 with the same
four ignored cases. These include the production write guard, fault routing,
readonly snapshot/remap, VM membership and mapping metadata. New x86_64 tests admit
readonly-only sharing without native repair requests, then introduce writable
sharing and require the full ordered barrier for every existing VM peer.
Stopped, parked, prepared, exited and foreign peers retain their exclusion.
Linux and shared FreeBSD x86_64 release builds pass.

A final snapshot VM passes the retained source-cohort, shared-FD/VM-mutation,
small-wait, fixed sparse-ELF remap/fork/private-write, two-mapper and 24
inherited-close/cancel/reap fixtures. This correctness run is not pooled with
the focused timing fixture. The owned image restores the combined regression
session and normal candidate; no source user image, USB or recovery metadata
is written. Kernel readback remains
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`,
and Booter remains
`ed4c86399ee3ec9398937714387cf60542e9cb4914b1907637fab1dacef47f60`.

An initial parallel invocation failed nine global-counter assertions in the
unchanged `linux-mappings` suite on each host. Its counters aggregate concurrent
tests; the serial runs above pass. Both failed logs are retained rather than
being described as functional test passes or silently removed.
