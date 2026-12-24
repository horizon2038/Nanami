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

2026-12-24 JST, `3f54a80e`, KVM, UtD, default placement.
Times are medians of two boot medians in ms after one warmup and three
timed runs per boot. Lower is better.

40 of 46 workloads qualified on both systems at both vCPU counts.
The geometric mean of Alter/Linux time divided by Linux time was
1.49× on 1 vCPU and 1.84× on 4 vCPUs.
The table excludes `xz-compress`, `xz-decompress`, `ffmpeg-encode`,
`fifo-transfer`, `build-j4` and `http-transfer`. The `-pipe` builds use
the GNU Make pipe jobserver.

| Workload | Linux 1 vCPU | Alter/Linux 1 vCPU | Linux 4 vCPUs | Alter/Linux 4 vCPUs |
| --- | ---: | ---: | ---: | ---: |
| `perl-scan` | 20.29 | 25.21 | 20.70 | 25.87 |
| `read-hash` | 5.85 | 8.18 | 5.74 | 9.18 |
| `copy-4k` | 5.80 | 17.76 | 6.10 | 19.07 |
| `copy-8k` | 5.07 | 11.78 | 4.84 | 13.43 |
| `copy-16k` | 3.99 | 8.57 | 4.24 | 9.62 |
| `copy-64k` | 3.40 | 6.71 | 3.92 | 7.78 |
| `zstd-compress` | 55.16 | 64.64 | 65.16 | 90.75 |
| `git-status` | 17.98 | 9.27 | 18.71 | 9.68 |
| `git-clone` | 88.93 | 188.48 | 95.49 | 184.27 |
| `find` | 6.41 | 17.61 | 4.66 | 19.82 |
| `shell-exec` | 42.22 | 111.35 | 62.90 | 222.27 |
| `build-j1` | 157.73 | 316.95 | 172.26 | 615.68 |
| `build-j4-pipe` | 156.17 | 337.62 | 76.24 | 504.58 |
| `sqlite-transaction` | 228.32 | 64.36 | 268.29 | 69.12 |
| `tar-shards` | 152.48 | 250.70 | 281.76 | 262.78 |
| `zstd-decompress` | 13.49 | 24.39 | 12.14 | 64.32 |
| `sort` | 22.68 | 45.92 | 23.27 | 46.38 |
| `copy` | 4.00 | 6.54 | 4.13 | 6.90 |
| `write-buffered` | 3.55 | 8.50 | 3.81 | 8.32 |
| `write-sync` | 147.27 | 8.71 | 95.10 | 8.32 |
| `write-sync-changed` | 193.12 | 15.70 | 93.87 | 101.81 |
| `stream-sync` | 37.36 | 33.17 | 32.61 | 34.80 |
| `read-hash-16` | 51.15 | 66.82 | 51.53 | 68.03 |
| `shell-substitution` | 51.51 | 192.99 | 64.81 | 197.51 |
| `pipeline` | 16.20 | 43.33 | 11.91 | 43.67 |
| `copy-32k` | 3.69 | 7.90 | 3.75 | 8.18 |
| `copy-128k` | 3.74 | 7.30 | 3.81 | 7.78 |
| `openssl-encrypt` | 10.74 | 23.64 | 11.42 | 24.48 |
| `openssl-decrypt` | 10.64 | 23.68 | 11.08 | 24.31 |
| `tar-create` | 8.00 | 28.71 | 7.95 | 28.13 |
| `tar-extract` | 13.98 | 25.33 | 13.43 | 25.84 |
| `copy-tree` | 20.24 | 26.76 | 18.80 | 27.42 |
| `remove-tree` | 3.30 | 9.09 | 3.41 | 9.49 |
| `dpkg-install` | 341.94 | 123.58 | 459.39 | 153.42 |
| `unpack-build-j1` | 163.55 | 352.03 | 169.22 | 569.06 |
| `unpack-build-j4-pipe` | 160.26 | 366.46 | 78.90 | 507.69 |
| `git-hash-object` | 15.46 | 19.37 | 15.68 | 19.39 |
| `git-checkout` | 55.97 | 126.31 | 50.08 | 127.77 |
| `dpkg-extract` | 32.09 | 46.82 | 27.71 | 46.92 |
| `http-download` | 26.85 | 74.74 | 25.23 | 78.14 |
