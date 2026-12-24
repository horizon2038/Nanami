# Debian benchmarks

## Run

Start at the repository root after [build setup](../README.md#build-and-run).
Use Linux with KVM, QEMU, Python 3.11+, static libc, e2fsprogs, mmdebstrap
and the Debian archive keyring. The first run fetches Debian 13 amd64 and
the [pinned Linux packages](../tests/macro/reference.py) through apt.
Keep `out/macro/inputs` for repeat runs on the same binaries.

```sh
for n in 1 4
do
  python3 -B tests/macro/run.py --prepare HEAD --phase baseline --accel kvm \
    --vcpus "$n" --boots 2 --warmup 1 --iterations 3 --timeout 240 --wait-lock \
    --workloads build-j4-pipe shell-exec build-j1 shell-substitution \
                pipeline unpack-build-j4-pipe git-clone zstd-compress
done
```

Use the same host CPUs for both systems. The runner uses 0 and 4, helpers
use 2, and vCPUs use 8 or 8, 10, 12, 14. Each guest gets 4 GiB.
Omit `--workloads` for the full suite. Use `--independent` to isolate failures.
Keep `--phase profile --scope` runs separate from timing results.

The runner writes local `bench/{ISO8601}-macro-benchmark.json` files.
Pass a file to `python3 -B tests/macro/analyze.py` to validate the samples
and print the table. Add `--before FILE` for a baseline comparison.
See [syscall latency](../tests/native-performance/syscall-latency.md)
for the 31-case probe and CPU placement checks.

## Latest main results

2026-12-24 JST, `177b5c2f`, KVM, default placement. Times are medians
of two boot medians in ms after one warmup and three timed runs per boot.
Lower is better. All eight workloads passed on both systems.

| Workload | Linux 1 vCPU | Alter/Linux 1 vCPU | Linux 4 vCPUs | Alter/Linux 4 vCPUs |
| --- | ---: | ---: | ---: | ---: |
| `build-j4-pipe` | 158.56 | 328.17 | 75.98 | 520.69 |
| `shell-exec` | 44.81 | 106.34 | 58.00 | 233.82 |
| `build-j1` | 159.92 | 325.62 | 167.77 | 596.43 |
| `shell-substitution` | 53.00 | 208.24 | 68.14 | 214.10 |
| `pipeline` | 15.76 | 45.12 | 13.04 | 52.00 |
| `unpack-build-j4-pipe` | 164.86 | 346.68 | 82.94 | 527.76 |
| `git-clone` | 84.14 | 197.20 | 88.49 | 185.69 |
| `zstd-compress` | 57.20 | 64.22 | 57.10 | 88.33 |
