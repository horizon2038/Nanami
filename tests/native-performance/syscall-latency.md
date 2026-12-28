# Raw syscall latency on x86-64

Use a dedicated test disk and an unmodified x86-64 Linux kernel with built-in
initramfs, serial, UNIX sockets and epoll support. Build the executable once
and reuse the same bytes on every guest. The reference launcher creates a
temporary newc archive without requiring root or a Linux installation.

```sh
gcc -O2 -std=gnu11 -Wall -Wextra -Werror -static -no-pie \
    tests/alter-linux/syscall-latency.c -o syscall-latency
python3 -c 'from pathlib import Path; Path("latency.dat").write_bytes(b"N" * 65536)'
python3 tests/native-performance/syscall_latency.py --kernel "$KERNEL" \
    --accel kvm --cpus 8 10 12 14 --helpers 2 --guest-cpu 0 --executable syscall-latency \
    --fixture latency.dat --out linux-kvm-1
```

For the Alpha VM experiment, add `-DBENCH_VM_WORKER` to the compiler command
and pass `--vm-worker` to both `syscall_latency.py` and `compare_syscalls.py`.
Use the same extended executable in every arm. The option adds three rows
of 256 samples each and raises the placement check count from 62 to 68.
The ordinary series still has 31 rows including the empty timing bracket.

- `first_write_4096` times the first store after an anonymous
  `MAP_NORESERVE` reservation. This flag excludes the one-page prefault hint.
- `munmap_dirty_4096` releases an ordinary anonymous page after a read and
  a write outside the timed region.
- `map_write_unmap_4096` includes the ordinary reservation, store, content
  checks and release. These are separate trials with different setup.
  Adding the first two medians does not reconstruct the third.

Select CPU IDs appropriate for the host. Match the pinning, 4 GiB memory,
vCPU count and QEMU CPU model on both systems. Use host for KVM and max
for TCG. Collect at least two fresh boots for each system and accelerator.

The launcher starts Linux paused, pins each vCPU thread by its QMP thread
ID and resumes the VM. Linux init sets its own affinity to the requested
guest CPU. Use one socket and one thread per core on both VMs. Run the
whole matrix twice, once with `--cpus 8` and once with `--cpus 8 10 12 14`.
Set the matching Nanami guest topology with
`-smp 1,sockets=1,cores=1,threads=1` or `-smp 4,sockets=1,cores=4,threads=1`.
Use the same disk image and record each core count in a separate JSON.
Both tests measure latency on one application thread, even on four cores.
The executable checks the APIC ID before and after each case, outside the
timed interval. Keep vCPU assignments identical across runs.

For the dedicated Nanami benchmark image, use a copy of the boot list
with `@fork-local 4` replaced by `@placement 4 0` to keep priority-4 tasks
on guest CPU 0. Retain the normal boot policy in production. Install both
files in the Debian rootfs under `/usr/local/bin`. Run
`BENCH_GUEST_CPU=0 /usr/local/bin/syscall-latency` in the Debian bundle
with both `--mode isolated` and `--mode utd` and save stdout. Check exit
status 0 and the final pass marker. Boot each run from its own snapshot.
The file tests include filesystem implementation costs. Record the actual
backing in the metadata since the Linux reference uses an initramfs.

Supply a JSON object describing revisions, kernel and binary hashes, QEMU
settings, CPU placement and backing stores. Compare each accelerator separately.

```sh
python3 tests/native-performance/compare_syscalls.py \
    --metadata metadata.json --output syscall-benchmark.json \
    --kvm-linux linux-kvm-*/serial.log --tcg-linux linux-tcg-*/serial.log \
    --kvm-isolated isolated-kvm-*/stdout --tcg-isolated isolated-tcg-*/stdout \
    --kvm-utd utd-kvm-*/stdout --tcg-utd utd-tcg-*/stdout
```

Each case warms up 48 times. LFENCE and RDTSC bracket one raw syscall.
The clock case explicitly issues a syscall. Setup, validation, restoring
the socket or mapping, and child reaping happen outside the interval.
`fork_parent` ends on return to the parent. The mmap cases exclude first
touch. `timer_floor` measures an empty bracket. No floor is subtracted.

To include file teardown, build with `-DBENCH_FILE_LIFECYCLE` and pass
`--file-lifecycle` to both Python tools. The original `mmap_file_64k`
times the syscall alone. Its first read and unmap occur after the stop
timestamp. Each new row uses the same 64 KiB private, read-only mapping
and checks that the first byte is N.

- `munmap_file_touched_64k` times only the unmap after the first read.
- `file_map_read_unmap_64k` includes the map, checked one-byte read,
  and unmap. This measures the work through teardown with a warm fixture.
  It does not touch every page or force a cold disk read.

Both rows use 48 warmups and 256 samples each. Combining all three
extensions gives 37 rows with 74 placement checks. This mode is
separate from the standard 31-row series.

To measure a full child lifecycle, compile with `-DBENCH_FORK_WAIT` and
pass `--fork-wait` to both `syscall_latency.py` and `compare_syscalls.py`.
This adds `fork_and_wait` after `fork_parent`. It includes the raw fork,
the child's exit, the parent's wait and the returned PID check. The
parent checks the child's exit status after each interval. The 48
warmups and 256 samples each create and reap a separate child. Combining
this option with `-DBENCH_VM_WORKER` and `--vm-worker` produces 35 rows
and 70 placement checks. Keep the default periodic series separate.
The two fork rows are independent samples and may experience different
scheduling delays.

TSC measurements include preemption and guest scheduling. By default the
conversion to nanoseconds uses the guest monotonic clock over the entire run.
Check the calibration against the virtual TSC rate. A change in the clock
ratio can move the apparent syscall latency and empty bracket together.

On KVM the Linux launcher records `kvm_tsc_hz` in each manifest. Use
`syscall_latency.kvm_tsc_hz(call)` with a QMP command function in the
Nanami launcher while the VM is paused. If every vCPU in every KVM boot
reports the same positive frequency, supply this integer in Hz as
`metadata.json` field `qemu.kvm_tsc_hz`. The comparison then uses that
rate for KVM, and retains the guest calibration, `guest_ns` and raw
`tsc_ticks` for each case. TCG and physical runs keep their own calibration.
If the virtual rate is unavailable or inconsistent, omit the field.

## Comparing scheduled runs

Use the host-local start time with seconds and an explicit UTC offset
for both the filename and `metadata.start`. For example, a one-vCPU run
started in Japan at 11:53:58 on 22 December 2026 has the filename
`bench/2026-12-22T11:53:58+09:00-syscall-benchmark.json`. The four-vCPU
file uses its own start. The shared `pair_start` includes build time.

Before discarding a temporary build, collect a small manifest for
the kernel, ext2 and Alpha. Pass the actual ELF paths with the same
basenames on each run. The first call takes no previous manifest.

```sh
python3 -B tests/native-performance/syscall_payload.py \
  "$previous/kernel.elf" "$previous/ext2_server" "$previous/alpha" \
  --output "$old_manifest"
python3 -B tests/native-performance/syscall_payload.py --previous "$old_manifest" \
  "$current/kernel.elf" "$current/ext2_server" "$current/alpha" \
  --output "$audit"
python3 -B tests/native-performance/syscall_trend.py "$before" "$after" \
  --audit "$audit" --output "$trend"
```

The trend reader accepts matched, pinned KVM and TCG captures with
per-boot KVM TSC frequencies. It checks the workload, input, Linux kernel,
placement, boot count, summary and clock metadata. A different A9N ELF
hash requires an audit with matching full-file hashes for that pair,
the same entry point and identical loadable segments. The audit covers
the program ranges and omits symbol resolution by a loader. Check the
Alpha launch symbols separately before attributing a change to one service.
Each trend includes every boot median, the Linux control and both Alter
modes. A change exceeding 10% in either direction triggers review. The
two-boot comparison alone gives no evidence of statistical significance.

Median and tail values use nearest ranks within a boot. The comparison
uses the median of the per-boot medians. Values
above one in `utd_over_linux` indicate higher latency on UtD. Inspect
individual boots and the timer floor before interpreting small differences.

## Parallel computation after a syscall burst

Build the x86-64 transition check with
`gcc -O2 -Wall -Wextra -Werror -static -no-pie -pthread tests/alter-linux/smp-transition.c -o smp-transition`.
Run it on each fresh boot with the topology described below. It uses four
workers even in the single-CPU control. Require exit zero and
`TRANSITION-PASS`. Each row reports the APIC ID of every worker at the start
of a burst, immediately before a dependent integer loop and immediately
after the loop. The only timing calls are outside that entire interval.

Run `./smp-transition --pool` separately to test a process that has
already created a thread. It starts and joins a short-lived helper,
then creates all four workers and waits for them to finish. In the
default run, the initial thread does one share of the work itself.
Capture one file per invocation. Compare the two layouts on one, two
and four vCPUs using the same compiler flags and host CPU pinning.

Each worker does 48 socket write/read pairs, 48 untouched 4 KiB map/unmap
pairs, 48 raw gettid calls or just the loop. The case order rotates. The
reported time runs from the earliest worker start to the last worker
finish. Discard trial 0 for each case and compare the median of trials
1–5 with the compute control. Inspect the middle APIC IDs to detect
workers left on the same CPU after a burst, even when aggregate syscall
throughput improves.

Validate one log with `python3 tests/native-performance/smp_transition.py
--cpus 4 stdout`. Add `--require-spread` to require every vCPU in the
middle sample of each trial, including the warmup. The parser preserves
all three APIC IDs per worker and reports the median elapsed nanoseconds
after warmup.

## Concurrent throughput

See [Alter/Linux on one, two and four KVM CPUs](alter-isolated-smp.md) for
the isolated-mode setup and the follow-up test after a large thread group.

Run on x86-64 guests with synchronized TSCs, one socket, no SMT and APIC
IDs numbered from zero. Use ordinary placement on Nanami for this test.
The reference guest pins worker i to CPU i. Compare one and four vCPUs
using the same host assignments as the latency test.

```sh
gcc -O2 -std=gnu11 -Wall -Wextra -Werror -static -no-pie -pthread \
    tests/alter-linux/syscall-throughput.c -o syscall-throughput
python3 tests/native-performance/syscall_latency.py --kernel "$KERNEL" \
    --throughput --accel kvm --cpus 8 10 12 14 --helpers 2 \
    --executable syscall-throughput --fixture latency.dat --out linux-team-kvm-4
```

Install that ELF in the Debian bundle. Run
`/usr/local/bin/syscall-throughput auto --track-placement`
on each fresh boot and save stdout and the exit status. Check exit status zero.
Replace `auto` with `1` and `4` in separate invocations to vary the number of
workers independently of the number of cores. Inspect the APIC IDs in the
output since several workers may share a CPU. To parse one four-worker log
from a four-core VM, run the following command.

```sh
python3 tests/native-performance/syscall_throughput.py --cpus 4 --workers 4 stdout
```

Each worker uses its own socket pair and operates in the same address space.
One operation is a raw getpid, a 64-byte writev and recvmsg pair, or a
private 4 KiB mmap and munmap pair. The write variant stores one byte,
reads it back and checks the last byte for zero before unmapping.
To exercise one 2 MiB leaf, build a separate copy with
`-DTEAM_LARGE_PAGE` and give it a distinct output name. Keep its results
separate from the 4 KiB runs since the record names are identical.
The write variant still checks only the first and last bytes.
Workers synchronize before each batch. The program checks the APIC ID at
both ends. By default a mismatch fails the run. With `--track-placement`
it emits `TEAM-TRACK-CAL` and `TEAM-TRACK` records with both CPU IDs. Use
that mode on both sides of a comparison when a change in placement is
expected. Check `apic` and `apic_after` for each worker. Equal endpoints
cannot exclude a round trip between samples. Linux init continues to use
the strict check. The reported rate divides the total
operations by the interval from the earliest start to the latest finish.
This includes scheduling gaps between workers. The common interval measures
overlap of elapsed time, including preemption. It cannot establish CPU
utilization. Two warmup rounds precede seven measured rounds with rotating
case order. Compare medians per boot and retain the individual samples.

### Concurrent identity queries

For the family and job-control suite, run the following for each worker
count and pass `--family` to the parser as well.

```sh
/usr/local/bin/syscall-throughput 4 --track-placement --family >stdout
python3 tests/native-performance/syscall_throughput.py --cpus 4 --workers 4 --family stdout
```

Each worker makes 2,048 raw calls per batch. The cases are getpid, getppid,
getpgrp and alternating getpgrp/getppid. The mixed case counts individual
calls. Keep the parent and process group stable throughout. The benchmark
checks each reply against IDs read before starting the workers. Use
`tests/alter-linux/utd-family.c` separately to test changes during a run.

## Separate physical boots

Boot Linux and both Alter modes directly on the same x86-64 machine. Use a
dedicated test disk. Keep firmware settings, online cores, SMT sibling load,
power settings and storage conditions consistent. Build once and verify the
same ELF and fixture hashes on every installation.

```sh
gcc -O2 -std=gnu11 -Wall -Wextra -Werror -static -no-pie -DBENCH_BARE_METAL \
    tests/alter-linux/syscall-latency.c -o syscall-physical
python3 -c 'from pathlib import Path; Path("latency.dat").write_bytes(b"N" * 65536)'
sha256sum syscall-physical latency.dat
```

Use the hardware APIC ID of the selected logical processor. On Linux,
check the `processor` and `initial apicid` fields in the same entry of
`/proc/cpuinfo`. Match the ID on Nanami using the core placement in
the dedicated boot list. CPU indices can differ across OSes. For example,
if Linux CPU 0 and Alpha core 0 both refer to APIC ID 0, use
`@placement 4 0` on the test image and collect stdout as follows.

```sh
# Linux
BENCH_APIC_ID=0 taskset -c 0 ./syscall-physical ./latency.dat
# Alter, once per boot in the selected mode
BENCH_APIC_ID=0 ./syscall-physical ./latency.dat
```

The physical build refuses a reported hypervisor and checks the APIC ID
at both ends of each case. It prefers full topology IDs and falls back to
the 8-bit initial ID on older CPUs. With that fallback, verify that IDs are
unique on the test machine. A clear hypervisor bit and matching CPU signatures
alone cannot establish that the same physical machine was used. Record the
boot provenance, OS revisions, hashes and disk conditions in a separate
metadata file. Include a stable machine label and the decimal APIC ID,
for example `{"bare_metal":{"machine":"lab-1","apic_id":0}}`. Omit `qemu`.

Collect two or more distinct boots per system and keep the physical results
in their own file. The comparison rejects missing CPU checks, mixed CPU
signatures, repeated captures and VM inputs. The ratios under
`comparisons.bare_metal` use only these physical runs.

```sh
python3 tests/native-performance/compare_syscalls.py --bare-metal \
    --metadata physical.json --output syscall-benchmark-physical.json \
    --linux linux-physical-*.log --isolated isolated-physical-*.log \
    --utd utd-physical-*.log
```

## Separate KVM counter diagnostic

Build the same C file with `-DBENCH_KVM_STATS`. Use that identical diagnostic
ELF on both systems. Keep its results separate from the normal latency runs.
For Linux use the launcher above with `--kvm-stats` and a new output folder.
Linux init sends markers to the serial console. For Alter use the test VM
with QEMU user networking, the default host address 10.0.2.2 and a dedicated
loopback UDP listener on port 18087. After setting affinity, before resuming
the VM, attach the observer to the existing QMP connection. Here `call`
takes a command name and keyword arguments, returning the QMP result.

```python
from pathlib import Path
from syscall_kvm_stats import BatchStats
from time import sleep

stats = BatchStats(call)
try:
    call('cont')
    launch_guest_benchmark()
    while not guest_finished():
        stats.poll()
        sleep(0.01)
    stats.poll()
    stats.save(Path('kvm-stats.json'))
finally:
    stats.close()
```

Poll from before the first marker until after the last marker. Run one
diagnostic VM at a time. Analyze each capture with

```sh
python3 tests/native-performance/syscall_kvm_stats.py guest-output kvm-stats.json
```

The benchmark spins on the TSC for 480 million ticks on each side of a
batch. The observer reads cumulative KVM counters with `query-stats` and
matches QOM paths to vCPU indices. Snapshots near the midpoint of each
guard bracket the batch. Two further snapshots one sixth of a guard from
each marker allow measuring the adjacent background rate. A marker span that
disagrees with the calibrated duration by at least a quarter of one guard,
or a missing snapshot, excludes the affected batch. Keep the rejection
list. Check the empty bracket and the CPUID loop before interpreting data.

The counters cover the entire vCPU, including interrupts, guard time,
48 warm-ups per syscall case, setup and cleanup inside each iteration.
For example, the nonempty recvmsg case also sends data, and mmap includes
the matching munmap. The CPUID control only measures 2,048 iterations.
Use `quiet_exits / quiet_ns` to assess background activity. Counter classes
can overlap. An exit count gives neither the individual reason for each
exit nor its duration. Do not subtract an assumed exit cost from latencies
or extrapolate the result to bare metal.

### Checking serial traffic

Use a separate diagnostic run with a file-backed COM1 and a fresh QEMU
text trace (`-serial file:serial.log -D uart.trace -d trace:serial_read,trace:serial_write`).
For Alter, pass `uart=SerialActivity(Path('serial.log'), Path('uart.trace'))`
to `BatchStats` while keeping the UDP markers. Import both classes from
`syscall_kvm_stats`. Use a single UART and verify a known line of output
is visible in both files. Tracing slows I/O, so keep these timings separate.

`uart_vm` reports changes in the output byte count and QEMU device reads
and writes across all vCPUs between the same two snapshots as the KVM
counters. LSR reads use register 5. Writes at offset 0 represent transmitted
data when the divisor latch is disabled. Additional polling can produce
more reads than writes. KVM `io_exits` also includes other port devices.
Old captures without UART observation omit this field.

### Isolating x86 context costs

The freestanding multiboot probe runs only on the boot vCPU of a one- or four-vCPU
VM. It requires NASM, QEMU and x86-64 with FSGSBASE, AVX and XSAVEOPT.
Run it from a writable work directory. Use the same distinct host CPU
IDs as the syscall runs. Supply one or four pins in vCPU order.

```sh
python3 tests/native-performance/context_probe.py --accel kvm --helper 2 --cpus 8
python3 tests/native-performance/context_probe.py --accel tcg --helper 2 --cpus 8
python3 tests/native-performance/context_probe.py --accel kvm --helper 2 --cpus 8 10 12 14
python3 tests/native-performance/context_probe.py --accel tcg --helper 2 --cpus 8 10 12 14
```

Each case runs once to warm up, followed by five measured batches of
8192 iterations by default. The probe reverses case order on alternate
passes. Use `--samples 10` for five passes in each direction.
The guest reads the TSC around each loop. It exchanges
batch numbers through shared RAM so there is no serial or port I/O for
markers. The host reads the KVM exit counter before releasing the guest
and after observing completion. This interval can include host scheduling
and background exits. Compare the empty loop with the CPUID control and
inspect individual batches for variation. TCG reports TSC ticks only.

The `same_root` case combines an XSAVEOPT/XRSTOR pair using one save area,
a write of FS base and the inactive GS base, and a CR3 comparison. It
omits scheduling, IPC and all OS code. Use it to isolate instructions on
a particular host. Confirm their effect separately in the actual guest.

The `roundtrip_*` cases use two TLS switches and two CR3 checks per
iteration with XCR0 set to 7 (x87, SSE, AVX). The two images have
different YMM0 values. The guest checks both after the timed interval.
The `dirty` variants write YMM0 with an extra vector load before each
round trip, including in the control. The peer never uses vector instructions.

| Suffix | Operations during one guest → peer → guest round trip |
| --- | --- |
| `control` | Keep only TLS switches and CR3 checks. |
| `fpu` | Save and restore both ways using XSAVEOPT and XRSTOR. |
| `ts` | Set CR0.TS on entry and clear it with CLTS on return. |
| `ts_mov` | Set CR0.TS on entry and write the original CR0 on return. |
| `guest` | Save and restore the guest around the `ts` sequence. |
| `discard` | Restore the initial peer image on entry and skip saving it on return. Save and restore the guest normally. |

The probe runs with interrupts disabled. It does not exercise #NM,
migration, or preemption. The discard case models a receiver that has
finished its request and will start each new request with fresh state.
An interrupted receiver may still have live registers. The separate
`read_cr0`, `write_same_cr0` (read then write), `clts_clear` (TS already
clear), `ts_clts` and `ts_mov` loops isolate the control register costs.

`fpu_roundtrip` contains per-pass differences between `fpu` and `control`
in ticks per round trip and their median. `savings_vs_full_fpu` subtracts
each alternative from `fpu` in the same pass. Positive values indicate
shorter round trips. When QMP reports the KVM TSC frequency, the probe
also gives the median in ns. Each difference includes two context
transfers. These are instruction costs in a standalone VM. The probe
does not run an IPC or measure the time saved by changing a kernel.

## Raw entry cost

Build a static x86-64 guest and run it in a fresh process with stable
credentials, parent and group. Keep the guest CPU fixed. Save the output
from every boot, including the calibration line.

```sh
gcc -O2 -Wall -Wextra -Werror -static -no-pie \
    tests/alter-linux/utd-entry.c -o utd-entry
./utd-entry
```

The empty case has the same register constraints as a raw call. Each of
five rounds rotates the case order. After 64 warmup calls per case it
measures 2,048 individual intervals and 16 batches of 128 calls. Each
batch uses only two timestamps. The comparison with the reference value
is outside the individual interval. Inside the batch an accumulator checks
all replies. Compare batches and individual intervals separately. Neither
has the empty cost subtracted.

Require exit status zero, 40 FLOOR rows and FLOOR-PASS. FLOOR-CAL gives the
initial APIC ID, TSC delta, monotonic elapsed ns and diagnostic flag. Divide
elapsed ns by TSC delta for ns per tick. Each FLOOR row starts with case
and round, followed by four triplets of p10, p50 and p95 ticks. The first
triplet covers the full individual call. The other triplets are zero in
normal builds. The last two fields are the median batch ticks and the batch
size. Divide the former by the latter for ticks per call. The reported
p50 is the upper middle sample. Compare the median across rounds per boot.

UTD_TRACE_PAGE is exclusively for an instrumented private test guest.
When compiled with that address and run with the argument `split`, the
guest expects the receiver to record the low 32 bits of the TSC on entry
and before reply in the first two words of that test page. The remaining
triplets measure delivery, receiver execution and return. They include
the diagnostic timestamps and fences. Do not add their percentiles or
use these timings as normal throughput measurements.
