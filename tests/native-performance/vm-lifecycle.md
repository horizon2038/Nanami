# Mapping lifetime measurements on x86-64

Use the Debian guest, a dynamically linked PIE, and a regular input file whose first 64 KiB are all ASCII N. Copy the executable into the guest with execute permission. Invoke it using its absolute path so that the forked child can exec the same image. Keep the guest task on one vCPU and use the same placement for both versions.

```sh
gcc -O2 -fPIE -pie -Wall -Wextra -Werror tests/alter-linux/vm-lifecycle.c -o vm-lifecycle
gcc -O2 -fPIE -pie -Wall -Wextra -Werror -DVM_TRACE tests/alter-linux/vm-lifecycle.c -o vm-trace
```

## Timed boot

Run `/usr/local/bin/vm-lifecycle /usr/local/bin/latency.dat`. Require exit status zero and LIFE-PASS. There are two warmup rounds followed by twelve recorded rounds. Each round rotates the order of mapping sizes and workloads. Every workload gets a new private read/write mapping. The file descriptor is read-only. Anonymous sizes are 1, 16 and 512 pages. The file size tested is 16 pages.

* LIFE rows contain round, source, page count, workload, mmap ticks, access ticks and munmap ticks. Map leaves memory untouched. Read and first touch one byte. Seq and random write all 4096 bytes in every page in ascending or deterministically shuffled page order. Validation takes place outside the three intervals. The program checks the private writes against the original file after all rounds.
* CHILD rows contain round, ticks until fork returns in the parent and ticks from just before encoding the exec timestamp until entry to main in the child. The latter includes 16 hexadecimal digits of formatting, exec and the dynamic loader. The return pipe transfer is outside both measurements. This is a warm executable with the same environment as the parent.
* LIFE-CAL contains elapsed TSC ticks and elapsed nanoseconds from raw CLOCK_MONOTONIC around the full run. Multiply the ticks of each sample by the latter divided by the former. For a lifetime, sum the three stage samples from the same row before taking a median. Report individual boot medians, then their median. Leave the cost of the fences and TSC reads in the result.

## Separate diagnostic boot

Use a four-vCPU TCG guest with the task on CPU 0. Compile the host observer against the QEMU plugin API v5 header for the installed emulator. Use the exact unstripped kernel ELF from the boot archive to resolve the entry addresses.

```sh
gcc -O2 -Wall -Wextra -Werror -fPIC -shared -I"$QEMU_SRC/include/qemu" \
    $(pkg-config --cflags glib-2.0) tests/native-performance/vm-events.c -o vm-events.so
plugin=$(python3 tests/native-performance/vm-events.py vm-events.so "$KERNEL_ELF")
```

Append `-plugin "$plugin"` to the ordinary QEMU command and save stderr. Run these commands in order in the guest.

```sh
/usr/local/bin/vm-trace /usr/local/bin/latency.dat
/usr/local/bin/vm-trace /usr/local/bin/latency.dat ram
```

Use the first run for event counts. Use the second run for residency and free memory. The second run inserts mincore and sysinfo calls between stages. Ignore durations from both runs. Require two LIFE-PASS markers, no METER-ERROR, 1716 METER rows in QEMU stderr and 280 RAM rows on guest stdout.

Each METER row contains the interval ID, then four groups of five counts in vCPU order. Each group counts entries at the page fault vector, syscall handler, IPC port execute, fault IPC and address space execute. These counters overlap. A fault reply through an IPC port also enters the syscall handler. Address space operations include page table maintenance. Counts cover all work on the vCPU, including interrupts and other tasks. Use CPU 0 for the pinned comparison and retain the other three groups to inspect background activity.

Each run begins with four ID 5 intervals of 128 getpid calls each. Then for round r from 0 to 13, iterate the four sizes starting at r modulo 4 and wrapping around. Within each size iterate the five workloads starting at r modulo 5. IDs 1, 2 and 3 mark mapping, access and release. ID 4 follows all 20 cases and covers fork, exec, the pipe transfer and wait. Discard rounds 0 and 1.

RAM rows give source, pages, workload, pages backed after mmap and after access, then system free pages consumed relative to before mmap at the end of mapping, access and release. A retained frame may stay allocated in Alpha after munmap. A shared frame can appear in more than one backed range. Global free-page changes also contain allocations by other services.

## Repeated 4 KiB allocations

Build and run the separate x86-64 Debian workload on a fixed guest CPU.

```sh
gcc -O2 -Wall -Wextra -Werror -fPIE -pie tests/alter-linux/vm-repeat.c -o vm-repeat
./vm-repeat
```

Each burst maps and unmaps 256 private anonymous read/write pages one at a
time. Compare ordinary flags with MAP_NORESERVE. Two unused bursts warm
both modes. Four measured rounds rotate the workload order and vary the
first mode. Each mode sees the same deterministic sequence. The cases leave
the page untouched, write every page, sample writes at probabilities 1/8
and 1/2, or read every page. A write checks its value and a touched page
must still end in a zero byte.

REPEAT-CAL gives the initial APIC ID, elapsed TSC ticks and elapsed
CLOCK_MONOTONIC nanoseconds. Each REPEAT row gives the round, pattern,
mode, count, summed ticks for mmap, access and munmap, then the median
and p95 ticks for complete operations. Sum the three stage totals and
divide by the count to retain rare first faults in the mean. Multiply
ticks by elapsed nanoseconds divided by elapsed ticks for time in ns.
Require 40 rows, REPEAT-PASS and status zero. The APIC check covers
both endpoints. Timing includes fences, the access branch and checks,
with no subtraction of an empty interval.

## Single-page placement checks

Run the functional check in its own process after the timed bursts.

```sh
gcc -O2 -fPIE -pie -Wall -Wextra -Werror tests/alter-linux/anonymous-single-page.c -o anonymous-single-page
./anonymous-single-page
```

On x86-64 Alter/Linux with adaptive one-page placement also run
`./anonymous-single-page adaptive`. Require exit status zero and
`SINGLE-PAGE-PASS`. The program checks zero initialization, pipe copies
before CPU access, private fork, protection changes, fixed replacement
and a move from an untouched source. The adaptive run checks residency
with mincore before and after access. It also verifies that bursts of
immediate reads or writes leave some demand samples, that cold bursts
return to demand allocation and that explicit allocation flags take
precedence.
