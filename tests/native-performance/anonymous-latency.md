# Anonymous mapping and first access

Build the x86-64 probe once for both Linux and Alter.

```sh
gcc -O2 -std=gnu11 -Wall -Wextra -Werror -static -no-pie \
    tests/alter-linux/anonymous-latency.c -o anonymous-latency
python3 -c 'from pathlib import Path; Path("input.dat").write_bytes(b"N" * 67108864)'
./anonymous-latency 1 input.dat
```

Omit the second argument to skip the file test. Run each VM from a clean snapshot
with matching placement and TSC settings. The first argument sets the number of
rounds. Keep first and warm rounds separate. Check exit status, the pass marker
and 117 rows per round with the fixture or 104 without. Use separate runs with
at least 20 comparable samples per case before interpreting p95.

Each MEM row gives the round, size in KiB, workload, pages touched and three
elapsed TSC deltas for mapping, access and unmapping. CAL gives elapsed ticks
and monotonic nanoseconds over the run. The deltas include scheduling. For map
alone the access delta measures the empty branch. For cow the access interval
starts after the private parent preparation and includes fork, the child's
checks and writes, exit and wait. Reuse dirties a mapping before allocating
another and checks every returned byte outside the timed read. It cannot
guarantee a particular physical frame is recycled. A 16 MiB virtual stride
does not prove a collision in a physically indexed initialization window.

Capture only the probe's stdout in each input file. After checking guest exit
status and CPU placement, aggregate boots of a single build and accelerator.

```sh
python3 tests/native-performance/anonymous_latency.py --file-fixture boot1.out boot2.out > stats.json
```

Omit `--file-fixture` for anonymous-only runs. The tool calibrates each boot
separately. It groups round zero as first and subsequent rounds as repeat.
The median and nearest-rank p95 use individual observations. Below 20 samples
p95 is null. Each duration also records the maximum and its zero-based
boot and round indices. The boot index follows the order of input files.
A single long stall can exceed p95 even with 20 samples. Durations combine
intervals from the same observation before aggregation. For cow they exclude parent preparation. The throughput divides
mapped capacity by mapping plus access time. A sparse write touches only a
fraction of this capacity. TSC ticks include descheduling.

## Consecutive writable mappings

Run `./anonymous-latency --sequence` separately to exercise the allocator's
write history across mappings. Each of three rounds keeps 32 anonymous 1 MiB
allocations live. The probe writes one byte per page immediately after each
allocation. Before releasing each allocation in reverse order, it checks its
markers and every remaining byte for zero, then dirties the entire allocation.
Validation and dirtying fall outside the timed intervals. Subsequent rounds
can reuse physical pages.

Check exit status zero, 96 SEQ lines, a CAL line and SEQUENCE-PASS. Each SEQ
line contains the round, allocation index, whether it immediately follows the
previous allocation at a higher address, page offset modulo 64, then the TSC
deltas for mapping, writing and unmapping. A placement flag of zero is valid.
Compare complete rounds and report placement separately. Use a separate
diagnostic run to count actual range operations.

```sh
python3 tests/native-performance/anonymous_latency.py --sequence boot1.out boot2.out > sequence.json
```

Each boot retains all three rounds. The latency total sums the measured
intervals for 32 allocations. The median, p95 and maximum describe requests
within the same round, which share allocation history. They do not measure
the variation across boots.

## Sequential writes between dirty pages

Build the additional x86-64 probe and run it in a fresh guest with the same
placement as the syscall suite.

```sh
gcc -O2 -std=c11 -Wall -Wextra -Werror -static \
    tests/alter-linux/anonymous-fragments.c -o anonymous-fragments
./anonymous-fragments
```

Each allocation reserves 4 MiB with MAP_PRIVATE, MAP_ANONYMOUS and
MAP_NORESERVE. The probe marks the first and last bytes of every eighth,
sixteenth, thirty-second or sixty-fourth page. It then times one store per
remaining page using CLOCK_MONOTONIC. Forward scans put the dirty page at
the end of each group and reverse scans at the beginning. The probe rotates
stride and direction order. Allocation, seeding, verification and release
are outside the timed interval. The initial fork checks private byte isolation.

Require exit status zero, 24 FRAG lines and FRAGMENT-PASS. Each line gives
a zero-based round, stride in pages, forward nanoseconds and reverse
nanoseconds. For each stride, take the median of both directions over all
six rounds in each boot. For the overall workload use all 48 observations
per boot. Report the median across boots and retain each boot's results.
The number of timed stores depends on stride, so compare matching strides.
