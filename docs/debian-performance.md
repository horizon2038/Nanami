# Debian application benchmarks

Use [tests/macro](../tests/macro) to run the same Debian 13 amd64 executables on
Linux and Alter/Linux. Start from a clean Nanami checkout with recursive
submodules, the pinned Rust toolchain and the [build dependencies](../README.md#build-and-run).
The runner requires Linux, Python 3.11 or later, QEMU with KVM and TCG, qemu-img,
a C compiler with static libc, e2fsprogs, procps, mmdebstrap, the Debian archive
keyring and sufficient free memory for a 4 GiB guest. The reference initramfs
uses the Ubuntu generic kernel and AHCI modules pinned in
[reference.py](../tests/macro/reference.py). Configure an apt source providing
these exact packages or supply the matching files to that script. The bootstrap
step needs a supported mmdebstrap mode and access to the Debian archive.
Keep the resulting tar and checksum for future comparisons. A later mirror
snapshot can change the package versions.

## Run the comparison

From the repository root, use the following command for a fresh build and a
paired run. A commit identifies the runtime code. The measurement scripts come
from the working directory and their individual hashes are in each result.

```sh
python3 -B tests/macro/run.py --prepare HEAD --phase baseline \
  --vcpus 1 --boots 3 --iterations 3 --warmup 1 --timeout 110 \
  --workloads stream-sync write-sync copy write-buffered read-hash sort \
              sqlite-transaction pipeline shell-exec
```

Repeat with `--vcpus 4`, then with `--accel tcg` for the secondary comparison.
Increase the timeout for software emulation. Omit `--workloads` to select
the full menu. Add `--independent` to boot a separate pair per workload.
This isolates failures and cache history, including after a hung process.
A timeout applies to guest startup and each command response. The runner
returns exit code 2 if any planned trial failed its checks.

Use `--prepare <commit> --phase candidate` for a change. Use `--base DIR`
to select a previously prepared image. To isolate ext2, use the original
`--base` and supply `--ext2-from DIR` with the candidate build. This checks
the original newc member and requires an equal-size replacement. The file
system service starts from the embedded archive before the disk root is mounted.
For a common launcher fix, pass the same `--negoto FILE --negoto-rev COMMIT`
in both runs. Profiles use `--phase profile` for handler counters and QEMU
block statistics, or `--phase profile --blocks-only` to keep the normal server
and collect only QEMU block counters.

Each run creates a UTC `bench/YYYYmmddTHHMMSSZ-macro-benchmark.json`. The
file records the plan, validation, raw intervals, matched comparisons and
guest configuration. Results are checkpointed at each boot. Scratch data
under `out/macro/runs` is private to that run. The runner checks the result,
plan, boot data, serial hashes and ownership before pruning older directories.
It retains two trials, shared inputs, recorded results and failure evidence.
Build with a committed tree to avoid reusing a previous revision by mistake.

## Interpret the results

- The pinned host logical CPUs are 8 for one vCPU and 8, 10, 12 and 14 for
  four. QEMU helpers run on 2 and the controller on 0 and 4. QMP and the host
  scheduler verify vCPU placement before and after each boot. These choices
  assume a matching host topology. WSL affinity does not reserve Windows CPUs.
- Linux boots directly and mounts the ext2 partition through its ext4 driver
  with noatime. Alter/Linux boots via UEFI, runs the user-space ext2 server
  and starts a headless Negoto bundle. The same partition and AHCI controller
  are used in separate qcow2 overlays with writeback and flushes enabled.
  Guest caches and writeback policies differ. The host page cache stays warm.
  Boot order alternates within a run. Command order is fixed for paired runs.
- The static supervisor measures fork, execution, exit and wait4. It captures
  output separately and checks each command's status, stdout and stderr. File
  checksums and consistency checks run outside the timed interval. Full
  persistence tests include fdatasync. Buffered commands can leave pending
  data for a later command. Always evaluate the paired durable cases.
- KVM uses a fenced TSC and the virtual frequency read from QMP. Guest
  monotonic and host message arrival intervals are independent cross-checks.
  TCG uses guest monotonic time. Network latency affects the host cross-check.
  The Alter/Linux wait4 implementation lacks resource accounting. Its CPU,
  switch and fault counters are null. Handler diagnostics disable local syscall
  handling and can include earlier supervisor work. A nested block wait can
  overlap handler time. Never add the two percentages.
- Compare the median of per-boot medians and inspect all boot samples. Three
  boots are exploratory. At least six independent boots are needed for the
  conservative median interval. A change over 10% triggers review. Host
  variation, particularly in flush latency, can also move the Linux control.
  A regression flag alone cannot establish causality.

## Analyze and plot

Set `BEFORE`, `AFTER` and `PROFILE` to the corresponding result files. Choose
a fresh output path for each export.

```sh
python3 -B tests/macro/analyze.py "$AFTER" --before "$BEFORE"
python3 -B tests/macro/profiles.py "$PROFILE" --micro "$SYSCALL_JSON"
python3 -B tests/macro/plots.py "$AFTER" out/panels --before "$BEFORE"
python3 -B -m unittest discover -s tests/macro
```

Include each generated fragment using `\input` with PGFPlots in a two-column
document. Whiskers on timing bars span the smallest and largest boot median.
Normalized panels use Linux as 1.0. Category bars use geometric means of time
ratios. An optional matching `--profile` adds a diagnostic syscall frequency
plot. Microbenchmark projections use representative syscall arguments and
remain estimates even when event counts are exact.

The plots command also writes a two-column `report.tex`. Run `pdflatex report.tex`
from the new directory with PGFPlots, geometry and fancyhdr installed. Supply
`--single-vcpu FILE` alongside a multi-vCPU result for a speedup panel. This
compares identical workloads at different guest CPU counts. It does not
increase the number of application threads. The underlying samples retain
both the guest CPU count and application command.
