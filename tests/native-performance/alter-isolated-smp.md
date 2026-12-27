# Alter/Linux on one and four KVM CPUs

These measurements use the default isolated mode on x86-64. They cover
syscall throughput, parallel computation immediately after a syscall burst,
and the time spent creating and reaping processes. They describe one host.
Each figure is the median of the per-boot medians from three fresh boots.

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

## Reproduction

The host was a four-core Intel N150 without SMT running Linux
`6.12.116+deb13-amd64`, QEMU 10.0.13 and KVM. Guests used `-cpu host`,
4 GiB of RAM, one or four vCPUs, HPET, an AHCI snapshot disk, VirtIO
networking and a 1920×1080 VirtIO display. The A9N revision was
`7b53bfc4cf768b2dee84297bbf1e40a7947e4925` throughout. No other build
or VM ran during the timed workloads.

Before the first workload, read the vCPU thread IDs from QEMU's
`info cpus` and verify ownership with [host_affinity.py](../negoto/host_affinity.py).
Set each vCPU thread's host affinity to the core of the same number.
Check the masks before and after the run. Leave QEMU helper threads
at their defaults. The guest uses ordinary scheduler placement. Record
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
use [smp_transition.py](smp_transition.py) with `--cpus 1` or `--cpus 4`
and `--require-spread`. It checks the APIC IDs immediately after each
burst and takes the median of trials 1–5 for each case, discarding trial zero.
The process test runs three trials per boot. Its elapsed times include
child exit and the parent's wait, with `/usr/bin/true` in the exec case.
