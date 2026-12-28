# Alter/Linux on one, two and four KVM CPUs

Use the same x86-64 Debian binaries to check syscall throughput, process
creation, parallel computation and guest CPU clocks. Run isolated and
Under the Desk (UtD) as separate series. Start each workload from a fresh
snapshot. A successful functional test on a single CPU does not establish
that four workers can use four CPUs.

## Reproduction

For a reference configuration use KVM, `-cpu host`, 4 GiB of RAM, HPET,
an AHCI snapshot disk, VirtIO networking and a 1920×1080 VirtIO display.
Use a host with at least four physical cores. Record the host, toolchain,
OS and QEMU versions, disk and kernel hashes, and Nanami and A9N revisions.
Keep the guest archive, A9N and other components fixed across comparisons.
Do not run builds, other VMs or profilers while timing.

Before the first workload, read the vCPU thread IDs from QEMU's
`info cpus` and verify ownership with [host_affinity.py](../negoto/host_affinity.py).
Set each vCPU thread's host affinity to the core of the same number.
Check the masks before and after the run. Leave QEMU helper threads
at their defaults. The guest uses ordinary scheduler placement except
for the explicit CPU pairs in the placement check. Record
APIC IDs for each worker and check the middle IDs of the transition test
for workers left together on a single CPU.

Use at least three pairs of fresh boots per CPU count. Alternate the
order of the reference and candidate. Keep raw outputs, per-boot medians
and comparisons under the repository's ignored `out/` directory. Compare
the medians across boots and inspect the range before drawing conclusions.
Keep cold, warmed and post-burst samples separate.

Build the following programs once in `tests/alter-linux`.

```sh
flags="-O2 -std=gnu11 -Wall -Wextra -Werror -no-pie"
gcc $flags -pthread -static syscall-throughput.c -o syscall-throughput
gcc $flags -pthread -static -DTEAM_LARGE_PAGE syscall-throughput.c -o large
gcc $flags -pthread -static smp-transition.c -o transition
gcc $flags debian-performance.c -o debian-performance
gcc $flags -pthread -static -DTHREAD_COUNT=440 thread-burst.c -o thread-burst
```

Start `negoto run -b /alter/linux/debian d`, copy the binaries to a fresh
directory under `/tmp` and run the commands in order. Check every status
and pass marker. To check the effect of idle thread slots, repeat the suite
in a separate boot after running `./thread-burst`.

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

## Four workers after a helper exits

Run `./transition` and `./transition --pool` in that order. The first
layout uses three workers and their creator. The second joins a helper,
then starts four workers while the creator waits. On four vCPUs, compare
the placement of all four at the beginning of each burst, before the
integer loop and after it. Inspect the compute control alongside socket,
mapping and gettid bursts. A policy can improve placement in one layout
while slowing the other.

## Computation after UtD socket and mapping calls

Use `negoto run --mode utd -b /alter/linux/debian-user d` and repeat the
placement check as the regular user. Keep the workloads in the same
order as in isolated mode. This covers the transition from a synchronous
call to local computation, where temporary service placement can affect
the next part of the program. See the
[placement rule](../../docs/architecture.md#temporary-placement-for-synchronous-linux-requests).

```sh
./transition > creator
./transition --pool > pool
for workers in 1 4
do
    ./syscall-throughput "$workers" --track-placement > "base-$workers"
    ./large "$workers" --track-placement > "large-$workers"
done
```

## UNIX streams with unrelated epoll registrations

Build [epoll-unix-notify.c](../alter-linux/epoll-unix-notify.c) with
`gcc -O2 -Wall -Wextra -Werror -static -no-pie epoll-unix-notify.c -o notify`.
Run `./notify` in a fresh Debian console. For each series, divide the
printed nanoseconds by 2,048 and take the median of the seven samples
after two unreported warmups. Require `EPOLL-UNIX-NOTIFY-PASS` for
delivery, one-shot rearming and hangup checks.

## First access with active VM peers

Run the [anonymous memory checks](../alter-linux/README.md#anonymous-mapping-first-access-and-release)
before measuring. Build `anonymous-peers`, `anonymous-handoff` and
`reservation-lifetime` from the same-named sources with the flags below.

```sh
flags="-O2 -std=gnu11 -Wall -Wextra -Werror -no-pie -pthread -static"
gcc $flags anonymous-parallel.c -o writes
gcc $flags -DREAD_FIRST anonymous-parallel.c -o reads
```

Compare four threads using separate reservations with four threads in
one reservation. Check the bytes after racing reads, stores and pipe
copyout on the same pages. A first read and a first write can require
different work. Repeat the sparse tests in both directions to catch
unwanted prefetch into unused pages.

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
./reads --sparse-alternate
./writes --sparse-alternate
```

## Blocking handoffs and pthread broadcasts

Follow the [futex instructions](../alter-linux/README.md#private-futex-wakeups)
for the default build, `-DCHECK_PLACEMENT` and `-DCHECK_BLOCKING`.
An alternating pair can complete many rounds without sleeping. Inspect
the number of successful waits before interpreting elapsed time as wake
latency. In the blocking version require 128 waits in 64 round trips.
Run [cond-handoff](../alter-linux/README.md#pthread-broadcast-and-reply)
separately and divide its elapsed time by the number of completed replies.

## CPU time across a short chain of wakes

Follow the [CPU clock tests](../alter-linux/README.md#thread-cpu-clock).
Check busy and sleeping threads, a peer clock, migration, exit, and a
short relay of blocking waits. Report process and thread CPU estimates
alongside elapsed time. The [clock implementation](../../nanami/servers/apps/alter/linux/linux-supported-syscalls.md)
uses placement, runnable intervals, priority and observed wakeups.
It cannot observe native scheduler switches.

### When vCPUs share host cores

For a separate contention control, keep four guest CPUs and give two of
them the same physical host core. Run `thread-clock-bursts` repeatedly.
A host pause can be charged to a runnable guest. The short handoff test
can then exceed its tolerance. Keep these runs separate from the
one-vCPU-per-core comparison and report failed runs as well as passes.

## Repeated dynamic exec and concurrent appends

Use the [exec checks](../alter-linux/README.md#re-exec-through-procfs) as
the regular user. Compile [exec-parallel.c](../alter-linux/exec-parallel.c)
dynamically with `cc -O2 -Wall -Wextra -Werror`. Run it in the guest home
directory. Compare 64 execs in one child with 16 per child in four
children. Elapsed time includes fork and wait. Check the separate
`/usr/bin/true` loop from `debian-performance` as well.

Run [append-parallel](../alter-linux/README.md#parallel-append-and-shared-offsets)
in the same directory. Inspect the file contents, order and length after
all children exit. Compare independent opens in append mode with the
interleaved `pwrite` control. Neither timing includes a durability barrier.

## Thread creation and retained memory

A sealed thread sharing a VM needs its management root, PCB and possibly
an isolated receiver. The page tables and frame directories belong to
the VM owner. Alpha previously allocated a 2 MiB arena per root slot
even for these threads. It now reserves 256 KiB for a new slot
of this kind. A slot with a full arena keeps using that arena. If a
shared child later needs a private VM on exec, Alpha acquires a full
arena before detaching it. The original root and PCB stay in the small
arena until reap. The slot retains the small arena. The full arena
then becomes available to other slots for private VMs or frame nodes.

Alpha selects the lowest free root slot for a process and the highest
free slot for a sealed thread that shares a VM. This keeps full arenas
in use for private address spaces when many threads start and stop.
Both searches use the same bitmap and can take the last free slot.
When a large VM exits, Alpha can reuse its additional frame node
arenas across root slots after [revoking their contents](../../docs/architecture.md).
To check reuse under a changing process mix, start a browser, navigate
between two local pages and close it. Repeat in the same desktop and
record `MemFree` and the remaining browser processes after each exit.
Compare later cycles separately from the initial library and image loads.

Run `./thread-burst --measure` once per fresh boot with 4 GiB of memory.
The [large thread group test](../alter-linux/README.md#large-thread-groups)
runs twice in one process. Compare both rounds in isolated and UtD mode
on one and four vCPUs.

* **Create** measures all 440 calls to `pthread_create` using monotonic
  time. Work done by newly runnable threads can overlap the loop.
* **Live** is the drop in `MemFree` from just before the loop to after
  a separate fork, exec of `/bin/true` and wait with the threads alive.
* **Joined** is the drop from the same starting point to after the
  joins. Both deltas include guest stacks, caches and metadata pools.

In another fresh boot, use `./thread-burst --shared-exec` to verify
that a child can acquire a private address space and execute while the
parent's threads remain alive.

Use `./thread-burst --exec-each` on a fresh boot to vary the child's
slot. This adds one shared child after each worker starts. The parent
checks that exec replaced the shared mapping and waits for the child
before starting the next worker. Compare the drop in `MemFree` after
joining 440 threads with the drop in `--measure`. Only one child needs
a private VM at a time. The first round should avoid retaining 440
private arenas, and the second should reuse the thread slots. Include
the execs and waits when reporting the time for this loop.

### Thread creation beyond the first IPC identifier boundary

Build with `-DTHREAD_COUNT=440 -DTHREAD_ROUNDS=32` and run with `--measure`.
Compare the first round with the median of the remaining rounds. Check
for continued memory loss after joining every group. The
[PID allocator](../../nanami/src/nanami_core/process.rs) must skip ranges
reserved for IPC source bits without reusing an identifier. Verify that
a new shell can still fork, then try [both browsers after more than
16,000 launches](browser-workers.md#after-more-than-16000-thread-launches).

## Private memory after child exit

Run [private-reuse](../alter-linux/README.md#private-memory-after-child-exit)
in a fresh Debian console with 4 GiB of RAM. Compare isolated and UtD
on one and four vCPUs. Keep the one-page fork and wait control separate.
Sum the four `ns` fields for batches 0 through 3. This includes the
creation and exit of 256 children, the page checks and the waits.
For the drop in `MemFree`, subtract the last `after-kib` from each of
the following readings.

* Batch -1 `before-kib` covers the control and the large mappings.
* Batch 0 `before-kib` covers only the large mappings.
* Batch 0 `after-kib` covers the last 192 children after warmup.

Repeat with `./private-reuse --wide` on a fresh boot. Check that the
four large batches report `bytes=20971520` and compare them separately
from the default 6 MiB runs. This exercises nine or ten full 2 MiB
intervals per child, depending on the alignment of the mapping.

On x86-64 a private large mapping can use a 2 MiB Frame. Releasing
its backing can make a whole pool of 512 small Frames available for a
later large allocation. A resident page or temporary alias prevents
reuse of that pool. Use the `physical-memory` host tests to verify the
reuse of the actual RAM and node and the handling of failed revocations.
The guest checks data and permissions without assuming a frame size.
