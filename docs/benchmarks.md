# Debian benchmarks

## Run

Start at the repository root after [build setup](../README.md#build-and-run).
Use Linux with KVM, QEMU, Python 3.11+, static libc, e2fsprogs, mmdebstrap
and the Debian archive keyring. The first run fetches Debian 13 amd64 and
the [pinned Linux packages](../tests/macro/reference.py) through apt.
Keep `out/macro/inputs` for repeat runs on the same binaries.

Run the groups in this order to reproduce the full suite. Each group uses
fresh guests in the order Linux, Alter/Linux, Alter/Linux, Linux.

```sh
(
status=0
run_macro_group() {
  for n in 1 4
  do
    python3 -B tests/macro/run.py --prepare HEAD --phase baseline --accel kvm \
      --vcpus "$n" --boots 2 --warmup 1 --iterations 3 --timeout 150 \
      --wait-lock --workloads "$@" || status=$?
  done
}

run_macro_group perl-scan read-hash copy-4k copy-8k copy-16k copy-64k \
  zstd-compress git-status git-clone find shell-exec build-j1 build-j4-pipe \
  sqlite-transaction tar-shards
run_macro_group xz-compress xz-decompress zstd-decompress sort copy \
  write-buffered write-sync write-sync-changed stream-sync read-hash-16 \
  shell-substitution pipeline copy-32k copy-128k fifo-transfer \
  openssl-encrypt openssl-decrypt ffmpeg-encode tar-create tar-extract \
  copy-tree remove-tree build-j4 dpkg-install unpack-build-j1 \
  unpack-build-j4-pipe git-hash-object git-checkout dpkg-extract \
  http-download
run_macro_group http-transfer
exit "$status"
)
```

Use the same host CPUs for both systems. The runner uses 0 and 4, helpers
use 2, and vCPUs use 8 or 8, 10, 12, 14. Each guest gets 4 GiB.
Use `--independent` for fresh boots per workload. Keep `--phase profile --scope`
runs separate from timing results.

The runner writes one local `bench/{ISO8601}-macro-benchmark.json` per group
and vCPU count. A partial group returns 2. The commands above continue to
the next group and preserve a nonzero exit status.
Pass a file to `python3 -B tests/macro/analyze.py` to verify the samples
and print the table. Add `--before FILE` for a baseline comparison.
See [syscall latency](../tests/native-performance/syscall-latency.md)
for the 31-case probe and CPU placement checks.

## Latest main results

KVM, UtD, default placement at `1a7983de`.
The local run started at `2026-12-25T08:27:11+09:00`.
The scheduled runner indexes the raw files in `{ISO8601}-macro-suite.json`
and writes the per-workload medians to `{ISO8601}-macro-summary.json`.
Times are medians of two boot medians in ms after one warmup and three
timed runs per boot. Lower is better.

40 of 46 workloads qualified on both systems at both vCPU counts.
The geometric mean of Alter/Linux time divided by Linux time was
1.40× on 1 vCPU and 1.84× on 4 vCPUs.
The table excludes `xz-compress`, `xz-decompress`, `ffmpeg-encode`,
`fifo-transfer`, `build-j4` and `http-transfer`. The `-pipe` builds use
the GNU Make pipe jobserver.

The table includes both boots. For example, the 1 vCPU Alter/Linux
`dpkg-install` medians were 122.9 and 127.4 ms.

| Workload | Linux 1 vCPU | Alter/Linux 1 vCPU | Linux 4 vCPUs | Alter/Linux 4 vCPUs |
| --- | ---: | ---: | ---: | ---: |
| `perl-scan` | 19.61 | 25.31 | 20.90 | 25.91 |
| `read-hash` | 5.43 | 8.60 | 5.58 | 8.96 |
| `copy-4k` | 5.55 | 17.81 | 7.07 | 18.54 |
| `copy-8k` | 4.78 | 11.88 | 4.60 | 13.08 |
| `copy-16k` | 3.95 | 8.69 | 3.99 | 9.64 |
| `copy-64k` | 3.55 | 6.97 | 3.59 | 7.70 |
| `zstd-compress` | 59.52 | 64.51 | 58.17 | 88.28 |
| `git-status` | 18.05 | 8.93 | 18.49 | 9.73 |
| `git-clone` | 114.02 | 182.27 | 84.21 | 183.60 |
| `find` | 6.50 | 19.39 | 4.46 | 19.95 |
| `shell-exec` | 45.42 | 122.07 | 57.12 | 230.42 |
| `build-j1` | 161.68 | 320.91 | 170.86 | 460.16 |
| `build-j4-pipe` | 159.88 | 349.41 | 76.20 | 463.00 |
| `sqlite-transaction` | 217.47 | 65.17 | 174.08 | 97.36 |
| `tar-shards` | 219.08 | 257.83 | 167.45 | 251.86 |
| `zstd-decompress` | 13.29 | 24.98 | 11.98 | 51.15 |
| `sort` | 22.77 | 45.43 | 23.85 | 48.09 |
| `copy` | 4.21 | 6.34 | 4.08 | 7.08 |
| `write-buffered` | 3.57 | 7.93 | 3.64 | 8.67 |
| `write-sync` | 150.28 | 8.10 | 173.40 | 8.36 |
| `write-sync-changed` | 179.32 | 15.17 | 186.60 | 101.63 |
| `stream-sync` | 219.60 | 32.86 | 35.96 | 33.69 |
| `read-hash-16` | 50.81 | 68.38 | 51.47 | 68.16 |
| `shell-substitution` | 50.62 | 191.99 | 65.20 | 195.58 |
| `pipeline` | 15.70 | 43.49 | 11.42 | 45.15 |
| `copy-32k` | 3.88 | 7.78 | 3.68 | 8.24 |
| `copy-128k` | 3.45 | 7.20 | 3.48 | 7.67 |
| `openssl-encrypt` | 10.74 | 23.70 | 10.82 | 24.64 |
| `openssl-decrypt` | 11.00 | 23.87 | 11.51 | 24.17 |
| `tar-create` | 7.96 | 28.97 | 7.84 | 28.23 |
| `tar-extract` | 13.42 | 25.83 | 13.83 | 25.80 |
| `copy-tree` | 17.94 | 26.45 | 19.33 | 27.12 |
| `remove-tree` | 3.27 | 8.81 | 3.49 | 9.19 |
| `dpkg-install` | 442.67 | 125.13 | 345.84 | 215.95 |
| `unpack-build-j1` | 166.42 | 357.67 | 169.02 | 454.86 |
| `unpack-build-j4-pipe` | 162.60 | 370.06 | 79.25 | 455.25 |
| `git-hash-object` | 15.49 | 18.97 | 15.42 | 19.27 |
| `git-checkout` | 52.25 | 129.70 | 52.24 | 130.50 |
| `dpkg-extract` | 32.13 | 46.84 | 28.75 | 46.77 |
| `http-download` | 34.48 | 75.10 | 25.64 | 82.23 |
