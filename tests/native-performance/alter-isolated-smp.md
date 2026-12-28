# Alter/Linux on one, two and four KVM CPUs

These x86-64 measurements use the default isolated mode unless marked
Under the Desk (UtD). They cover
syscall throughput, parallel computation immediately after a syscall burst,
and the time spent creating and reaping processes. They describe one host.
Unless stated otherwise, each figure is the median of the per-boot
medians from three fresh boots.

## Before and after the isolated-mode changes

Each cell gives the value at `50a6cf8f` followed by the value at
`7846ee59`. The first revision already includes the display and initial
browser compatibility changes. Its disk also contained two unused
programs in `/opt/nanami/bin`. The tests ran from `/tmp` on both disks.
The Debian archive, guest Venus driver and A9N revision were the same.
For four vCPUs the boot order was old, new, new, old, new, old.
For one vCPU it was new, old, old, new, old, new.

The first table reports aggregate operations per second. The second
reports elapsed milliseconds. The compute rows use four workers even
on one vCPU. The last three rows measure a single caller.

| Operation | 1 vCPU, 1 worker | 1 vCPU, 4 workers | 4 vCPUs, 1 worker | 4 vCPUs, 4 workers |
| --- | ---: | ---: | ---: | ---: |
| getpid | 487,853 → 1,043,304 | 454,299 → 726,836 | 476,626 → 1,010,007 | 254,645 → 869,822 |
| getppid | 475,607 → 1,054,589 | 456,749 → 722,192 | 458,828 → 1,029,265 | 255,373 → 872,118 |
| getpgrp | 469,096 → 1,047,288 | 454,040 → 724,809 | 459,485 → 1,004,173 | 256,791 → 879,143 |
| Alternating getpgrp/getppid | 473,359 → 1,009,985 | 451,920 → 712,162 | 463,731 → 985,054 | 255,174 → 877,358 |
| UNIX 64 B | 176,996 → 175,993 | 160,179 → 150,792 | 169,759 → 178,030 | 120,519 → 126,814 |
| 4 KiB untouched | 113,772 → 143,082 | 115,783 → 169,531 | 111,905 → 142,859 | 83,639 → 125,937 |
| 4 KiB written | 67,753 → 74,605 | 53,647 → 68,441 | 74,054 → 75,464 | 25,871 → 49,100 |
| 2 MiB untouched | 119,135 → 200,848 | 102,631 → 173,008 | 123,718 → 193,584 | 36,841 → 126,858 |
| 2 MiB written | 25,959 → 26,297 | 19,501 → 19,018 | 26,439 → 25,790 | 8,748 → 8,681 |

| Timed work | 1 vCPU, ms | 4 vCPUs, ms |
| --- | ---: | ---: |
| Compute only | 115.04 → 114.74 | 36.63 → 36.01 |
| gettid then compute | 115.59 → 114.79 | 37.76 → 38.00 |
| UNIX then compute | 116.66 → 115.91 | 38.05 → 38.38 |
| Map/unmap then compute | 116.72 → 116.01 | 38.31 → 37.90 |
| 2,048 getpid calls | 4.47 → 2.03 | 4.58 → 2.11 |
| 16 fork and wait cycles | 10.95 → 10.73 | 11.52 → 11.44 |
| 16 fork, exec and wait cycles | 27.81 → 28.32 | 29.97 → 29.41 |

On four vCPUs with four workers, repeated getpid throughput rose
3.42×. The three boot medians were 254,201 / 255,055 / 254,645 calls/s
before and 881,206 / 869,822 / 825,803 after. Each thread can now use
a receiver on its own CPU to answer repeated identity queries. In
isolated mode the receiver has a private address space without guest
mappings. The single-worker rate remains higher than the four-worker
aggregate on this host.

Untouched reservations can skip a release request to Alpha even when
other threads interleave disjoint reservations. The 4 KiB first-touch
policy also remembers a sample through unrelated VMA edits. With four
workers on four vCPUs, written 4 KiB mappings gained 1.90× while written
2 MiB mappings changed little. The latter still require coordination
with active VM peers. The benchmark touches two bytes of each mapping.
It does not measure sequential memory bandwidth.

The four-worker socket result rose 5% on four vCPUs and fell 6% on
one vCPU. On one vCPU the individual medians were 169,244 / 155,611 /
160,179 versus 150,792 / 156,399 / 148,072. These ranges overlap.
The process construction times also moved in both directions.

On four vCPUs the baseline reported one allowed CPU despite using four.
The updated image reported all four. All workers occupied distinct CPUs
at the three sampled points in every four-vCPU transition trial. This
includes the integer loop after 48 socket pairs, mapping pairs or gettid
calls. The new compute-only median was 36.01 ms on four vCPUs and
114.74 ms on one. The samples cannot rule out migration between probes.

## After a large thread group

The first 192 PCB slots use the flat table. A directory extends the table
to 448 tasks. Previously the readiness bitmap covered 256 slots. Once a
thread occupied a higher slot, every subsequent readiness walk inspected
the unindexed rows even after those threads exited. The new bitmap covers
the entire table. Between dispatches Alter removes trailing empty rows
from scans, preserving live indices and the allocation for the next burst.

The control used the 448-task implementation at `7940ab59`. The second
image used the same disk with its Alter/Linux executable updated to
`aefe331d`. The other change in that executable concerns cached images
over 64 MiB. The console programs in this comparison are all under 1 MiB.
Run [thread-burst.c](../alter-linux/thread-burst.c) with
`-DTHREAD_COUNT=440` before the throughput tests. It creates and joins
two waves of threads and checks fork, exec and wait while they are live.
Require `THREAD-BURST-PASS` and wait one second before measuring. Boot
order was old, new, new, old, old, new. All six runs used four vCPUs.

| Work after the burst | Before | After |
| --- | ---: | ---: |
| UNIX socket pairs/s, one worker | 125,857 | 166,989 |
| UNIX socket pairs/s, four workers | 103,547 | 122,063 |
| getpid calls/s, four workers | 870,733 | 841,033 |
| Untouched 4 KiB mappings/s, four workers | 119,535 | 123,720 |
| Written 4 KiB mappings/s, four workers | 49,877 | 49,083 |
| 16 fork and wait cycles, ms | 12.715 | 11.684 |
| 16 fork, exec and wait cycles, ms | 31.306 | 29.756 |

For the four-worker socket test the individual boot rates were
103,455 / 103,547 / 104,790 and 122,063 / 122,713 / 119,043 pairs/s.
The one-worker increase was 33% and the four-worker increase was 18%.
Changes were smaller and mixed for the identity and mapping controls.
The four-worker compute control took 35.50 and 36.19 ms.

## UNIX streams with unrelated epoll registrations

On the same host with four pinned vCPUs, one calling thread wrote and
read a byte on a private stream socket pair. Each boot started with
32 empty epoll sets. The caller then added the same 24 unrelated UNIX
stream endpoints to each set and parked once in poll. The old disk
used the `7846ee59` runtime. The new one included the UNIX notification
change in `b80758c0`. Boot order was old, new, new, old, old, new.

| Watches | Old boot medians, ns/pair | New boot medians, ns/pair | Median before → after |
| --- | --- | --- | --- |
| 0 | 5,809 / 5,748 / 5,788 | 6,035 / 5,693 / 5,672 | 5,788 → 5,693 |
| 768 | 9,203 / 9,402 / 9,320 | 5,974 / 5,712 / 5,655 | 9,320 → 5,712 |

With populated sets this reduced time per pair by 39%. The empty-set
measurements overlap. A cached mask can rule out a watch list for a
pure read or write edge. Unknown masks, possible matches, hash collisions
and close events still take the exact registration path. The test
isolates the cost of unrelated subscriptions. Browser workloads have
different numbers of sets, watches and actual matches.

Build [epoll-unix-notify.c](../alter-linux/epoll-unix-notify.c) with
`gcc -O2 -Wall -Wextra -Werror -static -no-pie epoll-unix-notify.c -o notify`.
Run `./notify` in a fresh Debian console. For each series, divide the
printed nanoseconds by 2,048 and take the median of the seven samples
after two unreported warmups. Require `EPOLL-UNIX-NOTIFY-PASS` for
delivery, one-shot rearming and hangup checks.

## First writes by several threads

Each worker wrote one byte on each selected page of its own 2 MiB slice
of the same private anonymous mapping. In `dbf5df6d` the last faulting
thread replaced the previous writer's position. An adjacent store from
the first thread could then trigger another single-page operation,
including another stop and resume of active VM peers. In `e07b3f46` a
fixed table tracks 16 recent writers by task ID and VM group. Collisions
discard hints. Alpha still checks ownership and backing. The same VM
barrier applies to single pages and batches.

The table gives elapsed milliseconds for the entire group, including
two barriers. Run [anonymous-parallel.c](../alter-linux/anonymous-parallel.c)
with no arguments in a fresh console. For each row take the middle of
the three per-boot medians. For four vCPUs boot order was old, new, new,
old, old, new. On one vCPU the order was new, old, old, new, new, old.

| Access pattern | 1 vCPU before → after | 4 vCPUs before → after |
| --- | ---: | ---: |
| One writer, sequential | 1.338 → 1.412 | 1.461 → 1.458 |
| Four writers, sequential | 24.590 → 5.600 | 45.732 → 7.123 |
| Four writers, two in reverse | 24.460 → 5.488 | 49.724 → 7.083 |
| Four writers, every 16th page | 1.805 → 1.874 | 5.419 → 6.592 |

For the four forward writers on four vCPUs the individual medians were
46.218 / 45.716 / 45.732 and 7.145 / 7.043 / 7.123 ms. The 6.42×
improvement compares two versions on the same four vCPUs. With both
versions, four threads on one vCPU finished this fault-heavy workload
sooner than four threads on four vCPUs.

Sparse writes cannot use the adjacent-page batch. Their four-vCPU
medians were 5.605 / 5.360 / 5.419 and 6.634 / 4.918 / 6.592 ms.
The second group varied more and the median rose by 22%. The sparse
test ran last, after all three dense patterns.

## First reads and writes in the same reservation

The reader at `ac6e50df` keeps positions in up to four disjoint regions
of a new anonymous reservation. A thread reading the first page of a
later 2 MiB leaf can leave earlier leaves available for its peers. The
second adjacent read can then request the remaining zero pages in that
leaf together. Alpha still checks for existing backing. Skipped pages
within the same leaf use ordinary faults, which limits the benefit for
backward traversal.

This separate run used four pinned vCPUs. A is `dbf5df6d`, B is
`e07b3f46` with the writer change, and C is `ac6e50df` with both changes.
The nine fresh boots ran in order B C A, C A B, A B C. All times are
group medians in milliseconds. Each worker used its own 2 MiB slice.

| First access | A | B | C |
| --- | ---: | ---: | ---: |
| Four writers, every 16th page before any dense run | 4.163 | 4.151 | 4.098 |
| One reader, sequential | 0.621 | 0.524 | 0.541 |
| Four readers, sequential | 52.342 | 51.881 | 2.267 |
| Four readers, two in reverse | 72.254 | 71.476 | 29.631 |
| Four readers, every 16th page | 5.096 | 5.282 | 4.715 |
| One writer, sequential | 1.308 | 1.224 | 1.257 |
| Four writers, sequential | 53.544 | 5.624 | 5.660 |
| Four writers, two in reverse | 50.808 | 5.602 | 5.537 |
| Four writers, every 16th page after dense runs | 4.977 | 4.946 | 4.989 |

For four sequential readers the boot medians were 52.342 / 52.087 /
52.814 ms on A, 51.692 / 52.882 / 51.881 ms on B and 2.198 / 2.293 /
2.267 ms on C. The 23.09× ratio from A to C applies to first reads of
untouched pages. The mixed direction ratio was 2.44×. This series did
not reproduce the 22% increase for sparse writes in the earlier run.
Keep the two series separate because workload order changed.

On the host, build both variants from the same source at `ac6e50df`.

```sh
flags="-O2 -std=gnu11 -Wall -Wextra -Werror -no-pie -pthread -static"
gcc $flags anonymous-parallel.c -o writes
gcc $flags -DREAD_FIRST anonymous-parallel.c -o reads
```

Copy the binaries to the guest and run them in this order in each fresh
console.

```sh
set -e
for round in 1 2 3; do ./writes --sparse; done
sleep 1
./reads
sleep 1
./writes
```

Require five `ANONYMOUS-PARALLEL-PASS` markers. Each case times the
barriers and accesses for nine trials after a warmup. Mapping, checking
the data and unmapping are outside the timer. For the first row use
the median of the three sparse-only results within each boot.

### Separate reservations

Build both variants of [anonymous-parallel.c](../alter-linux/anonymous-parallel.c)
with the flags above. Run this sequence in each new guest.

```sh
set -e
./reads --separate
sleep 1
./reads
sleep 1
./writes --separate
sleep 1
./writes
```

Require four `ANONYMOUS-PARALLEL-PASS` markers. With `--separate` the
main thread reserves 2 MiB per worker in separate mmap calls before
starting the timer. The default mode divides one mapping into slices
of the same size. Alter may coalesce adjacent VMAs in either case.
The two modes use the same barriers, access order and page checks.
The read variant checks that pages are initially zero and that the
first write to a shared zero page stays private.

The previous policy at `ead06833` kept read positions only for the
latest reservation. At `32e4cc0a`, four positions can survive inserts
and unmaps outside their original reservations. A change to any part
of a reservation, even a page the reader has passed, retires all its
positions. The table also expires on protection changes.

Each row gives milliseconds for four workers together. Both series
used three fresh boots per revision, in order A B B A B A
on four vCPUs, then B A A B A B on one. A is the previous policy.
The host CPU masks matched before and after each run.

| First access | 1 vCPU before → after | 4 vCPUs before → after |
| --- | ---: | ---: |
| Separate, four readers forward | 20.506 → 1.720 | 52.793 → 2.079 |
| Separate, two readers in reverse | 27.171 → 15.239 | 72.241 → 29.868 |
| Separate, four readers every 16th page | 1.731 → 1.465 | 4.963 → 4.621 |
| One mapping, four readers forward | 1.302 → 1.285 | 1.953 → 1.888 |
| One mapping, two readers in reverse | 13.886 → 13.981 | 29.244 → 29.505 |
| Separate, four writers forward | 3.845 → 3.946 | 5.527 → 5.449 |
| Separate, two writers in reverse | 3.989 → 3.985 | 5.396 → 5.446 |
| Separate, four writers every 16th page | 2.175 → 1.978 | 4.801 → 4.721 |

On four vCPUs, four forward readers using separate reservations took
52.127 / 52.793 / 53.556 ms before and 2.075 / 2.079 / 2.328 ms after.
The 25.40× ratio measures the speedup for these first reads of untouched
pages. Readers of the same mapping could already batch adjacent faults. Reverse readers still faulted on most pages.

### Descending first reads

The first read at the high end of a 2 MiB interval remains a one-page
operation. If the next read is one page lower, Alter can request zero
pages from the start of that interval through the faulting page. It
invalidates only that prefix while the VM's other users are stopped.
Alpha checks for prior backing and records copy-on-write for the new
pages. It populates at most 64 entries in the initial page table walk.

A is `32e4cc0a` and B is `6c6e475d`. The read-first sequence and the
order of twelve fresh boots match the previous series. Values are
elapsed milliseconds for four workers, including barriers.

| First access | 1 vCPU before → after | 4 vCPUs before → after |
| --- | ---: | ---: |
| Separate, four readers forward | 1.628 → 1.419 | 2.138 → 2.046 |
| Separate, two readers in reverse | 14.519 → 1.429 | 29.693 → 2.054 |
| Separate, four readers every 16th page | 1.433 → 1.431 | 4.670 → 4.592 |
| One mapping, four readers forward | 1.303 → 1.295 | 1.860 → 1.886 |
| One mapping, two readers in reverse | 14.192 → 1.339 | 29.723 → 2.034 |
| Separate, four writers forward | 3.846 → 3.977 | 5.474 → 5.686 |
| Separate, two writers in reverse | 3.973 → 3.982 | 5.408 → 5.415 |
| Separate, four writers every 16th page | 1.931 → 2.026 | 4.795 → 4.755 |
| One mapping, four readers every 16th page | 1.381 → 1.368 | 4.553 → 4.414 |
| One mapping, four writers forward | 3.763 → 3.830 | 5.368 → 6.040 |
| One mapping, two writers in reverse | 4.281 → 3.940 | 5.465 → 5.529 |
| One mapping, four writers every 16th page | 2.114 → 1.990 | 4.827 → 4.756 |

For separate reservations with two descending readers, the four-vCPU
boot medians were 29.693 / 29.440 / 29.925 and 2.132 / 2.015 / 2.054 ms.
The speedup was 14.45× on four vCPUs and 10.16× on one. On both versions a
single vCPU performed this fault-heavy test faster than four vCPUs.

Four forward writers in one mapping took 5.359 / 5.440 / 5.368 ms
before and 6.448 / 5.465 / 6.040 ms after. The 12.5% increase prompted a
second four-vCPU series with writes first. In each guest run
`./writes --separate`, `./writes`, `./reads --separate`, then `./reads`
with a one-second pause between programs. The boot order was B A A B A B.

With writes first, the three boot medians for four forward writers
in one mapping were 5.419 / 5.365 / 5.660 and 5.422 / 5.448 / 5.433 ms.
The 12.5% increase did not recur. The table below shows the second
series separately because the order of operations changed.

| Four workers, writes first | Before (ms) | After (ms) |
| --- | ---: | ---: |
| One mapping, forward writes | 5.419 | 5.433 |
| Separate, forward writes | 7.035 | 6.913 |
| One mapping, two readers in reverse | 29.128 | 1.917 |
| Separate, two readers in reverse | 29.220 | 1.936 |

### First access with active VM peers

At `f785f75b`, Alter can ask Alpha to initialize exactly one absent,
writable anonymous page without stopping the other threads. This uses
the existing `FRESH_ANONYMOUS` operation. Alpha checks for existing
backing and verifies that all users of the address space are sealed.
It preserves every possible publication on a mapping error. Only a
confirmed decline permits the ordinary fault handler to retry. Range
construction, CoW detachment and large mapping release still stop
active peers.

An isolated first read can use this request. So can a write to the
leading page of a 2 MiB interval with a running peer. After that write,
the rest of the reservation remains eligible for a first read. This
matters in [syscall-throughput.c](../alter-linux/syscall-throughput.c).
The 2 MiB case stores a byte on the first page and reads the last byte,
then immediately unmaps. It measures neither a 2 MiB copy nor the time
to initialize 512 physical pages.

Compare `07fd8df6` with the new Alter binary using the same Debian disk
and a disposable snapshot for each boot. Use UID 1000 in isolated mode.
Pin each vCPU to its own host core. For four vCPUs run old, new, new,
old, new, old, old, new, new, old. For one vCPU reverse those labels.
Run six boots on each CPU count before the final four on each.

Build the [guest tests](../alter-linux/) with
`gcc -O2 -std=gnu11 -Wall -Wextra -Werror -pthread -static -no-pie`.
Use `-DTEAM_LARGE_PAGE` for `large` and the two `anonymous-parallel`
builds described above. In the guest, run the commands below in order.

```sh
set -e
./anonymous-peers
./anonymous-handoff
./reservation-lifetime
./anonymous-peers
./anonymous-peers
./large 1 --track-placement
./large 4 --track-placement
./reads --separate
./reads
./writes --separate
./writes
```

The [peer test](../alter-linux/anonymous-peers.c) checks every byte on
the first and last pages after racing stores, reads and pipe copyout.
All three invocations passed on every boot. The first table reports
aggregate operations per second, using seven samples after two warmups
and then the median of the five boot medians.

| Operation | 1 vCPU before → after | 4 vCPUs before → after |
| --- | ---: | ---: |
| Untouched, 1 worker | 202,236 → 196,636 | 200,807 → 202,205 |
| Untouched, 4 workers | 170,261 → 172,376 | 126,735 → 130,036 |
| Two bytes, 1 worker | 26,666 → 25,550 | 27,807 → 26,816 |
| Two bytes, 4 workers | 19,147 → 19,285 | 8,366 → 13,098 |

For four workers on four vCPUs, the five boot medians for the two-byte
test were 5,777 / 8,595 / 8,573 / 7,041 / 8,366 before and 12,546 /
13,098 / 12,735 / 13,121 / 13,207 after. The median rose by 56.6%.
With one worker the same test fell by 4.2% on one vCPU and 3.6% on four.
The before and after samples overlap in both cases. No improvement for
the single worker is apparent.

The second table reports milliseconds per trial for four workers with
separate 2 MiB reservations. Take the median of nine trials per boot,
then the median over boots. Timing includes the barriers and the first
accesses. It excludes allocation, content checks and release.

| First access | 1 vCPU before → after | 4 vCPUs before → after |
| --- | ---: | ---: |
| Read every page | 1.501 → 1.468 | 2.073 → 1.937 |
| Read every page, two in reverse | 1.679 → 1.653 | 2.225 → 2.139 |
| Read every 16th page | 1.416 → 1.318 | 4.689 → 1.755 |
| Write every page | 3.840 → 3.950 | 5.424 → 5.224 |
| Write every page, two in reverse | 3.921 → 3.987 | 5.411 → 5.346 |
| Write every 16th page | 1.996 → 1.920 | 5.443 → 4.810 |

The four-vCPU sparse read time fell by 62.6%. Contiguous writes still
use the existing run detector. Four forward writers took 2.9% longer
on one vCPU and 3.7% less time on four.

### First access in UtD mode

Repeat the preceding four-vCPU experiment with `negoto run --mode utd`.
Keep the same two images, CPU placement and UID. The order was new,
old, old, new, old, new, new, old, old, new. The last eight boots
followed a break for other tests. All 30 peer tests passed.

| Operation | Before (ops/s) | After (ops/s) |
| --- | ---: | ---: |
| Untouched, 1 worker | 195,053 | 189,410 |
| Untouched, 4 workers | 86,749 | 85,729 |
| Two bytes, 1 worker | 27,299 | 26,123 |
| Two bytes, 4 workers | 8,702 | 13,163 |
| getpid, 4 workers | 1,780,516 | 1,750,241 |
| UNIX 64 B, 4 workers | 137,020 | 139,955 |

The four-worker two-byte test measured 8,890 / 8,738 / 7,430 / 8,702 /
8,530 before and 7,701 / 13,227 / 12,843 / 13,333 / 13,163 after.
The first pair alone showed a 13.4% drop. The median of all five
rose 51.3%. With one worker it fell 4.3%. The getpid control also
varied, from 889,388 in the first new boot to 1,745,497–1,847,468 in
the next four. All samples are included.

With four separate reservations, reading every 16th page took 4.699 ms
before and 1.830 ms after (−61.1%). Writing every 16th page took
4.398 ms and 4.366 ms. Contiguous forward reads took 2.151 ms and
1.948 ms, and contiguous forward writes took 5.441 ms and 5.298 ms.

### Sparse reads and writes in both directions

Compare the Alter binaries at `f785f75b` and `1d6b05dc`. Use the same
UID 1000 setup as above. A write at the high edge of a 2 MiB leaf or
a later non-adjacent write in that leaf can now request a single fresh
page with live VM peers. A descending stream keeps its remaining lower
range in one slot. Skipping a gap consumes the hint for that gap. It
does not make the gap unavailable to the ordinary fault handler.
The checks for existing backing and the VM barriers for range changes
are unchanged.

Use the same [parallel test](../alter-linux/anonymous-parallel.c) for
all runs. Pass `--separate` for four reservations, no option for one
reservation, and `--sparse-alternate` to mix directions on every 16th
page. Each boot runs reads on four regions, reads on one, writes on
four, writes on one, then the two sparse cases with mixed directions.
Each of the four workers owns 2 MiB. In mixed runs, two start at the
last page and work backwards. All other runs start at the first page.

On four vCPUs, alternate new, old, old, new, old, new, new, old,
old, new. Reverse the labels for one vCPU. Run the first six boots on
four vCPUs, the first six on one and then the last four on each.
As above the entries are medians of five boot medians, in milliseconds
for all four workers together. Each boot median uses nine measurements.

| First access | 1 vCPU before → after | 4 vCPUs before → after |
| --- | ---: | ---: |
| Read, four regions, every 16th page | 1.274 → 1.211 | 1.773 → 1.873 |
| Read, one region, every 16th page | 1.222 → 1.191 | 1.733 → 1.718 |
| Read, one region, every 16th page, mixed directions | 1.482 → 1.191 | 2.928 → 1.614 |
| Write, four regions, every 16th page | 1.861 → 1.242 | 4.531 → 1.831 |
| Write, one region, every 16th page | 1.869 → 1.265 | 4.450 → 1.751 |
| Write, one region, every 16th page, mixed directions | 1.586 → 1.219 | 3.747 → 1.691 |
| Read, four regions, every page | 1.554 → 1.466 | 1.946 → 1.922 |
| Read, four regions, every page, mixed directions | 1.649 → 1.656 | 2.028 → 2.124 |
| Read, one region, every page | 1.336 → 1.355 | 1.790 → 1.827 |
| Read, one region, every page, mixed directions | 1.331 → 1.341 | 1.847 → 1.787 |
| Write, four regions, every page | 3.843 → 3.908 | 5.287 → 5.164 |
| Write, four regions, every page, mixed directions | 3.941 → 3.967 | 5.457 → 5.273 |
| Write, one region, every page | 3.952 → 3.883 | 5.219 → 5.280 |
| Write, one region, every page, mixed directions | 3.908 → 3.946 | 5.361 → 5.288 |

On four vCPUs the three sparse write times fell by 54.9–60.7%. A
mixed-direction sparse read took 44.9% less time. Forward sparse
reads over four separate regions took 5.6% longer. The five boot
medians for this case were 1.723 / 1.773 / 1.834 / 1.706 / 1.793 ms
before and 2.245 / 1.873 / 1.715 / 1.843 / 2.000 ms after. Contiguous
reads with mixed directions over four regions took 4.7% longer.
On one vCPU the sparse write times fell by 23.1–33.3%.

The earlier four-worker two-byte case measured 19,025 → 19,138 ops/s
on one vCPU and 12,777 → 12,949 on four. All 60 peer checks and all
120 parallel tests passed on these 20 boots. They check the resulting
bytes, including skipped pages and private writes after a shared zero
read, outside the timed interval.

Repeat with `--mode utd`, reversing the old and new labels. Use the
same number of boots on four vCPUs. For one vCPU, use just the first
six boots (three per build). All 48 peer checks and 96 parallel tests
passed. Times are in milliseconds.

| First access, UtD | 1 vCPU before → after | 4 vCPUs before → after |
| --- | ---: | ---: |
| Read, four regions, every 16th page | 1.321 → 1.266 | 1.760 → 1.745 |
| Read, one region, every 16th page | 1.244 → 1.244 | 1.762 → 1.778 |
| Read, one region, every 16th page, mixed directions | 1.482 → 1.199 | 2.893 → 1.611 |
| Write, four regions, every 16th page | 1.959 → 1.298 | 4.341 → 1.798 |
| Write, one region, every 16th page | 1.879 → 1.259 | 4.211 → 1.786 |
| Write, one region, every 16th page, mixed directions | 1.577 → 1.220 | 3.115 → 1.727 |
| Read, four regions, every page | 1.496 → 1.453 | 1.928 → 1.928 |
| Read, four regions, every page, mixed directions | 1.682 → 1.625 | 2.090 → 2.176 |
| Read, one region, every page | 1.306 → 1.418 | 1.799 → 1.796 |
| Read, one region, every page, mixed directions | 1.334 → 1.385 | 1.811 → 1.817 |
| Write, four regions, every page | 3.856 → 3.869 | 5.305 → 5.283 |
| Write, four regions, every page, mixed directions | 4.020 → 3.970 | 5.451 → 5.282 |
| Write, one region, every page | 3.874 → 3.808 | 5.340 → 5.291 |
| Write, one region, every page, mixed directions | 3.973 → 3.932 | 5.426 → 5.319 |

The sparse writes took 44.6–58.6% less time on four vCPUs and
22.6–33.7% less on one. On one vCPU, contiguous forward reads in the
same region took 8.6% longer. On four vCPUs, the four-worker two-byte
test measured 13,199 → 13,144 ops/s. The single-worker controls for
getpid, UNIX 64 B and untouched map/release fell by 4.3%, 5.7% and
5.5%, respectively. None of those controls exercise the sparse path.

## Futex wakes and two-thread handoffs

[futex-wake.c](../alter-linux/futex-wake.c) leaves up to 256 threads
blocked on one private word. With one or four callers, each thread
issues 1,024 wakes on another word and requires every return value to
be zero. The handoff rows use two threads and time 256 round trips.
Either thread can see the changed word before it tries to sleep. The
program checks every call and finally releases exactly 256 sleepers.

The table gives microseconds per wake across all callers or per round
trip between the two threads. It includes both trial barriers. Each
boot ran two warmups and seven measured trials for every row. The
[build and run instructions](../alter-linux/README.md#private-futex-wakeups)
use a fresh Debian console. All three images shared the same Debian
manifest, Mesa driver and kernel.

* A is `5b462ee0`.
* B is an intermediate build with only the timer change. A park or
  wake that leaves all deadlines unchanged skips the scan for the
  next alarm. A timed wait can expire on a different key, even during
  a zero-count wake.
* C is `0897b1ae`. The completion pass also skips unrelated untimed
  sleepers up to the first match, pending result or timed wait.

The four-vCPU order was B C A, C A B, A B C. The one-vCPU order was
C A, A C, A C.

| Sleepers | Work per interval | 1 vCPU A | 1 vCPU C | 4 vCPUs A | 4 vCPUs B | 4 vCPUs C |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 0 | One caller | 2.697 | 2.237 | 2.743 | 2.367 | 2.512 |
| 0 | Four callers | 2.729 | 2.313 | 4.534 | 4.672 | 4.638 |
| 0 | Round trip | 5.688 | 4.982 | 13.092 | 12.695 | 13.000 |
| 64 | One caller | 4.752 | 2.600 | 10.922 | 9.767 | 8.546 |
| 64 | Four callers | 4.830 | 2.701 | 5.144 | 4.306 | 4.524 |
| 64 | Round trip | 10.014 | 5.641 | 9.998 | 14.687 | 13.366 |
| 256 | One caller | 10.387 | 3.782 | 16.927 | 14.463 | 9.834 |
| 256 | Four callers | 10.466 | 3.794 | 8.684 | 6.311 | 5.013 |
| 256 | Round trip | 21.839 | 7.946 | 17.931 | 12.644 | 10.013 |

On four vCPUs with 256 sleepers and four callers, the three per-boot
medians went from 11.526 / 8.684 / 8.652 to 5.050 / 5.013 / 4.990 µs
per wake. Without sleepers the same test varied from 4.633 to 7.436 µs
on C. A shorter completion pass helps most when many unrelated tasks
are blocked. The selection pass still checks their keys.

At 64 sleepers, four-vCPU round trips took longer in all three C boots
than in any A boot. This also occurred with B alone. The same workload
improved on one vCPU. The number of round trips is fixed, but the number
of calls that actually block depends on when the other thread runs.

### Placement during the 64-sleeper handoff

Six more four-vCPU boots used `-DCHECK_PLACEMENT` in the order C A,
A C, C A. The observer sampled the guest CPUs before and after each
group of trials and counted successful waits and EAGAIN returns inside
the loop. The first row leaves guest placement to the scheduler. The
other rows use `sched_setaffinity` for the two participants. Times are
the median of three boot medians in µs per round trip.

| Guest CPUs | A | C |
| --- | ---: | ---: |
| Automatic (2, 3) | 10.343 | 13.140 |
| 0, 0 | 10.268 | 5.890 |
| 1, 1 | 9.479 | 11.928 |
| 2, 2 | 9.797 | 12.928 |
| 3, 3 | 9.631 | 11.909 |
| 0, 1 | 10.541 | 7.245 |
| 1, 2 | 10.028 | 13.055 |
| 2, 3 | 10.434 | 13.058 |
| 3, 0 | 11.139 | 7.657 |
| 0, 2 | 11.067 | 8.164 |
| 1, 3 | 10.047 | 13.051 |

Every pair including CPU 0, where Alter/Linux started, was faster
on C. The remaining pairs were slower. With automatic placement the
median number of successful waits and the median number of EAGAIN
returns were both one per 256 round trips on both builds. Across all
placements each of those medians was between zero and two. Each trial
still issued 512 wake calls. The workload mostly measures the cost of
alternating stores and wakes. It says little about waking a task that
actually slept on every turn.

## Blocking handoffs and pthread broadcasts

Twelve fresh boots compared main at `7fcec48a` with an experimental
x86-64 receiver. Both builds ran the same tests, with two warmups and seven
timed trials. With four vCPUs the order was trial, main, trial, main,
main, trial. With one vCPU it was main, trial, main, trial, trial, main.
Each cell gives the median of three boot medians in µs.

* The first row measures time per independent wake across all callers.
  The next two rows measure a round trip between alternating threads.
* Building [futex-wake.c](../alter-linux/futex-wake.c) with
  `-DCHECK_BLOCKING` requires both peers to sleep on each round trip.
  Every sample reported 128 successful waits in 64 round trips. The cost
  includes retrying a wake that arrived before its peer started waiting.
* [cond-handoff.c](../alter-linux/cond-handoff.c) broadcasts a new
  sequence number and waits for every worker to acknowledge it. The
  last three rows divide the elapsed time by 512 completed replies.

| Work | 1 vCPU main | 1 vCPU trial | 4 vCPUs main | 4 vCPUs trial |
| --- | ---: | ---: | ---: | ---: |
| Four independent wakers, 256 sleepers | 3.259 | 1.487 | 4.702 | 1.733 |
| Alternating turns, 64 sleepers | 5.629 | 3.529 | 12.657 | 21.268 |
| Alternating turns, 256 sleepers | 6.887 | 3.760 | 9.850 | 12.216 |
| Two sleeps per round trip, no other sleepers | 107.368 | 107.191 | 139.899 | 140.966 |
| Two sleeps per round trip, 256 other sleepers | 112.682 | 114.625 | 144.253 | 146.138 |
| Broadcast, 1 worker | 98.549 | 98.859 | 63.341 | 64.392 |
| Broadcast, 4 workers | 103.597 | 103.196 | 63.235 | 61.870 |
| Broadcast, 16 workers | 92.159 | 91.784 | 56.966 | 58.868 |

After 32 consecutive private wakes on one word returned zero, the trial
could route further matching calls to a receiver on the caller’s CPU.
The controller resumed handling calls before another thread could wait
on that word. This reduced the time for long runs of independent wakes.
On four vCPUs with 64 unrelated sleepers, the alternating pair took
12.501–13.004 µs on main and 13.939–44.882 µs in the trial. The runs
that required two sleeps showed little change. Alter keeps all wake
requests on the controller.

## Timer reads during a blocked handoff

On x86-64 the Alter supervisor can read the continuous HPET directly.
The two device reads still cost time in KVM. An instrumented build on
four vCPUs measured a median of 17,484 local counter ticks to sample the
timer and 2,660 to resume the PCB. The respective figures were 15,104
and 186 on one vCPU. These figures summarize blocks of 512 operations
in a separate condition variable run. The local ticks are not nanoseconds.

The production comparison uses fresh snapshots at `7fcec48a` and
`ec86aff9`. Both have the aligned futex word loads. The second
supervisor collects at most 16 runnable transitions between samples
of a continuous HPET. It uses counter deltas from its own fixed CPU
to locate each transition within the measured interval. Changes in
placement or priority, task retirement and actual CPU clock requests
close any affected interval. All other Linux clocks and alarm operations
retain the same timer reads.

For each CPU count use three fresh boots per revision. Alternate new,
old, old, new, new, old on four vCPUs and old, new, new, old, old, new
on one vCPU. Interleave the two configurations after each pair. Run
`futex-wake`, `futex-sleep` and `cond-handoff` as in the preceding
comparison with a one-second gap between programs. Then run
[thread-clock-bursts.c](../alter-linux/thread-clock-bursts.c) seven times.
Report microseconds per call, pair or worker reply as indicated.

| Work | 1 vCPU before | 1 vCPU after | 4 vCPUs before | 4 vCPUs after |
| --- | ---: | ---: | ---: | ---: |
| One caller, independent wake, no sleepers | 2.189 | 2.363 | 2.433 | 2.337 |
| Four callers, independent wake, no sleepers | 2.270 | 2.278 | 4.809 | 4.556 |
| Alternating turns, no sleepers | 4.967 | 4.715 | 12.728 | 12.048 |
| Alternating turns, 64 sleepers | 5.618 | 4.889 | 12.932 | 12.973 |
| Alternating turns, 256 sleepers | 6.954 | 6.482 | 11.185 | 10.355 |
| Two sleeps per round trip, no other sleepers | 122.399 | 24.227 | 139.146 | 64.364 |
| Two sleeps per round trip, 64 other sleepers | 108.516 | 25.143 | 142.591 | 66.088 |
| Two sleeps per round trip, 256 other sleepers | 111.542 | 29.318 | 147.028 | 68.547 |
| Broadcast, 1 worker | 98.544 | 20.675 | 63.561 | 30.573 |
| Broadcast, 4 workers | 102.325 | 17.398 | 62.334 | 25.027 |
| Broadcast, 16 workers | 91.876 | 15.052 | 57.013 | 17.716 |

On four vCPUs the two-sleep case without unrelated waiters took
137.965–143.602 µs before and 63.866–66.025 µs after. All configurations
still recorded 128 blocked waits for 64 pairs. The 16-worker broadcast
took 55.573–57.200 µs per reply before and 17.484–17.983 µs after.
Independent wakes have no runnable transition to combine. The one-caller
case with no sleepers on one vCPU rose 8%, from 2.167–2.192 to
2.226–2.579 µs across the three boots.

The semaphore ring also checks how virtual CPU time is distributed.
On one vCPU its process clock advanced 213.129 ms before and 205.797 ms
after, with wall times of 213.071 and 205.737 ms respectively. The
longest-running worker measured 105.335 and 103.387 ms inside its work
loops. Its virtual thread clock advanced only 67.454 and 66.189 ms.
The equal split applies while the previous sender is still runnable,
even when the receiver has already taken its turn. A stable total does
not imply precise per-thread timing.

## CPU time across a short chain of wakes

The semaphore ring assigns one turn at a time. A separate single-vCPU
trace recorded thread IDs and counter values for 21 complete rounds.
The receiver woke the next thread before the sender parked in 74 of
84 turns. Dumping this trace to the serial port delayed the final clock
call. All timings below use uninstrumented builds.

Repeat the preceding comparison at `ec86aff9` and `499e9f3e`. The latter
recognizes two consecutive private single wakes within 4 ms in the same
thread group, CPU and priority class. When the receiver wakes a third
participant while its sender is still runnable, it can get the sender's
unobserved share of their overlap. The [clock documentation](../../nanami/servers/apps/alter/linux/linux-supported-syscalls.md)
lists the conditions and exclusions.

Use three fresh boots per build and configuration, starting with one
vCPU. Alternate new, old, old, new, new, old on each CPU count,
interleaving the configurations after each pair. Each cell is the
median of three boot medians, with seven runs per boot. All 84 runs
passed the thread and process clock bounds. The first table shows
milliseconds for each worker's 64 turns on one vCPU.

| Work per turn | Work loops before | Thread clock before | Work loops after | Thread clock after |
| --- | ---: | ---: | ---: | ---: |
| 200 µs | 13.959 | 21.866 | 13.910 | 15.806 |
| 400 µs | 26.605 | 40.598 | 26.430 | 29.653 |
| 800 µs | 52.084 | 76.860 | 52.130 | 58.996 |
| 1,600 µs | 103.402 | 65.745 | 103.382 | 99.603 |

On one vCPU, the process clock advanced 206.123 ms before and
205.617 ms after. Wall time was 205.824 and 205.577 ms. The thread
clocks now rank these four workers in order of work performed. The
longest turn's median per-run difference from elapsed work time
went from −37.657 ms to −3.843 ms over 64 turns.

The second table shows the same workload on four vCPUs. A wake
between CPUs retains the ordinary per-CPU accounting. Runnable time
can overlap even though the ring serializes the work loops.

| Work per turn | Work loops before | Thread clock before | Work loops after | Thread clock after |
| --- | ---: | ---: | ---: | ---: |
| 200 µs | 13.582 | 16.471 | 13.554 | 16.607 |
| 400 µs | 26.323 | 38.836 | 26.396 | 35.911 |
| 800 µs | 52.038 | 64.820 | 52.256 | 64.202 |
| 1,600 µs | 103.366 | 110.871 | 103.226 | 113.707 |

The longest worker's difference rose from 7.689 to 10.580 ms on four
vCPUs. Process time also exceeded wall time (235.728 vs 226.419 ms
after the change). The work loops use a monotonic clock and include
preemption. The thread clocks include work outside the loops. Neither
measurement provides the missing kernel execution counters.

Selected median latencies from the same boots, in microseconds per pair
or worker reply, show mixed changes. For example, the four-worker
broadcast on four vCPUs ranged from 22.811–23.422 µs before and
22.352–25.187 µs after.

| Work | 1 vCPU before | 1 vCPU after | 4 vCPUs before | 4 vCPUs after |
| --- | ---: | ---: | ---: | ---: |
| Two sleeps per round trip, no other sleepers | 24.247 | 24.112 | 66.115 | 63.670 |
| Two sleeps per round trip, 64 other sleepers | 25.069 | 26.356 | 67.065 | 64.815 |
| Two sleeps per round trip, 256 other sleepers | 29.831 | 28.794 | 68.225 | 66.723 |
| Broadcast, 1 worker | 21.016 | 20.935 | 30.292 | 29.129 |
| Broadcast, 4 workers | 17.105 | 17.193 | 22.971 | 25.114 |
| Broadcast, 16 workers | 14.998 | 15.152 | 17.653 | 17.795 |

### When vCPUs share host cores

One additional four-vCPU boot of `6c6e475d` ran the unmodified
[`thread-clock-bursts`](../alter-linux/thread-clock-bursts.c) ten times
per placement in the order below. Each entry in the first column is the
host core assigned to the corresponding QEMU vCPU thread, from 0 to 3.
Process and monotonic times are medians per invocation. The last column
sums the increase in runnable wait time in the four host threads'
`/proc/<pid>/task/<tid>/schedstat` over the entire group of ten.

| Host cores | Passed | Process time (ms) | Wall time (ms) | Host wait for ten runs (ms) |
| --- | ---: | ---: | ---: | ---: |
| 0, 1, 2, 3 | 10/10 | 237.5 | 227.7 | 320 |
| 0, 1, 2, 2 | 4/10 | 280.3 | 219.2 | 715 |
| 0, 0, 1, 1 | 5/10 | 310.7 | 215.3 | 1,105 |
| 0, 1, 2, 3 | 10/10 | 235.9 | 226.1 | 264 |

Alter sees a runnable guest thread even while the host deschedules its
vCPU. The estimates can include this delay. The host statistics cover
other guest work too, so subtracting that total from the process clock
would be incorrect. Pin each vCPU to its own idle core when reproducing
the clock bounds. The test keeps the same bounds under contention.

## Repeated dynamic exec

A warm credentialed exec used to query file size and version separately
after each open. The loader now receives both from the opened inode.
That saves one stat on a cache hit for the executable and one for its
ELF interpreter. Each open still checks permission on its own inode.
An uncached read still checks the version after reading.

We compared `27a0abf4` with the combined open and stat path on four
pinned vCPUs using one or four independent processes. The regular-user
profile ran new, old, old, new, old, new. The root profile ran old, new,
new, old, new, old. Both ran from disposable qcow2 snapshots in isolated
mode. Before timing each boot, run `exec-cache` and `exec-self` plus
`exec-access` for the regular user.

Build [exec-parallel.c](../alter-linux/exec-parallel.c) dynamically
with `cc -O2 -Wall -Wextra -Werror` and run it in the guest's home directory.
One child re-executes 64 times, or four children each re-execute 16 times.
The table reports total elapsed milliseconds including fork and wait.
The last row is a separate fork/exec/wait loop using `/usr/bin/true` from
[debian-performance.c](../alter-linux/debian-performance.c), run three
times per boot. Take the median of five values per boot for each re-exec
case and nine for the loop, then the median across boots.

| Work | UID 1000 before → after (ms) | UID 0 before → after (ms) |
| --- | ---: | ---: |
| Absolute path, 1 child | 69.381 → 69.654 | 70.116 → 69.210 |
| Absolute path, 4 children | 75.396 → 75.950 | 75.079 → 74.057 |
| `/proc/self/exe`, 1 child | 70.338 → 68.831 | 69.304 → 69.067 |
| `/proc/self/exe`, 4 children | 74.347 → 75.246 | 74.890 → 73.708 |
| 16 fork, exec, wait cycles | 28.843 → 28.677 | 28.728 → 28.664 |

The changes range from a 2.1% decrease to a 1.2% increase in elapsed
time. The removed stat is visible in the host request counts. These
measurements do not show a consistent speedup for a complete exec.
The measurements predate the compatibility retry for servers that
reject the optional output and used servers that accepted it.

## Concurrent appends

The POSIX server used to request file size immediately before writing a
file opened with `O_APPEND`. At `07fd8df6` ext2 selects the end of the
inode in the same dispatch as the write. At startup POSIX selects the
original sequence if ext2 lacks append support. It never retries a write
after an ambiguous error. See the [request tests](posix-io.md).

Build [append-parallel.c](../alter-linux/append-parallel.c) with `cc -O2
-Wall -Wextra -Werror`. Run it twice from the guest home directory after
the exec checks above. Each sample writes 1,024 records of 64 bytes in
total. One or four processes each have their own open file description.
Start timing just before releasing the children through a pipe. Stop after
reaping them, then verify record contents, order and length. The control
uses `pwrite` with interleaved offsets and no `O_APPEND`. There is no
durability barrier in this workload.

Each invocation rotates the four cases and discards the first round. Take
the median of ten measurements per boot, then the median across three
boots per build. On four pinned vCPUs the regular user ran old, new, new,
old, new, old. The other two groups ran new, old, old, new, old, new. Both
builds used the combined executable open, the same Debian archive and the
same A9N revision. The earlier build predates the compatibility retry for
executable opens, the gate for ordinary Unix socket disconnect messages
and the ext2 size guard. Each timed file fits in 64 KiB. The test does not
trigger any of those error paths.

| File operation | UID 1000, 1 vCPU (ms) | UID 1000, 4 vCPUs (ms) | UID 0, 4 vCPUs (ms) |
| --- | ---: | ---: | ---: |
| Append, 1 process | 10.189 → 8.270 | 9.986 → 8.314 | 10.259 → 8.084 |
| Append, 4 processes | 10.722 → 8.665 | 10.780 → 8.779 | 10.738 → 8.698 |
| Positioned, 1 process | 8.238 → 7.927 | 8.105 → 8.154 | 8.091 → 7.925 |
| Positioned, 4 processes | 8.581 → 8.245 | 8.437 → 8.539 | 8.593 → 8.428 |

The four-process append time fell by 18.6% on four vCPUs as UID 1000. The
corresponding positioned writes took 1.2% longer. Across all six cases
appends took roughly 17–21% less time. The four-process cases still took
longer than the single-process cases. The filesystem continues to
serialize writes to the same inode.

A separate compatibility check used the new POSIX and Alter binaries with
the earlier ext2 provider. The regular and root profiles each ran the full
record and offset checks twice on four vCPUs. Both followed the older
request sequence. Those boots are excluded from the table.

## Four workers after a helper exits

An automatically placed fork can start on the supervisor's CPU. The
first shared-VM child can use that CPU while the creator returns home.
Before `c4855fbb`, subsequent automatic assignments rotated through
CPUs 1–3 on a four-CPU system. If the creator joined a helper and
then started a new pool, that pool could leave CPU 0 idle. The
[per-creator rotation](../../docs/architecture.md#supervised-linux-cpu-affinity)
lets the later pool use all allowed CPUs. Explicit affinity masks and
fixed policy placements keep their existing rules.

Compare `7ba0f587` (A) with `c4855fbb` (B). Only Alpha changed in the
boot archive. From Nanami Shell, run
`negoto run -b /alter/linux/debian-user d` to start Debian as UID 1000.
Follow the
[transition test](syscall-latency.md#parallel-computation-after-a-syscall-burst).
Test the default layout first and then `--pool`. The first layout has
three children plus their creator. The second joins one short-lived
helper and then runs four new workers while the creator waits. On four
vCPUs, also run the one- and four-worker throughput controls shown
[below](#computation-after-utd-socket-and-mapping-calls).
Use fresh boots A B B A B A on four vCPUs, then B A A B A B on two.

Times are milliseconds for all four workers to finish, excluding the
first trial of each case. APIC counts include the first trial. Each
boot has six trials of four cases per layout.

| vCPUs | Work | Creator A | Creator B | Pool A | Pool B |
| ---: | --- | ---: | ---: | ---: | ---: |
| 4 | Compute | 36.989 | 38.344 | 61.552 | 38.885 |
| 4 | UNIX socket pairs then compute | 38.801 | 39.845 | 63.286 | 39.527 |
| 4 | Map and unmap then compute | 38.799 | 39.102 | 63.121 | 39.088 |
| 4 | gettid then compute | 37.488 | 38.683 | 61.920 | 37.806 |
| 2 | Compute | 88.502 | 61.478 | 116.287 | 60.938 |
| 2 | UNIX socket pairs then compute | 89.483 | 62.177 | 117.197 | 61.867 |
| 2 | Map and unmap then compute | 89.929 | 62.340 | 117.783 | 62.300 |
| 2 | gettid then compute | 89.158 | 61.472 | 115.836 | 61.663 |

In the four-vCPU pool run the workers used APIC IDs 2, 3, 1, 2 on
A and 2, 3, 1, 0 on B in the first measured compute trial. Across the
three boots with each revision, immediately after the burst, all four
CPUs were in use in 0/72 pool trials on A and 72/72 on B. The creator
run used all four CPUs in 72/72 trials on both revisions and its
medians increased by 0.8–3.7% on B.

On two vCPUs the pool moved from four workers on CPU 1 to two on
each CPU. With a participating creator, A placed three workers on
CPU 1 and one on CPU 0 in the same compute trial. B used both CPUs
evenly here too. This explains why just counting distinct CPUs at
the sample points can miss a change in load distribution.

Here are the aggregate throughput controls on **four vCPUs**.

| Operations per second | 1 worker A | 1 worker B | 4 workers A | 4 workers B |
| --- | ---: | ---: | ---: | ---: |
| getpid | 1,021,998 | 1,006,981 | 849,795 | 856,740 |
| UNIX 64 B | 173,476 | 180,357 | 123,238 | 130,757 |
| 4 KiB untouched | 146,611 | 145,686 | 126,526 | 119,667 |
| 4 KiB written | 77,484 | 75,843 | 50,685 | 49,441 |
| 2 MiB untouched | 195,956 | 194,386 | 126,847 | 127,338 |
| 2 MiB written | 25,563 | 26,876 | 13,146 | 13,222 |

The 4 KiB untouched rate with four workers fell 5.4%, while UNIX
socket throughput with four workers rose 6.1%. These changes are
smaller than the benefit in the later pool. This comparison tests
how the runnable workers are placed. It does not change the work
needed to serve a socket request or release a mapping.

## Computation after UtD socket and mapping calls

Compare `c4855fbb` (A) and `26bf79a1` (B) on the same four-vCPU Debian
system. Both use the updated Alpha worker placement. The only binary
changed between runs was Alter/Linux. Use
`negoto run --mode utd -b /alter/linux/debian-user d` and the
[programs below](#reproduction). Boot in order B A A B B A. In each
boot run these commands as UID 1000 from the home directory.

```sh
./transition > creator
./transition --pool > pool
for workers in 1 4
do
    ./syscall-throughput "$workers" --track-placement > "base-$workers"
    ./large "$workers" --track-placement > "large-$workers"
done
```

The [transition test](syscall-latency.md#parallel-computation-after-a-syscall-burst)
times 48 operations followed immediately by a dependent integer loop.
The compute control omits the operations. The initial thread participates
in the creator run. In the pool run it waits for four new workers.
Each time below is the median of three boot medians in milliseconds,
excluding trial zero of each case in each boot.

| Work | Creator A | Creator B | Pool A | Pool B |
| --- | ---: | ---: | ---: | ---: |
| Compute | 36.813 | 37.028 | 37.071 | 37.538 |
| UNIX socket pairs then compute | 115.474 | 38.151 | 114.731 | 38.715 |
| Map and unmap then compute | 114.985 | 38.913 | 115.622 | 39.306 |
| gettid then compute | 37.085 | 36.891 | 37.551 | 37.022 |

With both layouts combined, all four workers were on distinct CPUs
immediately after the socket calls in 0 of 30 measured trials on A
and 30 of 30 on B. After the mapping calls the counts were 1 of 30
and 29 of 30. B still put workers together during all six socket
warmups. The [placement rule](../../docs/architecture.md#temporary-placement-for-synchronous-linux-requests)
needs a gap on the supervisor CPU before it changes later decisions.
The strict `--require-spread` check includes warmups and fails here.

The throughput control below measures sustained operations per second.
A trial that declined every move while VM peers were active cut the
four-worker 2 MiB map and unmap rate from 82,231 to 36,985 in one
pair of boots. B retains temporary placement for dense runs. In the
three-boot medians the largest drop in this table was 1.8% for written
2 MiB mappings with four workers.

| Work | 1 worker A | 1 worker B | 4 workers A | 4 workers B |
| --- | ---: | ---: | ---: | ---: |
| getpid | 2,463,971 | 2,581,071 | 1,760,747 | 1,846,662 |
| UNIX socket pairs | 170,327 | 181,165 | 140,289 | 141,593 |
| Untouched 4 KiB mappings | 143,442 | 145,844 | 101,069 | 100,484 |
| Written 4 KiB mappings | 70,046 | 73,976 | 61,504 | 60,981 |
| Untouched 2 MiB mappings | 192,343 | 197,464 | 87,157 | 87,336 |
| Written 2 MiB mappings | 26,103 | 26,346 | 13,922 | 13,675 |

For a two-vCPU check, run the transition tests once on B and once on
A. Pool times after socket calls were 113.50 ms on A and 62.22 ms on
B. After mapping calls they were 113.50 ms and 62.43 ms. Both CPUs
were in use immediately after the burst in 14 of 24 pool trials on A
and 23 of 24 on B, including controls and warmups.

## Thread creation and retained memory

A sealed thread sharing a VM needs its management root, PCB and possibly
an isolated receiver. The page tables and frame directories belong to
the VM owner. Alpha previously allocated a 2 MiB arena per root slot
even for these threads. At `ade494f5` it reserves 256 KiB for a new slot
of this kind. A slot with a full arena keeps using that arena. If a
shared child later needs a private VM on exec, Alpha acquires a full
arena before detaching it. The original root and PCB stay in the small
arena until reap. Both arenas are reset for reuse by that slot.

Build [thread-burst](../alter-linux/README.md#large-thread-groups) with
`-DTHREAD_COUNT=440` and run `./thread-burst --measure` once per fresh
4 GiB Debian console boot. Use the same static binary on `24466070`
(A) and `ade494f5` (B). The guest Alter executable was byte-identical.
Pin vCPU *i* to host core *i* before timing. Check the masks again
after the final join. Use three pairs of boots per configuration.
The table gives medians over three boots for each round. Both rounds
run in one process in each boot.

* **Create** measures all 440 calls to `pthread_create` using monotonic
  time. Work done by newly runnable threads can overlap the loop.
* **Live** is the drop in `MemFree` from just before the loop to after
  a separate fork, exec of `/bin/true` and wait with the threads alive.
* **Joined** is the drop from the same starting point to after the
  joins. Both deltas include guest stacks, caches and metadata pools.

In each repetition, run isolated and UtD on four vCPUs, then isolated
and UtD on one. For the first and third repetitions, the four boot
pairs in that order are BA, AB, AB and BA. Reverse every pair in the
second repetition.

| Mode | CPUs | Round | Build | Create (ms) | Live (MiB) | Joined (MiB) | Individual creation times (ms) |
| --- | ---: | ---: | --- | ---: | ---: | ---: | --- |
| Isolated | 1 | 1 | A | 289.42 | 1191.48 | 1191.48 | 287.36, 338.28, 289.42 |
| Isolated | 1 | 1 | B | 143.61 | 135.48 | 135.48 | 143.10, 145.40, 143.61 |
| Isolated | 1 | 2 | A | 99.00 | 0.07 | 0.07 | 99.04, 98.22, 99.00 |
| Isolated | 1 | 2 | B | 97.91 | 0.07 | 0.07 | 97.71, 97.91, 98.99 |
| Isolated | 4 | 1 | A | 345.45 | 1183.48 | 1183.48 | 345.45, 355.86, 342.53 |
| Isolated | 4 | 1 | B | 187.10 | 143.48 | 143.48 | 189.29, 186.66, 187.10 |
| Isolated | 4 | 2 | A | 136.20 | 0.07 | 0.07 | 133.44, 146.14, 136.20 |
| Isolated | 4 | 2 | B | 132.99 | 0.07 | 0.07 | 132.95, 132.99, 135.73 |
| UtD | 1 | 1 | A | 291.88 | 1191.48 | 1191.48 | 293.90, 291.88, 289.56 |
| UtD | 1 | 1 | B | 143.39 | 135.48 | 135.48 | 143.63, 143.39, 142.86 |
| UtD | 1 | 2 | A | 98.81 | 0.07 | 0.07 | 98.81, 100.63, 98.25 |
| UtD | 1 | 2 | B | 98.48 | 0.07 | 0.07 | 99.36, 98.48, 98.26 |
| UtD | 4 | 1 | A | 337.32 | 1183.48 | 1183.48 | 388.49, 337.32, 334.58 |
| UtD | 4 | 1 | B | 185.65 | 135.48 | 135.48 | 185.65, 184.46, 187.76 |
| UtD | 4 | 2 | A | 133.30 | 0.07 | 0.07 | 132.95, 133.30, 133.92 |
| UtD | 4 | 2 | B | 138.46 | 0.07 | 0.07 | 136.51, 138.62, 138.46 |

The first round used 1,040–1,056 MiB less RAM and took 45–51% less
time to create the threads. Memory is allocated in pools and alignment
can leave gaps, so the difference exceeds the 770 MiB saved by shrinking
440 individual arenas. Joining the workers leaves the arenas available
for reuse. In each boot the second round used 68 KiB more. The second
creation loop changed less, including a 3.9% increase on four UtD vCPUs.
Four vCPUs took longer than one for this serial creator with hundreds
of new threads trying to park. The creation loop ends before the workers are released.

An additional boot of B for each configuration ran
`./thread-burst --shared-exec` with 440 workers. All eight child execs
kept the marker in the parent and started with zero in the new image.

### Thread creation beyond the first IPC identifier boundary

Repeat the test with `-DTHREAD_COUNT=440 -DTHREAD_ROUNDS=32`.
At `ade494f5` the first four-vCPU UtD run stopped at native PID 8192
during fault resolver setup with 816,422 pages free. The next shell
fork failed at PID 8193. Both identifiers set a message source bit.
The [PID allocator](../../nanami/src/nanami_core/process.rs)
in `e8e5d158` skips these ranges without reusing a PID or changing A9N.

Both builds in this comparison use `e8e5d158`. For A only, replace
`nanami/src/nanami_core/alpha/threads.rs` with the file from `24466070`
to use full arenas for shared threads. Keep the interpreter, userland,
kernel and all other files in the boot archive identical. The order for
four UtD vCPUs was BA, AB, BA. Interleave one isolated four-vCPU AB
pair, one UtD single-vCPU BA pair and one isolated single-vCPU AB pair
after the first BA pair. Keep the same pinning as above.

Each cell gives the median time in milliseconds to create 440 threads
over rounds 2–32, separately for each boot.

| vCPUs | Mode | A | B |
| ---: | --- | ---: | ---: |
| 1 | Isolated | 99.20 | 99.58 |
| 1 | UtD | 99.92 | 99.46 |
| 4 | Isolated | 134.10 | 133.67 |
| 4 | UtD | 134.17, 133.55, 134.06 | 134.43, 133.33, 134.32 |

All 12 runs completed 14,080 thread creations and joins plus 32
fork/exec/wait cycles each. In every boot, `MemFree` after joining
dropped 68 KiB from the first to the second round and was then
identical through round 32. In four-vCPU UtD the median of the three boot
medians was 134.06 ms for A and 134.32 ms for B, a 0.2% increase.
The difference seen in the short test's second round was smaller
over the longer run. Individual loops could take longer in either
build.

## Reproduction

The host was a four-core Intel N150 without SMT running Linux
`6.12.116+deb13-amd64`, QEMU 10.0.13 and KVM. Guests used `-cpu host`,
4 GiB of RAM, one, two or four vCPUs, HPET, an AHCI snapshot disk, VirtIO
networking and a 1920×1080 VirtIO display. The A9N revision was
`7b53bfc4cf768b2dee84297bbf1e40a7947e4925` throughout. No other build
or VM ran during the timed workloads.

Before the first workload, read the vCPU thread IDs from QEMU's
`info cpus` and verify ownership with [host_affinity.py](../negoto/host_affinity.py).
Set each vCPU thread's host affinity to the core of the same number.
Check the masks before and after the run. Leave QEMU helper threads
at their defaults. The guest uses ordinary scheduler placement except
for the explicit CPU pairs in the placement check. Record
APIC IDs for each worker and check the middle IDs of the transition test
for workers left together on a single CPU.

Build the following programs once with GCC 14.2.0 in `tests/alter-linux`.
Use the same binaries for every boot.

```sh
flags="-O2 -std=gnu11 -Wall -Wextra -Werror -no-pie"
gcc $flags -pthread -static syscall-throughput.c -o syscall-throughput
gcc $flags -pthread -static -DTEAM_LARGE_PAGE syscall-throughput.c -o large
gcc $flags -pthread -static smp-transition.c -o transition
gcc $flags debian-performance.c -o debian-performance
gcc $flags -pthread -static -DTHREAD_COUNT=440 thread-burst.c -o thread-burst
```

Start `negoto run -b /alter/linux/debian d`, copy the binaries to a
fresh directory under `/tmp` and run the commands in order. Include the
thread burst only in the separate experiment above. Check every exit
status and each program's pass marker.

```sh
set -e
./syscall-throughput 1 --track-placement > single
./syscall-throughput 4 --track-placement > multi
./syscall-throughput 1 --track-placement --family > single-family
./syscall-throughput 4 --track-placement --family > multi-family
./transition > transition-log
./debian-performance > process-log
./large 1 --track-placement > large-single
./large 4 --track-placement > large-multi
```

Use [the throughput parser](syscall_throughput.py) for each log with the
actual CPU and worker counts. Pass `--family` for the identity suite.
The rate sums operations across workers and divides by the time from
the earliest start to the latest finish. Each batch follows a barrier.
Two warmup rounds precede seven measured rounds. A socket operation
is a 64-byte writev and recvmsg pair on a private stream socket pair.
Each mapping operation includes munmap. The write variant checks the
first and last bytes. Keep 4 KiB and 2 MiB runs separate.

For [the transition test](syscall-latency.md#parallel-computation-after-a-syscall-burst)
use [smp_transition.py](smp_transition.py) with the matching `--cpus`
value. It reports APIC IDs immediately after each burst and takes the
median of trials 1–5 for each case, discarding trial zero. Add
`--require-spread` to reject any trial, including warmups, in which the
workers leave a CPU unused.
The process test runs three trials per boot. Its elapsed times include
child exit and the parent's wait, with `/usr/bin/true` in the exec case.
