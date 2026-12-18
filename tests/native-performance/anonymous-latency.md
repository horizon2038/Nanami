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
