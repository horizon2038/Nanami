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
