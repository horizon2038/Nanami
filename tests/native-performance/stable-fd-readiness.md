# Stable descriptor sets in mixed-provider readiness waits

An endpoint-qualified UNIX notification already avoids rescanning unrelated
UNIX-only waitsets. A mixed waitset, however, previously fell back to a full
provider scan on **any** non-UNIX descriptor. Another CLONE_FILES task might
have replaced that descriptor since the last scan. This defeated filtering
for common UNIX + eventfd, pipe, input or network waitsets, including repeated
native provider queries and pending-wait retention copies.

The optional proof is now the generation of the **shared FD-table storage**
at the last successful full scan. Every mutable access advances a globally
non-reused generation before exposing the storage, including direct indexing,
bulk inheritance, mutable slices and CLONE_FILES aliases. Read-only lookups do
not advance it. Separate or recycled tables cannot accidentally match a stale
generation. Exhaustion permanently yields zero, disabling the optimization
instead of wrapping. Table handles remain one word, with no extra allocation:
the shared allocation gains one word and each internal ReadinessWait gains
one word. Linux PollFd layout and guest/kernel interfaces are unchanged.

For an equal, nonzero generation, a non-UNIX descriptor whose provider cannot
contribute to the notification need not force a full rescan. Current UNIX
descriptions still qualify the existing endpoint hints; no FD identity or
payload is cached. Changed/unknown generations, missing FDs, generic state
changes and expired deadlines retain their previous conservative path. Epoll
always retains its fallback: its watched open descriptions can change without
changing the containing FD table. Provider state can also change without an
FD mutation; its own notification still triggers the ordinary provider scan,
including errors and HUP. Endpoint-hash collisions cause extra work only.

This proof relies on Alter's serialized Runtime mutations. A caller must not
dispatch/readiness-scan midway through a mutable table borrow and then mutate
more entries under that same borrow. The current bulk mutation sites were
audited: inheritance copies immediately, and pipe F_SETFL updates its mutable
iteration before any subsequent notification. There are no raw-pointer FD
storage mutation sites outside FileTable. The counter is conservative for
unchanged mutable borrows and flag/offset updates; it is not a replacement for
open-description lifetime or capability authority.

Kernel, Alpha, Booter, ABI crates, image sizes and standard packages remain
unchanged. No fixed waiting interval, CPU accounting or new FD limit is added.
`NANAMI_STABLE_FD_WAKE_FILTER=0` is a compile-time comparison control, not a
runtime environment requirement.

## Diagnostic basis

A separate instrumented three-Surf run on the preceding normal implementation
records 559,402 post-dispatch events / 4,825,235,000 ticks, with nested
readiness handling at 4,171,464,000 ticks. mmap remains larger: 13,470 calls /
12,386,023,000 ticks; 16,908 memory faults record 7,137,593,000 ticks. These are
inclusive raw local-counter units, including IPC waits and descheduling, not
calibrated seconds or CPU accounting. Nested intervals must not be added to
their parents; cross-CPU counter synchronization is not established.

The same diagnostic classifies 8,265 missing anonymous writes and 212 missing
anonymous reads. None of those writes has the negative writable-sharing proof
needed for a proposed further COW shortcut, so no speculative VMA provenance
field or shortcut was introduced. The temporary timing/classification code
was removed before all normal comparisons. Its patch and raw
`post-proof-classes*` logs remain under `out/vm-peers-8t4X3i/`; diagnostic ELF
SHA-256 was `b557b5251cf92c7c7d89b8f8c159b1346749e7e6f97db70efd9b5fa54e628e31`.

## Correctness and fixed-work checks

Serial x86_64/Rosetta host runs pass 241 cases across linux-fd-range (17),
alter-task-resources (8), linux-readiness (148) and linux-unix (68). AArch64
and the x86_64 compile-time opt-out each pass the first three suites, 173 cases.
FileTable's production tests cover actual shared aliases, every mutable access
form, read-only stability, replacement allocations, exhaustion and allocation
size. Readiness's production predicate is exercised with modeled generations;
these are distinct checks, not a claim that its mock Runtime is a native FD
table. Tests retain provider replacement, pending proof refresh, close/NVAL,
general HUP, timer and epoll fallbacks, both entry orders and read/write hints.

In the 32 mixed-waiter test, a notification naming one endpoint now makes one
provider query and one pending-wait field retention instead of 32 of each.
The test counts actual production helper calls/copy bytes, not elapsed time.
The outer managed-task iteration and current-description lookups still exist.

`tests/alter-linux/mixed-wait-fds.c` separately exercises real shared native
FD tables. One CLONE_VM + CLONE_FILES worker exchanges 2,048 unrelated UNIX
bytes while its parent polls a UNIX socket and empty eventfd. It then either
replaces the shared eventfd with a readable pipe using dup2, or first detaches
its table with existing `close_range(..., CLOSE_RANGE_UNSHARE)`. The first case
must wake on the replaced FD; the second must preserve the parent's eventfd
and wake on the intended UNIX byte instead. Clear-child-tid joins, exact data,
EAGAIN on the unmodified eventfd and cleanup must all pass. There are no fixed
sleeps. The 5-second poll timeout is a test failure bound, not production policy.

Four sequential normal 4-CPU/4-GiB x86_64 TCG snapshot VMs run control/candidate/
candidate/control. No profiler, host build/test or second VM overlaps these
comparisons. All four pass both phases; timings include the unrelated burst,
final FD operation and wake, excluding thread creation and mapping reservation.

| Phase, ms | Control A / B | Candidate A / B | Median control -> candidate |
| --- | ---: | ---: | ---: |
| Shared dup2 | 156.941 / 158.547 | 152.638 / 151.703 | 157.744 -> 152.1705 |
| Detached table | 278.031 / 275.431 | 272.322 / 273.269 | 276.731 -> 272.7955 |

These phases are 3.53% and 1.42% shorter, respectively, not OS-wide multipliers.
Raw `mixed-wait-fds-range-*` files retain every observation. The measured
fixture SHA-256 is `b70bef3fbedc37a7cead5dc4667242ff70db42680f3323ff23c08a188200e732`.
Build it without host configuration, an interpreter or default-image packages:

```sh
clang --no-default-config --target=x86_64-unknown-linux-gnu -O2 \
  -ffreestanding -fno-stack-protector -fno-pic -mno-red-zone \
  -mno-sse -mno-sse2 -mno-mmx -nostdlib -static -no-pie -fuse-ld=lld \
  -Wl,-e,_start,--image-base=0x400000 -o /tmp/nanami-mixed-wait-fds \
  tests/alter-linux/mixed-wait-fds.c tests/alter-linux/signals-x86_64.S \
  tests/alter-linux/threads-x86_64.S
```

The initial fixture attempted the separate, unsupported unshare syscall 272;
the control passed its first phase but failed its second with status 4. It was
corrected to the existing close_range API, not by implementing or suppressing
a syscall. That failed log and original fixture hash remain separate and its
partial timing is not pooled above. Initial host runs also exposed two old
allocation assertions missing the new one-word header, then a new test with
an accidentally ready input mock. Those expectations/setup were corrected;
the failed logs are retained rather than counted as passes.

## Normal stock Surf comparisons

Two independent sequences use exactly the same normal artifacts, with order
ABBA then BAAB. Each VM launches unmodified Debian Surf three times. All 24
launches pass local HTTP, JavaScript callback/title, real HTTPS navigation,
EWMH replies and child cleanup. Each sequence has six observations per variant
and 60 loaded pings per variant. All samples, including cold starts/outliers,
remain in the results. These are elapsed guest monotonic times, not frame or
input-to-paint measurements.

| Median, ms | First control | First candidate | Confirm control | Confirm candidate |
| --- | ---: | ---: | ---: | ---: |
| Window | 6140.371 | 6154.584 | 6168.463 | 6180.8185 |
| Document/title from launch | 12595.7615 | 12305.4565 | 12761.8555 | 12604.3875 |
| First ping from launch | 7004.7965 | 7496.6805 | 7121.9565 | 7118.897 |
| Initial ping RTT | 876.8835 | 1068.305 | 1039.740 | 839.883 |
| HTTPS navigation | 2082.9085 | 1994.603 | 2076.0615 | 2041.449 |
| Loaded ping RTT | 4.4035 | 3.839 | 4.155 | 3.998 |

Loaded medians are 12.82% and 3.78% shorter; maxima are 180.148 -> 15.532 ms
and 650.436 -> 113.528 ms. Maxima are not tail-percentile guarantees. Window
latency is essentially unchanged (+0.23% / +0.20%); initial ping RTT is mixed.
The first candidate's 23,074.652-ms document sample is retained. These runs do
not establish faster browser startup, commercial-OS parity or real-hardware
usability. Source/mapping construction remains a major startup cost.
Raw `stable-fd-wake-surf-*` and `stable-fd-wake-confirm-*` logs record every run.

Frozen normal control SHA-256:
`15a0181b3523c7ae443aab8bb2e8196cb03906a61a1b7482d418165b53ad39a3`.
Frozen/rebuilt normal candidate:
`95678fe561d1ecf817db5d3406f16e7454f41d580c6df3f298cebbcdceebc3e3`.
Only Alter is changed in the owned snapshot-test image. Kernel readback remains
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`,
and Booter remains
`ed4c86399ee3ec9398937714387cf60542e9cb4914b1907637fab1dacef47f60`.

Both Linux and shared FreeBSD x86_64 release builds pass. This is not a FreeBSD
guest test. A final normal snapshot VM passes the retained source-cohort,
shared-FD/VM-mutation, small-wait, sparse-ELF remap/fork/private-write,
two-mapper and 24 inherited-close/cancel/reap cases. The owned image restores
the combined regression session, with readback SHA-256
`2363ea280f92da3bd0138355e653a8646c5b16e87a2452c85d2441912e1c034e`,
and the exact normal candidate above. This correctness run is not pooled with
the timing comparisons. No user image, physical USB or recovery metadata is
written. The completed 272-MiB temporary host target, superseded prototype
and diagnostic executables are retired after verification; logs, patches,
hash receipts and the current normal/control artifacts remain available.
