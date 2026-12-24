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

KVM, UtD, default placement at `bb60c2a4`.
The local run started at `2026-12-24T20:43:03+09:00`.
The scheduled runner indexes the raw files in `{ISO8601}-macro-suite.json`
and writes the per-workload medians to `{ISO8601}-macro-summary.json`.
Times are medians of two boot medians in ms after one warmup and three
timed runs per boot. Lower is better.

40 of 46 workloads qualified on both systems at both vCPU counts.
The geometric mean of Alter/Linux time divided by Linux time was
1.60× on 1 vCPU and 1.63× on 4 vCPUs.
The table excludes `xz-compress`, `xz-decompress`, `ffmpeg-encode`,
`fifo-transfer`, `build-j4` and `http-transfer`. The `-pipe` builds use
the GNU Make pipe jobserver.

The two 1 vCPU boots varied most on storage workloads. For example,
the Alter/Linux `dpkg-install` medians were 743.2 and 121.8 ms.
The table includes both boots.

| Workload | Linux 1 vCPU | Alter/Linux 1 vCPU | Linux 4 vCPUs | Alter/Linux 4 vCPUs |
| --- | ---: | ---: | ---: | ---: |
| `perl-scan` | 19.85 | 25.26 | 20.92 | 25.24 |
| `read-hash` | 6.46 | 8.69 | 6.47 | 8.79 |
| `copy-4k` | 5.57 | 18.04 | 7.01 | 18.17 |
| `copy-8k` | 4.46 | 11.66 | 5.41 | 12.45 |
| `copy-16k` | 3.84 | 8.39 | 4.57 | 9.22 |
| `copy-64k` | 3.71 | 6.99 | 4.19 | 7.63 |
| `zstd-compress` | 55.36 | 63.64 | 57.51 | 85.43 |
| `git-status` | 17.98 | 9.01 | 18.77 | 9.57 |
| `git-clone` | 114.16 | 183.01 | 125.46 | 187.27 |
| `find` | 6.57 | 18.59 | 4.68 | 18.42 |
| `shell-exec` | 45.51 | 119.76 | 63.71 | 195.57 |
| `build-j1` | 160.20 | 314.83 | 170.75 | 414.95 |
| `build-j4-pipe` | 160.39 | 345.07 | 77.56 | 418.81 |
| `sqlite-transaction` | 283.83 | 100.63 | 254.85 | 111.61 |
| `tar-shards` | 134.06 | 259.11 | 187.31 | 248.71 |
| `zstd-decompress` | 13.07 | 24.50 | 12.23 | 63.82 |
| `sort` | 22.13 | 45.97 | 22.54 | 46.14 |
| `copy` | 4.01 | 6.23 | 4.16 | 6.67 |
| `write-buffered` | 3.58 | 7.93 | 3.64 | 8.77 |
| `write-sync` | 177.27 | 8.18 | 146.76 | 8.61 |
| `write-sync-changed` | 168.53 | 90.52 | 58.21 | 16.49 |
| `stream-sync` | 94.38 | 33.33 | 150.36 | 33.58 |
| `read-hash-16` | 50.81 | 66.07 | 51.50 | 68.03 |
| `shell-substitution` | 50.53 | 192.66 | 67.17 | 196.77 |
| `pipeline` | 15.77 | 42.10 | 12.68 | 44.04 |
| `copy-32k` | 3.45 | 7.82 | 3.75 | 8.76 |
| `copy-128k` | 3.57 | 7.10 | 3.51 | 7.46 |
| `openssl-encrypt` | 10.59 | 23.34 | 10.91 | 24.46 |
| `openssl-decrypt` | 10.54 | 23.29 | 10.84 | 23.72 |
| `tar-create` | 7.50 | 28.12 | 8.04 | 28.78 |
| `tar-extract` | 13.12 | 25.06 | 13.27 | 25.58 |
| `copy-tree` | 18.30 | 26.28 | 18.03 | 26.82 |
| `remove-tree` | 3.20 | 9.49 | 3.42 | 9.52 |
| `dpkg-install` | 188.04 | 432.52 | 636.18 | 149.38 |
| `unpack-build-j1` | 162.80 | 347.72 | 172.40 | 466.45 |
| `unpack-build-j4-pipe` | 161.62 | 362.84 | 83.59 | 468.54 |
| `git-hash-object` | 15.45 | 19.13 | 15.55 | 20.13 |
| `git-checkout` | 50.25 | 127.52 | 49.57 | 131.44 |
| `dpkg-extract` | 32.46 | 45.68 | 28.27 | 46.51 |
| `http-download` | 27.62 | 74.42 | 26.60 | 82.72 |
