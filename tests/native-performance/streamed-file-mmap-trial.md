# Rejected multi-window ELF publication trial

The post-retention profile still points to file mmap and memory-fault work.
An opt-in Alter-only trial used the existing initialized-deferred constructor
for uncached ELF files spanning several positioned-read windows. It parsed
resident headers against the complete request, retained the leading readonly
LOAD prefix, and initialized all private backing before mmap returned. It did
not implement demand file reads or eliminate the backing copy. RX publication
needed an additional protection request per window. Huge-page opportunities,
VM barriers, file-read quantum, cache budget, packages, Alpha and Kernel were
unchanged. The separate asynchronous mmap controller was not extended.

The trial, configuration switch and temporary profiling changes are **removed**.
Small window differences and document medians do not establish uniformly better
interactive latency. Retain the observations rather than make this a default
policy or describe it as a practical browser-performance fix.

## Diagnostic direction

Two explicitly instrumented three-launch Surf runs include desktop startup,
child processes and cleanup, not just the window endpoint. The first uses
Alter `7fd2643c6f1d54a42b60a4e9a0de752d41d236d1911740b1733526d7db815893`.
Its global inclusive handler totals include 13,477 mmap calls / 12,290,980,000
ticks; 15,563 memory faults / 6,845,662,000 ticks; and 563,701 post-dispatch
events / 4,311,015,000 ticks. These are raw local counter units including RPC
waits and time descheduled, **not CPU accounting or calibrated seconds**.

The class diagnostic uses
`cfbfcc718977ad82942952acd29320f9cba6da3471506c2b53f5abc996e4e32d`.
File-mmap observations above the reporting threshold include R/private/
DENYWRITE at 5,069,328,000 ticks and six 130,325,337-byte RX/private mappings
at 1,501,219,000 ticks. Nested fault-path totals include COW repair attempts
at 4,404,210,000 ticks, snapshot attempts at 993,086,000 and anonymous attempts
at 1,264,807,000. They must not be added again to the parent fault total.
Neither profile times individual readiness/signal post-dispatch components.

This motivates reducing remaining eager file/backing work and investigating
fault/dispatch paths. In particular, a pending-signal pump still walks all
managed slots; code inspection alone does not attribute the whole
post-dispatch total to that walk. No Kernel defect follows from these samples.

## Normal stock Surf comparisons

Each sequence runs four sequential four-CPU/4-GiB x86_64 TCG snapshot VMs,
three launches per VM, in one owned image. There is no overlapping VM, host
build, host test or profiler. The first sequence is baseline/trial/trial/
baseline; the independent confirmation reverses that order. All 24 launches
pass HTTP, JavaScript callback/title, HTTPS, EWMH replies and child cleanup.
No failed/slow sample is discarded or replaced.

| Median, six launches per variant per sequence | First baseline | First trial | Confirmation baseline | Confirmation trial |
| --- | ---: | ---: | ---: | ---: |
| Window, ms | 6963.744 | 6864.103 | 6979.614 | 6953.599 |
| Document/title, ms | 15275.242 | 14424.380 | 15298.793 | 14449.474 |
| Launch to first ping, ms | 7887.247 | 7748.150 | 7910.209 | 7858.731 |
| Initial browser RTT, ms | 838.307 | 851.095 | 836.875 | 880.670 |
| HTTPS navigation, ms | 2071.619 | 2109.511 | 2060.396 | 2115.624 |
| Loaded RTT, 60 replies each, ms | 5.020 | 4.170 | 4.611 | 4.369 |

Window medians are 1.43% and 0.37% shorter; document medians are about 5.6%
shorter in both sequences. HTTPS navigation worsens in both. Loaded RTT maxima
are 104.379 / 17.045 ms in the first sequence but 18.099 / **701.331 ms** in
confirmation. Another trial reply takes 123.854 ms. Confirmation also retains
a 23,174.134-ms trial document observation and an initial RTT of 1,812.318 ms.
These observations do not prove the trial caused every pause; they do prevent
claiming reliable response improvement or hardware/commercial-OS parity.

Window samples in producer order within each variant:

- First baseline: 8190.891 / 6888.739 / 6939.980 / 7928.087 / 6865.510 / 6987.508 ms.
- First trial: 7873.937 / 6759.134 / 6958.155 / 7947.311 / 6770.051 / 6637.148 ms.
- Confirmation baseline: 8040.544 / 6840.950 / 7035.008 / 8003.574 / 6784.860 / 6924.220 ms.
- Confirmation trial: 7661.107 / 6900.836 / 7006.362 / 8119.762 / 6848.680 / 6625.589 ms.

Final post-close free RAM, KiB: first baseline 2613552/2623096, first trial
2613520/2644608; confirmation baseline 2615240/2614916, trial 2614912/2614036.
The byte-retention policy stays at 256 MiB. These are not RSS or leak proofs.

## Retained native regression

`tests/alter-linux/streamed-file-elf.c` forces a fixed-address uncached
96-MiB-plus-17-byte ELF-shaped mapping, testing both R and RX requests, same-VA
remap, descriptor close/unlink, distant initialized bytes/holes/EOF padding,
unread fork-child access and parent/child private-write separation. It does
not execute synthetic machine code. Both frozen baseline and trial pass this
fixture, the two-mapper cohort and all 24 inherited-FD-close/kill-reap cases.

The trial also passes 23 x86_64 host snapshot tests including three opt-in
cases; the later additional host cases are preserved in its rejected patch,
not claimed as executed. The ARM-only pass does not cover x86-specific cases.
The matching x86_64 host standard library and existing Rosetta allow actual
x86-specific host tests; native ABI behavior is checked separately in QEMU.

Frozen baseline Alter: `fc0dbf9442e88efc953c85d8df566f4c782fe899ff53e544a5adba823f8d833c`.
Frozen trial Alter: `b7549a47a96773ff49f5172c1e218cc78bf5aaf12409f94c42dd137c40f1ab16`.
Native fixture: `0f314d5bf90fddf319094cdffaa57a13df8d0f7da6ee00695b623daeefaa282a`.
Unchanged Kernel: `42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.
Unchanged Booter: `ed4c86399ee3ec9398937714387cf60542e9cb4914b1907637fab1dacef47f60`.

Raw `startup-after-limit-profile-*`, `startup-classes-profile-*`,
`streamed-elf-native-*`, `streamed-elf-surf-*` and
`streamed-elf-confirm-surf-*` evidence is under `out/vm-peers-8t4X3i/`.
`streamed-elf-rejected.patch` preserves the removed prototype. Its generated
binaries and disposable build caches can be deleted after producers finish;
no user img, USB or recovery metadata is used or removed.

The retained lifetime/private-copy invariants follow [Linux mmap(2)](https://man7.org/linux/man-pages/man2/mmap.2.html).
PTE deferral is not a reason to bypass requested prefault policy, EOF signals,
current permissions, acknowledged peer barriers or uncertain-ownership cleanup.
