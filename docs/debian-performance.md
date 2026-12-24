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
the original newc member and keeps the archive size fixed. A larger
replacement must fit in the available trailing padding. The file
system service starts from the embedded archive before the disk root is mounted.
For a common launcher fix, pass the same `--negoto FILE --negoto-rev COMMIT`
in both runs. Profiles use `--phase profile` for handler counters and QEMU
block statistics, or `--phase profile --blocks-only` to keep the normal server
and collect only QEMU block counters. With `--phase profile --scope`, the
supervisor starts the diagnostic ledger before each timed fork and reads
it after wait4. The per-command packet includes supervisor clock reads.
The diagnostic server also writes a detailed breakdown to the serial port
after the guest timer stops. Both instrumentation and the different syscall
path can be costly. Use this mode to study call counts and event ordering.
Use the uninstrumented runs to measure elapsed time. For a four-vCPU
profile, `--place` confines priority 4 to guest CPU 0 to test the effect of
cross-core placement. It also confines parallel workers, so it is unsuitable
as the default for applications.

For UtD launch checks, receiver coverage and the Perl control, see
[Verifying the UnderTheDesk path](#verifying-the-underthedesk-path).

Each run uses the same host-local ISO 8601 format as the syscall suite,
including seconds and the UTC offset. A run started at 11:34:43 in Japan
creates `bench/2026-12-22T11:34:43+09:00-macro-benchmark.json`.
The run ID and metadata start match the filename. Elapsed intervals
retain their original precision independently of the displayed timestamp.
To migrate old UTC filenames, run
`python3 -B tests/macro/migrate_times.py bench` between measurements.
This leaves the original JSON in `bench/legacy-utc/` for historical
figures and publishes a local-time record in `bench/`. Use the top-level
files only when counting runs. Historical compact IDs in this document
refer to the original UTC records. The
file records the plan, validation, raw intervals, matched comparisons and
guest configuration. Results are checkpointed at each boot. Scratch data
under `out/macro/runs` is private to that run. The runner checks the result,
plan, boot data, serial hashes and ownership before pruning older directories.
It retains two trials, shared inputs, recorded results and failure evidence.
Build with a committed tree to avoid reusing a previous revision by mistake.

## Count disk requests in a timing run

Use the final QMP counters already saved in a normal timing JSON. The
first input is required. Additional paths after `--timing` are repeats
of the same build, phase, guest configuration and command plan.

```sh
python3 -B tests/macro/plan_costs.py "$first" --timing "$repeat" \
  --output "$out"
```

Run this separately for the baseline and candidate. Compare the medians
of `boot_rd_operations`, `boot_rd_bytes` and the corresponding write
metrics in `systems`. These virtual disk counts include startup, setup,
warmups, verification and sync. Each boot has equal weight. The host
timer `through_sync_ns` starts at READY and ends at DONE. A zero Linux
median leaves the corresponding ratio null. To identify individual
commands, use a separate `--blocks-only` profile and analyze it with
`plan_costs.py --single`. In each system's `boots` list,
`command_io[workload].phase_totals` reports read and write counts,
bytes and flush counts summed over each observed phase. Compare
`setup`, `warmup`, `measured` and `verify` separately. A workload
can have several setup commands per trial. Preparation and verification
around a warmup still count as setup and verification. For each counter,
sum across workloads and phases and add the boot's `values.other_*`
once to recover its `values.boot_*` total. Use individual boots for
that check because medians need not add up.

## Check both guest boots

Run the archive audit against the top-level JSON files. Give each export a
fresh filename. It checks the planned pairs, host CPU assignments, numbered
events, warm-ups and timed trials. It decodes the wait status, checks both
output lengths and contents, and recomputes guest durations from raw TSC
and monotonic readings before checking trial results and scope packets.
Only the five archived receiver hashes in `paired.py` may lack a separate
timestamp for DONE. Other runs require DONE after READY and before QEMU stops.

```sh
mkdir -p bench/figures
python3 -B tests/macro/audit_boots.py --bench bench \
  --output "bench/figures/$(date -Is)-boot-audit.json"
```

Inspect `missing`, `unexpected` and each boot's `error` in the report.
A complete pair can contain a failed workload. The audit lists eligible
workloads only for fully validated performance runs. Separate desktop tests
and in-progress files have their own lists. A nonzero exit indicates an
unreadable or inconsistent record, a replay mismatch, or an invalid run
marked complete. Known failures remain visible across subsequent audits.
`checkpoints` lists the saved guests and outstanding pairs in files still
marked `running`. That status can survive a launcher crash. When all jobs
have stopped, add `--require-finished` to fail the audit on such files.
During a run, a guest can briefly have samples and zero validated trials
between the two atomic checkpoint writes.
`later_runs` identifies independent completed runs with matching plans,
observers, environments and revisions. Inspect the binary comparison
flags before interpreting them. Never splice boots from different runs.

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

## Ordered writeback and read reuse, 22 December 2026

The storage comparison uses Nanami v0.10.0 (`2e7cd334`) with A9N v0.6.1
(`7b53bfc4`) and Spencer `0299d9d8`. All guest Debian installations came from
one Debian 13.8 tar with SHA-256
`806b252db96542f9551c6a7c85124c2b0925b6570c4ea9990d09d9c514464918`.
The host was a Ryzen 7 2700 under WSL2. KVM used the host CPU model.
Guest RAM was 4096 MiB. The two treatments used the same original disk
and changed one ELF in its boot archive. Their ext2 SHA-256 digests were
`a3904877e5efaf09d6a71f69bf6f8989c9116e8612a4c3a0cd7e869b48bbbea4`
and `7ba59be3871e10083d504b8929d049ab5fbd90968df491ce917626805fc9a691`.

Each KVM cell below gives milliseconds per command, taking the median of
three boot medians with one warmup and three measured iterations per boot.
The Linux control is the one paired with the final run. The 4-vCPU pair also
uses the same `ddabcc2` Negoto launcher to handle concurrent service
registration at boot. All commands in this set request a single worker or
run the same fixed pipeline on each VM size. The placement policy is the
normal `@fork-local 4`.

| Workload | Linux 1 | Alter/Linux 1 before | After | Linux 4 | Alter/Linux 4 before | After |
|---|---:|---:|---:|---:|---:|---:|
| 24 MiB plus fdatasync | 69.07 | 1083.75 | 725.79 | 83.75 | 1032.22 | 640.97 |
| 4 MiB plus fdatasync | 146.92 | 292.40 | 188.98 | 56.07 | 221.10 | 170.34 |
| 4 MiB copy | 4.28 | 292.08 | 5.98 | 4.34 | 166.47 | 6.96 |
| 4 MiB buffered write | 3.84 | 275.16 | 13.59 | 3.83 | 254.19 | 13.06 |
| SHA-256 read | 5.57 | 8.11 | 8.82 | 5.65 | 9.01 | 9.23 |
| GNU sort | 23.40 | 295.00 | 55.76 | 23.22 | 266.42 | 60.34 |
| SQLite transaction | 183.35 | 271.24 | 174.69 | 290.00 | 254.39 | 118.26 |
| Pipeline | 16.56 | 43.85 | 44.17 | 15.12 | 44.71 | 46.37 |
| 64 shell launches | 59.84 | 111.78 | 125.27 | 64.13 | 392.09 | 405.77 |

The pressure check in `block_cache.rs` used to call for ordered writeback
after at most two transfer windows. `block_io::cache_write` then blocked
the request while ext2 persisted data followed by metadata. QEMU counted
28, 26 and 26 flushes on three 24 MiB writes. Cumulative flush time was
87–92% of the respective intervals. Commit `83c72d3` allowed the already
allocated cache to hold six dirty windows when the optional reserve was
available. Both barriers and the first-dirty writeback timer remain in
place. Transfer size, memory budget and the low-memory fallback are unchanged.

This first change caused a regression. The warmed pipeline lost cached input
and read about 3520 KiB per repetition. The 4-vCPU median rose from 44.71
to 69.21 ms. A cold-start pipeline on its own also performed 4096 KiB of
device reads per repetition with both cache policies. The two-window bulk
ring could evict the beginning of a stream before the next pass reached it.
Commit `bce6e5d` lets bulk fills use up to half the cache under light write
pressure. A growing dirty set returns space to the other CLOCK ring. Each
physical block still has a single index entry. Dirty slots are ineligible
for eviction on either side of the boundary.

In the same mixed diagnostic plan, warmed pipeline device reads fell to
636, 4 and 0 KiB. Each 24 MiB write required 12 flushes and each 4 MiB
durable write required two. The 1-vCPU application sequence took 10.63 s
before and 6.30 s after, including warmup, validation, final sync and VM
teardown. The 4-vCPU sequence went from 12.29 to 8.53 s. Median whole-boot
flush counts fell from 208 to 78 and from 210 to 86, respectively.
QEMU block statistics include unrelated activity within the VM. Treat these
counters as supporting evidence, especially around short commands.

The largest buffered gains include coalescing writes to the same output.
They do not measure persistence. Flush latency varied considerably across
boots. Repeating the original 1-vCPU baseline yielded 1033.00 ms for 24 MiB,
120.36 ms for 4 MiB and 80.25 ms for SQLite. The latter two reversed their
ordering against the candidate. The 1-vCPU shell median rose 12.1% against
the first baseline and 6.0% against the repeat. Linux rose from 49.90 to
59.84 ms across the first and final groups. These small groups cannot
establish a stable direction for shell overhead, 4 MiB sync or SQLite.
The 4-vCPU 24 MiB boot medians spanned 881–1278 ms before and 387–646 ms
after. On TCG with one vCPU the same command went from 1902.01 to 1446.01 ms
over two boots per arm. A separate 5339 ms TCG 4 MiB trial was retained.

| UTC run IDs | Original | Larger batches | Variable CLOCK boundary |
|---|---|---|---|
| KVM, one vCPU | `20261221T191848Z` | `20261221T192622Z` | `20261221T193802Z` |
| KVM, four vCPUs | `20261221T193103Z` | `20261221T193229Z` | `20261221T193912Z` |
| KVM, one vCPU, QMP diagnostics | `20261221T193602Z` | `20261221T193503Z` | `20261221T193734Z` |
| TCG, one vCPU | `20261221T194030Z` | — | `20261221T194205Z` |

The repeat baseline is `20261221T193347Z`. The initial 24 MiB pilot
`20261221T191546Z` produced only 6 MiB on Alter/Linux because dd counted
short reads. Its checksum failed. All the 24 MiB comparisons above use
`iflag=fullblock` on both systems and check the entire output. The 4-vCPU
boot failure in `20261221T192736Z` preceded the launcher fix. None of the
interrupted, failed or diagnostic trials contribute to the timing table.

### Syscall regression check

The 31-call suite ran twice per system and accelerator at each VM size.
It pinned the calling thread to guest CPU 0. The following ratios divide
each Alter/Linux median at `bce6e5d` by the corresponding one at `07421a3`
and take the geometric mean. Lower is better. The run times identify the
local `bench/*-syscall-benchmark.json` files on 22 December 2026 in JST.

| vCPUs | Before | After | KVM | TCG |
|---|---|---|---:|---:|
| 1 | 03:33:12 | 04:48:00 | 1.0003 | 0.9809 |
| 4 | 03:37:34 | 04:52:29 | 1.0154 | 0.9756 |

No individual median increased by over 10%. KVM fork latency in the parent
rose from 228.87 to 238.69 µs with four vCPUs and fell from 229.19 to
228.98 µs with one. This fixture does not measure the cost of launching
an executable on a different CPU or the time to reap the child.

### Rebuilt main and process placement

Fresh images from merge `df0be9d` produced KVM runs `20261221T200437Z` and
`20261221T200551Z`. The rebuilt 24 MiB sync medians were 872.31 ms on one
vCPU and 790.50 ms on four. Copy took 5.92 and 7.14 ms. Sort took 56.11 and
72.67 ms. The 64-launch shell took 117.02 and 465.88 ms. The corresponding
Linux shell times were 51.81 and 66.77 ms. All six boots in each JSON passed.
On both VM sizes the median guest monotonic and host receipt intervals for
the shell differed from the calibrated TSC by less than 1%. On one vCPU
the short copy differed by 5.1% and 9.6%, respectively. On four vCPUs the
host and TSC copy medians differed by 13.1% on a per-sample ratio basis.
Use longer commands when investigating small changes in copy cost.

Rebuilding in a different path changes the binary hashes, including those
of unmodified services. A9N's loadable code and data matched byte for byte.
The ELF string table includes the build path. Use the same disk and build
both arms via `--base DIR --alter-only COMMIT` to isolate a change to
Alter/Linux. The runner archives the selected tree, builds both the UtD
receiver and the service, and verifies the replacement in the guest image.
A full-system build remains necessary when other services change.

In the controlled four-vCPU diagnostic, the 64-launch shell took 406.61 ms
with normal placement (`20261221T195912Z`) and 107.25 ms with priority 4 on
CPU 0 (`20261221T195839Z`). The pipeline was similar at 43.26 and 43.05 ms.
These two-boot tests used the ordinary server and block counters. Forcing
all four-vCPU work onto one CPU can reduce parallelism.

The one-vCPU scope run `20261221T195731Z` counted 2431 dispatches per shell
command. The supervisor accounted for 14, dash for 561, and 64 executions
of true for 1856. All 64 vfork calls parked and all 64 execs resumed the
new image. Dash parked 64 times in wait4. The children issued 512 mmap and
192 mprotect calls. Multiplying only the matching syscall counts by the
1-vCPU microbenchmark latency differences gives 2.54 ms for this workload
and 6.50 ms for the pipeline. This projection omits exec, file-backed mmap
and cross-core scheduling. The instrumented shell itself took 1.42–1.77 s.
Do not use its timing proportions to apportion normal execution time.

The caller outcome rows expose a compatibility difference that a normal
serial log misses. The x86-64 Alter/Linux dispatch table explicitly returns
ENOSYS for rseq (334). Glibc attempted registration once per dynamic image
in these profiles. The shell had 65 such errors. Both sides of the storage
change use the same fallback. All required application outputs and data
volumes were verified. Comparisons against Linux include this difference
in libc behavior. The runner detects logged unsupported calls, but an empty
log cannot prove full syscall support.

## Serial process launch and parallel build validation

The placement experiment in `bfafd27` focuses on the period after a vfork
child has replaced its image. When the parent waits for that child and no
runnable peer needs the CPU, Alter requests temporary placement through
Alpha. A gap or the end of a short sequence of loader calls ends the hint.
The mechanism applies to eligible processes independently of their name.
The existing placement policy can refuse the request.

For an order-balanced comparison, repeat the same plan twice. Each plan
boots both guests for each revision. The second plan reverses the order of
the revisions. The last four numeric arguments after the accelerator give
vCPUs, boot count, timed repetitions per boot and warmups per boot.

```sh
base=out/macro/builds/$(git rev-parse df0be9d)
python3 -B tests/macro/contrast.py --base "$base" \
  --before df0be9d --after 4fc5a7d --timeout 125 \
  --label 'Measure temporary placement on SMP' \
  --plan kvm 4 2 2 1 shell-exec pipeline build-j1 build-j4-pipe \
  --plan kvm 4 2 2 1 shell-exec pipeline build-j1 build-j4-pipe
```

Use `tests/macro/pool.py --before A1 A2 --after B1 B2 --output FILE` with
the paths to the four JSON records. Keep each arm in acquisition order.
For the sequence A1 B1 B2 A2, the second pair starts with B2. The script
checks plans, application data, services and order before pooling the
per-boot medians. Reported times below are medians across boots, in ms.
Lower is better. Linux is remeasured for both arms. Treat these small
samples as descriptive.

The same command accepts complete SMP images with a
`nanami-alpha-core-placement` build manifest. Use separate, unprofiled
baseline and candidate records. The comparison allows a change to
one service among Alpha, ext2 and Alter/Linux. The two Alter personalities
link common code, so the report records both hashes when they change.
It checks the donor, placement, installed
components, boot payloads, toolchain and measurement scripts across
all plans. Regenerating filesystem metadata can change the disk image
hash. The pooled JSON preserves each build and guest image hash under
`smp_builds`. Keep diagnostic records in a separate analysis.

Git status, checkout and clone initialize their repository with Git during
setup. To measure the first Git invocation after boot, run only
`--workloads git-hash-object --warmup 1 --iterations 3 --boots 2`
in each plan. It reads the 4 MiB fixture with no repository setup and
checks the exact Git blob ID. The first command includes loader work and
input access. The host page cache can be warm. Keep that observation
separate from the three subsequent calls per boot.

```sh
python3 -B tests/macro/pool.py --before "$A1" "$A2" --after "$B1" "$B2" \
  --output blob-pool.json
python3 -B tests/macro/first_invocation.py blob-pool.json --bench bench \
  --output blob-first.json
```

The second command rebuilds the pool from the raw captures, rejects
setup and mixed workloads, and reports both series in ns. Its first
series contains one point per guest boot. The warm series uses the
ordinary summary, which excludes the first command.

For a full order-balanced plot, use the pooled JSON as the input and
point `--pooled` at the raw result directory. The plotter checks every
source run and reconstructs the pooled summary before drawing the bars.
Whiskers span the minimum and maximum boot medians across both orders.

```sh
python3 -B tests/macro/plots.py bench/figures/20261221T211133Z-smp-single.json \
  bench/figures/20261221T211133Z-smp-single --pooled bench
```

| 4 vCPU KVM workload | Linux before | Linux after | Alter/Linux before | Alter/Linux after |
| --- | ---: | ---: | ---: | ---: |
| 64 serial launches, placement only | 58.79 | 59.38 | 476.18 | 216.66 |
| 64 serial launches, with compatibility fixes | 55.74 | 56.78 | 433.56 | 219.77 |
| Three-stage pipeline, with fixes | 12.82 | 12.92 | 45.26 | 44.54 |
| Make with one job, with fixes | 164.49 | 167.76 | 1373.11 | 1285.24 |

The first comparison uses six boots per arm and three timed samples per
boot. The pooled record is `20261221T201546Z-pooled.json`. The other rows
use four boots per arm with two timed samples each, summarized in
`20261221T204306Z-validated.json`. Both exclude one warmup per boot.
The latter candidate `d44aa22` also preserves long exec vectors and
corrects mkdir on slash-terminated paths. The 64 launches still cost 3.87
times as much as on Linux. The single-vCPU pair `20261221T204451Z` and
`20261221T204535Z` rose from 102.90 to 114.68 ms. This motivated disabling
the placement request on a single CPU in `4fc5a7d`.

Storage controls showed considerable variation. In
`20261221T205004Z-final-storage.json`, the 4 MiB synchronous write rose
from 48.64 to 128.59 ms on Alter/Linux and 41.22 to 88.41 ms on Linux.
Sort rose from 54.53 to 63.10 ms while Linux fell from 24.27 to 23.36 ms.
Retain these runs and repeat with sort first to isolate prior writeback.

### GNU Make jobserver

Older `build-j4` runs produced correct executable output but used a regular
file in place of the FIFO requested by Make 4.4.1. In the scoped diagnostic
`20261221T203655Z`, Make saw 546 zero-length reads and 551 positive
pselect6 results. The regular file stayed readable at EOF. These runs are
ineligible for timing comparisons, including when the original JSON had
marked them valid. Recompute summaries with the current analysis tools.
Original results are preserved.

The default jobserver case now checks FIFO type and token exchange before
timing. The separate `build-j4-pipe` case selects GNU Make's anonymous pipe
jobserver on both systems. Keep these cases separate. The `fifo-transfer`
workload checks duplicate handles and unlink followed by recreation during
setup. It then transfers the entire input through a FIFO between processes,
checks the writer exit code and compares the reader's digest.

### HTTP download

`http-download` measures a guest curl client against a memory-resident
host endpoint on CPU 6 through the QEMU user network. The controller
checks the response code, content length, digest and request count. In
the exploratory pair `20261221T203044Z`, 4 MiB took 26.23 and 23.80 ms on
Linux and 243.23 and 230.20 ms on Alter/Linux. This includes guest file
output. The server required about 1.53 ms of CPU per request. The separate
`http-transfer` experiment exercises guest Nginx over loopback. Its failed
run `20261221T201259Z` supplies no throughput estimate.

### Retest with placement restricted to SMP

KVM results for `4fc5a7d` against `df0be9d` come from
`20261221T211133Z-smp-single.json` and `20261221T211510Z-smp-four.json`.
Both comparisons ran in candidate, baseline, baseline, candidate order.
One warmup per boot was excluded. The single-vCPU comparison has six
boots per arm and five timed repetitions. The four-vCPU comparison has
four boots per arm and two repetitions. Keep these sample sizes separate.
Times in the table are ms per command, lower is better. The last column
divides the Alter/Linux candidate by its own Linux control.

| vCPUs | Command | Linux before | Linux after | Alter/Linux before | Alter/Linux after | Ratio |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 1 | Shell, 64 launches | 43.41 | 49.44 | 112.07 | 112.42 | 2.27 |
| 1 | Pipeline | 15.74 | 15.41 | 43.44 | 44.34 | 2.88 |
| 4 | Shell, 64 launches | 72.53 | 84.09 | 489.06 | 232.26 | 2.76 |
| 4 | Pipeline | 19.01 | 20.33 | 46.76 | 46.27 | 2.28 |
| 4 | Make, one job | 176.12 | 185.73 | 1499.64 | 1376.47 | 7.41 |
| 4 | Make, four jobs, pipe | 84.04 | 83.19 | 1238.63 | 1169.80 | 14.06 |

The single-vCPU shell showed opposite changes in the two orders. The
combined change was +0.3%. On four vCPUs, the smallest baseline boot
median was 459.37 ms and the largest candidate boot median was 281.38 ms.
The four-vCPU Linux shell median increased by 16.0% across the same trials.
The four-job build had overlapping ranges. It needs further investigation
even after the jobserver is validated.

In `20261221T210634Z` the explicit pipe jobserver produced 10 pselect6
calls in Make, 3 parked. Its 14 reads included two EOF results. The full
command accounted for 7491 dispatches, including 881 mmap calls and 30
execve calls. Their inclusive diagnostic dispatch times were 451.18 and
384.00 ms. The compiler driver alone spent 264.52 ms across 132 access
calls. Check slow dispatch rows and concurrent device flushes before
inferring that every path lookup is expensive.

### Local repository clone and host name lookup

In `20261221T211913Z`, Git polled a connected UDP socket on port 53
during 196 long receive intervals totaling 9.963 s. Its helper process
was reading an empty pipe during those same intervals. Counting both
waits would double the estimate. The Debian image uses `files dns` for
host lookup and has no hosts file. The default Alter/Linux file resolved
localhost but omitted its own UTS name. Revision `ec8dddf` adds the name
on 127.0.1.1 in that fallback only. A file supplied by the root filesystem
still takes precedence. Two diagnostic runs in `20261221T212648Z` had no
receive intervals of 10 ms or longer during clone.

The independent timing experiment compares `07966cb` and `ec8dddf`.
Git cloned 256 files from a local repository with hard links disabled.
Every trial checked the concatenated content digest and the commit ID.
The four-vCPU KVM trials ran in baseline, candidate, candidate, baseline
order, with two boots per run, one discarded warmup and two timed
commands per boot. See `20261221T213241Z-git-nodename.json` for the
source run IDs. Times are medians of boot medians in ms, lower is better.

| vCPUs | Command | Linux before | Linux after | Alter/Linux before | Alter/Linux after |
| ---: | --- | ---: | ---: | ---: | ---: |
| 4 | git clone | 107.31 | 103.63 | 10814.01 | 701.46 |
| 4 | git status | 18.30 | 18.85 | 27.93 | 26.48 |
| 1 | git clone | 101.42 | 104.90 | 10493.27 | 583.71 |

On four vCPUs the slowest candidate boot median (798.05 ms) was below
the fastest baseline (10661.54 ms). The git status ranges overlap. On
one vCPU the smaller comparison used two boots per arm in a single order
(`20261221T213535Z`, `20261221T213717Z`). The median ratio of host to
guest elapsed time for the new Alter/Linux clone was 1.001 there.
The two guests use the same Git binary, repository and resolver policy,
but obtain their host names, routes and missing configuration files from
different OS facilities. The 93.5% reduction on four vCPUs measures the
cost of avoiding an external resolver timeout in this environment.
At 6.77 times Linux, the remaining local clone cost warrants profiling.

### Reducing instrumentation overhead on KVM

The original timer observer repeatedly recorded about 50 microseconds
even for short mmap bookkeeping stages. To measure dispatch without a
timer service request at every boundary, use the virtual TSC frequency
from a previous KVM boot on the same host. The following example uses
the frequency seen in `20261221T212648Z`. Set `base` to an existing
unmodified build directory for `df0be9d`.

```sh
python3 -B tests/macro/run.py --base "$base" --alter-only d172281 \
  --phase profile --scope --scope-tsc-hz 3194099000 --vcpus 4 \
  --boots 1 --iterations 2 --warmup 0 \
  --workloads git-clone git-status build-j4-pipe shell-exec
```

The controller uses fenced reads and scales each stamp to nanoseconds
with integer arithmetic. The clock word carries the rate above its low
byte (3). Each boot checks every vCPU's virtual frequency through QMP.
The controller rejects overlapping or reversed intervals. The host also
checks that the scope encloses the guest agent's own fenced interval.
Omitting the flag retains the service clock (2). Neither diagnostic path
is used to produce the performance comparisons above.

In `20261221T213913Z`, all eight Alter/Linux scope packets used the
verified KVM clock. The median guest monotonic duration for each command
was within 0.14% of the independently scaled TSC duration. The host
receives END **after** the serial report in this configuration. Host
durations include that output and QMP counters can include writeback
during reporting. Use separate `--blocks-only` runs to study disk activity.

| Four-vCPU diagnostic | Guest ms | Exec dispatch ms | mmap dispatch ms |
| --- | ---: | ---: | ---: |
| Make with four jobs, pipe, first | 1177.21 | 415.5 | 66.9 |
| Make with four jobs, pipe, second | 995.22 | 339.5 | 41.1 |
| Shell, 64 launches, first | 187.78 | 40.3 | 19.7 |
| Shell, 64 launches, second | 191.48 | 38.8 | 20.5 |

The 30 exec calls per build spent 34–35% of the observed guest time
inside dispatch. The earlier two timer-based samples inflated even short
mmap stages. The earlier 265 ms aggregate for access also varied sharply
between repetitions. In the two corrected local Git clones the single
longest write took 326.92 and 301.10 ms, respectively. The entire set of
572 mmap calls took only 34.1 and 35.5 ms. These are observed service
intervals that include descheduling, separate from the benchmark timings.

### Ext2 metadata under data pressure

The candidate `fc25376` keeps dirty metadata pinned across data-heavy
cache pressure, retaining the first-dirty timer and explicit sync.
Only the ext2 boot service changes. Device diagnostics in
`20261221T203835Z-ordered.json` recorded a median of six flushes through
fdatasync for a 24 MiB stream, down from twelve. The median number of
device writes fell from 62 to 39. Small writes and SQLite were slower
in that diagnostic. The four-vCPU KVM timing comparison
`20261221T214249Z-ordered-timing.json` uses six boots per arm, three
timed commands per boot following one warmup, and both orders.
Times are in ms, lower is better.

| Operation | Linux before | Linux after | Alter/Linux before | Alter/Linux after |
| --- | ---: | ---: | ---: | ---: |
| 24 MiB through fdatasync | 161.31 | 85.61 | 791.11 | 497.95 |
| 4 MiB through fdatasync | 54.19 | 50.53 | 176.11 | 100.24 |
| Buffered write | 4.01 | 3.98 | 13.69 | 14.42 |
| Copy | 4.57 | 4.63 | 6.71 | 6.88 |
| Read and hash | 5.81 | 5.58 | 9.46 | 8.83 |
| Sort to file | 24.12 | 24.77 | 65.62 | 74.32 |
| SQLite transaction | 175.36 | 238.79 | 192.76 | 155.53 |
| Pipeline | 15.57 | 15.94 | 45.22 | 45.25 |
| Shell, 64 launches | 63.68 | 66.53 | 420.32 | 414.70 |
| Whole plan through final sync | 3025.63 | 2779.48 | 9108.18 | 7573.43 |

The last row includes warmups, preparation and verification. Median device
flushes per complete Alter/Linux boot fell from 84 to 65.5. Linux used
26 for both arms. Linux stream time also fell 46.9% during this experiment.
On one vCPU in `20261221T214517Z` and `20261221T214628Z` the large
stream went from 735.42 to 624.29 ms, but the smaller write went from
101.16 to 188.81 ms. The mixed evidence for the smaller write and the
four-vCPU sort increase require a test with these commands first.

In TCG on one vCPU (`20261221T214735Z` candidate first,
`20261221T214836Z` baseline), the same large and small writes changed
from 1373.42 to 1336.05 ms and from 297.07 to 281.66 ms. Each had two
boots and two timed samples per boot, with overlapping boot ranges.

Both `run.py` and `contrast.py` accept `--wait-lock` for sequential
execution behind an active benchmark. Each waits on the same file
descriptor it holds through the run and still checks for a running VM.
Passing the flag once per scheduled command avoids a race between testing
the lock and reacquiring it.

### Isolating process placement and the Make jobserver

Putting sort first in the four-vCPU KVM plan gave 49.20 ms before and
49.70 ms after the placement change. Linux changed from 23.63 to
23.31 ms. See `20261221T215927Z-isolated-sort.json` for both orders,
six boots per arm and five timed samples after a warmup per boot.
The larger increase in the storage campaign did not recur. In the same
order-balanced experiment, the following 4 MiB write through fdatasync
changed from 178.34 to 115.24 ms while Linux changed from 78.35 to
140.19 ms. The wide variation in persistence time limits attribution.

For the named-pipe trial at `1fc7d0a`, the plan checks the file type,
duplicate descriptors, unlink and reuse of a pathname, the checksum of
a stream and the result of the linked executable. The first eight
translation units can compile concurrently. The last command also
compiles main.c, giving nine compiler invocations. In
`20261221T222108Z`, both jobservers produced 11 pselect6 calls in Make,
including four that parked, and two zero-length read results out of
14 reads per build. The spurious repeated EOF reads in the earlier
default jobserver trial did not recur. Keep the diagnostic commands
separate from the timings below.

The two KVM trials used two independent boots each, three timed
iterations per boot and one warmup. Values are medians of boot
medians in milliseconds, lower is better.

| Command | Linux, 1 vCPU | Alter/Linux, 1 vCPU | Linux, 4 vCPUs | Alter/Linux, 4 vCPUs |
| --- | ---: | ---: | ---: | ---: |
| 4 MiB FIFO through SHA-256 | 9.01 | 23.01 | 9.05 | 23.47 |
| make -j4 | 157.50 | 586.80 | 75.11 | 950.66 |
| make -j4 with pipe jobserver | 157.58 | 591.72 | 74.59 | 972.63 |
| Pipeline | 15.82 | 43.82 | 13.05 | 45.10 |
| Shell, 64 launches | 45.60 | 109.30 | 55.58 | 190.17 |

The raw IDs are `20261221T222311Z` and `20261221T222456Z`. The four-vCPU
build slowdown remains with either jobserver. This is a compatibility
experiment on the FIFO branch. The earlier placement and resolver
comparisons retain their original service binaries.

### Checking the 31 syscall cases after placement

Compare the 04:48:00 and 04:52:29 JST controls at `bce6e5d` to the
07:10:52 and 07:15:22 JST trials at `4fc5a7d` on 22 December. Each
comparison has two boots per kernel and accelerator. The geometric
means of candidate over control latency were 1.0031 and 0.9894 in
KVM and 1.0168 and 1.0247 in TCG, in order of increasing vCPU count.
The four-vCPU KVM raw clock_gettime median rose from 25.06 to
30.29 microseconds. The new per-boot medians were 34.36 and 26.21,
with 34.35 and 27.85 on the alternative IPC path. The two boots leave
substantial uncertainty about causality. The TCG one-vCPU write to
/dev/null and the 2 MiB anonymous mapping rose 13.5% and 15.0%.
Retain these results for the next paired check. No raw clock_gettime
calls were counted for the shell or compiler build in the
`20261221T215438Z` dispatch ledger.

### Local clone on TCG and service isolation

The four-vCPU TCG follow-up in `20261221T223337Z-git-nodename-tcg.json`
used both orders, two boots per arm, one warmup and two timed commands
per boot. Local clone on Alter/Linux fell from 14,653.00 to 4,560.80 ms.
Linux changed from 2,477.85 to 2,379.61 ms. The absolute reduction of
10.09 seconds is consistent with eliminating the resolver timeout in
KVM. Status changed from 390.11 to 371.60 ms on Alter/Linux. Linux
status changed from 133.55 to 83.06 ms, a large control drift that
precludes a precise estimate for this short command.

For the independent ext2 experiment, putting sort and the 4 MiB write
before the 24 MiB write produced the following medians in ms. Each arm
has six boots with four timed commands per boot following a warmup.
Lower is better. The last column is the percentage change on Linux.

| vCPUs | Workload | Alter/Linux before | Alter/Linux after | Linux change |
| ---: | --- | ---: | ---: | ---: |
| 1 | sort | 47.89 | 48.55 | +0.8% |
| 1 | 4 MiB through fdatasync | 198.29 | 77.82 | −12.5% |
| 1 | 24 MiB through fdatasync | 789.55 | 591.65 | −23.1% |
| 4 | sort | 49.29 | 48.97 | −0.3% |
| 4 | 4 MiB through fdatasync | 179.28 | 117.92 | −8.7% |
| 4 | 24 MiB through fdatasync | 638.76 | 510.43 | +2.4% |

See `20261221T224655Z-isolated-ordered-one.json` and
`20261221T224229Z-isolated-ordered-four.json`. The slower sort seen
after a storage-heavy sequence did not recur. The four-vCPU stream
medians improved across both workload orders, but individual boot
times overlap. The one-vCPU Linux control also changed substantially.
The isolated results alone cannot rule out interference after writeback.

### Separating exec staging from installation

Use a diagnostic build for the paired observations. Substitute the
TSC rate reported by QMP on the benchmark machine. The example rate is
specific to these runs. A mismatched rate invalidates the scope.

```sh
python3 -B tests/macro/run.py --prepare 5a470ca --phase profile \
  --alpha-exec-profile --scope --scope-tsc-hz 3194099000 \
  --vcpus 4 --boots 1 --warmup 0 --iterations 3 --timeout 162 \
  --workloads build-j4-pipe shell-exec
python3 -B tests/macro/profiles.py "$PROFILE" --output "$NEW_JSON"
```

In `20261221T220601Z` the entire image installation cost 30.26 and
23.34 ms across 30 requests in two builds. The interval began after ELF
parsing. In `20261221T225233Z`, the paired diagnostic, all three builds
had 30 supervisor requests and 30 successful replacements. Nine large
images accounted for 554,499 buffer fills and 2,271,189,816 bytes of
metadata traffic **per build**. The old window repeatedly switched
between the symbol and string tables. These nine parses took 247.04,
249.29 and 276.86 ms. All 30 image installations together took 28.75,
22.55 and 22.51 ms. The 65 replacements per shell command had no
large-image window fills. Serial logging runs inside the supervisor
interval and can dominate short calls. Never add the nested service
intervals to the caller time or use these diagnostic runs for speedups.

The ordinary comparison requires llvm-nm in PATH. The control must
be a complete release build at the specified revision. Both arms keep
the complete ELF, verify the entry point, program table, loadable bytes
and four Booter launch symbols, and pad to the original Alpha slot size.
An oversized replacement requires a full build. The discarded control
run at 20261221T230852Z demonstrated that retaining just the loadable
bytes breaks the first Alpha launch. Both panics are in the failure log.
The initial launch image and the archive member must match. The disk
layout, Booter code, kernel and all other services remain fixed.

```sh
base=out/macro/builds/$(git rev-parse 5a470ca)
python3 -B tests/macro/contrast.py --base "$base" --alpha \
  --before 5a470ca --after d08bf8e --timeout 160 \
  --label 'Measure immutable ELF metadata reuse' \
  --plan kvm 4 3 3 1 build-j4-pipe build-j1 shell-exec pipeline \
  --plan kvm 4 3 3 1 build-j4-pipe build-j1 shell-exec pipeline \
  --plan kvm 1 3 3 1 build-j4-pipe build-j1 shell-exec pipeline \
  --plan kvm 1 3 3 1 build-j4-pipe build-j1 shell-exec pipeline
```

### KVM results for the immutable metadata reader

The control at `5a470ca` kept its complete Alpha. The candidate at
`d08bf8e` needed 72 trailing zero bytes to fit the same two slots. All
four launch symbols resolved at the same addresses in both versions.
The host test on Debian's 34,148,896-byte cc1 reduced metadata copies
from 252,354,424 to 2,152,572 bytes per launch, window refills from
61,611 to 526 and frame lookups from 123,153 to 527. The existing
16 MiB scratch area stores only requested pages. Each exec creates a
fresh presence bitmap after the immutable source check. Distant table
reads still use the bounded window. No loaded page or required clearing
operation moves beyond the exec call.

Each cell below is the median of six boot medians in ms. Each boot ran
one warmup and three timed commands, with output checks on every run.
The four-vCPU run IDs on 2026-12-21 UTC end in 231628Z, 231743Z,
231906Z and 232026Z. The one-vCPU IDs end in 232152Z, 232259Z,
232356Z and 232454Z. Each list is in control, candidate, candidate,
control order. Host unit tests and compilation overlapped part of the
four-vCPU run on a different physical core as reported by Linux.

| vCPUs | Workload | Linux before | Linux after | Alter/Linux before | Alter/Linux after |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | Make -j4, pipe jobserver | 163.39 | 160.45 | 604.12 | 338.85 |
| 1 | Make -j1 | 162.87 | 161.25 | 580.41 | 322.59 |
| 1 | 64 shell launches | 53.43 | 49.56 | 120.87 | 123.77 |
| 1 | Pipeline | 16.47 | 16.37 | 47.30 | 46.57 |
| 4 | Make -j4, pipe jobserver | 75.97 | 77.97 | 1003.77 | 821.00 |
| 4 | Make -j1 | 168.55 | 176.69 | 1163.52 | 997.74 |
| 4 | 64 shell launches | 60.36 | 62.47 | 206.96 | 222.68 |
| 4 | Pipeline | 15.30 | 15.62 | 45.98 | 47.29 |

For Make -j4 the single-vCPU boot medians span 590–625 ms before and
329–349 ms after. On four vCPUs the ranges overlap at 928–1240 and
745–1017 ms. The jobserver uses a pipe in both systems. The four-vCPU
build still takes over twice as long as the same build with one vCPU on
Alter/Linux. Linux scales in the other direction. The four-vCPU shell
median increased by 7.6%, and its Linux control increased by 3.5%.

The host measures the arrival of BEGIN and END over TCP. In one timed
single-vCPU build it saw 252.13 ms while guest monotonic and TSC gave
349.32 and 348.84 ms. Retaining every sample and computing the same
boot medians gave 43.91%, 43.88% and 44.03% less time using TSC,
monotonic and host arrivals respectively. The four-vCPU figures were
18.21%, 18.21% and 18.19%. The clock check identifies individual ratios
over 5% away from unity and keeps them in the statistics.

```sh
for id in 20261221T231906Z-alpha-elf-four 20261221T232356Z-alpha-elf-one
do
  python3 -B tests/macro/clock_check.py "bench/figures/$id.json" \
    --bench bench --output "bench/figures/$id-clocks.json"
done
```

With the observer enabled at `d08bf8e` (run `20261221T233808Z`), the
three builds retained all 30 exec requests each. Nine large images
accounted for 4,734 refills and 19,373,148 copied bytes in every build,
down from 554,499 and 2,271,189,816. Staging those images took 15.43,
12.63 and 12.43 ms. Image installation for all executables took 29.14,
21.83 and 21.12 ms. The 65 shell execs still generated no window fills.

The four-vCPU repeat ran without concurrent host builds or test suites.
It put shell and pipeline before Make -j4, with five timed commands
after one warmup. The two candidate runs bracketed the two controls.
The raw IDs on 2026-12-21 UTC end in 232842Z, 232947Z, 233101Z and
233214Z. See `bench/figures/20261221T233214Z-alpha-quiet-four.json`
and the companion `-clocks.json`. No timed interval triggered clock
review. The build improved in both orders. The change for shell
launches reversed sign, and both arms cover roughly the same range.
The Linux pipeline also drifted by 10.7%. No speedup is attributed
to either short control.

| Workload | Linux before (ms) | Linux after (ms) | Alter/Linux before (ms) | Alter/Linux after (ms) |
| --- | ---: | ---: | ---: | ---: |
| 64 shell launches | 59.83 | 60.45 | 233.08 | 204.48 |
| Pipeline | 13.33 | 14.76 | 43.92 | 44.32 |
| Make -j4, pipe jobserver | 76.32 | 76.69 | 1121.16 | 754.14 |

### Guest HTTP compatibility checks

Three four-vCPU diagnostics isolated successive startup failures.
The dates below are UTC on 2026-12-21. The 231250Z run showed a
repeated listen error and FIOASYNC returning ENOTTY. At 231454Z,
`7c076a0` removed the listen failure. At 232709Z, `49013cd` allowed the
worker to start, then its attempted change to GID 65534 failed with
EOPNOTSUPP. All three Alter/Linux HTTP transfers failed and supply
no performance samples. Keep the loopback network and unprivileged
user experiments separate from the performance changes. A successful
transfer needs a responding worker, HTTP 200, the full length, matching
SHA-256 and a clean server shutdown.

### Combined release build and clock sensitivity

The two pinned syscall JSON files start at 08:44:22 and 08:48:50 JST
on 2026-12-22. Both used the same image from `191d885`, with the same
production sources as `d08bf8e`. Each file contains two independent
boots per system and accelerator, in opposite order. Every boot passed
62 checks of guest APIC ID 0. Host CPUs were 8 or 8, 10, 12 and 14,
with helper threads on 2. Guest placement here is the benchmark-only
priority-4 rule. The application runs use the normal fork policy.

These ratios divide the new Alter/Linux latency by the corresponding
`bce6e5d` control from the placement check above. The geometric mean
includes all 31 rows, including the empty timer bracket. Each of the
four rightmost columns reports the new median in microseconds.

| Mode | vCPUs | Geomean | getpid | mmap 4 KiB | fork parent | raw clock_gettime |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| KVM | 1 | 0.9981 | 0.411 | 2.244 | 230.159 | 27.120 |
| KVM | 4 | 0.9925 | 0.411 | 2.249 | 235.058 | 30.902 |
| TCG | 1 | 1.0505 | 2.034 | 44.800 | 2790.228 | 42.986 |
| TCG | 4 | 0.9973 | 1.944 | 44.790 | 2920.714 | 41.493 |

The four-vCPU KVM raw monotonic query rose 23.3% from 25.06 to
30.90 microseconds. The two individual boot medians were 25.58 and
36.23. Earlier four-vCPU runs of the same `c8d8a2c` revision also
covered 25.14 to 36.59 microseconds on 21–22 December. This test makes
a raw syscall and bypasses the vDSO. On single-vCPU TCG the first and
second boot respectively took 32 and 64 ticks for the empty bracket
and 17,696 and 11,712 for uname. A constant subtraction would not
explain the higher uname measurement. Keep the original observations.

### Checking independently linked binaries

`bench/figures/20261221T234422Z-executable-audit.json` records the ELF
comparison between the four-vCPU TCG compiler experiment and the
scheduled syscall image. A9N and the ext2 server have different
symbol strings but identical entry addresses and PT_LOAD contents.
The four Alpha launch symbols retained their addresses. Alpha code
and read-only data differ between independent builds of the candidate.
For example, the TCG control and candidate both jump from memcpy to
the same 47-byte implementation that the syscall image emits directly
at memcpy. This explains one layout difference. The audit keeps the
complete hashes and does not assume binary equivalence. Each compiler
comparison reuses one binary per arm across both orders. The repeat
is a distinct comparison with a separate link.

### TCG compiler cross-check

The reverse-order four-vCPU build used another independent link of
`d08bf8e`. The candidate runs were 20261221T235906Z and 20261222T000143Z.
The controls were 20261221T235956Z and 20261222T000050Z. Each boot ran
one warmup and two timed Make -j4 builds with the pipe jobserver. Both
control boot medians (5924.20 and 6057.16 ms) exceeded both candidate
medians (4298.30 and 5440.47 ms). One timed candidate took 6402.95 ms
and remains in the calculation.

| Guest | Before (ms) | After (ms) | Change |
| --- | ---: | ---: | ---: |
| Linux | 1176.947 | 1276.736 | +8.48% |
| Alter/Linux | 5990.677 | 4869.385 | −18.72% |

Host arrival times show a reduction of 18.71%. This is a secondary
check with a moving Linux control. See the JSON, clock audit and
figures under `bench/figures/20261222T000143Z-alpha-elf-tcg`. The
production sources shared by the scheduler and the merged performance
branch also passed 631 tests across 14 selected host targets. The test
harness reported 14 ignored tests. The real compiler ELF reader check
ran explicitly.

### Follow-up on the clock regression flag

On the same candidate image, three extra one-vCPU TCG boots gave
3.63–3.70 µs for uname and 44.41–44.76 µs for the 2 MiB anonymous
mapping. Across all five boots the respective medians were 3.67 and
44.76 µs. Four extra four-vCPU KVM boots brought the six-boot median
of raw clock_gettime to 31.81 µs. Every getpid boot median was 411 ns.
The extra samples are in `bench/figures/20261222T000241Z-syscall-tcg-repeat.json`
and `bench/figures/20261222T000429Z-syscall-kvm4-repeat.json`.

I rebuilt the control from `bce6e5d` and ran eight new four-vCPU KVM
boots in ABBA then BAAB order. A is the rebuilt control. B is the
unchanged `191d885` image. Both used the same syscall binary and
fixture, boot rule, A9N revision, APIC ID and host pinning. Each boot
passed all 62 placement checks. This crossover compares just the two
Alter/Linux versions. It has no fresh Linux control.

| Case | A boot medians (µs) | B boot medians (µs) | B / A |
| --- | --- | --- | ---: |
| raw clock_gettime | 25.02, 33.47, 34.85, 31.85 | 29.02, 26.49, 32.54, 38.84 | 0.9425 |
| mmap 4 KiB | 2.97, 2.26, 2.24, 2.24 | 2.23, 2.25, 2.26, 2.23 | 0.9956 |
| mmap 2 MiB | 2.84, 2.26, 2.24, 2.24 | 2.26, 2.28, 2.29, 2.28 | 1.0133 |
| fork parent | 224.57, 235.42, 240.21, 231.89 | 235.60, 227.43, 257.73, 243.83 | 1.0259 |

The geometric mean ratio across all 31 rows was 0.9970. No row crossed
the 10% regression review threshold. The raw clock medians changed
from 32.66 to 30.78 µs, with substantial overlap and the slowest boot
on B. The original increase did not reproduce. There is insufficient
evidence for a clock speedup either. See the full distributions in
`bench/figures/20261222T001227Z-clock-kvm4-crossover.json`.

### Merged application baseline at `659a7e5`

Rebuild the merge with the standard fork policy and use the same
workload order for the two CPU counts. The UTC run IDs on 2026-12-22
are 002237Z (four vCPUs) and 002433Z (one). All 224 invocations passed
validation across eight guest boots, including one warmup per workload
and three timed repetitions per boot. All QMP readings reported
3,194,099,000 Hz. The numbers are medians of two boot medians in ms.

| Workload | Linux 1 | Linux 4 | Alter/Linux 1 | Alter/Linux 4 |
| --- | ---: | ---: | ---: | ---: |
| 64 shell launches | 45.88 | 55.15 | 106.83 | 180.25 |
| Pipeline | 15.62 | 12.47 | 43.36 | 43.30 |
| Make -j4, pipe jobserver | 158.15 | 77.64 | 342.29 | 683.31 |
| Local clone | 88.39 | 120.75 | 501.55 | 793.75 |
| Git status | 18.10 | 18.36 | 22.84 | 27.04 |
| Sort | 22.35 | 23.69 | 56.48 | 49.98 |
| 4 MiB synchronous write | 235.49 | 137.41 | 140.92 | 209.40 |

The two Alter/Linux four-vCPU build medians were 684.38 and 682.23 ms.
The single-vCPU medians were 333.39 and 351.18 ms. Linux was 2.04 times
as fast with four vCPUs, while Alter/Linux took 2.00 times as long.
Investigate that difference in diagnostic boots. The combined comparison
against `20261221T225822Z` reproduces the compiler gain at 27.1% with
0.4% Linux drift. No other Alter/Linux median grew more than 7%.
The Linux time for the synchronous write moved by 70.8%. Avoid attributing
the small change in that workload to the merge.

```sh
python3 -B tests/macro/plots.py bench/legacy-utc/20261222T002237Z-macro-benchmark.json \
  bench/figures/20261222T002237Z-release \
  --before bench/legacy-utc/20261221T225822Z-macro-benchmark.json \
  --single-vcpu bench/legacy-utc/20261222T002433Z-macro-benchmark.json
```

### Live browser pilot

The four-vCPU KVM pilot in `20261222T002544Z` used the scheduled
`191d885` release payload with normal fork placement restored. It shares
the production sources with `659a7e5`. It used the existing Xfce fixture
and stock Surf. The test checks the link destination before clicking,
verifies the window titles and X11 pixels, then checks application and
peer-test exits. Each row is a fresh boot and a new browser session.
Times are in seconds. Only the last column starts at the click.

| Boot | Window mapped | Responsive | First paint | Images link ready | Navigation |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1 | 6.296 | 6.544 | 10.415 | 15.898 | 7.758 |
| 2 | 6.563 | 6.903 | 9.567 | 12.239 | 3.871 |
| 3 | 1.764 | 2.134 | 4.731 | 11.958 | 4.611 |

All three sessions reached the live Google homepage in English and
navigated to Google Images. The difference in window mapping time
accounts for much of the spread in first paint. This pilot has no Linux
control. Live content, network delays and host scheduling can vary.

### Storage and process checks on the rebuilt main

The nine workloads below used the same plan as `20261221T200437Z`
and `20261221T200551Z` on `df0be9d`. All 432 commands passed across
both systems and CPU counts, including one warm-up per workload and boot.
Times are medians in ms over three boot medians with three timed commands
each. Lower is better. The two new runs are `20261222T003328Z` and
`20261222T003925Z` on `659a7e5`.

| Workload | Linux 1 | Linux 4 | Alter/Linux 1 | Alter/Linux 4 |
| --- | ---: | ---: | ---: | ---: |
| 24 MiB stream with fdatasync | 184.74 | 176.43 | 659.44 | 841.14 |
| 4 MiB write with fdatasync | 202.42 | 162.44 | 20.57 | 80.70 |
| Copy | 3.89 | 4.46 | 5.85 | 6.67 |
| Buffered write | 3.40 | 3.95 | 12.30 | 12.82 |
| Read and hash | 5.15 | 5.93 | 8.07 | 9.05 |
| Sort | 22.51 | 24.38 | 55.38 | 60.79 |
| SQLite transaction | 182.53 | 222.12 | 64.78 | 210.00 |
| Pipeline | 14.96 | 17.12 | 44.05 | 43.87 |
| 64 shell launches | 40.90 | 70.96 | 103.83 | 202.07 |

The four-vCPU Alter/Linux shell boot medians fell from
330.65–497.37 ms to 184.76–242.10 ms. The Linux medians for the
4 MiB synchronous write shifted from 59.44 to 162.44 ms, while
Alter/Linux moved from 180.57 to 80.70 ms. The 24 MiB stream moved
the other way on Alter/Linux, from 790.50 to 841.14 ms. The large
spread between boots and changes in the control prevent attribution
of the synchronous I/O differences to this merge.

```sh
python3 -B tests/macro/plots.py bench/legacy-utc/20261222T003925Z-macro-benchmark.json \
  bench/figures/20261222T003925Z-storage \
  --before bench/legacy-utc/20261221T200551Z-macro-benchmark.json \
  --single-vcpu bench/legacy-utc/20261222T003328Z-macro-benchmark.json
```

### Four-vCPU placement diagnostic

`tests/macro/placement.py` runs default, local, local and default
in succession. Local substitutes `@placement 4 0` for `@fork-local 4`
in the boot archive. It confines priority 4 tasks to CPU 0, including
compute workers, so use it only to diagnose cross-core costs. Linux
keeps its normal scheduler. The runner verifies matching server,
firmware, input and plan hashes, checks that each policy reproduces
its own boot region and keeps the Linux controls separate.

```sh
python3 -B tests/macro/placement.py --wait-lock \
  --base out/macro/builds/$(git rev-parse 659a7e5) \
  --workloads shell-exec build-j1 build-j4-pipe pipeline \
  --boots 2 --warmup 1 --iterations 3
```

The four KVM runs were `20261222T004305Z`, `20261222T004358Z`,
`20261222T004443Z` and `20261222T004525Z`. Each cell is the median
of four boot medians in ms, lower is better. Each boot contributed
three timed commands per workload after one warmup. All commands
passed. No guest tracing was enabled. This profile includes host
scheduling observations and block counters.

| Workload | Linux A | Linux B | Alter/Linux default (A) | Alter/Linux local (B) |
| --- | ---: | ---: | ---: | ---: |
| 64 shell launches | 59.84 | 64.86 | 199.60 | 104.30 |
| Make -j1 | 165.16 | 169.20 | 928.31 | 308.59 |
| Make -j4, pipe jobserver | 74.79 | 77.00 | 765.05 | 333.43 |
| Pipeline | 13.15 | 15.16 | 45.87 | 44.84 |

The four parallel build boot medians on Alter/Linux spanned 671–1057 ms
for A and 331–336 ms for B. Host vCPU runtime divided by elapsed host
time fell from 2.28 to 1.09. The sum of runnable delays across vCPU
threads was 0.57 ms in A and 0.18 ms in B. These counters come from
`/proc/PID/task/TID/schedstat` in WSL between the host's receipt of
BEGIN and END. Runtime includes KVM, QEMU and idle polling. The counters
cannot distinguish application CPU time or Windows scheduling delays.
The timing difference warrants tracing the supervisor's request and
reply paths. Retain distributed placement for sustained parallel work.

Additional instrumented boots used the same policies in both orders.
`d7ef0b9` adds endpoint counters to the diagnostic Alter/Linux binary.
The TSC rate was checked against QMP on all four vCPUs at each boot.
The supervisor closes each scope before printing its report. The host
window also captures that report, so keep host timing from the earlier
experiment separate.

```sh
python3 -B tests/macro/placement.py --wait-lock \
  --base out/macro/builds/$(git rev-parse 659a7e5) \
  --scope-rev d7ef0b9 --scope-tsc-hz 3194099000 \
  --workloads build-j4-pipe build-j1 shell-exec \
  --boots 1 --warmup 1 --iterations 2 --timeout 150
python3 -B tests/macro/turns.py \
  bench/legacy-utc/20261222T{004737,004858,005014,005130}Z-macro-benchmark.json \
  --output bench/figures/20261222T005130Z-turns.json
```

Each entry below gives default / local in ms. The last two columns
are subsets of the reply-to-receive column and can overlap. A same-task
syscall pair has matching nonzero fault identifiers and a syscall at
both ends. The gap includes application work and any intervening
scheduling. Each raw histogram reconciles to the full receive interval.
The summary uses medians of two boot medians per policy.

| Workload | Scope | Fault reply to receive | Same-task syscall pairs | Gaps over 50 through 100 µs |
| --- | ---: | ---: | ---: | ---: |
| Make -j4, pipe jobserver | 781.35 / 331.09 | 524.90 / 124.74 | 266.80 / 19.27 | 305.39 / 7.51 |
| Make -j1 | 835.90 / 312.59 | 601.81 / 118.43 | 457.98 / 36.85 | 379.06 / 8.26 |
| 64 shell launches | 196.55 / 111.90 | 56.62 / 9.27 | 43.05 / 6.41 | 23.33 / 0.57 |

In the first timed parallel build of `20261222T004737Z`, the linker
issued 988 of 1116 seeks and 331 of 604 reads. All seek dispatches
combined took about 4 ms. Reducing service time inside lseek alone
would have little effect. The next test targets the trips between
operations. Check timing and output for sequential reads separately.

### Temporary placement on seek-heavy file cursors

In the isolated experiment `05c1f74`, eight successful seeks on
descriptors with a POSIX read cursor qualify a task for temporary
placement. A gap over 2,097,152 local ticks or unrelated work ends
the run. At most three short reads or descriptor stats can intervene
between seeks. No cursor movement, permission check or read is elided.
The hypothesis was that avoiding 50–100 µs gaps for about a thousand
seeks would save 50–100 ms if most qualified.

```sh
python3 -B tests/macro/contrast.py --wait-lock \
  --base out/macro/builds/$(git rev-parse 659a7e5) \
  --before d7ef0b9 --after 05c1f74 --timeout 160 \
  --label 'Repeated seeks with the existing temporary placement mechanism' \
  --plan kvm 4 2 3 1 build-j1 build-j4-pipe read-hash pipeline shell-exec \
  --plan kvm 4 2 3 1 build-j1 build-j4-pipe read-hash pipeline shell-exec
python3 -B tests/macro/pool.py \
  --before bench/legacy-utc/20261222T{005537,005820}Z-macro-benchmark.json \
  --after bench/legacy-utc/20261222T{005629,005728}Z-macro-benchmark.json \
  --output bench/figures/20261222T005820Z-seek-trial.json
```

All 320 commands passed, counting warmups. The summary excludes the
warmup on each boot and gives the median across four boot medians
per arm in ms. Lower is better. A and B label the control and trial
respectively. They use the same Linux guest.

| Workload | Linux A | Linux B | Alter/Linux A | Alter/Linux B |
| --- | ---: | ---: | ---: | ---: |
| Make -j1 | 169.94 | 164.89 | 826.60 | 896.94 |
| Make -j4, pipe jobserver | 78.68 | 75.11 | 690.15 | 741.97 |
| Read and hash | 5.88 | 5.51 | 9.22 | 9.67 |
| Pipeline | 16.41 | 13.82 | 44.41 | 45.41 |
| 64 shell launches | 66.09 | 55.57 | 192.45 | 210.92 |

The trial missed its target. The build times increased by 8.5% and
7.5%. Guest monotonic time agreed with the TSC comparison, and host
receipt times gave increases of 8.5% and 5.3%. The short read workload
had 24 Alter/Linux samples with over 5% disagreement between clocks,
and the Linux pipeline and shell controls drifted by nearly 16%.
Retain the default policy. Count actual admissions and group receive
times by the preceding syscall before considering another change.

### Which replies benefited from temporary placement

The follow-up uses a separate diagnostic build per arm. Each guest
ran one warmup and two timed commands per workload. The diagnostic
counts all completed syscall dispatches. A same-caller gap runs from
reply to the next observed syscall fault from that caller, with no
intervening event. It can include guest execution and scheduling.
Separate the duration of the preceding syscall from this gap.

```sh
python3 -B tests/macro/contrast.py --wait-lock \
  --base out/macro/builds/$(git rev-parse 659a7e5) \
  --before 7378709 --after 5297d2f --timeout 200 --scope-tsc-hz 3194099000 \
  --label 'Follow adjacent faults and count seek placement decisions' \
  --plan kvm 4 1 2 1 build-j1 build-j4-pipe read-hash
for id in 20261222T011732Z 20261222T011828Z
do
  python3 -B tests/macro/syscall_gaps.py "bench/legacy-utc/$id-macro-benchmark.json" \
    --output "bench/figures/$id-syscall-gaps.json"
done
```

The following medians give cumulative milliseconds per build. A is
the control and B includes the seek hint. Keep both observations.

| Parallelism | Prior syscall | Calls | Dispatch A | Same caller A | Same caller B | Other caller A |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| -j1 | lseek | 1116 | 3.36 | 80.39 | 55.06 | 0.00 |
| -j1 | readlink | 1193 | 7.43 | 81.02 | 84.71 | 0.00 |
| -j1 | newfstatat | 744 | 6.84 | 72.04 | 52.32 | 0.00 |
| -j4 pipe | lseek | 1116 | 3.60 | 73.10 | 46.43 | 3.31 |
| -j4 pipe | readlink | 1193 | 8.03 | 36.64 | 39.01 | 19.40 |
| -j4 pipe | newfstatat | 732 | 7.48 | 15.80 | 15.81 | 14.43 |

Each B build had 865 eligible seeks and 13 placement requests. Alpha
accepted and restored all 13. Only 449–455 seeks ran while the hint
was active, about 41% of observed seeks. The roughly 25 ms reduction
in adjacent intervals falls below the expected 50–100 ms and did
not translate to an end-to-end gain in the uninstrumented trial.
The next independent candidate targets consecutive pathname queries.
The large same-caller intervals after readlink and newfstatat motivate
a placement experiment without caching path results or errors.

### Live Surf crossover and host pressure

Run `20261222T005910Z` used two fresh KVM boots per revision with
four vCPUs. A is the `df0be9d` release. B is the `191d885` payload
with the same production sources as `659a7e5`. The harness restored
normal fork placement for both guests. A9N's entry, program headers
and all loaded bytes matched even though the full ELF hashes differed.
The POSIX and ext2 load images also matched. Alpha, Alter, Alter/Linux
and Negoto differed. These are whole-release comparisons.

All four fresh sessions passed the Google homepage, Images link, page
transition, X11 pixel, application exit and peer checks. Time is in
seconds from startup except navigation, which starts with the click.
The final column is the fraction of the entire session with full memory
pressure recorded by WSL, including guest initialization and shutdown.
This system-wide observation cannot assign delays to individual
browser actions.

| Arm | Mapped | Responsive | First paint | Link ready | Navigation | Memory full |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| A | 11.716 | 11.737 | 18.953 | 22.943 | 9.133 | 16.80% |
| B | 1.671 | 2.004 | 4.201 | 7.717 | 3.603 | 0.03% |
| B | 1.716 | 2.059 | 4.418 | 8.166 | 3.308 | 0.00% |
| A | 1.686 | 2.157 | 4.449 | 7.094 | 4.077 | 0.00% |

The first A boot accounts for most of the difference between medians.
Keep it in the summary. These sessions have no Linux arm, and both
network conditions and live content may vary. Avoid inferring a release
speedup from the four samples.

```sh
python3 -B tests/macro/live_surf.py bench/legacy-utc/20261222T005910Z-macro-benchmark.json \
  --payloads out/macro/desktop-df0be9d out/macro/desktop-191d885 \
  --output bench/figures/20261222T005910Z-live.json
python3 -B tests/macro/pressure.py bench/legacy-utc/20261222T005910Z-macro-benchmark.json \
  --output bench/figures/20261222T005910Z-psi.json
```

The pressure analysis also accepts headless runs that have host
snapshots in each boot. The runner reads the cumulative CPU, memory
and I/O counters just before launching QEMU and after it exits, outside
the command timer. It keeps missing counters unavailable. The output
uses microseconds for the raw deltas. The three types of stall can
overlap.

The reverse BAAB run `20261222T012011Z` had three complete sessions.
Both runs used the same verified kernel load image and guest payloads
per arm. The eight attempts give four completions for A and three for
B. There is no valid paired navigation time for the last B boot.

| Arm | Mapped | Responsive | First paint | Link ready | Navigation | Memory full |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| B | 7.572 | 7.741 | 10.894 | 13.561 | 5.589 | 21.04% |
| A | 7.354 | 7.586 | 22.360 | 28.867 | 7.709 | 11.08% |
| A | 1.692 | 2.081 | 6.965 | 14.789 | 4.356 | 4.60% |
| B | 1.626 | 1.984 | 3.969 | 7.028 | failed | 0.81% |

The last row lists only the observed stages before failure. Surf
exited unsuccessfully after the Google home paint and Images hover.
The guest logged a fault for PID 158 at PC `0x100f8d630` reading
`0x57c`. The browser log reports ECHILD for waitid on PID 170 through
pidfd 13, followed by a WebProcess crash. These records alone do not
establish the order across logs or the cause of the exit. The later
faults in the peer suite come from deliberate protection checks.
Count every attempt and omit the crossover time comparison.

```sh
python3 -B tests/macro/live_surf.py bench/legacy-utc/20261222T{005910,012011}Z-macro-benchmark.json \
  --payloads out/macro/desktop-df0be9d out/macro/desktop-191d885 --outcomes-only \
  --output bench/figures/20261222T012011Z-session-outcomes.json
```

The follow-up `20261222T014620Z` used diagnostic Alter `fc1a392`.
All four browser sessions and peer suites completed. The runner
misread space-padded exit tags and marked the run partial. The separate
`exit_trace.py` analysis checked the recorded payloads and the original
logs, with 428 diagnostic records in each boot. Keep the partial JSON.
No traced attempt reproduced the failure, so the crash remains open.

All four traced address spaces place the WebKit executable segment at
`0x100d1e000` with offset `0x71e000`. Assuming the same placement in
the failed session gives file offset `0x98d630`. Debian debug symbols
for build ID `c2194b7654be23fe06428cf32121d8e5b0a5c8fb` resolve it to
`webkitWebViewSetIsWebProcessResponsive` in `WebKitWebView.cpp` line
5742, inlined into `webkitWebViewWebProcessTerminated` at line 5424.
The instruction reads one byte at RAX plus 252. The inferred location
is consistent with a second failure while processing WebProcess
termination. The original mapping and the cause of that termination
remain unknown. The offsets, instruction bytes, source URL and hashes
are in `bench/figures/20261222T012011Z-webview-location.json`.

### Placement during dense pathname probes

Compare `01f8d89` with `e126878`. The change lets short sequences
of stat, access and readlink replies count toward the existing
eight-request threshold on SMP. Negative lookups and readlink on a
non-link can advance the counter. Each call still resolves its path
and checks permissions. Only Alpha can grant temporary placement.

For KVM with four vCPUs, the first ABBA series starts at
`20261222T013228Z` and the second BAAB series at `20261222T015731Z`.
Each side has eight independent boots with one warm-up and three timed
commands per boot. The table shows changes in the median of boot
medians. Lower is better. Each series used a separate build of both
commits. Whole ELF hashes changed inside each revision while the
embedded receiver stayed identical. These records lack a separate
digest of the loaded segments. Keep both series visible.

| Workload | ABBA | BAAB | Pooled before (ms) | Pooled after (ms) | Linux control delta |
| --- | ---: | ---: | ---: | ---: | ---: |
| Serial build | −4.77% | −21.9% | 1014.58 | 836.82 | −0.86% |
| Four jobs, pipe jobserver | −0.33% | −10.7% | 828.85 | 773.30 | +1.36% |

Seven of eight paired boots were faster for the serial build and
five of eight for four jobs. Timing by guest monotonic clock and
host arrival agrees with the pooled changes of −17.52% and −6.70%
within 0.02 percentage points. The pipeline control changed by +11.07%
and Alter/Linux read and hash time increased by 1.56%. No outlier
was removed. The separate scope runs `20261222T014206Z` and
`20261222T014313Z` measured the time after a pathname reply until
another syscall from the same caller reached the supervisor. This
sum fell from 141.23 to 90.07 ms on the serial build and from 56.12
to 45.96 ms on four jobs. The serial pathname dispatch itself went
from 15.89 to 17.37 ms. These gaps include guest execution and
scheduling. They explain part of the observed difference and do
not establish an isolated kernel latency.

### Pathname placement across workloads

All times in this section use JST on 22 December 2026. For example,
the first run began at `2026-12-22T11:07:54+09:00`. Each pair changes
only the Alter/Linux server from `01f8d89` (A) to `e126878` (B). Times
are boot medians, equally weighted. Every boot has one warm-up per
workload. Keep each order and workload mix separate.

* On one vCPU, the ABBA series at 11:07:54, 11:09:06, 11:10:28
  and 11:11:42 had two timed commands per boot. All four runs were
  partial. The xz warm-up called Landlock syscall 444, which returned
  ENOSYS. The independent analysis excludes the entire xz case on
  both systems for every run. The serial build was 18.25% slower
  and tree copy 44.86% slower. The two candidate serial boot medians
  were 448.62 and 311.51 ms.
* The one-vCPU BAAB repeat at 11:22:06, 11:23:09, 11:24:20 and
  11:25:19 used four boots per arm with four timed commands each.
  The serial build changed from 302.70 to 304.72 ms (+0.67%).
  The four-job build changed by −0.03% and tree copy by −2.94%.
  The large differences did not recur. Single-core boot medians for
  tree copy still ranged from 49.84 to 175.78 ms across both arms.
* The four-vCPU BAAB series at 11:38:44, 11:39:40, 11:40:43 and
  11:41:39 used two boots per arm and two commands per boot. All 15
  cases passed, including a zstd control. The serial and parallel
  builds changed by −11.71% and −2.49%. Git status (+33.23%), tree
  copy (+46.30%) and SQLite transactions (+18.68%) need replication.
  Their corresponding Linux changes were −2.2%, −13.6% and −18.4%.

In the earlier scoped git status runs at 10:42:06 and 10:43:13,
306 newfstatat calls took 2.27 and 2.35 ms in dispatch. The time
between those replies and the next syscall from the same task was
0.75 and 0.73 ms. This pair does not explain the difference between
the later Git medians. Repeat those commands before the builds and
retain all observations.

### Syscall controls for the pathname candidate

The scheduled runs of `270882c` on 22 December 2026 started at
11:53:58 JST on one vCPU and 11:58:30 JST on four. The previous
`191d885` runs started at 08:44:22 and 08:48:50. The syscall benchmarks
pin one measuring thread to guest CPU 0. Two boots per accelerator,
system and core count each checked CPU placement 62 times over
30 syscall cases and one empty bracket. The KVM TSC was 3,194,099,000 Hz.
Both raw and derived files use the start time and offset in their names.

| KVM case | One vCPU before (µs) | After (µs) | Four vCPUs before (µs) | After (µs) |
| --- | ---: | ---: | ---: | ---: |
| Empty bracket | 0.030 | 0.030 | 0.030 | 0.030 |
| getpid | 0.411 | 0.406 | 0.411 | 0.411 |
| Raw clock_gettime | 27.120 | 29.449 | 30.902 | 32.555 |
| newfstatat | 4.363 | 4.428 | 4.458 | 4.518 |
| Anonymous mmap, 4 KiB | 2.244 | 2.279 | 2.249 | 2.274 |
| Anonymous mmap, 2 MiB | 2.274 | 2.314 | 2.264 | 2.314 |
| munmap, 4 KiB | 2.304 | 2.364 | 2.304 | 2.364 |
| fork, parent return | 230.159 | 230.660 | 235.058 | 232.734 |

The table shows median Alter/Linux time across boot medians.
Lower is better. The clock call bypasses the vDSO and the mappings
exclude first touch. No case in the primary mode rose by more than
10% on KVM or TCG. The largest KVM increase was the raw clock query
(+8.59% and +5.35%). The secondary isolated mode on four vCPUs showed
+10.68% and +13.62% for anonymous mmap. The corresponding 2 MiB boot
medians were 2.254 and 2.234 µs before, 2.284 and 2.815 µs after.
On the four-vCPU Linux control, munmap changed from 0.932 and
0.902 µs to 2.515 and 0.882 µs. Keep both boots. Two observations
cannot distinguish persistent regressions from run-to-run variation.

The full A9N and ext2 ELF hashes changed across builds. Their entry
points and all loaded ranges match. Alpha kept its four launch symbols
and entry address, but the contents of two load ranges differ. The
comparison measures whole builds. Keep the two syscall trend records
and the executable manifest in `bench/figures` for independent checks.

```sh
tools=tests/native-performance
audit=bench/figures/2026-12-22T11:53:58+09:00-executable-audit.json
for pair in 08:44:22/11:53:58 08:48:50/11:58:30
do
  old=2026-12-22T${pair%/*}+09:00
  new=2026-12-22T${pair#*/}+09:00
  python3 -B "$tools/syscall_trend.py" "bench/$old-syscall-benchmark.json" \
    "bench/$new-syscall-benchmark.json" --audit "$audit" \
    --output "bench/figures/$new-syscall-recheck.json"
done
```

### Four-vCPU syscall repeat on 22 December 2026

The 12:35:44 JST KVM comparison used one build each of `01f8d89` and
`e126878`. Each mode used ABBA followed by BAAB. The first mode alternated
at every position. All 16 boots reported 31 cases including the empty
bracket. Each boot verified execution on guest CPU 0 at 62 boundaries.
This supplemental comparison has no concurrent Linux measurements.

| Median time (µs), lower is better | Primary before | After | Isolated before | After |
| --- | ---: | ---: | ---: | ---: |
| Empty bracket | 0.030 | 0.030 | 0.030 | 0.030 |
| getpid | 0.411 | 0.411 | 1.453 | 1.483 |
| Raw clock_gettime | 25.732 | 26.078 | 26.880 | 29.635 |
| Anonymous mmap, 4 KiB | 2.254 | 2.269 | 2.204 | 2.249 |
| Anonymous mmap, 2 MiB | 2.279 | 2.319 | 2.259 | 2.299 |
| munmap, 4 KiB | 2.334 | 2.299 | 4.914 | 4.804 |
| fork, parent return | 226.858 | 229.072 | 241.265 | 233.080 |

Both isolated mapping sizes took longer in all four adjacent pairs.
The increases across boot medians were 2.05% and 1.77%. Raw isolated
clock queries rose by 10.25% across boot medians, with two faster and
two slower pairs. Other services also had different loaded bytes, so
this comparison alone cannot isolate the effect of pathname placement.
Keep the first boot, which took 257 s from launcher invocation through
result collection and had a 285 ms in-guest calibration interval. All
guest clock estimates were within 0.11% of the QMP rate. Conversion
uses the QMP rate throughout.

```sh
base=bench/figures/2026-12-22T12:35:44+09:00-mmap-kvm4-crossover
python3 -B tests/native-performance/syscall_crossover.py "$base.json" \
  --output "$base-recheck.json"
```

### Paired boot audit on 22 December 2026

The 12:20:25 JST snapshot covered 228 paired-run files plus four
separate live desktop records. Of those 228, 207 passed every trial,
17 had both guests but failed one or more trials, and four lacked
complete pairs. All 207 passed replay, including 59 instrumented runs
and 11 pilots. Only 137 were completed baseline, candidate or
post-merge measurements. Individual workload exclusions still apply.

| Start (JST) | Observed failure | Independent follow-up |
| --- | --- | --- |
| 04:27:36 | Alter/Linux timed out before READY | 04:31:03, three pairs with a different timeout and build |
| 08:08:52 | QEMU exited before Alter/Linux sent READY | 08:16:28 and 08:20:26, three pairs each with a different timeout and build |
| 09:41:49 | First Linux checkpoint failed before starting Alter/Linux | 09:43:05 and 09:45:25, two pairs each, matching service hashes |
| 11:48:24 | First Linux checkpoint failed before starting Alter/Linux | 12:19:27, one fresh pair with a rebuilt Alter/Linux |

In both checkpoint failures the host scheduling observer returned tuples
for the read boundaries. JSON decoded these arrays as lists. The equality
check rejected the record and the final error write retried the same
invalid object. Both failures retain the Linux boot recovered from
`boot.json` and are excluded from comparisons. The observer now emits
lists. The runner converts tuples before checking each new boot and
adds it to the in-memory record only after a successful atomic save.

The 12:19:27 diagnostic used KVM with four vCPUs and revision `f2b4aba`.
The rebuilt Alter/Linux load hash differed from the failed attempt.
Linux and Alter/Linux each recorded 105 events including setup and
verification, six warm-ups and 12 measured trials. All 18 Alter/Linux
scope packets matched the raw data. This run diagnoses HTTP and Redis.
Use uninstrumented pairs to evaluate performance.

At 13:30:54 JST the stricter audit found 263 runs and four separate
desktop records. All 242 runs marked completed passed replay, including
44,696 captured commands. Of these runs, 162 were baseline, candidate
or post-merge measurements, 68 were profiles and 12 were pilots.
The 17 partial runs and four failures remain visible. No unfinished
checkpoint remained. The two additional runs at 13:20:58 and 13:23:36
also completed the 11:48:24 plan with a different Alter/Linux load hash.

### Four-vCPU pathname placement follow-up

The 12:12:45, 12:14:18, 12:15:36 and 12:16:54 JST runs used ABBA order
for `01f8d89` and `e126878`. Each arm had four boots with a warm-up
and four measured iterations per workload. All boots passed.

| Workload | Alter/Linux before (ms) | After (ms) | Change | Linux change |
| --- | ---: | ---: | ---: | ---: |
| Git status | 29.00 | 27.19 | −6.2% | +3.9% |
| Copy tree | 191.39 | 126.77 | −33.8% | −1.1% |
| SQLite transaction | 210.51 | 233.51 | +10.9% | +24.0% |
| Serial build | 994.02 | 871.78 | −12.3% | +2.5% |
| Four-job build | 825.14 | 765.58 | −7.2% | +3.2% |
| Find | 19.00 | 18.38 | −3.2% | +6.1% |
| Read and hash | 9.48 | 9.22 | −2.7% | +4.3% |

Lower times are better. Command times are medians of boot medians.
The full host interval from READY through DONE after sync fell from
21.33 to 18.44 s on Alter/Linux and rose from 5.12 to 5.24 s on Linux.
That interval includes setup, warm-ups, output checks and communication.
The SQLite boot medians ranged from 70.7 to 306.1 ms before and 67.1 to
263.3 ms after. Isolate durable writes before attributing this difference
to placement.

The SQLite-only BAAB diagnostic at 13:26:31, 13:27:12, 13:27:52 and
13:28:43 JST captured 32 measured commands per system and arm. The
Alter/Linux median of boot medians changed from 146.61 to 141.10 ms.
QEMU flush time changed from 84.63 to 81.01 ms. Across individual
boots, median flush time ranged from 5.12 to 176.29 ms, and the
corresponding command medians were 66.88 and 242.12 ms. All measured
commands issued writes and flushes. Device times can overlap. Keep the
full series for diagnosis only. A host functional test on CPUs 6 and 7
was finishing during the first Linux boot, which ran on CPUs 8, 10,
12 and 14.

The repeat at 14:22:54, 14:23:31, 14:24:06 and 14:24:48 JST used ABBA
without the host test. All 16 guest boots passed replay. On Alter/Linux
all 64 timed transactions issued 13 writes totalling 616 KiB and five
flushes each. The command median changed from 67.84 to 68.79 ms and
the QEMU flush median from 5.01 to 5.10 ms. Linux changed from 181.44
to 191.25 ms with four flushes per transaction. Including setup,
verification and sync, the median boot interval increased by 5.93% on
Alter/Linux and 8.84% on Linux. The two isolated diagnostics disagree
on the direction and do not establish a placement effect on SQLite.
See `bench/figures/2026-12-22T14:24:06+09:00-sql-repeat-command-io.json`.

```sh
base=bench/figures/2026-12-22T12:15:36+09:00-metadata-repeat-four
python3 -B tests/macro/plan_costs.py "$base.json" --bench bench \
  --output "$base-recheck.json"
```

### Duration sensitivity of warm reads

Use `clock_check.py --single` to compare the primary clock, the guest
monotonic clock and the host receipt interval on one uninstrumented run.
It first replays the saved commands and refuses incomplete pairs. The
review list retains every observation with a secondary clock more than
5% away from the primary.

```sh
run=2026-12-22T13:29:23+09:00
python3 -B tests/macro/clock_check.py --single "bench/$run-macro-benchmark.json" \
  --output "bench/figures/$run-read-duration-recheck.json"
```

On revision `659a7e5`, one KVM vCPU on host CPU 8, the same Debian
`sha256sum` read a warm 4 MiB file once or sixteen times per process.
Each system ran three boots, one warm-up and six timed commands per
boot and case. Every digest was checked. The numbers below are medians
of boot medians in milliseconds. Lower is better.

| Reads per process | System | TSC | Guest monotonic | Host | Flagged commands |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | Linux | 5.313 | 5.314 | 5.460 | 3/18 |
| 1 | Alter/Linux | 8.302 | 8.664 | 9.112 | 14/18 |
| 16 | Linux | 50.890 | 50.891 | 50.919 | 0/18 |
| 16 | Alter/Linux | 66.935 | 67.140 | 67.512 | 0/18 |

Across the three clocks, normalized time varied from 1.563 to 1.669 for
one pass and from 1.315 to 1.326 for sixteen. Use the longer case to
evaluate sustained warm hashing. Keep the single pass for commands with
a larger startup component. Both include file access, computation and
process lifetime. Host intervals include scheduling and message delivery.
No constant overhead was subtracted.

The repeat at 14:25:25 JST pinned four vCPUs to 8, 10, 12 and 14.
The single read gave 5.703 ms on Linux and 9.486 ms on Alter/Linux.
All 18 Alter/Linux commands exceeded the 5% clock review threshold.
The host median was 10.625 ms. Sixteen passes took 52.337 and
68.564 ms respectively, with no flags on either guest. The time
relative to Linux then ranged from 1.310 to 1.332 across clocks.
This measures repeated access to one file, not 64 MiB of distinct data.

### Four-vCPU service swap on 22 December 2026

The 13:45:25 JST supplemental run reused both Alter/Linux binaries
from the 12:35:44 crossover. The original SHA-256 manifest and all
loaded ranges were checked. Only Alter/Linux differed among loaded
services. Both arms used the same 64 MiB EFI partition. Filesystem
metadata can differ. All 16 boots completed 31 cases each, with
62 placement checks per boot. The launcher used CPUs 0 and 4, QEMU
helpers used CPU 2 and vCPUs used 8, 10, 12 and 14. APIC ID 0 ran the
measuring thread. The largest calibration error was 267 ppm. This
supplement measures the change within Alter/Linux without a concurrent
Linux reference.

| KVM case | Primary before (µs) | After (µs) | Isolated before (µs) | After (µs) |
| --- | ---: | ---: | ---: | ---: |
| Empty bracket | 0.030 | 0.030 | 0.030 | 0.030 |
| getpid | 0.411 | 0.411 | 1.433 | 1.503 |
| Raw clock_gettime | 28.462 | 31.268 | 32.976 | 28.858 |
| Anonymous mmap, 4 KiB | 2.254 | 2.314 | 2.204 | 2.269 |
| Anonymous mmap, 2 MiB | 2.274 | 2.359 | 2.254 | 2.354 |
| munmap, 4 KiB | 2.314 | 2.344 | 4.889 | 4.859 |
| fork, parent return | 230.245 | 234.898 | 247.421 | 233.105 |

Lower is better. Every anonymous mapping pair was slower on `e126878`
than on `01f8d89`. Median increases for the two sizes were 2.67% and
3.74% in the primary mode, 2.95% and 4.44% in the isolated mode. The
isolated raw clock change reversed sign across the two experiments.
The loaded supervisor code and its layout both changed. On a normal
successful mapping reply the candidate checked the SMP flag and
pathname syscall numbers before dispatching on the syscall number
again. The placement function grew from 1,223 to 1,423 bytes in these
two builds. Test a single dispatch before assigning a cause.

```sh
base=bench/figures/2026-12-22T13:45:25+09:00-matched-kvm4-crossover
python3 -B tests/native-performance/syscall_crossover.py "$base.json" \
  --original bench/figures/2026-12-22T12:35:44+09:00-mmap-kvm4-crossover.json \
  --output "$base-recheck.json"
```

### Guest coverage by accelerator and CPU count

Run the following between comparisons. Drop `--require-finished` to
inspect live checkpoints while the guests are running. The audit reads
saved JSON only and never joins the results of interrupted attempts.

```sh
python3 -B tests/macro/audit_boots.py --bench bench --require-finished \
  --output "bench/figures/$(date -Is)-boot-audit.json"
```

The snapshot `bench/figures/2026-12-22T14:20:58+09:00-boot-audit.json`
covered 300 finalized paired plans and four separate desktop records.
All 279 completed plans passed replay, including 178 performance plans,
89 profiles and 12 pilots. Seventeen other plans completed both guest
boots but failed workload validation. Four interrupted plans lacked
complete boot pairs. No completed plan failed replay.

| Accelerator | vCPUs | Planned per system | Linux complete | Alter/Linux complete | Workloads with eligible measurements | Timed commands per system |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| KVM | 1 | 171 | 171 | 171 | 25 | 2261 |
| KVM | 4 | 346 | 341 | 337 | 27 | 3810 |
| TCG | 1 | 8 | 8 | 8 | 7 | 72 |
| TCG | 4 | 20 | 20 | 20 | 5 | 72 |

The guest columns include completed boots with invalid workloads.
Of the nine missing completions on four-vCPU KVM, seven Alter/Linux
boots have no record and two stopped before READY. The two first-Linux
save failures account for three absent Alter/Linux boots and one absent
Linux boot. The earlier two interruptions account for the rest.
The independent repeats of the save failures at 09:43:05, 09:45:25,
12:19:27, 13:20:58 and 13:23:36 JST completed seven pairs. They were
all diagnostic runs. Only the first two used the original binaries.

The last two columns count only eligible workloads in fully replayed
performance plans. Each entry under `inventory[].workloads` lists the
source run IDs, pair count and per-system timed command count excluding
warmups. This is an archive inventory across revisions, configurations
and workloads. Compare timings only between matched plans.

The runner also reconstructs the plan from the archived workload definitions.
Each iteration must include its setup, timed command and verification, with
the expected argument vectors and output checks in order. The SHA-256 of
the reconstructed plan must match the guest input. Only scoped timed
commands receive the supervisor marker. A mismatch prevents launch or
disqualifies an archived plan, even if all exit codes are zero.

### Bulk file processing on 22 December 2026

The 14:26:14 and 14:27:35 JST runs used KVM with one and four vCPUs,
respectively, on guest revision `659a7e5` with the `0cf79d0` harness.
All 12 guest boots passed replay. Each boot ran 130 commands, including
setup, one warmup and four timed trials per workload, and output checks.
Time includes launch, processing 4 MiB and exit. Each entry is a median
of three boot medians in ms. Ratios divide Alter/Linux time by Linux
time on the same CPU configuration. Lower is better.

| Command | Linux 1 | Alter/Linux 1 | Ratio | Linux 4 | Alter/Linux 4 | Ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| zstd compression | 57.58 | 67.98 | 1.18 | 58.73 | 124.01 | 2.11 |
| zstd decompression | 13.75 | 119.82 | 8.72 | 12.25 | 126.39 | 10.31 |
| OpenSSL encryption | 11.03 | 224.59 | 20.36 | 11.34 | 192.94 | 17.01 |
| OpenSSL decryption | 11.02 | 71.40 | 6.48 | 11.80 | 230.08 | 19.51 |
| tar creation | 8.45 | 147.78 | 17.49 | 8.34 | 185.39 | 22.24 |
| tar extraction | 13.58 | 196.72 | 14.49 | 14.21 | 196.45 | 13.82 |

These commands perform file I/O. The ratios cannot identify algorithm
throughput in isolation. Four-vCPU decryption on Alter/Linux ranged
from 75.89 to 305.54 ms. Its median was 230.13 ms on guest monotonic
time and 230.95 ms at host receipt. No Alter/Linux command crossed
the 5% clock review threshold. Three one-vCPU Linux commands did.
All samples remain in the results. See the two `-cpu-clocks.json`
reports and `bench/figures/2026-12-22T14:27:35+09:00-cpu/report.pdf`.

The zstd and OpenSSL cases removed prior outputs and checked the
round trip. OpenSSL also had to produce the pinned ciphertext digest.
The original tar creation case checked the concatenated payload.
Extraction also checked the file count. The harness from `1abef86`
removes the previous archive, checks the type, path and size of every
member, and verifies the extracted tree. These stronger checks change
the plan. Keep the two series separate.

For a single diagnostic plan, recheck both guests and reconcile every
command window against whole-boot device totals before inspecting
flush counts. Omit timing claims from observer runs.

```sh
run=2026-12-22T14:24:06+09:00
python3 -B tests/macro/plan_costs.py --single "bench/$run-macro-benchmark.json" \
  --output "bench/figures/$run-io-recheck.json"
```

### Installing and building the same ten files

The independent one-vCPU KVM pilots at 14:29:09, 14:29:29 and 14:29:51
JST used the same guest image and harness `69842ef`. Both systems
passed every step. The one-shot pilots provide compatibility evidence
only. Use the following command for independent boots of the mixed plan.

```sh
python3 -B tests/macro/run.py --wait-lock --prepare 659a7e5 --phase baseline \
  --vcpus 1 --boots 3 --warmup 1 --iterations 4 --timeout 130 \
  --workloads dpkg-install unpack-build-j1 unpack-build-j4-pipe
```

Repeat with four vCPUs. A deterministic gzip archive contains a Makefile
and nine C translation units. The local Debian package contains those
same compressed bytes and has no maintainer scripts or dependencies.
Input reconstruction and hashing happen before timing. The install
uses a fresh guest root and dpkg database under `/tmp/macro-dpkg`.
Check the exact output, installed status, version, architecture and
all ten files. The two build cases extract the archive, invoke GNU Make
with one or four jobs, then verify the source digests and run the new
executable. Its stdout must be `28` followed by a newline. Four jobs
use the pipe jobserver. A build trial includes both extraction and
compilation. These cases do not measure repository access or downloads.

### Checkpoint replay and device activity on 22 December 2026

In the four-vCPU KVM diagnostic `2026-12-22T14:44:34+09:00`, a separate
reader opened the file at 14:44:46 JST, after the first Linux boot and
before the first Alter/Linux boot completed. There were 130 command
records, 30 verified trials including six warmups and three outstanding
boots. All scheduling samples contained JSON arrays for both observer
boundaries. With one guest present the run was ineligible.

At completion the first boot had the same SHA-256 over its canonical
JSON representation. All four guests completed 130 commands each in
Linux, Alter/Linux, Alter/Linux, Linux order. See the files with the
same start time in `bench/figures`, ending in `-first-linux-checkpoint.json`,
`-checkpoint-replay.json` and `-bulk-io.json`. This run used harness
`69842ef`. The later change `59a227a` also reads the synced staging file
before publication. Tests simulate a shortened file and a failed rename.
Both leave the previous checkpoint intact.

At 14:45:38 JST, all 311 finalized plans matched their recorded command
hashes. All 290 completed plans passed raw replay of 59,208 commands.
These comprised 181 performance plans, 94 profiles and 15 pilots.
Seventeen other plans failed trial checks and four had missing boots.
The audit tracked four desktop results separately.

The device profile used the same bulk commands and release guest as
the 14:27:35 timing plan. In two boots, Linux wrote 22,844 KiB each
and issued two flushes per boot outside command windows. Alter/Linux
wrote 214,236 and 217,724 KiB and issued 86 and 92 flushes. These
whole-VM totals include startup, preparation, output checks and sync.

| Alter/Linux command | No flush, n | Median ms | Flush observed, n | Median ms | Median device flush ms in that group |
| --- | ---: | ---: | ---: | ---: | ---: |
| zstd compression | 8 | 83.49 | 0 | — | — |
| zstd decompression | 4 | 69.42 | 4 | 262.65 | 183.69 |
| OpenSSL encryption | 4 | 91.90 | 4 | 247.34 | 167.01 |
| OpenSSL decryption | 2 | 50.24 | 6 | 146.79 | 107.45 |
| tar creation | 3 | 122.65 | 5 | 117.92 | 61.60 |
| tar extraction | 1 | 76.18 | 7 | 245.76 | 149.93 |

Each row partitions all eight timed diagnostic observations by QMP
flush count. Lower time is better. Each group with flushes had a
median of two flushes and 6,144 KiB written. This matches the current
dirty cache limit. Activity can overlap other commands and background
writeback. The tar creation windows without flushes also had greater
read volume, 2,260 versus 464 KiB. No wait time was subtracted. Test
pressure, file reuse and explicit sync separately.

### Periodic syscall controls on 22 December 2026

At 14:35:26 and 14:39:55 JST the regular schedule ran `69842ef` with
one and four vCPUs. The references are the 11:53:58 and 11:58:30 runs
of `270882c`. Each configuration contains 31 cases, including the empty
timer bracket, on Linux and two Alter/Linux modes. Each has two boots
and one pinned measuring thread. All cells are complete. The primary
Alter/Linux medians below are in microseconds. Lower is better.

| Accelerator | vCPUs | getpid | Raw clock_gettime | Anonymous mmap 4 KiB | Anonymous mmap 2 MiB | fork parent | Geometric mean ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| KVM | 1 | 0.411 | 26.584 | 2.284 | 2.344 | 227.479 | 0.9964 |
| KVM | 4 | 0.411 | 31.248 | 2.384 | 2.450 | 234.397 | 1.0091 |
| TCG | 1 | 2.004 | 42.661 | 44.800 | 44.941 | 2954.569 | 0.9871 |
| TCG | 4 | 1.994 | 42.600 | 44.890 | 45.000 | 3003.201 | 1.0172 |

The last column is the geometric mean of 30 after/before ratios of
boot medians, excluding the empty bracket. No primary case crossed
the 10% review threshold in either direction. The isolated one-vCPU
KVM run flagged read from zero (+13.58%), file pread (+11.28%) and
both anonymous mappings (+11.83% and +12.50%). Linux controls also
varied, including four-vCPU KVM munmap (−47.79%). The mapping measures
reservation only. The clock bypasses the vDSO.

No Nanami service source changed between these scheduled revisions.
The executable audit matched the kernel entry point and load ranges
but found differences in Alpha and ext2. Keep this comparison separate
from tests that swap only one service. See the two matching
`-syscall-trend.json` files in `bench/figures` and the 14:35:26
executable manifest and audit.

### Directory creation during archive extraction

Select `tar-shards` to exercise GNU tar on 32 directories with 64
subdirectories each. Each leaf holds one unique 64-byte file. The unit
is files per second. The measured command extracts a gzip-compressed
USTAR archive into an empty directory and includes decompression.
The runner recreates the directory and checks the input archive before
every trial. Afterward it compares digests of the sorted type and path
listing and the sorted, per-file SHA-256 manifest against host-generated
expectations. These checks detect extra empty directories and payloads
assigned to the wrong paths. Use `tar-extract` for a flat archive of
256 larger files. Both plans reuse the guest cache across trials.
Report setup, validation and final sync separately from extraction.

### Observing dirty data at ext2 writeback

Use `--build-ext2 --blocks-only` with the control and diagnostic
revisions below. The paired runner builds only the replacement service.
Keep the serial observer out of performance runs.

```sh
python3 -B tests/macro/contrast.py --wait-lock --blocks-only --build-ext2 \
  --base "out/macro/builds/$(git rev-parse 659a7e5)" \
  --before 659a7e5 --after b7fcd16 --timeout 240 \
  --label 'Observe released data before pressure writeback' \
  --plan kvm 4 2 4 1 zstd-compress zstd-decompress openssl-encrypt openssl-decrypt tar-create tar-extract \
  --plan kvm 1 2 4 1 zstd-compress zstd-decompress openssl-encrypt openssl-decrypt tar-create tar-extract
python3 -B tests/macro/ext2_pressure.py "$profile" \
  --output "bench/figures/$(date -Is)-ext2-pressure.json"
```

Set `profile` to a completed diagnostic JSON containing the observer.
Each sample covers the dirty entries when a store cannot reserve room,
before waiting for any earlier writeback. A released block stays marked
until a new store or writeback clears the observation. Submitted and
pending entries can overlap other counts. The report checks the donor
identity, both guests and the recorded commands. A missing serial trace
does not establish zero pressure. The samples include startup and sync.
Do not attribute them to individual commands or infer bytes saved.

### Four-vCPU dispatch crossover on 22 December 2026

The supplemental JSON at 14:56:24 JST compares `01f8d89` with
`92ad505`. Both binaries were rebuilt with the same builder. Only
Alter/Linux differed among the loaded services. The placement routine
was 1,223 bytes in the control and 1,378 in this candidate, compared
with 1,423 for the previous pathname implementation. This version
dispatches on the syscall number before consulting pathname policy.

All 16 KVM boots passed 31 cases, 48 warm-up calls per case and 62
placement checks per boot. The largest absolute difference between
guest calibration and the QMP TSC rate was 265 ppm rounded up.
Within each execution mode the acquisition order was ABBA then BAAB.
There was no concurrent Linux reference.

| Metric | Primary before (µs) | After (µs) | Change | Isolated before (µs) | After (µs) |
| --- | ---: | ---: | ---: | ---: | ---: |
| getpid | 0.411 | 0.411 | 0.00% | 1.443 | 1.413 |
| Raw clock_gettime | 27.686 | 32.620 | +17.82% | 30.777 | 31.573 |
| Anonymous mmap, 4 KiB | 2.199 | 2.219 | +0.91% | 2.169 | 2.139 |
| Anonymous mmap, 2 MiB | 2.254 | 2.254 | 0.00% | 2.229 | 2.214 |
| File mmap, 64 KiB | 11.336 | 11.556 | +1.94% | 11.712 | 11.616 |
| munmap, 4 KiB | 2.244 | 2.289 | +2.01% | 4.819 | 4.764 |
| fork, parent return | 229.779 | 237.217 | +3.24% | 233.140 | 234.307 |

Lower is better. The four paired primary raw clock changes were
+41.83%, +12.11%, −5.75% and +11.09%. Even the minimum of 2,048
measurements per boot ranged from 24.205 to 34.413 µs. Keep the
increase open for review. The two anonymous reservations showed
smaller changes than in the 13:45:25 service swap. All four primary
munmap pairs were slower. Binary layout also changed. No observation
was removed or adjusted for the cost of timing.

```sh
file=bench/figures/2026-12-22T14:56:24+09:00-dispatch-kvm4-crossover
python3 -B tests/native-performance/syscall_crossover.py "$file.json" \
  --original bench/figures/2026-12-22T12:35:44+09:00-mmap-kvm4-crossover.json \
  --output "$file-recheck.json"
```

The subsequent performance plan at 15:08:44 JST also passed a live
checkpoint comparison. The first Linux record read after Alter/Linux
started had 105 commands including 35 trials, seven of them warm-ups.
The first boot digest matched the final JSON exactly. Both Linux and
both Alter/Linux boots passed all 420 command checks. See the
`-first-linux-checkpoint.json` and `-checkpoint-replay.json` reports
at that time in `bench/figures`.

## 2026-12-22 per-core Alpha VM experiment

Compare `777ca96` with `2f32c53` on x86-64. The [worker design](architecture.md#per-core-alpha-vm-workers-on-x86-64)
uses the same A9N kernel in both builds. The experiment changes the
priority 4 and 21 placement together in a test copy of the boot list.
This is a placement study. Production still prefers CPU 0 for the broker.
The benchmark executable is identical across Linux and the two Alter/Linux
builds. See the [extended probe](../tests/native-performance/syscall-latency.md).
The 31 standard rows include the empty timing bracket.

Use the local archive `bench/2026-12-22T16:56:46+09:00-alpha-vm-comparison.json`
for raw capture names, SHA-256 values, per-boot distributions and macro
results. This study has a separate suffix because it compares two UtD
builds against Linux and adds three VM cases. An ordinary syscall trend
point also needs the isolated configuration and the standard matrix.

### KVM median latency in microseconds

The table gives the median of two fresh boot medians for CPU 1 and a
single boot median elsewhere. Each boot used 48 warmups followed by 256
samples per added case, with no timer subtraction. QMP reported one
virtual TSC frequency per boot. The largest absolute difference from the
guest calibration across 18 boots was below 0.018%. All 68 guest placement
checks passed in every boot. Host vCPUs used 8, 10, 12 and 14 in order,
with CPU 2 reserved for QEMU helpers. Each VM had 4 GiB RAM.

| vCPUs | Guest CPU | First write before → after | Dirty unmap before → after | Full cycle before → after | Linux full cycle |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 0 | 7.995 → 7.714 | 5.500 → 5.230 | 12.213 → 11.321 | 5.921 |
| 4 | 0 | 7.955 → 7.975 | 5.440 → 5.530 | 12.092 → 12.092 | 6.121 |
| 4 | 1 | 94.745 → 4.213 | 91.198 → 4.233 | 183.418 → 8.020 | 6.116 |
| 4 | 2 | 100.836 → 4.088 | 98.772 → 4.128 | 200.961 → 8.135 | 5.831 |
| 4 | 3 | 102.950 → 4.057 | 100.676 → 4.068 | 204.026 → 8.145 | 6.201 |

CPU 1 reservation alone moved from 2.299 to 2.274 µs. Its complete
cycle went from 152.251 and 214.586 µs to 7.945 and 8.095 µs. The
difference arises after reservation. The first prototype paid for a
grant but lost ownership on a private-write check. A deferred RAM
reference then prevented another grant even after a confirmed unmap.
Local exclusivity checks and retirement of confirmed pool references
let the worker retain its grant across cycles. In an instrumented
application run, 211 of 214 process IDs used just one grant. The
runtime now skips the first candidate after a change of task. Requiring
adjacent addresses as well raised CPU 1 mprotect to 64–96 µs in the
intermediate build. The final two-boot median was 4.629 µs.

Each Alter/Linux boot also ran `alpha-vm-worker`, `anonymous-single-page`,
`anonymous-first-access`, `utd-clone-vm` and `utd-shared`. These check
zeroing, protection, fork isolation, partial replacement across page
tables and shared-VM operation. The message `Capability slot is not configured`
occurred eight times across the six control boots and eight times across
the six candidate boots. Its origin remains unresolved. Both sets completed
all five probes. No final worker reported quarantine.

A separate trace run of the final build at 17:19:55 JST showed one
grant for the timing process. CPU 1 handled 914 maps, 914 unmaps and
608 protection changes before one handoff. The separate correctness
process exercised all 24 badge-restricted direct UtD page faults and
crossed a leaf-table boundary with 66 eight-page grants and one
three-page grant. These are worker operation counts. Neither scheduling
IPIs nor TLB shootdowns were measured directly. Serial diagnostics are
excluded from the latency comparison.

### Paired Debian applications

The KVM trial used the same Debian 13 partition from build `659a7e5`,
with the ESP, `/bin` and `/nanami` from each tested revision. Linux and
Alter/Linux used the same inputs. Each four-vCPU group included two
paired boots with the system order reversed. Each workload had one warmup
and two timed commands per boot. Values are medians of per-boot medians
in milliseconds. The original runtime was run again after the candidate.

| KVM 4 vCPUs, CPU 1 | Before | Per-core workers | Before, repeated |
| --- | ---: | ---: | ---: |
| GNU sort | 344.762 | 228.947 | 299.102 |
| Pipeline | 243.101 | 226.395 | 227.171 |
| 64 shell launches | 527.709 | 524.460 | 544.845 |

Sort was 23–34% faster across the two controls. The small boot count,
host variation and different scheduling of other priority-21 processes
limit attribution. Pipeline and process-launch times overlap the control
spread. Linux shell timings included individual samples above 240 ms.
The four-vCPU Alter/Linux QEMU peak RSS samples were 508–513 MiB in the
candidate and 509 MiB in the repeated control. This is host VmHWM sampled
every 200 ms across the entire VM. It cannot resolve the 24 KiB of fixed
control, IPC and stack frames plus at most 32 KiB of pool frames per AP.
Those bounds exclude page tables, kernel objects and transferred guest RAM.

The single-vCPU KVM smoke pair measured 57.134 → 56.341 ms for sort,
43.301 → 41.947 ms for the pipeline and 124.150 → 111.456 ms for the shell.
The one-pair TCG pipeline check took 710.036 → 695.451 ms on one vCPU
and 1082.412 → 1043.504 ms on four. These checks establish successful
execution and output validation. File mapping and fork on CPU 1 remain
expensive at 178.103 and 504.866 µs. No change to production placement
or release status follows from this subset of workloads.

## Per-core process management and CoW in v0.11.0

The starting point was 4b24332, with per-core empty-page grants already
enabled. The release candidate was 7a6c364. Both used the SMP release of
A9N v0.6.1. For the placement experiment the boot list set priorities 4
and 21 to the indicated CPU. Normal installations retain the default boot
list. KVM vCPU threads used host CPUs 8, 10, 12 and 14, with helpers on 2.
The latency probe checked the APIC ID 68 times over 34 rows.

Run [alpha-process-cow.c](../tests/alter-linux/alpha-process-cow.c) and
[alpha-utd-cow.c](../tests/alter-linux/alpha-utd-cow.c) as static amd64
binaries in the UtD Debian guest. Convert fenced TSC deltas with the KVM
TSC frequency from the same boot. The first test touches 128 pages before
fork. Each of 24 children writes a different page and checks its neighbors.
The parent verifies its original data after wait and reads the page before
timing its own write. The second test warms the private receiver with
identity calls, writes 64 pages, then crosses the admission boundary and
checks both processes. The reported batch time is divided by 64.

| KVM placement | Raw fork parent, µs | Child first store, µs | Parent store after wait, µs |
| --- | ---: | ---: | ---: |
| Before, 1 vCPU | 223.893 | 11.636 | 15.844 |
| Candidate, 1 vCPU | 250.853 | 11.937 | 17.062 |
| Before, 4 vCPU, CPU 0 | 237.398 | 11.997 | 16.250 |
| Candidate, 4 vCPU, CPU 0 | 237.809 | 11.812 | 16.230 |
| Before, 4 vCPU, CPU 1 | 431.656 | 69.684 | 75.524 |
| Candidate, 4 vCPU, CPU 1, first boot | 375.182 | 16.420 | 18.980 |
| Candidate, 4 vCPU, CPU 1, second boot | 415.677 | 19.301 | 19.982 |
| Candidate, 4 vCPU, CPU 2 | 379.189 | 16.816 | 18.880 |
| Candidate, 4 vCPU, CPU 3 | 374.841 | 16.230 | 18.985 |

Each latency is a within-boot median. The raw fork probe has a smaller
working set than the CoW test. With 128 populated pages, CPU 1 fork time
increased from 358 µs to 439 and 483 µs in these boots. The single-vCPU
raw fork also increased. The clearest improvement is the cross-core cost
of write detachment. On CPU 1 the 64-store batch averaged 7.64 and 8.77 µs
per page. A separate diagnostic boot logged 64 writable completions on
APIC 1, 169 forks, 19 thread creations and 187 reaps. Serial diagnostics
were disabled for timing. These observations identify the executing CPU.
They cannot count reschedule IPIs or distinguish them from TLB shootdowns.

Each additional supervisor reserves 48 stack frames, one IPC frame and one
control frame (200 KiB), plus up to eight private pool frames. The copy
and initialization caches, VM tracker, capability root and page tables
also cost memory. The initial 128 MiB management heap is shared.

In the paired four-vCPU Debian run with Alter and the guest on CPU 1,
the candidate took 224 ms for sort, 215 ms for the pipeline and 487 ms
for 64 shell launches. Two control pairs measured 229/334, 226/266 and
524/606 ms respectively. Each pair uses the median of two boot medians
with two measured samples per boot. Host variation is material, especially
for sort. One-vCPU sort, pipeline and shell smoke tests took 61, 42 and
121 ms. These small samples cannot establish a general speedup.

## Fork and supervisor locality after v0.11.0

The release baseline is `1db5559`. All December 22 timestamps below have
offset +09:00. Debian 13 amd64 ran on QEMU/KVM with 4096 MiB. QMP checked
vCPU placement on host CPU 8 or CPUs 8, 10, 12 and 14. Helper threads
used CPU 2. These are Linux affinities inside WSL. Windows scheduling and
the physical cores were not reserved. Some builds and host tests ran on
other logical CPUs during the early comparisons. Host pressure, raw trials,
failed boots and unusually long samples are retained in the JSON files.

The full-image experiments combine the boot partition and Nanami services
from each build with one prepared Debian data image from `659a7e5`.
The records include the donor, component hashes and exact benchmark plan.
A9N stayed at v0.6.1. The baseline and the two fork experiments change only
Alpha among the measured system binaries. The initial file-placement build
also changed Alpha's binary and the unused FreeBSD personality. Use the
separate service replacement runs to assess that change in isolation.

### Distinguishing fork from vfork

The dash loop and Make launch programs via vfork or a shared VM. Each
showed only one private fork in the Alpha trace, including the measurement
parent. The new `shell-substitution` case performs 128 substitutions in
unmodified Bash. The child derives a key from a pathname string. Bash checks
the child PID, the returned key, the original variable in the parent and
the sum 8256. It does no CSV file I/O. A full invocation has 129 private
forks. The initial run at 18:26:02 failed because a staged helper lacked
execute permission. It remains partial. The image writer now preserves
executable modes and a test checks them in an ext2 image.

Run the two types of measurement separately. Replace REV with a committed
revision. Use each CPU count on both arms. Only the normal runs contribute
to performance comparisons.

```sh
python3 -B tests/macro/run.py --prepare REV --phase baseline --accel kvm \
  --vcpus 4 --boots 2 --iterations 3 --warmup 1 --timeout 150 \
  --workloads shell-substitution shell-exec pipeline build-j1 build-j4-pipe
python3 -B tests/macro/run.py --prepare REV --phase profile --accel kvm \
  --alpha-exec-profile --vcpus 4 --boots 1 --iterations 2 \
  --warmup 1 --timeout 150 --workloads shell-substitution
```

The instrumented runs at 18:29:26 and 18:34:40 show a total of 8.605
and 8.520 ms spent checking private fork eligibility in the two control
invocations, falling to 5.261 and 5.274 ms with `0cf9817`. Walking the
ordered one-page reservations once removes repeated searches. Each Bash
child still had 58 copies, 1174 aliases and one device page. This saves
about 3.3 ms on the instrumented path. Per-fork serial output changes the
execution time substantially, so those times cannot be used to estimate
the full program speedup.

The next experiment, `c7a4d86`, prepopulates at most eight 64-page
read-only runs previously faulted on live backing. In the two separate
populate traces at 18:36:21 and 18:41:34 the 128 Bash children made
2048 and 1154 on-demand population requests. They mapped 98816 and
41600 pages respectively on those requests. The difference of 57216
pages moved into fork. Avoided requests do not imply fewer PTEs.
The combined optimization remains on `perf/alpha-fork-ownership`.

### Four-vCPU scheduling diagnostics

With the default placement at 18:32:48, serial and parallel builds took
783 and 721 ms on Alter/Linux. The diagnostic fixture at 18:42:05 set
priorities 4 and 21 to CPU 0 and observed 320 and 340 ms. This configuration
limits parallel execution, so it is excluded from normal comparisons.

A second experiment extended the existing temporary placement rule across
completed file queries, seeks and small POSIX reads. It retained the
eight-reply threshold and the gap and blocking checks. The TSC scope
runs used a QMP-verified frequency of 3194099000 Hz. The following
intervals start with a reply and end at the next syscall fault from
the same caller. They include user execution and scheduling. They cannot
establish an IPI count, a TLB shootdown count or the CPU cost of a syscall.

| Serial build, ms | 18:38:07 baseline | 18:52:02 file experiment |
| --- | ---: | ---: |
| Intervals after lseek | 114.4 | 62.5 |
| Intervals after readlink | 75.9 | 20.8 |
| Intervals after read | 55.2 | 36.7 |
| All same-caller syscall intervals | 556.8 | 420.0 |
| All reply and receive intervals | 721.5 | 579.2 |

These rows overlap. Use `tests/macro/syscall_gaps.py` to recompute separate
dispatch and interval totals. The two scope runs are diagnostics only.

### Uninstrumented fork trials

The table gives ms per command on Alter/Linux, lower is better. Each arm
includes four boot medians, each with three measured trials following one
warmup. The reservation and prepopulation experiments share the first
control but have different final controls. The second experiment includes
the reservation change. Use the corresponding time order for each
comparison. The estimates are descriptive, with too few boot medians
for the runner's exact 95% median interval.

| vCPUs | Experiment | Bash substitutions | Shell launches | Pipeline | Make -j1 | Make -j4 pipe |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 1 | Reservation control | 175.07 | 104.83 | 42.33 | 306.27 | 330.12 |
| 1 | Single reservation walk | 176.20 | 103.02 | 42.09 | 300.36 | 330.44 |
| 1 | Prepopulation control | 176.63 | 107.87 | 42.84 | 307.26 | 333.81 |
| 1 | Walk and prepopulation | 171.21 | 114.28 | 43.73 | 305.61 | 335.06 |
| 4 | Reservation control | 179.32 | 194.16 | 43.52 | 800.82 | 720.96 |
| 4 | Single reservation walk | 184.02 | 255.20 | 47.13 | 1124.41 | 955.54 |
| 4 | Prepopulation control | 183.05 | 217.35 | 43.20 | 936.12 | 830.40 |
| 4 | Walk and prepopulation | 174.48 | 222.57 | 45.85 | 965.02 | 831.38 |

The four-vCPU Bash medians fell by 4.7% for the combined experiment.
Their per-boot range was 167.1–178.2 ms against 177.9–188.5 ms in the
control. Shell launches and the pipeline went the other way. The two
sets of serial build controls alone differed by 16.9%. The private fork
check occurs once per Make run, which cannot explain the large build
differences from the cost of that check alone. Neither trial establishes a
general application improvement.

| vCPUs | Change | First control | First candidate | Second candidate | Last control |
| ---: | --- | --- | --- | --- | --- |
| 1 | Walk | 18:33:47 | 18:40:45 | 18:45:50 | 18:49:05 |
| 1 | Both | 18:33:47 | 18:45:00 | 18:56:07 | 19:01:37 |
| 4 | Walk | 18:32:48 | 18:35:13 | 18:39:42 | 18:43:58 |
| 4 | Both | 18:32:48 | 18:42:59 | 18:46:44 | 18:50:55 |

### Measuring parent placement independently

`0f50f4b` separates a sealed vfork caller that parks from a runnable
thread sharing its VM. An optional flag in the user-space thread creation
request preserves the caller's initial placement in the waiting case.
The child receives a normal round-robin assignment. The common VM, PCB
authorization, wait, exec and exit handling still apply. A concurrent
thread can still trigger distribution of the parent. The kernel ABI
and scheduler are unchanged.

Build the detector on amd64 with the following command, then run it
inside the Debian guest with the normal boot list. A fixed priority-4
CPU would mask the effect of this experiment.

```sh
gcc -std=gnu11 -O2 -static -Wall -Wextra -Werror \
  tests/alter-linux/alpha-vfork-placement.c -o alpha-vfork-placement
```

Each of 16 fresh private children acts as a parent for two vfork calls.
The first child reports its virtual APIC ID through its exit status.
The second runs Debian's `/usr/bin/true`. The detector checks both wait
statuses and prints the trial number, parent start CPU, first child CPU,
parent CPU after exit and parent CPU after exec and wait. Setting
`EXPECT_STABLE_PARENT=1` also requires the three parent samples to agree.
The observations cover those boundaries only. They do not count migrations
between samples or locate the child once it has replaced its image.

### Matched file placement comparison

For the isolated tests we kept the `cf5c084` disk fixed and substituted
the `alter-linux` server from `f42e253` or `cf5c084`. The server in the
former is byte-identical to that in v0.11.0. The receiver, Alpha,
A9N, all other system binaries, workload plan and measurement code were
unchanged. The following invocation builds both servers and reproduces the
order and workloads on a prepared disk for the candidate revision.

```sh
python3 -B tests/macro/contrast.py \
  --base "out/macro/builds/$(git rev-parse cf5c084)" \
  --before f42e253 --after cf5c084 --timeout 150 \
  --label 'Short completed file operations on SMP' \
  --plan kvm 4 2 3 1 shell-exec build-j1 build-j4-pipe \
  --plan kvm 4 2 3 1 shell-exec build-j1 build-j4-pipe
```

The four-vCPU series ran at 18:53:43, 18:57:04, 19:02:28 and 19:06:50.
Each revision had four fresh boots per system. Times are ms per command,
using the median of boot medians. Lower is better.

| Workload | Linux control | Linux trial | Alter/Linux control | Alter/Linux trial | Alter/Linux change |
| --- | ---: | ---: | ---: | ---: | ---: |
| 64 serial launches | 66.99 | 75.85 | 228.65 | 216.04 | −5.5% |
| Make -j1 | 184.16 | 179.53 | 945.79 | 739.69 | −21.8% |
| Make -j4 pipe | 83.29 | 80.00 | 847.42 | 636.17 | −24.9% |

The serial build comparisons in acquisition order were 945.79 → 741.62
and 722.24 ← 946.63 ms. The parallel comparisons were 847.42 → 636.17
and 640.12 ← 770.11 ms. The first control boot overlapped host compilation.
Linux serial and parallel controls changed by −2.5% and −3.9% overall.
The serial launch control drifted by +13.2% on Linux. Avoid attributing the
smaller launch difference to file placement. The pooled record is
`bench/figures/2026-12-22T19:07:45+09:00-file-bursts-4vcpu.json`.

On one vCPU the two arms ran in reverse order first at 19:00:59,
19:05:19, 19:09:43 and 19:12:10, with one boot per system per run.
The paired summary is
`bench/figures/2026-12-22T19:12:41+09:00-file-bursts-1vcpu.json`.

| Workload | Linux control | Linux trial | Alter/Linux control | Alter/Linux trial |
| --- | ---: | ---: | ---: | ---: |
| 128 substitutions | 50.11 | 50.35 | 179.74 | 179.82 |
| 64 serial launches | 48.29 | 51.49 | 106.87 | 107.19 |
| Pipeline | 15.75 | 15.44 | 41.61 | 41.53 |
| Make -j1 | 162.06 | 167.01 | 310.97 | 299.91 |
| Make -j4 pipe | 160.23 | 158.25 | 328.10 | 323.84 |

The new placement rule does not run on one vCPU. An earlier full build
at 18:54:48 took 197.41 ms for substitutions and 336.10 ms for Make
-j1. Host CPU pressure over the prior ten seconds was 27.97% at the
start of the first Alter/Linux boot. Keep that result separate from
the isolated server comparison. The latter did not reproduce the slowdown.

### Why the vfork experiment stays separate

At 19:04:10 the detector observed 16 of 16 parents move off CPU 0 on
`cf5c084`. At 19:08:54 it observed zero moves on `0f50f4b`. A one-vCPU
control at 19:09:16 also saw zero. The first child on the SMP trial
always reported CPU 3. The original loop requested three assignments
per iteration, exactly the rotation period on three automatic worker
CPUs. With `PROBE_VFORK_SERIES=1` the detector additionally tests a single
fresh parent and twelve consecutive vfork children. At 19:12:39 the
parent remained on CPU 0 and the children reported 3, 1 and 2 in order
four times. This verifies distribution independently of the wait epochs.

In the full four-vCPU comparison, the servers and Alpha were rebuilt
together because the user-space request changed. The four runs at
18:49:57, 18:58:02, 19:05:53 and 19:10:17 have four boots per arm.
Serial launches fell from 205.10 to 172.83 ms, but serial builds rose
from 678.94 to 766.47 ms and parallel builds from 593.25 to 695.48 ms.
The parent-placement prototype is confined to `perf/vfork-parent-affinity`.
The temporary file placement candidate retains normal vfork behavior.

One supplemental TCG boot per CPU count on the vfork prototype completed
both shell and pipeline validation. On one vCPU the shell took 645.80 ms
on Linux and 1236.88 ms on Alter/Linux. The pipeline took 372.56 and
675.43 ms. On four vCPUs the corresponding times were 793.64 and
1492.29 ms for the shell and 197.29 and 707.08 ms for the pipeline.

### Pinned syscall checks for the file experiment

Each KVM boot produced 34 rows including the clock floor. Entries here
are unadjusted p50 values in microseconds from `cf5c084`. The micro fixture
pins the priority-4 guest and priority-21 controller to the indicated
guest CPU. It cannot demonstrate the effect of temporary placement under
the default policy. The three macro and micro service hash sets agree.

| vCPUs / guest CPU | getpid | Anonymous 4 KiB | Anonymous 2 MiB | First write 4 KiB | Dirty unmap 4 KiB | Fork parent |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 / 0 | 0.411 | 2.284 | 2.324 | 7.654 | 5.701 | 239.131 |
| 4 / 1 | 0.411 | 2.234 | 2.254 | 4.098 | 4.017 | 310.042 |
| 4 / 0 | 0.411 | 2.324 | 2.364 | 7.995 | 5.881 | 244.411 |

The trials at 18:59:01, 18:59:25 and 18:59:48 passed seven additional
checks for CoW, worker VM operations, anonymous access and shared threads.
No median exceeded the corresponding 17:55:24, 17:55:46 or 17:56:12
release measurement by more than 10%. A single boot per placement provides
a regression screen. Cross-core timings varied substantially across boots.

### Broader regressions and controls

A separate four-vCPU series used the same two servers and twelve workloads,
in the order shown below. Each arm has two independent boots with three
trials per boot after one warmup. The table shows ms per command, lower
is better. Replay and output validation passed on both systems for all
twelve workloads in each run.

| Workload | Linux control | Linux trial | Alter/Linux control | Alter/Linux trial |
| --- | ---: | ---: | ---: | ---: |
| Git status | 18.53 | 17.94 | 28.55 | 25.77 |
| Find | 4.32 | 4.23 | 18.01 | 17.44 |
| Copy tree | 19.12 | 19.28 | 66.77 | 52.44 |
| Read and hash 16 times | 53.09 | 51.76 | 67.78 | 67.37 |
| SQLite transaction | 73.23 | 70.27 | 64.03 | 62.21 |
| Zstd compression | 57.79 | 55.09 | 89.22 | 89.35 |
| Sort | 22.87 | 23.35 | 82.05 | 57.49 |
| Tar extraction | 14.52 | 13.48 | 48.29 | 42.82 |
| Bash substitutions | 65.79 | 63.91 | 201.58 | 203.03 |
| Pipeline | 14.45 | 12.10 | 47.03 | 45.58 |
| Make -j1 | 173.59 | 170.75 | 888.96 | 629.11 |
| Make -j4 pipe | 80.87 | 79.65 | 794.85 | 570.44 |

The build gains recurred with other workloads preceding them. Zstd and
Bash were slower by 0.1% and 0.7%. These short repeated commands do not
establish an improvement for every workload. The pipeline had 16.3%
Linux control drift. Avoid attributing the sort result to placement
without an independent profile.

The order-balanced analysis is in
`bench/figures/2026-12-22T19:15:59+09:00-guards-4vcpu.json`.
For the raw timings, service hashes, fork phases, interval counts and
APIC observations see the sources indexed in
`bench/2026-12-22T19:16:07+09:00-fork-lifecycle.json`.
The `paired` and `guards` records refer to `bench/figures`. Recompute
the plots from one of these pooled records with
`python3 -B tests/macro/plots.py RECORD DIRECTORY --pooled bench`.

## Local Alpha page views during fork

The parent in the raw syscall probe issued 48 warmups followed by 64
measured forks. In a separate diagnostic build with
`NANAMI_FORK_PHASES=1`, Alter sampled the local counter just before and
after each stage and emitted a serial record after the last sample. Use
the counter frequency from the same KVM boot. The whole syscall timer
includes serial output in these boots and is unsuitable for latency
comparisons. This example decodes the CPU 1 control.

```sh
python3 -B tests/native-performance/fork_phases.py \
  bench/2026-12-22T19:30:50+09:00-alpha-vm-kvm.json \
  --parent 23 --warmup 48 --samples 64
```

The diagnostic images were `5639307` and `8fe82a4`. Both ran on four
vCPUs. The control used the primary for view acquisition and revocation.
The candidate sent them to the Alpha on the supervisor's CPU. Before
cloning a private VM, Alter must stop active peers and revoke cached
aliases. A write through an old alias could otherwise modify shared
backing after fork. The new route keeps these operations in order.

| Supervisor and guest | Version | Revoke views, µs | Create child, µs | Install task, µs | All phases, µs |
| --- | --- | ---: | ---: | ---: | ---: |
| CPU 0 | Control | 10.73 | 184.29 | 52.44 | 266.13 |
| CPU 0 | Candidate | 8.25 | 170.48 | 36.75 | 231.07 |
| CPU 1 | Control | 126.79 | 185.59 | 35.49 | 372.02 |
| CPU 1 | Candidate | 11.06 | 189.43 | 49.50 | 267.80 |

Values are medians in microseconds. Each total sums a single call's
intervals before taking the median. Lower is better. CPU 1 revocation
fell by 115.73 µs. Child creation stayed close to 190 µs. The separate
24-call libc fork probe in `alpha-vm-worker.c` still spent 166.86 µs
in the TID write on CPU 1, compared with 14.08 µs on CPU 0. The raw
fork syscall omits this write. The trace identifies the costly interval
but cannot distinguish rescheduling IPIs from TLB shootdowns.

### Placement controls and full-image measurements

A first screening of `513943d` overlapped compilation and host tests.
In that series the CPU 1 medians increased by 5.5% for substitution,
33.8% for shell launches and 18.0% for pipelines. Linux also slowed by
22.6%, 18.2% and 5.1%. Those records remain separate from the repeated
experiment below. They use an earlier endpoint version.

The uninstrumented comparison used `472d3ce` (A) and `8fe82a4` (B) in
A, B, B, A order with no concurrent build or host tests. Each run used
two Linux and two Alter/Linux boots in opposite order. Each boot
performed one warmup and three timed trials per workload. The median
of four boot medians gives each boot equal weight. QMP verified host
CPU pins 8, 10, 12 and 14 with helpers on CPU 2. The priority-4 guests and
priority-21 services used guest CPU 1. Priority 22 remained on CPU 0.
The measurement code came from a clean `8fe82a4` checkout. The A and B
revisions of that harness are identical. Each arm used its own complete
Nanami service build with the same A9N v0.6.1 kernel, firmware and Debian
image donor. Several service hashes changed along with the runtime.

| Workload | Linux A, ms | Linux B, ms | Alter/Linux A, ms | Alter/Linux B, ms | B / Linux B |
| --- | ---: | ---: | ---: | ---: | ---: |
| Bash substitutions | 68.13 | 70.94 | 705.11 | 463.57 | 6.53 |
| Shell launches | 59.88 | 66.85 | 611.83 | 443.13 | 6.63 |
| Pipeline | 14.26 | 16.72 | 257.45 | 179.31 | 10.72 |

Lower elapsed times are better. The reductions in absolute Alter/Linux
time were 34.3%, 27.6% and 30.4%. Linux drift exceeded 10% on shell launches
and pipelines. All four candidate Bash boot medians (445 to 517 ms)
were below the four control medians (683 to 787 ms). View lending and
revocation also occur outside fork. The raw fork interval alone cannot
account for all of the elapsed-time difference.

The original JSON automatic history lookup compared different guest
placements when the host pins matched. For example, the 19:28:58 run
selected 19:28:07 across CPUs 0 and 1. The analysis here requires matching
placement for every comparison. Use `907a48d` or later for reanalysis.
Historical raw captures and their original history fields are preserved.

### Syscall and storage placement checks

The uninstrumented KVM probes ran all 34 latency rows including the
timer floor and the extra VM cases. Each boot also passed the seven
guest checks for CoW isolation, shared threads, VM lifetimes and first
access. The rows below use two boot medians per build for CPU 0 and
four for CPU 1. The CPU 1 group includes the second crossover in reverse
order. The first two boots alone gave 332.62 and 288.67 µs for fork.

| vCPUs / CPU | Build | getpid | Raw clock | Anonymous 4 KiB | File 64 KiB | fstat | Fork parent |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 / 0 | A | 0.411 | 42.24 | 2.304 | 11.20 | 3.81 | 256.93 |
| 1 / 0 | B | 0.411 | 29.03 | 2.249 | 11.78 | 3.80 | 236.97 |
| 4 / 0 | A | 0.411 | 28.03 | 2.289 | 11.38 | 3.80 | 234.43 |
| 4 / 0 | B | 0.411 | 33.85 | 2.234 | 12.01 | 3.77 | 246.15 |
| 4 / 1 | A | 0.411 | 30.46 | 2.279 | 91.41 | 81.48 | 359.13 |
| 4 / 1 | B | 0.411 | 40.19 | 2.239 | 134.02 | 120.61 | 279.19 |

Times are in µs. The raw clock bypasses the vDSO. The clock changed in
opposite directions on one and four vCPUs. CPU 0 fork increased by 5.0%
on four vCPUs. The CPU 1 file result worsened by 46.6%. The slow boots
also showed high costs for open, close, stat and reads, including calls
that never issue a new view request.

To isolate an inter-core dependency, keep the guest, POSIX and Alter
on CPU 1 and give only the ext2 server an explicit boot-list affinity.
Both arms of this separate test declare the same image policy entry to
keep the round-robin cursor consistent. All four boots of each image
used identical service binaries. The serial startup messages confirmed
the selected CPU. A used 1, 0, 0, 1 and B used 0, 1, 1, 0.

| ext2 CPU | Build | fstat, µs | openat, µs | File 64 KiB, µs | Fork parent, µs |
| --- | --- | ---: | ---: | ---: | ---: |
| 0 | A | 102.15 | 106.07 | 112.71 | 399.02 |
| 0 | B | 94.18 | 97.64 | 106.64 | 255.86 |
| 1 | A | 3.78 | 5.97 | 14.35 | 382.35 |
| 1 | B | 3.78 | 5.99 | 15.58 | 270.72 |

The large difference between builds on remote storage reversed in this
experiment. Service locality accounts for most of the cost, but the exact
source of the between-boot variation remains uncertain. With local ext2,
file mmap increased by 1.24 µs on CPU 1. The smaller increase on CPU 0
also warrants investigation. The shipped boot policy still colocates
these services on CPU 0. The explicit placement experiment changes no
production affinity or system call semantics.

### Checking the default placement and the descriptor copy

The CPU 1 results above were insufficient to select B. In the default
four-vCPU configuration the controller still runs on CPU 0. In two
blocks ordered A B B A and B A A B, each build ran eight independent
boots of each OS. Alter/Linux shell launches increased from 206.54 to
233.48 ms, Make -j1 from 667.90 to 781.13 ms and Make -j4 with the
pipe jobserver from 582.94 to 675.16 ms. Linux changed by +3.5%, +0.5%
and −2.2% respectively. The analysis, including the unsuccessful runs
under host load, is indexed by
`bench/2026-12-22T20:10:41+09:00-alpha-page-views.json`.

To check whether either new binary explained the default-placement
result, replace a single executable in an otherwise unchanged image.
Each row below covers two boots per OS. The offsets and sizes of the
partitions stayed fixed. These are diagnostic measurements.

| Base | Only replacement | Alter/Linux Make -j1, ms | Alter/Linux Make -j4, ms |
| --- | --- | ---: | ---: |
| A | Alter/Linux B | 636.99 | 570.63 |
| B | Alter/Linux A | 860.55 | 741.34 |
| A | Alpha B | 667.75 | 597.02 |
| B | Alpha A | 751.13 | 654.61 |

Neither replacement consistently reproduced the slower runs on A or
removed them on B. The full builds also relink several servers. Even
with both Alpha and Alter/Linux replaced by the next revision on A,
the two serial build boot medians were 902 and 637 ms. This variability
limits causal attribution.

Revision `e8b76f4` (C) removes a redundant copy in the path common to
both kinds of Alpha. It copies the entire bounded list into an aligned
array on the executing Alpha's stack before changing a mapping. Mapping
a page over the caller's descriptor or releasing that page cannot change
the remaining entries. The permission checks, duplicate detection,
rollback and per-slot acknowledgements are unchanged. Of the recorded
executables, only Alpha differs between the full B and C builds.

C ran later than the initial A and B series. The one-vCPU checks and
the four file workloads pinned to CPU 1 each have two boots per OS per
build. The table shows medians in ms. A lower time or ratio is better.
Change refers to Alter/Linux.

| Configuration and workload | Linux A | Linux C | Alter/Linux A | Alter/Linux C | Change | C / Linux C |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 vCPU, substitutions | 50.29 | 51.01 | 182.75 | 178.35 | −2.4% | 3.50 |
| 1 vCPU, launches | 49.53 | 49.01 | 120.93 | 105.17 | −13.0% | 2.15 |
| 1 vCPU, pipeline | 15.38 | 15.66 | 45.27 | 43.68 | −3.5% | 2.79 |
| 1 vCPU, Make -j1 | 160.08 | 164.85 | 322.72 | 309.21 | −4.2% | 1.88 |
| 1 vCPU, Make -j4 pipe | 159.58 | 163.25 | 347.53 | 333.09 | −4.2% | 2.04 |
| CPU 1, find | 4.47 | 4.50 | 94.11 | 65.17 | −30.8% | 14.49 |
| CPU 1, git status | 18.16 | 18.59 | 110.19 | 95.09 | −13.7% | 5.11 |
| CPU 1, read and hash | 5.56 | 5.65 | 43.48 | 36.00 | −17.2% | 6.37 |
| CPU 1, copy 64 KiB | 3.87 | 3.55 | 46.61 | 39.72 | −14.8% | 11.19 |

The first two uninstrumented syscall boots per configuration passed
all seven VM checks. The 34 latency rows include the timing floor. On
CPU 1, raw fork fell from 332.62 to 262.48 µs and fork with 128 resident
pages from 389.51 to 321.08 µs. A child's first write after the latter
increased from 16.22 to 17.85 µs. In µs, the C medians were as follows.

| vCPUs / CPU | getpid | Raw clock | Anon 4 KiB | Anon 2 MiB | File 64 KiB | fstat | Fork parent |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 / 0 | 0.411 | 30.106 | 2.269 | 2.284 | 11.371 | 3.782 | 233.966 |
| 4 / 0 | 0.411 | 28.332 | 2.214 | 2.264 | 11.526 | 3.722 | 234.888 |
| 4 / 1 | 0.411 | 38.887 | 2.229 | 2.274 | 129.389 | 114.176 | 262.484 |

### Default four-vCPU controls for C

The first eight boot medians per build gave a 7.4% increase in launches,
6.2% in serial Make and 9.1% in parallel Make on Alter/Linux. A separate
time check repeated A between and after the final two C runs (C A C A).
Each such run contains two boots of each OS. The two C runs therefore
occur in both comparisons. There were twelve distinct A and eight C
boots per OS in all. The table gives Alter/Linux times in ms, lower is
better. The combined samples weight each distinct boot once.

| Workload | Later A | Later C | Later change | All A | All C | Combined change |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Substitutions | 186.79 | 187.49 | +0.4% | 182.40 | 182.31 | −0.05% |
| Launches | 260.96 | 247.89 | −5.0% | 209.60 | 221.92 | +5.9% |
| Pipeline | 45.18 | 45.27 | +0.2% | 44.47 | 44.14 | −0.7% |
| Make -j1 | 832.86 | 829.65 | −0.4% | 680.17 | 709.31 | +4.3% |
| Make -j4 pipe | 720.61 | 732.00 | +1.6% | 593.60 | 636.08 | +7.2% |

Across all boots Linux Make changed by +0.5% and −0.6% respectively.
The same A image became substantially slower over time on Alter/Linux,
which makes the launch and Make differences sensitive to the period
used as a control. The later comparison does not reproduce the initial
slowdown. These runs do not demonstrate a speedup with default placement.

### Supervisor and guest on CPU 1 with C

For each process workload every C boot median was faster than every A
boot median. Linux drift stayed within 1.6%. Both OSes had four boots
per build. This comparison used the same controller placement as the
A versus B experiment above. C ran later, so time drift is possible.
Times are in ms, lower is better.

| Workload | Linux A | Linux C | Alter/Linux A | Alter/Linux C | Change | C / Linux C |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Bash substitutions | 68.13 | 67.61 | 705.11 | 531.53 | −24.6% | 7.86 |
| Shell launches | 59.88 | 60.29 | 611.83 | 503.55 | −17.7% | 8.35 |
| Pipeline | 14.26 | 14.48 | 257.45 | 199.77 | −22.4% | 13.80 |

After the first two microbenchmark boots per build, repeat the CPU 1
test in orders C A A C then A C C A with the original placement of
ext2. The comparison below uses medians of boot p50 values in µs.
The last two columns use only the additional boots.

| Operation | A, six boots | C, six boots | A, four additional | C, four additional |
| --- | ---: | ---: | ---: | ---: |
| Raw clock | 26.08 | 33.25 | 26.06 | 30.92 |
| fstat | 65.94 | 93.42 | 64.16 | 85.72 |
| File 64 KiB | 75.44 | 104.06 | 75.44 | 95.65 |
| Fork parent | 331.32 | 262.48 | 325.16 | 263.48 |

In this sample the slowest fork boot on C beat the fastest on A. File
mmap showed the opposite pattern. The paired file workloads above
include other work, so their gains cannot rule out that regression.
The records, raw file references and hashes for C are in
`bench/2026-12-22T20:29:32+09:00-alpha-view-copy.json`. PGFPlots sources
are in the directory of the same stem under `bench/figures`.

### File service placement

`sys_file_mmap_inner` obtains a fresh identity and length from
`file_reader.fstat` before it can reuse a private mapping. The grant
path checks the open description with the VFS service. The same direct
endpoint provides the metadata for regular-file fstat. A version check
cannot be omitted when an inode can change through another handle.

With the guest, Alter and POSIX on CPU 1, give ext2 an absolute affinity
in the boot list. Keep the rule present on both arms, even for CPU 0.
The order was A0 A1 C1 C0 C0 C1 A1 A0, where the digit is the ext2 CPU.
Each row gives the median of two independent boot p50 values in µs.
The APIC checks and the ext2 startup messages confirmed the CPUs. Where
the two startup lines interleaved, the record retains both fragments
and checks their byte order against both expected messages.

| Version | ext2 CPU | fstat | openat | File 64 KiB | Fork parent |
| --- | ---: | ---: | ---: | ---: | ---: |
| A | 0 | 99.03 | 102.77 | 110.68 | 425.91 |
| C | 0 | 88.18 | 93.20 | 99.12 | 257.80 |
| A | 1 | 3.70 | 6.22 | 14.33 | 336.17 |
| C | 1 | 3.73 | 5.93 | 14.28 | 258.33 |

The remote difference between A and C reversed. An absolute affinity
skips an automatic assignment. Even with ext2 still on CPU 0, switching
from a priority rule to an absolute rule moved system-manager from
CPU 1 to 3, PCI from 2 to 1 and AHCI from 3 to 2. Keep these measurements
separate from the preceding series. They isolate the locality effect
within each version, and do not explain the entire difference between
the two unmodified boot policies. The source records are indexed in
`bench/2026-12-22T20:32:39+09:00-alpha-view-placement.json`.

To preserve the automatic sequence, `60a3e92` adds a placement class
to trusted image policy. `42e7c0e` selects class 21 for ext2 on x86.
The service still has priority 22. The standard boot list keeps both
classes on CPU 0. To reproduce the CPU 1 configuration with four vCPUs,
set `@placement 21 1` and replace `@fork-local 4` with `@placement 4 1`
in a copy of the boot list. Pass it to `cargo xtask build --boot-list`
with the same Debian inputs as the control. Leave `@placement 22 0`
unchanged. This selects the CPU of ext2 independently of the RTC and
other priority-22 services. No file metadata is cached in the client.

### Service placement and local page views together

D is the uninstrumented build of `42e7c0e`. With the guest and controller
on CPU 1, ext2 ran there at priority 22. The RTC remained on CPU 0, PCI
on CPU 2, AHCI on CPU 3 and HPET on CPU 1. Under the ordinary policy
ext2 remained on CPU 0. The component hashes for D and C agree except
for Alpha in the boot archive.

The table gives medians of boot medians in ms. Change compares D with
A (`472d3ce`) on Alter/Linux. The last column divides D by its Linux
control. Lower is better. The three process workloads each used four
independent boots per OS and build, the file workloads two. D ran later
than A and C. The Linux measurements show how much the control varied.

| CPU 1 workload | Linux A | Linux D | Alter/Linux A | Alter/Linux C | Alter/Linux D | Change | D / Linux D |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Bash substitutions | 68.13 | 67.48 | 705.11 | 531.53 | 538.22 | −23.7% | 7.98 |
| Shell launches | 59.88 | 61.10 | 611.83 | 503.55 | 375.60 | −38.6% | 6.15 |
| Pipeline | 14.26 | 14.50 | 257.45 | 199.77 | 188.31 | −26.9% | 12.99 |
| find | 4.47 | 4.37 | 94.11 | 65.17 | 44.97 | −52.2% | 10.29 |
| git status | 18.16 | 17.95 | 110.19 | 95.09 | 41.80 | −62.1% | 2.33 |
| Read and hash | 5.56 | 5.26 | 43.48 | 36.00 | 16.49 | −62.1% | 3.13 |
| Copy 64 KiB | 3.87 | 3.41 | 46.61 | 39.72 | 26.10 | −44.0% | 7.66 |

All three process jobs had four faster boot medians on D than the
fastest corresponding A boot. The extra CPU placement change alone
(C to D) reduced launches by 25.4% and git status by 56.0%. Bash
substitutions increased by 1.3% relative to C. Linux copy time decreased
by 12% relative to A, so the full copy difference needs a longer control.

For the default four-vCPU policy the table compares four D boots to
all twelve A boots, in ms. The last column gives the conservative
sign-test 95% interval for the A median. Four boots do not support the
corresponding interval for D by this method. These are separate samples,
and the A interval alone cannot establish equivalence.

| Default workload | Linux A | Linux D | Alter/Linux A | Alter/Linux D | Change | D / Linux D | A interval, ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Substitutions | 69.74 | 66.25 | 182.40 | 183.95 | +0.9% | 2.78 | 179.2–187.2 |
| Launches | 68.23 | 70.39 | 209.60 | 222.63 | +6.2% | 3.16 | 191.2–258.4 |
| Pipeline | 17.25 | 16.79 | 44.47 | 45.27 | +1.8% | 2.70 | 44.2–45.6 |
| Make -j1 | 171.77 | 176.32 | 680.17 | 736.40 | +8.3% | 4.18 | 625.6–806.9 |
| Make -j4 pipe | 79.16 | 78.25 | 593.60 | 629.61 | +6.1% | 8.05 | 567.4–692.2 |

The last four A boots alone would give −11.6% and −12.6% for Make.
With C between two pairs of D boots, the corresponding differences
were +3.6% and −0.4%. The D serial boot medians ranged from 580 to
928 ms. These results warrant tracking default build time separately
from CPU 1 locality. On one vCPU, all five D jobs changed by −2.6% to
+1.5% relative to A. Linux shell launch time varied by 21.1% there.

The D microbenchmark used two independent uninstrumented boots per
configuration with reversed order. The table uses median p50 times in µs.
Every boot passed all seven guest checks. For A, the percentage changes
here use the first two uninstrumented boots at each placement to match
the D sample count.

| vCPUs / CPU | getpid | Raw clock | Anon 4 KiB | Anon 2 MiB | File 64 KiB | fstat | Fork parent |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 / 0 | 0.406 | 32.926 | 2.254 | 2.269 | 11.616 | 3.787 | 238.555 |
| 4 / 0 | 0.411 | 39.197 | 2.214 | 2.264 | 11.656 | 3.752 | 249.250 |
| 4 / 1 | 0.421 | 32.966 | 2.244 | 2.279 | 15.148 | 3.777 | 264.162 |

CPU 1 fork, file mmap and fstat fell by 20.6%, 81.2% and 94.8%.
With 128 populated pages CPU 1 fork fell from 389.51 to 284.58 µs.
The child and parent writes took 16.20 and 17.74 µs. On CPU 0 with
four vCPUs, fork increased by 6.3% and the raw clock by 39.9%. The raw
clock also increased on CPU 1 and decreased on one vCPU. This path
bypasses the vDSO. It needs separate investigation.

The comparison, startup evidence and source hashes are in
`bench/2026-12-22T20:56:14+09:00-alpha-broker-placement.json`.
The periodic 31-operation KVM and TCG results at 20:38:16 and 20:42:46
were built at `0eaa059`, before the new placement rule. They are linked
as controls and excluded from the D samples.

## Mixed process setup and file operations on four vCPUs

The standard-policy main build was `d502b19`. In two diagnostic boots
the serial Make workload spent 412.5 ms of a 631.0 ms controller window
between the supervisor's fault replies and subsequent receives. With
priority 4 and 21 explicitly placed on CPU 0, these values were 123.6 ms
and 312.6 ms. The same-caller syscall portion fell from 283.7 to 37.6 ms.
These intervals include guest execution, scheduling and any unrelated
work between events. They cannot count IPIs or distinguish rescheduling
from TLB invalidation. The CPU 0 run is a diagnostic control only.

| Preceding call | Default, ms | CPU 0, ms |
| --- | ---: | ---: |
| mmap | 39.76 | 5.79 |
| lseek | 37.18 | 7.61 |
| read | 26.26 | 2.82 |
| newfstatat | 21.89 | 2.63 |
| mprotect | 14.38 | 3.80 |

Each row combines the gaps to both same-caller and different-caller
syscall faults. The table omits other endpoints. The TSC clock was
3,194,099,000 Hz, verified by QMP. Both runs used two timed commands
per boot after warm-up. The profiles are `2026-12-22T21:23:42+09:00`
and `2026-12-22T21:26:11+09:00` in the macro JSON series.

Alter previously discarded the file placement sample after each
file-backed mapping or protection change. In `703f814` completed setup
requests contribute to the same eight-reply window. The experiment
tests whether retaining mixed sequences recovers a portion of the
roughly 289 ms diagnostic gap while keeping parallel workers available.
The kernel, priority classes, receiver and Alpha are unchanged.
The two full builds differ in Alter/Linux and the unused FreeBSD
personality. Only Alter/Linux changed among the measured services.
The runner used the same Debian disk donor, rootfs manifests, boot list
and workload scripts in both arms.

To repeat the timings, set REV to the revision of the full build and
PHASE to `baseline` or `candidate`. Run the baseline first, the candidate
twice, then the baseline again. Repeat with both arms exchanged.
Each invocation reverses the order of
the two systems on the second pair. For the single-vCPU control use
`--vcpus 1` once per revision.

```sh
python3 -B tests/macro/run.py --prepare "$REV" --phase "$PHASE" --accel kvm \
  --vcpus 4 --boots 2 --iterations 3 --warmup 1 --timeout 150 \
  --workloads shell-exec build-j1 build-j4-pipe shell-substitution pipeline
```

Use a separate run for attribution. Set HZ to the measured KVM TSC
frequency. The diagnostic supervisor is built with the scope feature.
Its binary has a different layout from the timing build.

```sh
python3 -B tests/macro/run.py --prepare "$REV" --alter-only "$REV" \
  --phase profile --scope --scope-tsc-hz "$HZ" --accel kvm \
  --vcpus 4 --boots 2 --iterations 2 --warmup 1 --timeout 150 \
  --workloads shell-exec build-j1 build-j4-pipe
gcc -std=gnu11 -O2 -static tests/alter-linux/alpha-burst-placement.c \
  -o alpha-burst-placement
```

Run the static probe separately inside a four-vCPU guest with the
ordinary boot list. In each private fork child, a short-lived vfork
peer triggers assignment of the parent's distributed CPU. Read the
four APIC observations in each `BURST` row after the sample number as
the assigned CPU, CPU after the first file mapping, CPU after the
mixed sequence and CPU after umask. Each sample checks that changes
to the private page survive permission changes and remain invisible
to reads of the file.

The control recorded zero moves across 12 samples. The candidate
recorded 12. All 12 stayed on the assigned AP after the first mmap,
reached CPU 0 by the end of the mixed sequence and returned to the
assigned AP on umask. Each of CPU 1, 2 and 3 was the home CPU four
times. Both builds passed the private-write and file-content checks.
See `bench/2026-12-22T21:41:59+09:00-alter-burst-placement-kvm.json`
and `bench/2026-12-22T21:46:26+09:00-alter-burst-placement-kvm.json`.
The probe directly observes its own placement. Application timing
and syscall attribution use unmodified Debian binaries.

### Build and shell results

The first four plans ran A B B A and the next four ran B A A B, where
A is main and B is the candidate. Each plan has two fresh boots per OS
and three measured commands per boot, after one warm-up. KVM vCPUs ran
on host CPUs 8, 10, 12 and 14. The single-vCPU runs used CPU 8.
Table entries are medians of boot medians in ms, lower is better.
The last column takes the median of the eight within-pair percentage
changes in Alter/Linux, matching by comparison and boot position.
The two estimators differ because of substantial variation between boots.

| Workload | Linux A | Linux B | Alter/Linux A | Alter/Linux B | B / Linux B | Paired change |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Make serial | 174.32 | 170.55 | 750.53 | 585.26 | 3.43 | −11.8% |
| Make parallel with pipes | 78.76 | 76.33 | 666.95 | 513.42 | 6.73 | −13.9% |
| 64 shell launches | 65.90 | 58.35 | 224.63 | 210.71 | 3.61 | +4.0% |
| Bash command substitution | 68.78 | 66.86 | 203.22 | 200.10 | 2.99 | −1.4% |
| Pipeline | 15.76 | 13.07 | 45.43 | 45.10 | 3.45 | −0.4% |

Both builds improved in all eight matched positions. The changes in
aggregate medians were −22.0% and −23.0%. The serial build ranged from
607 to 849 ms before and 540 to 694 ms after. The parallel build ranged
from 543 to 729 ms before and 477 to 598 ms after. The ranges overlap.
Six of the eight shell-launch pairs were slower, despite the lower
aggregate median. Linux's own launch and pipeline times moved by −11.5%
and −17.0%. No general shell improvement follows from this comparison.

One vCPU showed a small cost. Serial Make changed from 313.64 to
323.20 ms and parallel Make from 329.91 to 332.61 ms. The remaining
three changes ranged from +0.4% to +1.2%. With four vCPUs the additional
two-boot controls showed Git status at 28.07 and 25.59 ms, find at
19.11 and 17.17 ms, 16 read-and-hash passes at 67.18 and 67.06 ms,
SQLite transactions at 63.07 and 62.45 ms and zstd compression at
90.41 and 89.26 ms. These short controls screen for regressions.

No timed Make command on Alter/Linux differed from its TSC interval
by more than 5% on either cross-check. Serial medians from the guest
monotonic clock were 750.60 and 585.34 ms. Host receipt medians were
751.54 and 586.20 ms. Parallel medians were 666.99 and 513.48 ms
on the monotonic clock and 667.87 and 514.10 ms at the host.
Transport and host scheduling remain part of the receipt interval.

### Placement evidence and regression checks

In the separate candidate profile at 21:56:11 the serial controller
window fell from 631.0 to 554.7 ms. The reply-to-receive total changed
from 412.5 to 335.4 ms, including 283.7 to 215.4 ms between same-caller
syscall faults. Inclusive syscall processing was 179.3 and 180.3 ms.
The intervals following mmap, lseek and read fell to 18.35, 31.13 and
17.46 ms. Parallel reply-to-receive time fell from 322.4 to 263.2 ms.
For the shell launches it was 59.6 and 60.7 ms. These observations are
consistent with a shorter handoff path on mixed sequences. They leave
considerable work between messages, including guest execution. The
profile figures are separate from the uninstrumented performance data.

The microbenchmark used explicit CPU placement, four timing boots per
four-vCPU point and two for the single vCPU. A separate boot at each
point ran all seven guest probes, including 24 CoW trials with 128
populated pages. All checks passed. The table gives median boot p50s
in µs for main and the candidate, lower is better.

| vCPUs / CPU | getpid | Raw monotonic clock | Anonymous 4 KiB | Anonymous 2 MiB | File 64 KiB | Fork parent |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 / 0 A | 0.411 | 31.06 | 2.239 | 2.254 | 11.45 | 235.93 |
| 1 / 0 B | 0.411 | 28.68 | 2.189 | 2.199 | 11.06 | 233.51 |
| 4 / 0 A | 0.411 | 29.59 | 2.239 | 2.309 | 11.63 | 246.00 |
| 4 / 0 B | 0.411 | 31.04 | 2.259 | 2.264 | 11.64 | 238.83 |
| 4 / 1 A | 0.411 | 28.76 | 2.239 | 2.289 | 14.44 | 260.73 |
| 4 / 1 B | 0.411 | 30.30 | 2.234 | 2.264 | 15.71 | 261.04 |

Retain the CPU 1 raw clock (+5.4%) and file mmap (+8.8%) for follow-up.
The raw clock went from 25.40 to 32.35 µs in A B B A and from 33.22
to 27.52 µs in B A A B. File mmap went from 15.20 to 14.92 µs and
from 14.38 to 15.92 µs respectively. The two sequences disagree on
direction. The raw monotonic syscall bypasses the vDSO. Single-vCPU
read from /dev/zero rose 5.5%. On CPU 1 the separate populated fork
probe measured 321.96 and 283.11 µs, the child's first write 16.52 and
16.22 µs, and the parent's subsequent write 17.67 and 17.58 µs. One
probe boot per arm is insufficient to establish a fork improvement.

The replayed data, hashes, clock comparisons, paired changes and source
JSON names are in `bench/2026-12-22T21:59:20+09:00-alter-setup-placement.json`.
The corresponding PGFPlots directory under `bench/figures/` has the
same stem. Time whiskers span boot medians. The comparison retains
every validated timed sample, including slow host intervals.

## Versioned main executable retention

The ordinary executable cache limit was 2 MiB. A second path for fully
read programs used immutable storage above 16 MiB. The Debian Git ELF
is 4,082,768 bytes. On 93084f5b, each invocation read the file and sent a
private image to Alpha even after a previous invocation of the same version.

Revision da603b52 uses the existing sealed storage for versioned main
programs above the ordinary limit. Permission checks still run at open.
Publication requires successful fill, version validation and protection.
The same total retained-byte limit and retirement rules apply. The
ordinary interpreter and writable mapping admission limits are unchanged.
Reads of unversioned executables and builds without immutable storage
still use the reusable buffer above 2 MiB. This can affect cache pressure
even though the total byte budget is unchanged. Per-task RSS and host
cache residency are unavailable for this comparison.

The two new cache checks failed on 93084f5b and passed on da603b52.
The tests cover the 2 MiB and 16 MiB boundaries, version changes, revoked
permission, incomplete publication, failed protection and page tails.
The separate fallback test in 7292e904 passed with the x86-64 default and
with `NANAMI_IMMUTABLE_SNAPSHOTS=0`. The regular host suite passed 4,057
native, 70 tool and 174 Python checks, with 36 existing ignored Rust tests.
The benchmark analysis branch passed 105 Python checks.

### Where the time went

Use the same Debian 13 inputs and A9N v0.6.1. Run the two revisions
separately with a runner containing 7d40a4ac. For the diagnostic
only, set the scope clock to the QMP-verified KVM frequency.

```sh
python3 -B tests/macro/run.py --prepare "$REV" --alter-only "$REV" \
  --phase profile --scope --scope-tsc-hz 3194099000 --vcpus 4 --accel kvm \
  --warmup 1 --iterations 2 --boots 2 --timeout 150 \
  --workloads git-status git-hash-object find build-j1 build-j4-pipe
```

| Git status interval in ms | 93084f5b | da603b52 |
| --- | ---: | ---: |
| Supervisor scope | 28.004 | 22.601 |
| execve inclusive | 10.219 | 4.277 |
| Main image | 3.306 | 0.017 |
| Interpreter | 2.298 | 2.433 |
| Image replacement | 3.267 | 0.529 |

The intervals are medians of two boot medians. Nested intervals overlap.
The replacement classification changed from private to shareable on
every measured Git invocation. This measures eligibility at the Alpha
call. The trace cannot count the pages actually aliased. The observer
routes syscalls through the supervisor, so it is excluded from normal
timings. The trace index is
`bench/2026-12-23T04:25:11+09:00-alter-exec-load-phases.json`.
An earlier attempt at 04:20:03 failed before boot because the worktree
lacked the firmware path. That JSON remains separate. The retry used the
same checked firmware as the control.

### First invocation and later calls

Git fixtures create a repository with Git before timing status, checkout
or clone. To check startup independently, each boot below ran only
`git-hash-object` with one warmup and three timed repetitions. All blob
IDs matched. The first column for each system isolates the warmup.
Subsequent calls exclude it. Times in ms are medians over four boot
medians per system and revision. Lower is better.

| vCPUs | Revision | Linux first | Linux later | Alter/Linux first | Alter/Linux later |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | 93084f5b | 38.17 | 15.68 | 59.61 | 24.54 |
| 1 | da603b52 | 38.40 | 15.47 | 51.49 | 18.80 |
| 4 | 93084f5b | 43.24 | 15.96 | 67.02 | 25.60 |
| 4 | da603b52 | 43.51 | 16.02 | 55.43 | 18.62 |

All eight first-in-guest comparisons and all eight later comparisons
improved. Startup includes loading the input and the program. The host
page cache could already contain either. See
`bench/2026-12-23T04:30:24+09:00-alter-first-git-blob.json` for both
series, clocks, acquisition order and the eight input hashes.

### Second executable and mixed workload controls

The Perl executable is 3,935,376 bytes. Run `perl-scan` by itself in the
same first-command plan. It checks the count, byte length and weighted
sum of keys across all 65,536 records. The stock Debian Perl executable
and Git use the same loader policy. Numbers are boot medians in ms.

| vCPUs | Revision | Linux first | Linux later | Alter/Linux first | Alter/Linux later |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | 93084f5b | 41.03 | 20.31 | 158.65 | 30.96 |
| 1 | da603b52 | 46.35 | 19.95 | 151.08 | 25.26 |
| 4 | 93084f5b | 45.38 | 20.07 | 236.13 | 31.72 |
| 4 | da603b52 | 48.80 | 20.44 | 238.41 | 25.80 |

Later invocations improved in all four pairs on each topology. The first
Perl invocation on four vCPUs changed direction across pairs. Its much
larger absolute cost remains unexplained. The isolated series use the
runner in 5453509f and are indexed by
`bench/2026-12-23T04:49:44+09:00-alter-first-perl-scan.json`.

The ordinary mixed plan used the common harness in 93084f5b and a single
Debian image donor. The only differing installed program hashes were
Alter/Linux and the unused FreeBSD personality, which also links the
common loader. The 1,061,781-byte Alter/Linux text section differed at
offsets 567110 and 567111, both in the size comparison. The guest kernel,
Alpha, receiver, filesystem server and firmware matched. Pin vCPU threads
to host CPU 8 or 8, 10, 12 and 14, with helpers on 2. Use the default
placement lists. The commands below assume a prepared Debian input set.

```sh
python3 -B tests/macro/run.py --prepare "$REV" --phase "$PHASE" \
  --vcpus "$N" --accel kvm --warmup 1 --iterations 3 --boots 2 --timeout 150 \
  --workloads git-status git-checkout git-clone find build-j1 build-j4-pipe \
  shell-exec pipeline zstd-compress sqlite-transaction read-hash-16
```

Each plan used Linux, Alter/Linux, Alter/Linux, Linux boot order.
Use revision A (93084f5b) for the baseline and B (da603b52) for the
candidate. The one-vCPU order was ABBA. Four vCPUs used ABBA followed by
BAAB. Each cell below compares the medians of four or eight boot medians.
Percent change is in elapsed time, where a negative number is faster.

| Command | 1 vCPU change | 4 vCPU change | 4 vCPU faster pairs |
| --- | ---: | ---: | ---: |
| Git status | −29.6% | −25.6% | 8/8 |
| Git checkout | −1.1% | −3.0% | 6/8 |
| Git clone | −7.7% | +5.3% | 3/8 |
| Find | −2.6% | +0.6% | 4/8 |
| Make -j1 | +1.1% | +0.9% | 3/8 |
| Make -j4 with pipes | −0.6% | −1.2% | 3/8 |
| Shell launches | −3.6% | +3.6% | 2/8 |
| Pipeline | +1.2% | +0.9% | 3/8 |
| Zstd compression | +1.7% | +5.3% | 3/8 |
| SQLite transaction | −2.3% | +1.3% | 2/8 |
| Read and hash 16 MiB | −0.6% | +0.7% | 2/8 |

Git status took 20.75 and 14.61 ms on one vCPU, 28.57 and 21.24 ms
on four. The corresponding Linux candidate medians were both 18.23 ms.
On four vCPUs the conservative paired sign interval spans −37.1% to
−18.0%. Host receipt intervals gave −24.8%. No flagged intervals were
removed. The time from READY through final sync, including preparation,
changed from 19.246 to 17.893 s on one vCPU and 26.444 to 25.890 s on
four. This total depends heavily on repeated repository initialization.

The uninstrumented micro checks covered one vCPU and guest CPUs 0 and 1
on four vCPUs, twice per revision. Each boot verified 68 APIC observations,
34 syscall rows, seven functional probes and 24 forks with 128 populated
pages. Raw parent fork medians changed by +0.2%, −4.2% and +1.9% in that
order. The evidence supports no general fork improvement. The result
index and the PGFPlots directory under `bench/figures` share the stem
`2026-12-23T04:43:47+09:00-alter-versioned-exec`.

### Order sensitivity on four vCPUs

The 11-command series warrants extra checks. In a separate BAAB plan
using shell launches, both builds and find before clone and status, the
shell median rose 1.4%. Putting clone first, followed by compression,
shell and status in ABBA then BAAB order, changed the shell median by
+7.8% and compression by +8.4%. Clone changed by −2.0% and status by
−24.4%. Linux itself varied by −7.0% on clone. These plans are separate
comparisons and all samples remain available.

A within-boot check used runner 8aa59941 with the following sequence.
The repeated controls have identical commands, inputs, checks and counts.
Run both orders with the same settings as the mixed series.

```sh
python3 -B tests/macro/run.py --prepare "$REV" --phase "$PHASE" \
  --vcpus 4 --accel kvm --warmup 1 --iterations 3 --boots 2 --timeout 150 \
  --workloads shell-exec zstd-compress git-clone shell-exec-again zstd-compress-again
```

For each boot, divide the median after Git by that before Git. Divide
the candidate ratio by the matched control ratio and subtract one.
The median of eight such changes was −0.46% for shell and −0.64% for
compression, spanning −23.4% to +33.2% and −27.8% to +28.6% respectively.
The between-boot shifts already appeared before Git. These data do not
establish a repeatable slowdown caused by retaining the executable.
Smaller regressions remain possible. Keep both workloads as controls.
The diagnostic aliases are local to 8aa59941 and absent from the
standard workload list.

The combined index `bench/2026-12-23T05:10:01+09:00-alter-exec-evaluation.json`
links 62 distinct completed raw records and the failed pre-boot attempt.
The shorter series overlap the longer series. Count each run ID once.

## Sequential cursor reads in ext2

In a four-vCPU profile of the first Perl scan of a 4 MiB file, 518
read calls occupied 148.65 ms of a 208.52 ms controller interval.
The POSIX cursor path accounted for 147.90 ms of that read time.
The service fetched each small cold range synchronously. After the
change the same call count took 17.64 ms in a 71.20 ms interval.
These are diagnostic runs with supervisor instrumentation. The times
overlap and the instrumentation changes dispatch. The comparisons
below use separate boots with the regular handler.

In `bec11526` ext2 tracks consecutive full reads on the shared open
description. The first request reads only the requested blocks. The
window doubles up to 16 requests or 128 KiB. A change of position or
short read resets the prediction. Positioned reads bypass it. A single
aligned contiguous request can extend through uncached blocks in its
current direct array or indirect leaf. It stops at a hole, discontinuity,
resident block, end of file or device, and respects scratch and cache
limits. On failure ext2 retries the required range alone. Only requested
bytes reach the client and advance the shared position. A reader that
stops early can leave unused prefetched data in cache.

### Reproducing the measurements

Use `9918070f` for A and `bec11526` for B. Only the ext2 server binary
changed among the measured services. Use the same Debian 13 input and
KVM settings for both. These runs pinned vCPUs to 8 or 8, 10, 12, 14
and QEMU helpers to 2. The host page cache was uncontrolled. Each plan
ran twice per OS in independent guests. Repeat in A B B A order on
each topology. For Perl timing on four vCPUs also run B A A B. Use
`baseline` and `candidate` for PHASE, respectively.

```sh
python3 -B tests/macro/run.py --prepare "$REV" --phase "$PHASE" \
  --vcpus "$N" --accel kvm --warmup 1 --iterations 3 --boots 2 --timeout 150 \
  --workloads perl-scan
python3 -B tests/macro/run.py --prepare "$REV" --phase "$PHASE" \
  --vcpus "$N" --accel kvm --warmup 1 --iterations 3 --boots 2 --timeout 150 \
  --workloads read-hash copy-4k copy-8k copy-16k copy-64k zstd-compress \
  git-status git-clone find shell-exec build-j1 build-j4-pipe sqlite-transaction
python3 -B tests/macro/run.py --prepare "$REV" --phase profile --blocks-only \
  --vcpus "$N" --accel kvm --warmup 1 --iterations 3 --boots 2 --timeout 150 \
  --workloads "$CASE"
```

For the device profiles set CASE to `perl-scan` on both topologies,
then `copy-8k` on four vCPUs. Run each alone in A B B A order. Use
`plan_costs.py "$RAW" --single --output "$OUT"` on each profile. The
warmup counters describe the first timed command, measured counters
sum the next three, and boot totals include setup, verification and
final sync. QMP snapshots at host receipt of command markers can
include concurrent activity and miss early requests. They count
virtual disk operations. Host physical reads are unknown.

### First command and device activity

The recorded builds replaced the service archive and Nanami executables
in a common Debian disk. They use the SMP bundle metadata understood
by `pool.py`. Use `first_invocation.py` with the corresponding Perl pool.
The `--prepare` commands above build separate images. For those images
use `plan_costs.py --timing` on each group and inspect the first valid
Perl trial per boot separately. Do not combine independently prepared
images with the recorded service replacement runs.
Each first invocation includes loading Perl and accessing the
input. Subsequent medians exclude that invocation. Times are medians
of boot medians in ms. Lower is better. All boots passed the line
count, byte count and weighted sum checks.

| vCPUs | Pairs | First A | First B | First Linux B | Later A | Later B | Later Linux B |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1 | 4 | 149.05 | 60.99 | 40.94 | 25.05 | 24.63 | 20.40 |
| 4 | 8 | 236.04 | 79.51 | 43.51 | 25.94 | 26.42 | 20.60 |

Every matched first command improved. Later four-vCPU medians rose
1.8% for Alter/Linux and 1.7% for Linux. The first four pairs alone
gave +5.2% for Alter/Linux. The final three pairs in reverse order
favored B. No observations were discarded.

For Perl, both topologies went from 555 to 78 first-command reads at
11,694,080 bytes. Linux B took 41 reads. The next three commands
issued zero reads. The entire Alter/Linux boot went from 713 to 236
reads at 22,239,744 bytes. Counting bytes alone would miss this effect.

For a 4 MiB copy in 8 KiB calls, the first copy went from 524 to 47
reads at 4,317,184 bytes. The three subsequent copies went from 1,548
reads and 12,632,064 bytes to 30 reads and 3,923,968 bytes in total.
All 30 came from the second copy in each boot. Linux B took 15 reads
on the first copy and zero on subsequent copies. Alter/Linux boot
totals fell from 2,292 to 280 reads and from 37,652,992 to 28,813,824
bytes with 4,227,072 bytes written in both arms. Host time from READY
through final sync fell from 1,089.26 to 390.61 ms. These diagnostic
times include observation overhead, setup and SHA-256 verification.

### Workload order and controls

For the 13-command series, each cell gives the Alter/Linux median
before and after in ms, followed by the candidate ratio to Linux.
Lower is better. Each topology has four matched pairs of boots.
The file copies use GNU dd and check the output with SHA-256.

| Command | 1 vCPU A → B | B / Linux | 4 vCPU A → B | B / Linux |
|---|---:|---:|---:|---:|
| read-hash | 8.88 → 8.67 | 1.63 | 9.64 → 9.90 | 1.71 |
| copy-4k | 229.71 → 22.51 | 4.00 | 407.30 → 22.84 | 3.74 |
| copy-8k | 116.98 → 15.93 | 3.49 | 211.51 → 16.76 | 3.47 |
| copy-16k | 63.83 → 12.47 | 3.23 | 114.05 → 13.27 | 3.16 |
| copy-64k | 12.31 → 10.68 | 3.08 | 11.96 → 11.40 | 3.15 |
| zstd-compress | 71.84 → 69.50 | 1.24 | 106.97 → 89.26 | 1.52 |
| git-status | 15.73 → 17.13 | 0.92 | 22.62 → 21.98 | 1.19 |
| git-clone | 481.74 → 495.00 | 6.63 | 786.79 → 661.06 | 5.68 |
| find | 18.63 → 19.04 | 2.93 | 20.09 → 18.82 | 4.11 |
| shell-exec | 117.12 → 120.85 | 2.62 | 250.89 → 204.39 | 3.19 |
| build-j1 | 320.36 → 331.29 | 2.06 | 711.97 → 573.09 | 3.27 |
| build-j4-pipe | 341.40 → 344.30 | 2.12 | 615.88 → 519.58 | 6.53 |
| sqlite-transaction | 60.85 → 61.21 | 0.99 | 65.39 → 63.49 | 0.94 |

The 4, 8 and 16 KiB copies improved in all eight pairs across the
two topologies. Four-vCPU 8 KiB guest elapsed, alternate guest clock
and host receipt deltas were −92.1%, −92.1% and −91.7%. All clock
review flags remain in the data. Including setup, checks and sync,
the host interval fell from 16.61 to 15.24 s on one vCPU and from
25.58 to 20.09 s on four. Timing once the copy finishes can depend
on earlier cache and writeback activity. The broad four-vCPU gains
after the copy have less support than the copy itself. Linux clone
time also fell 10.8% on four vCPUs and 28.7% on one.

In the one-vCPU series Git status rose 8.9% and serial build time rose
3.4%, with all four pairs slower in each case.

As an order check, run `git-status build-j1 shell-exec read-hash find`
in B A A B order on one vCPU. Here A restored the original measured
ext2 binary into B's boot archive with `newc.replace_ext2`. The other
boot members, measured service hashes, Debian image inputs and guest
commands matched. This diagnostic stays separate from the full builds.
Across four pairs, status changed by +2.8% (three slower), the build by
+0.6% (one slower), shell by +0.7%, read and hash by −6.4% and find by
+1.7%. The status slowdown warrants further work.

In separate QMP boots the usual status command read 28 blocks, each
4 KiB, on both revisions. One A command needed no reads and took
8.58 ms. The sample remains in the diagnostic. A block trace on B
showed that two successive measured commands in each boot reread
only blocks previously fetched during setup. Of the 28 or 29 blocks,
10 belonged to inode tables and 9 or 10 to directories according to
the donor filesystem. This is a source of repeated reads in both
revisions. The trace cannot attribute the entire timing difference
to the cursor policy. See the local results under `bench/` in
`2026-12-23T06:14:23+09:00-ext2-controls-first.json`,
`2026-12-23T06:15:17+09:00-ext2-controls-disk.json` and
`2026-12-23T06:19:41+09:00-ext2-git-blocks.json`.

For the same 13-workload boots QMP reported the following medians.
Counts start at VM boot and include verification and final sync.
Each of the eight matched boots reduced both read count and bytes.
Linux medians on the B side were 700 reads and 84.72 MB on one
vCPU, 622 reads and 80.71 MB on four. One MB is 1,000,000 bytes.

| vCPUs | Read requests A → B | Read MB A → B | Write MB A → B | READY to DONE |
|---|---:|---:|---:|---:|
| 1 | 17,554 → 10,324 | 246.16 → 198.73 | 157.50 → 159.43 | −8.2% |
| 4 | 17,909 → 10,173 | 245.57 → 191.71 | 171.02 → 153.38 | −21.4% |

The one-vCPU increase in written bytes was 1.2%. The four-vCPU
decrease was 10.3%. Writeback policy did not change. These totals
depend on the state of the cache and concurrent work.

Two further 4-vCPU boots per OS traced the 8 KiB commands at QEMU's
block backend. Byte and operation counts matched QMP at every command
boundary. All 3,923,968 bytes read by the second copy were in the first
copy's ranges, starting just after the 12 direct blocks of the input.
Loading the verifier between the copies included reads of shared libraries.
In a separate diagnostic, running `sha256sum /dev/null` before the series
without touching the input reduced the second copy to three reads and
225,280 bytes in both boots. Running `read-hash` before the series gave
three reads and 204,800 bytes. These priming runs help isolate cache
pressure and remain separate from the timing comparisons.

The syscall suite ran twice per revision at each of three placements,
one vCPU, then CPU 0 and CPU 1 of four. Each boot passed 68 APIC
observations, 34 rows and seven functional probes, including 24 fork
trials with 128 populated pages. Parent fork changed by −2.4%, −1.2%
and +1.9%. The raw clock moved by −14.4% on one vCPU and +8.9% on
CPU 1 of four. The micro runs are a regression check. They do not
establish faster syscall dispatch.

The local index `bench/2026-12-23T06:02:00+09:00-ext2-cursor-evaluation.json`
links 46 distinct raw records including 12 QMP plans. The mixed boot
counters and PGFPlots share the stem
`2026-12-23T06:11:25+09:00-ext2-mixed-disk`. The check of repeated
sectors and verifier priming is indexed in
`bench/2026-12-23T06:07:09+09:00-ext2-verifier-profile.json`.

### Checking a second cache lookup

A separate experiment compared B to `71986784`, which tries the demand
lookup before checking how far a cold read can extend. Both revisions
issued 78 reads in the first Perl invocation and zero in subsequent
ones. Warm Perl medians fell 3.9% on one vCPU and 1.9% on four.
The four-vCPU Linux control fell 1.7%. This change also kept the same
47, 30, 0, 0 request sequence for the 8 KiB copy in two diagnostic boots.

On four vCPUs the mixed plan saw 9,924 versus 10,444 reads and 189.24
versus 198.15 MB read. Git status rose 9.7%, compression rose 8.8% and
the time through sync rose 0.5%. The signs of the build and shell
changes reversed with run order. On one vCPU the time through sync fell
3.5% and status fell 5.4%, but compression rose from 72.62 to 79.85 ms
with all four pairs slower. Summing the three measured compression
commands per boot instead gave 232.15 and 229.59 ms. Retain the primary
median and both sets of observations. In separate one-vCPU profiles
after the same copies both versions issued 38 reads on the first
measured compression and zero on the next two. The warmup included
6 MiB written and two flushes on both versions.

Standalone compression on one vCPU went from 74.49 to 68.62 ms
in four matched pairs, with three faster. The isolated result and
the mixed series disagree. The second lookup experiment has no
consistent advantage on the broader workload set and remains out
of the integrated build. The comparison and four diagnostic plans
are in `bench/2026-12-23T06:50:12+09:00-ext2-zstd-order.json`.

The index `bench/2026-12-23T06:50:13+09:00-ext2-readahead-evaluation.json`
records the hashes of 101 distinct completed raw records across the
two experiments and their controls. Use the separate baseline for
each experiment. The comparison indexes reference overlapping sets
of raw runs.

## Retaining frequently read filesystem metadata

The Git status trace above found that 19 or 20 of the 28 or 29
repeated 4 KiB reads came from inode tables and directories. The file
server uses CLOCK replacement. Keeping six MiB of dirty data in its
nine MiB cache can leave only one MiB of clean slots in the ring used
for short reads. The inode and name caches also serve lookups without
touching the underlying blocks.

Compare A (`42d4c793`) with B (`daa1dfd8`). B gives a cached directory
lookup or inode table record three chances during a CLOCK scan. Each
visit to a clean entry consumes one chance. An ordinary access restores
at least one. New blocks start with one, including speculative reads.
A dirty entry stays pinned. With a ring full of protected blocks a
search can take up to four passes. The cache budget, dirty limit,
writeback rules and handling of lookup failures are unchanged.

### Device counters for Git status

Use the same pinned KVM configuration and Debian inputs as for the
cursor reads above. Set CASE to `git-status` in the profile command.
In these runs the boot archive changed only the ext2 server. The Git
fixture creates a repository before each command and checks the payload
hash and commit afterwards. The profile ran A B B A on each topology,
with two independent guest pairs per plan. Each cell compares the
medians of four boot results per revision. One command result is the
median of three invocations in a boot after excluding the warmup.
Whole-boot reads include every phase and final sync. Units are requests
and decimal MB at QEMU's virtual disk.

| vCPUs | Reads per status A → B | Setup reads A → B | Whole boot A → B | MB read A → B | MB written A → B |
|---|---:|---:|---:|---:|---:|
| 1 | 30.5 → 27.5 | 1,741.5 → 1,326 | 2,147.5 → 1,707 | 58.86 → 54.85 | 51.13 → 50.98 |
| 4 | 29 → 9 | 2,038 → 1,466 | 2,470.5 → 1,883 | 65.32 → 61.72 | 42.44 → 44.82 |

Total read requests fell in all eight pairs. The largest absolute
reduction came during setup. In the four-vCPU profile, verification
reads rose from 149.5 to 157. Linux B needed 370 and 349 whole-boot
reads on one and four vCPUs. The data do not establish the number
of host storage accesses. The guest and host cache policies differ.

A second block trace on B still found an instance of all 27 blocks
from the warmup being reread on the next command. Only eight of
its 28 blocks had been read in that command's setup. A different
boot had one and three reads on its last two commands. The diagnostic
files are `2026-12-23T07:04:42+09:00-ext2-git-rereads.json` and
`2026-12-23T07:04:42+09:00-ext2-git-blocks.json` under `bench/`.

### Checking the recorded runs

`bench/2026-12-23T07:08:45+09:00-ext2-reused-metadata-disk.json`
lists the raw JSON files by topology and revision. For a given vCPU
count, use the two A files and two B files in acquisition order
within each arm. Select fresh output paths. The comparison requires
matching SMP service bundles, the same measurement code and only
the QMP counter observer. For independently prepared images, use
`plan_costs.py --single` on each profile separately.

```sh
python3 -B tests/macro/pool.py --before "$A1" "$A2" --after "$B1" "$B2" --output "$POOL"
python3 -B tests/macro/plan_costs.py "$POOL" --bench bench --output "$COSTS"
```

The command counts are under `workloads.git-status` in the pool. Read
`boot_rd_operations` and `boot_rd_bytes` in each system's before and
after metrics for the totals. Profile elapsed times include observer
overhead. The performance comparisons below use separate boots.

### Performance checks and limitations

The mixed plan used the same 13 commands as the cursor comparison in
A B B A order. Each arm had four boots per OS and topology. A second
plan started with Git status, then ran clone, find, the serial build and
the shell in B A A B order. After observing a shell slowdown of 11.4%
with the Linux control up 35.4% on four vCPUs, repeat the latter plan
in A B B A order. The four-vCPU row for that plan retains all eight
pairs. All times below are medians. Host time spans READY to DONE
through final sync and excludes guest startup. Disk totals include it.

| Plan | vCPUs | Requests A → B | MB read A → B | MB written A → B | Host seconds A → B |
|---|---:|---:|---:|---:|---:|
| Mixed | 1 | 10,034 → 8,108.5 | 195.04 → 178.10 | 157.45 → 154.56 | 14.65 → 14.35 |
| Mixed | 4 | 10,609 → 8,461.5 | 198.63 → 179.89 | 146.06 → 155.90 | 19.71 → 20.71 |
| Git first | 1 | 9,265.5 → 8,161.5 | 171.57 → 161.65 | 142.01 → 143.59 | 11.43 → 11.18 |
| Git first | 4 | 9,385 → 8,056.5 | 175.01 → 165.29 | 139.65 → 141.23 | 15.96 → 15.83 |

Git status in the mixed plan went from 15.43 to 13.29 ms on one vCPU
and from 20.90 to 20.37 ms on four. In the Git-first plan the four-vCPU
time fell from 21.36 to 17.22 ms, with all eight pairs faster. The
serial build rose 6.4% and shell time rose 4.0% in that plan. On the
mixed plan with four vCPUs, shell time rose 16.0%, the serial and
parallel builds each rose 16.6%, and host time through sync rose 5.1%.
All four pairs were slower on all four measures. The guest also took
longer to reach READY on all four pairs. The data cannot isolate the
cause of this variation.

On one vCPU the mixed read and hash rose 5.3% and compression rose
4.9%. Running compression alone gave 71.63 and 71.67 ms. In separate
profiles after the identical prefix, both revisions needed 38 reads
on the first measured compression and zero on the next two. Warmup
included 6 MiB written and two flushes in both arms. Read and hash
needed 87 reads in warmup and zero on every measured command in both.
The timing changes cannot be attributed to additional reads in these
command windows.

The 34-row syscall screen ran twice per topology and placement in each
arm. All seven probes and 68 CPU checks passed per boot. On one vCPU
the raw monotonic clock rose 25.9% in the first two pairs. Including
four more pairs in B A A B and A B B A order gave +15.0%, with five
pairs slower. The same kernel, clock provider and syscall handler were
used throughout. The association is unresolved. The three-chance
policy remains experimental because of the mixed four-vCPU regressions.

`bench/2026-12-23T07:53:28+09:00-ext2-metadata-evaluation.json` lists
57 distinct raw files, including the extra clock trials, the device
profiles and the second block trace. Its first eight-pair disk table
for the Git-first plan covers the initial four pairs on each topology.
Use the `rgnrepeat` index for the extended four-vCPU measurements.

## Single-pass CLOCK under dirty pressure

Keep A at `42d4c793`. The new candidate C (`1f7765f0`) still gives
ordinary fills one chance. Reused directory and inode table blocks
get eight. The extra credit covers multiple scans of a short ring
with little clean space. This is a heuristic. It can evict other
clean data earlier. A miss now visits at most one ring in hand order.
Take the first unreferenced clean slot immediately. If the scan wraps,
evict the clean entry with the smallest initial credit, breaking ties
in hand order. Restart after that slot. Dirty entries receive neither
aging nor eviction. Every replacement resets credit. This uses one
byte in place of the reference flag and allocates no new data buffers.

A small-cache test pins a dirty block and retains two reused metadata
blocks while six new reads compete for the last slot. Other tests cover
eventual eviction without reuse, rotation on equal credit, replacement
reset and the last clean slot among dirty entries. The test suite passed
4,066 Rust application and service tests, 70 tool tests and 185 Python
tests. The same 36 previously ignored Rust cases remain ignored.

### Measurements

Rebuild A and C separately with the same configuration as above.
The ext2 server SHA-256 prefixes in the boot archives are
`3a448bca92c4` and `6998a162a8f5`. All other recorded service and kernel
hashes match. Each guest runs an unmodified Debian 13 application.
Keep the first command as a warmup, measure the next three and use
the median for that boot. Run each plan in two independent guests per
OS and balance the order of both guest systems and service revisions.
Use the 13-command mixed plan in A C C A order. On four vCPUs repeat
in C A A C order after observing slower read and hash in the first set.
Retain both sets. In separate boots run the five-command Git-first
plan in C A A C order and the Git status QMP profile in A C C A order.

Mixed plan medians follow. Total requests and bytes cover the virtual
disk from boot through final sync. Total transfer sums reads and writes
per boot before taking the median. MB are decimal. Host time covers
READY to DONE through sync. Times and transfer volumes are lower-is-better.

| vCPUs | Pairs | Read requests A → C | MB read A → C | MB written A → C | Total MB A → C | Host seconds A → C |
|---|---:|---:|---:|---:|---:|---:|
| 1 | 4 | 9,966 → 7,561.5 | 194.76 → 185.63 | 156.73 → 152.50 | 352.35 → 337.75 | 14.71 → 14.31 |
| 4 | 8 | 9,891.5 → 7,993 | 190.93 → 183.39 | 154.18 → 152.58 | 346.68 → 336.30 | 20.15 → 20.37 |

All twelve pairs had fewer reads. Read bytes fell in ten pairs. The
Linux control in the C series needed 700 reads and 84.72 MB on one
vCPU, 619.5 reads and 80.75 MB on four. Cache and writeback behavior
still differ substantially. On four vCPUs time through sync fell in
four pairs and rose in four, with a median increase of 1.1%.

| Command | 1 vCPU A → C (ms) | C / Linux | 4 vCPU A → C (ms) | C / Linux |
|---|---:|---:|---:|---:|
| Git status | 15.89 → 10.32 | 0.56 | 21.18 → 12.01 | 0.66 |
| Git clone | 483.25 → 427.84 | 4.31 | 668.09 → 654.57 | 6.06 |
| find | 19.32 → 17.76 | 2.77 | 18.97 → 19.13 | 4.15 |
| Read and hash | 8.90 → 8.37 | 1.53 | 9.11 → 9.43 | 1.66 |
| Shell | 112.19 → 111.58 | 2.49 | 212.32 → 224.50 | 3.57 |
| Serial build | 318.92 → 321.15 | 1.99 | 591.55 → 630.88 | 3.64 |

Status improved in all twelve matched boots. Four-vCPU improvements
were 47.4% and 40.6% in the two acquisition orders. The conservative
95% interval for the median paired change was −49.6% to −25.7%.
The Linux control rose 0.7%. The four-vCPU increase for read and hash
was 8.5% after four pairs and 3.6% after eight. The 4 and 64 KiB
copies rose 3.9% and 5.1%. The Linux controls rose 5.0% and 7.1%.
Shell time rose 5.7% and serial build time rose 6.6% across the pooled
boots. Each was faster in four pairs. In the individual acquisition
orders shell changed by +1.8% and −2.4%, serial build by +1.6% and
−0.7%. Retain these observations when comparing subsequent changes.

In the separate Git-first plan, status fell from 14.93 to 9.74 ms on
one vCPU and from 21.53 to 11.41 ms on four. All eight pairs improved.
Time through sync fell 4.0% and 6.7%. On four vCPUs shell and serial
build fell 4.1% and 2.6%. The strongest evidence concerns status and
read requests. Neither the build nor the full four-vCPU elapsed time
shows a consistent improvement across plans. The 13-command results
retain all clock review flags. For status on four vCPUs, changes by
guest elapsed time, alternate guest clock and host receipt time were
−43.3%, −43.1% and −41.4%.

In separate Git status profiles the command median fell from 28 to
5 reads on one vCPU and from 32 to 5 on four. Whole-boot reads fell
29.8% and 35.9%. Bytes written rose 1.1% and 10.1% respectively,
while total bytes read and written fell 1.5% and 1.3%. QMP counts
can include other activity and cannot distinguish physical host hits
and misses. A separate one-vCPU block trace matched QMP at every
command boundary. All six measured status commands used five or seven
4 KiB reads. None belonged to an inode table or a directory identified
in the original image. Three came from the first blocks of libc,
libpcre2 and libz. The rest had no file attribution in that image.
See `2026-12-23T08:07:31+09:00-ext2-git-blocks.json` under `bench/`.

### Regression screen and raw results

For each revision run all 34 latency cases and seven functional checks
twice at each of three placements. The guest ran on CPU 0 of one vCPU
or on CPU 0 or CPU 1 of four. All 68 placement checks passed per boot.
At those placements parent fork changed by −3.5%, +1.5% and −2.9%.
On CPU 0 of four the raw monotonic clock rose 15.6% in two pairs.
Repeating C A A C and A C C A yielded six pairs in all. The clock
changed by −3.6% across all six, with all getpid medians at 0.411 µs.
These checks do not establish faster syscall dispatch.

Local results in `bench/` include the following files.

- `2026-12-23T08:54:54+09:00-ext2-clock-pressure-evaluation.json`
  records the revisions, service hashes and SHA-256 digests of all
  49 raw files. The QMP and timing plans are separate.
- `2026-12-23T08:34:18+09:00-ext2-clock-pressure.json` covers the
  mixed plan and initial syscall screen.
- `2026-12-23T08:52:43+09:00-ext2-clock-pressure-time.json` covers
  the five-command plan.
- `2026-12-23T08:53:33+09:00-ext2-clock-pressure-disk.json` contains
  the Git status QMP counters. Use the two pool commands above.
- `2026-12-23T08:54:52+09:00-ext2-clock-pressure-boot-costs.json`
  retains the matched whole-boot values. The corresponding directory
  under `bench/figures/` contains PGFPlots and an interactive table.

## Reading the last block of small files during local Git clone

### From adjacent requests to a bounded read window

Use the same pinned KVM setup with one vCPU on CPU 8 or four on
8, 10, 12 and 14. Pin QEMU helpers to CPU 2. The unmodified Debian 13
Git command is `git clone -q --no-hardlinks repo cloned`. Prepare a
fresh repository with 256 files of 16 KiB each before every command.
Check the digest of the concatenated payload and the checked-out
commit after every clone. Creation and verification are outside the
clone timer. This is a local copy with previously executed Git code.

On `36a94854`, consecutive reads of 8 KiB then 4 KiB accounted for
a large fraction of the commands to the virtual disk. The two requests
had adjoining addresses. Intervening writes were allowed. As a size
check, compressing each of the 256 input blobs with a Git blob header
and zlib level 1 on the host produced 9,129 to 9,214 bytes. A file in
that range occupies three 4 KiB blocks.

In `a273db9e`, an initial cursor read at offset zero can cover the last
block when the caller requests at least two whole blocks and EOF lies
within one additional block. This also applies after rewind. Reuse
the existing read window only for a cold contiguous run within one
pointer leaf, the device bounds, transfer capacity and cache budget.
A hole, discontinuity or cached block stops the extension. Copy only
the requested bytes and advance the cursor by the bytes returned.
On speculative failure, retry the demand alone. A reader that stops
at the prefix may waste one block. Positioned reads, one-block probes
and the memory budget are unchanged.

The only recorded boot service that changed was `ext2-server`
(SHA-256 prefixes `6998a162a8f5` and `fa725e44ef89`). The kernel,
Alpha and application inputs are identical. For the trace, verify
zero disk counters before resuming each guest and match cumulative
QMP operations and bytes to the trace at every command boundary.
The following totals are over two boots of Alter/Linux, each with
three measured clones after warmup. These are backend requests and
may include concurrent activity. Block addresses cannot establish
file identity or physical host I/O.

| vCPUs | Revision | Reads | 8 KiB reads | Followed by adjacent 4 KiB | Read bytes |
|---:|---|---:|---:|---:|---:|
| 1 | 36a94854 | 5,028 | 1,421 | 1,390 | 29,282,304 |
| 1 | a273db9e | 3,564 | 34 | 12 | 28,844,032 |
| 4 | 36a94854 | 5,115 | 1,524 | 1,494 | 29,573,120 |
| 4 | a273db9e | 3,902 | 34 | 14 | 31,412,224 |

### Isolated timing

Use a separate ABBA comparison without per-command QMP queries or
tracing. Each plan boots each OS twice and reverses guest order on the second pair.
Summarize each boot by the median of three timed commands following
one warmup. Compare the four boot medians per arm, retaining all
trials. Linux is the control paired with the candidate. Lower is
better. All eight paired Alter/Linux boot medians fell. Four pairs per
topology are too few for a two-sided 95% sign interval on the median.

| vCPUs | Before ms | After ms | Change | Linux ms | After / Linux | Linux change |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 428.57 | 379.17 | −11.5% | 103.03 | 3.68 | −0.3% |
| 4 | 648.70 | 580.84 | −10.5% | 106.80 | 5.44 | −0.7% |

The guest monotonic and host receipt clocks give the same changes
rounded to 0.1 percentage point. One baseline 1-vCPU command took
436.31 ms on the primary clock, 436.34 ms on the guest monotonic
clock and 404.33 ms between host receipts. Retain it in all three
series. With preparation, verification, warmup and final sync,
host time from READY to DONE fell 0.95% and 6.12%. Whole-boot reads
fell 17.3% and 13.2%, while read bytes rose 2.33% and 2.15%. Writes
in bytes changed by −0.01% and +0.14%. The gain comes with a small
increase in total traffic in these runs.

### Command-level disk counters

Repeat the balanced experiment using QMP snapshots at command
boundaries, separately from the timings and from the sector trace.
The distribution below uses one median of three clones per boot.
The Linux control uses its own guest cache and writeback policy.
The host page cache stays warm.

| vCPUs | Reads before | Reads after | Read bytes before | Read bytes after | Linux reads | Linux read bytes |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 852.5 | 616.5 | 5,005,312 | 4,966,400 | 9 | 380,928 |
| 4 | 884.5 | 637.5 | 5,152,768 | 5,220,352 | 14 | 284,672 |

Read counts fell in every pair. Read bytes per clone changed by
−0.78% and +1.31%. Over the three measured commands taken together,
the median byte total per boot changed by +0.23% and −5.73%.
Setup totals changed by +1.97% and +4.78%, verification by +2.10%
and +6.91%. Medians of separate intervals need not sum. Write
bytes during clone rose 0.36% and 14.82%, but whole-boot writes
through sync fell 0.11% and 0.26%. Whole-boot read and write bytes
combined rose 0.38% and 0.95%. Timing of background writes matters
when interpreting a single command.

The diagnostic trace shows how many reads revisit a written sector.
On the candidate, 75.2% and 59.9% of the bytes read during clone
had a write in the preceding setup as their last backend transfer.
For another 13.8% and 23.3% it was a write during the same clone.
Every observed Linux read in these commands addressed a sector new
to that boot's trace. Host tracing misses guest cache hits and cannot
identify which file triggered a write or when a cache slot was
reclaimed. These figures motivate measuring replacement pressure in
the guest before increasing the cache budget.

### Thirteen-workload check

Use the same ABBA design and workload order as in the CLOCK study,
with four paired boot medians per topology. Whole-boot disk totals
include startup. The host timer starts at READY and ends after sync.
Per-command clocks exclude fixture preparation and validation.

| vCPUs | Measure | Before | After | Change | Pairs lower |
|---:|---|---:|---:|---:|---:|
| 1 | Whole-boot reads | 7,364.5 | 6,566.5 | −10.8% | 4/4 |
| 4 | Whole-boot reads | 7,819.5 | 6,765.0 | −13.5% | 4/4 |
| 1 | Read MB | 179.01 | 176.42 | −1.4% | 3/4 |
| 4 | Read MB | 179.50 | 184.10 | +2.6% | 1/4 |
| 1 | READY to DONE seconds | 14.138 | 13.866 | −1.9% | 4/4 |
| 4 | READY to DONE seconds | 20.229 | 19.604 | −3.1% | 3/4 |
| 1 | Git clone ms | 436.11 | 379.81 | −12.9% | 4/4 |
| 4 | Git clone ms | 641.17 | 566.21 | −11.7% | 4/4 |

One MB denotes 1,000,000 bytes. Whole-boot written bytes changed
by +0.90% and −2.03%, total read and written bytes by +0.56% and
−0.23%. There is no consistent byte saving. Linux clone changed
by +8.6% and −4.5% in the mixed plan. Its first two pairs on one
vCPU gave a 22.6% decrease. Use the isolated run to estimate the
clone time change under a steadier Linux control. The initial two
four-vCPU pairs also showed slower Git status and 16 KiB copies
on Alter/Linux (+16.2% and +10.7%). Both moved in the opposite
direction on the reverse order. Their pooled changes are +0.7%
and +4.5%. The one-vCPU read and hash time rose in all four pairs
(+0.8% overall, 8.44 to 8.51 ms). Retain this small adverse result.

### Regression checks and remaining uncertainty

The native suites passed 4,069 tests with 36 pre-existing ignores.
The tool suite passed 70 tests and the Python suites passed 108 and
77. The new storage checks cover partial and full last blocks, output
bounds, subsequent hits, probe and positioned reads, discontiguous
mappings, holes, a dirty tail and an unreadable last block. They
verify fallback to the original request and a demand error when the
caller later requests the failing tail.

Run the same 34-row latency executable and seven functional probes in
each guest, including populated forks. Pin the guest and Alter to CPU
0 on one vCPU, then CPU 0 and CPU 1 separately on four vCPUs. Each
invocation checks placement 68 times. The first ABBA raised the median
raw CLOCK_MONOTONIC time by 24.6%, 23.9% and 16.7% in that order.
Repeat BAAB and ABBA. Across all six pairs per placement, getpid
medians were unchanged at 0.411 µs and fork parent changed by
−1.9%, +1.8% and −2.0%. The raw clock changes were +0.2%, +13.3%
and +22.9%. The last two were slower in five of six pairs each.

Run an independent BAAB and ABBA on four vCPUs, with five executions
of the unchanged latency program per boot. Use one median per boot.
Raw clock p50 changed by −7.8% on CPU 0 and −0.4% on CPU 1.
Pooling the first invocation only with all preceding single runs
gives ten pairs per placement. CPU 0 p50 changed by +1.4%. CPU 1
p50, p95 and p99 changed by +14.5%, +21.5% and +20.6%. CPU 1 p50
rose in seven pairs. The 95% interval on paired median changes
spans −6.2% to +41.2%. Keep this adverse signal open. The separate
repeat did not reproduce it and the clock code is identical. This
test invokes the syscall directly and does not measure vDSO calls.

The reason for adopting the bounded read window is the elimination
of adjacent reads and shorter clone times in every isolated and
mixed pair. Recheck both total bytes and raw clocks against the
next baseline.

### Measurement files

All paths are relative to the local `bench/` directory.

- `2026-12-23T10:01:24+09:00-ext2-cursor-tail-evaluation.json`
  indexes 80 completed raw records and 14 analyses with SHA-256 hashes.
- `2026-12-23T09:15:53+09:00-ext2-cursor-tail-time.json` and
  `2026-12-23T09:23:14+09:00-ext2-cursor-tail-disk.json` contain
  isolated timing and command-level counters respectively.
- `2026-12-23T09:45:00+09:00-ext2-cursor-tail.json` covers the
  mixed plan and the initial syscall comparison.
- `2026-12-23T09:53:47+09:00-ext2-cursor-tail-syscall-repeat.json`
  and `2026-12-23T10:01:23+09:00-ext2-cursor-tail-syscall-batches.json`
  include the additional boots.
- `2026-12-23T09:35:11+09:00-ext2-cursor-tail-boot-costs.json` and
  `figures/2026-12-23T09:35:11+09:00-ext2-cursor-tail-boot-costs/index.html`
  show disk traffic and elapsed times. The figure directory includes
  44 PGFPlots comparisons.

## Retaining data after ext2 writeback

### Which blocks were read again?

Start from merged `4fa82cda`. The preceding sector analysis showed
frequent reads after writes. In the traces for its service binary,
86.7% and 87.6% of read bytes whose previous transfer was a write
had fewer than 10 MiB of distinct intervening sectors. This describes
traffic visible at the disk. Reuse within the guest cache is invisible
there. See `2026-12-23T09:09:00+09:00-ext2-backend-distance.json`.

A separate local diagnostic build (`2b174140`) tracked the last kind
of store and the reason for eviction with one byte per filesystem
block. It logged cumulative counts at mount, every 512 cache admissions
and at sync. No timing conclusions use this observer. Each topology
ran two clone boots, including warmup, repository preparation, all
three measured clones, verification and sync. All four traces ran
from the zero-count mount to the final sync snapshot.

| vCPUs | Read fills | Fills after eviction | Previously written data | Previously written metadata | Previously read | Data evicted during quiet period |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 25,522 | 19,504 | 9,446 | 2,819 | 7,239 | 6,982 |
| 4 | 29,949 | 23,941 | 11,434 | 3,097 | 9,410 | 9,681 |

Each fill counts one 4 KiB block admitted to the cache. A single
disk request can fill many blocks. The diagnostic attributes a
readmission to the last dirty store in the evicted generation, or
to a clean read when there was no dirty store. The block number can
change owners. At eviction, the block had already become clean.
The last column counts the subset of data evicted by short requests
while the short ring held half the cache and at least 256 admissions
had passed without a bulk fill. Bulk means an incoming clean extent
of at least 64 KiB. This condition covered 16,663 of 20,880 data
readmissions. The other half of the cache could still contain useful
data during those quiet periods.

### A fixed-size alternative

In `3c607725` the short ring could use up to 7 MiB after a window
of short admissions. A large read restored the original policy,
including on a hit. Payload stayed at 9 MiB. Test both orders with
four paired boot medians per topology using QMP. Clone reads rose
1.3% and 2.8% and read bytes rose 4.6% and 7.4%. Verification read
bytes rose 36.1% and 6.8%, with increases in all eight pairs.
Whole-boot read bytes rose 6.7% and 3.8%. Keep this variant out of
main. Reclaiming apparently idle slots failed to reduce traffic.

### Additional capacity at constant writeback limits

Compare `4fa82cda` (A) with `b3559824` (B). The short ring previously
had a 4.5 MiB floor. An extra 6 MiB lifts that to 10.5 MiB, covering
the 10 MiB distance above without reducing bulk capacity. The payload
budget becomes 15 MiB. The writeback limit stays at 6 MiB and I/O
windows stay at 1 MiB. The dirty block count covers both rings,
including overwrites of bulk entries. The same CLOCK rule continues
to skip all dirty slots. The mount code retries with the old budget
if either larger allocation fails. The existing one-window fallback
still works when neither reservation fits.

This costs 6 MiB of additional payload per mounted ext2 server plus
1,536 cache entries on the measured 4 KiB filesystem and space for
their index. The payload figure excludes index and allocator overhead.
Guest RSS was not measured. The mount
message records the actual allocation. Tests exercise a short reserve
that cannot fit, the original dirty limit, transfer sizing, repeated
reservation and persistence through a pressure flush. A cold cache
test keeps ten short windows alongside four bulk windows. Both OSes
retain 4 GiB of configured guest RAM and the same pinned KVM setup.
The recorded ext2 server digests begin with `fa725e44ef89` and
`3ab6055d52b4`. All other service digests match.

### Disk traffic

Use the same local clone, validation and ABBA design as above. Record
QMP counters in a separate run. Each entry below is the median of
four independent boot medians per revision and CPU count. Linux
values are from the controls paired with B. Read and write results
refer to the virtual disk. The host page cache remains warm.

| vCPUs | Reads A | Reads B | Read bytes A | Read bytes B | Linux reads | Linux read bytes |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | 624.5 | 195.5 | 5,130,240 | 829,440 | 9 | 380,928 |
| 4 | 649.5 | 102.5 | 5,144,576 | 452,608 | 17.5 | 417,792 |

Every matched boot had fewer reads and bytes during clone. Read bytes
also fell in every setup and verification pair. Setup read volume
fell 38.9% and 34.9%, verification 17.0% and 21.7%. Including all
phases through final sync, reads fell 66.8% and 72.5% and read bytes
fell 41.4% and 42.9%. Write bytes rose 0.21% and 0.04%, leaving
total read and write volume down 19.2% and 20.5%.

### Application time and full boot cost

Use fresh plans with no per-command QMP observer. There are two
independent boots per OS per plan, one warmup and three trials per
boot. Take the median within each boot and then across the four
boots per arm. In isolated Git clone, command time fell from
382.47 to 270.12 ms on one vCPU and from 556.01 to 391.40 ms
on four. Every matched pair improved. Linux control medians moved
by −2.8% and −11.7%. The remaining gaps to Linux were 2.64× and
3.77×. Setup and verification also became faster in both topologies.

Run all thirteen workloads together in the same ABBA design.
The mount line recorded a 15,728,640-byte payload on all 24
candidate boots across the clone profile, isolated time and mixed
series. The following virtual disk counts include boot, preparation,
warmup, all trials, verification and final sync. Whole-plan totals
come from QMP at the plan boundaries.

| vCPUs | Reads A | Reads B | Read bytes A | Read bytes B | Write bytes A | Write bytes B | Combined byte change |
|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | 6,402 | 1,825.5 | 177,623,552 | 113,150,464 | 152,465,408 | 156,383,232 | −18.8% |
| 4 | 7,047 | 1,687.5 | 179,589,632 | 118,108,672 | 155,582,464 | 152,498,176 | −20.1% |

Read operations, read bytes and combined bytes declined in all eight
pairs. Write bytes rose in all four single-vCPU pairs (+2.6% for
the medians) and fell in three four-vCPU pairs (−2.0%). The
combined byte result takes the median after summing within boots.

| Mixed command, ms | 1 vCPU A | 1 vCPU B | Change | 4 vCPUs A | 4 vCPUs B | Change |
|---|---:|---:|---:|---:|---:|---:|
| Read and hash | 8.18 | 8.17 | −0.1% | 9.17 | 9.07 | −1.0% |
| Copy 4 KiB | 21.95 | 22.30 | +1.6% | 23.66 | 22.56 | −4.6% |
| Copy 8 KiB | 16.11 | 16.18 | +0.5% | 16.81 | 16.77 | −0.3% |
| Copy 16 KiB | 12.74 | 12.87 | +1.0% | 13.33 | 13.26 | −0.5% |
| Copy 64 KiB | 10.88 | 11.32 | +4.1% | 12.16 | 11.88 | −2.3% |
| Zstandard | 80.11 | 71.89 | −10.3% | 96.43 | 87.14 | −9.6% |
| Git status | 10.38 | 8.79 | −15.2% | 11.81 | 9.18 | −22.3% |
| Git clone | 398.84 | 300.34 | −24.7% | 561.41 | 357.19 | −36.4% |
| Find | 18.20 | 17.92 | −1.6% | 18.83 | 18.20 | −3.3% |
| Shell exec | 116.20 | 109.71 | −5.6% | 220.55 | 195.63 | −11.3% |
| Build, one job | 317.94 | 314.57 | −1.1% | 625.54 | 561.45 | −10.2% |
| Piped build, four jobs | 341.34 | 334.31 | −2.1% | 561.08 | 503.44 | −10.3% |
| SQLite transaction | 60.66 | 60.40 | −0.4% | 64.50 | 63.16 | −2.1% |

Git status and clone improved in every mixed pair. Both build
commands improved in every four-vCPU pair. The four single-vCPU
copy medians rose by up to 0.44 ms, with three slower pairs each
at 4, 16 and 64 KiB. Linux control medians for those copies
moved by +3.6%, +0.6% and +3.7%. The Linux clone controls moved
by +14.2% and +15.2% in this series. Small effects and ratios
to Linux remain sensitive to variation between boots.

Measure startup from the host QMP resume request to the first
READY. Measure the plan through DONE after sync. Take medians of
the three intervals separately, in seconds.

| Plan | vCPUs | Startup A | Startup B | READY to DONE A | READY to DONE B | Total A | Total B | Total change |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| Clone | 1 | 7.652 | 7.913 | 5.830 | 5.278 | 13.446 | 13.202 | −1.8% |
| Clone | 4 | 7.813 | 8.666 | 7.873 | 6.239 | 15.539 | 14.698 | −5.4% |
| Mixed | 1 | 7.139 | 7.128 | 14.095 | 12.913 | 21.257 | 20.169 | −5.1% |
| Mixed | 4 | 7.809 | 8.565 | 20.099 | 16.803 | 27.700 | 25.518 | −7.9% |

The mixed plan finished earlier in every pair including startup.
Startup itself took longer in seven of eight four-vCPU pairs.

In a separate BAAB diagnostic with four vCPUs and the read-and-hash
plan, poll the host serial log length about once per millisecond.
Bracket first visibility of the driver-manager spawn line and the
ext2 mount marker. The largest half-width for their difference
was 1.14 ms. Serial messages can interleave. The DMA marker was
missing on some boots, so use the broader driver-to-mount interval
on all boots. The initial collector invocation requested an unknown
workload name and stopped before a VM started. All four corrected
plans completed.

| Host interval, ms | A | B |
|---|---:|---:|
| Resume to driver-manager | 8,074.31 | 7,392.12 |
| Driver-manager to mount | 281.06 | 254.01 |
| Driver-manager to READY | 568.96 | 498.75 |
| Resume to READY | 8,743.59 | 7,872.85 |

Most variation here preceded the ext2 mount routine. Resume to
driver-manager varied by 1.42 s within A alone. The startup change
reversed direction in this diagnostic. Neither the original slowdown
nor this reversal can be attributed to cache allocation from these
measurements. The driver-to-mount interval also includes device
discovery and logging. Startup remains a cost to monitor.

Mixed clone time fell by 24.7% and 36.4% on both the guest TSC
and host receipt clocks, with changes within 0.1 percentage point
on guest monotonic time. Clock review flags for shorter commands
remain in the records. Keep all observations.

### Regression checks

The host suites passed 4,071 native tests and 70 tool tests, with
36 existing ignored cases. Both Python suites passed (108 macro
and 77 native performance tests). Each KVM syscall run includes
34 latency rows, seven functional checks, 68 CPU placement checks
and 24 populated forks. Use one vCPU on CPU 0, then four vCPUs on
CPU 0 and CPU 1. The probe calls CLOCK_MONOTONIC via a raw syscall,
bypassing the vDSO.

The first two pairs of boots showed +7.2%, +22.5% and +9.6% for
raw CLOCK_MONOTONIC in the placement order above. Repeat BAAB and
ABBA for six pairs per placement. Retain two unusually long host
runs (120 and 83 seconds, both in the second ABBA). Both completed
every guest check. A host wait of that length is outside the normal
run duration of about 22 seconds. The JSON includes the probe output
and host start and finish times.

Across six pairs, getpid medians held at 0.411 µs. Fork parent
changed by +0.9%, +3.0% and −0.6%. The raw clock moved by +6.8%,
+15.5% and −3.8%. Run a further BAAB and ABBA with five fresh
invocations of the same executable per boot. Report these four pairs
separately, giving each boot one vote. For comparison with the
original six pairs, pool the first invocations only.

| Raw clock | New four pairs, p50 | All ten first invocations, p50 | p95 | p99 | Slower first p50 |
|---|---:|---:|---:|---:|---:|
| 1 vCPU, CPU 0 | −10.4% | −1.3% | −6.4% | +3.1% | 5/10 |
| 4 vCPUs, CPU 0 | +2.2% | +10.0% | +14.3% | +18.5% | 7/10 |
| 4 vCPUs, CPU 1 | −18.7% | −10.4% | −16.3% | −4.0% | 3/10 |

The four-vCPU CPU 0 first-invocation result remains adverse.
The 95% interval for its paired median p50 change spans −8.9%
to +30.4%. No other syscall p50 rose by more than 5% on any of
these ten-pair comparisons.

To separate the clock source from syscall handling, run the existing
`vdso-clock.c` HPET diagnostic from `1dc251da` on four vCPUs with
the process and Alter pinned to CPU 0. Run ABBA then BAAB. Rotate
the order of ten paths over 48 warmups and 1,024 measurements per
path per boot. Keep the guest monotonicity and placement checks.
Compare medians in µs across four boots per revision.

| Operation | A | B | Change |
|---|---:|---:|---:|
| Two wide counter reads | 32.432 | 26.719 | −17.6% |
| vDSO monotonic | 32.430 | 26.724 | −17.6% |
| glibc monotonic | 32.565 | 26.855 | −17.5% |
| Raw monotonic syscall | 36.077 | 30.218 | −16.2% |
| Raw clock_getres with output | 2.104 | 2.064 | −1.9% |

The two counter loads and the raw clock moved together across these
eight boots (Pearson r = 0.9996). The resolution query, which can
reuse the advertised frequency without reading the device, stayed
near 2 µs. Raw register loads measure access cost only. These
measurements suggest a large sensitivity to virtual HPET read
latency. They do not identify the cause of the variation between
boots. Keep the initial adverse raw clock result open.

The reason to retain the extra capacity is lower read traffic
through sync and shorter clone times across both topologies,
including preparation and verification. The remaining mixed read
counts are still about 2.6× the Linux controls. Profile those
requests by workload, phase and the preceding sector transfer.

### Measurement files

Paths below are relative to the local `bench/` directory.

- `2026-12-23T11:22:48+09:00-ext2-clean-headroom-evaluation.json`
  indexes 106 completed raw records and 11 analyses with SHA-256 hashes.
- `2026-12-23T10:09:41+09:00-ext2-admissions.json` and
  `2026-12-23T10:18:17+09:00-ext2-idle-bulk-disk.json` cover the
  diagnostic and fixed-capacity experiment.
- `2026-12-23T10:26:12+09:00-ext2-clean-headroom-disk.json` and
  `2026-12-23T10:34:08+09:00-ext2-clean-headroom-time.json` separate
  clone device counts and elapsed time.
- `2026-12-23T10:57:49+09:00-ext2-clean-headroom.json` contains
  the mixed comparison and initial syscall runs.
- `2026-12-23T10:46:16+09:00-ext2-clean-headroom-boot-costs.json`,
  `2026-12-23T10:46:18+09:00-ext2-clean-headroom-mount.json` and
  `2026-12-23T10:58:24+09:00-ext2-clean-headroom-startup.json`
  cover full plans, payload size and the separate startup diagnostic.
  The directory
  `figures/2026-12-23T10:46:16+09:00-ext2-clean-headroom-boot-costs/`
  contains `index.html` and 52 PGFPlots comparisons.
- `2026-12-23T11:10:09+09:00-ext2-clean-headroom-syscall-repeat.json`,
  `2026-12-23T11:19:37+09:00-ext2-clean-headroom-syscall-batches.json`
  and `2026-12-23T11:22:48+09:00-ext2-clean-headroom-hpet.json`
  retain the repetitions and device probes.

## Removing the read before mkdir initializes its first block

### What reached the device

An ext2 allocation assigns a block number. The directory creator then
fetched the block, zeroed all its bytes and initialized the dot records.
A diagnostic counted synchronous device submissions between entry to
and return from that fetch. Across four boots of the existing Git clone
plan, each boot created 1,460 directories including repository setup
and warmup. The obsolete fetch accounted for 720 and 731 device reads
on one vCPU and 765 and 827 on four. That was 52.7–59.5% of ext2
synchronous read submissions. These totals omit firmware and any I/O
outside the instrumented path. QMP covers the entire virtual drive.

We also traced the 13-command plan by sector. The immutable 4 MiB
input accounted for about 95% of bytes read again after a prior read.
Increasing the cache share for bulk reads reduced that volume but
displaced smaller blocks. A fixed split raised four-vCPU Git clone
time by 15.4% and READY to DONE time by 5.4% in a two-boot screen.
More credit for bulk hits still increased read operations. Both trials
were dropped. A sector can also be freed and reallocated between a
write and a read. Following bitmap lifetimes led to the redundant
read on directory creation.

### Isolating the change

An initial version also rewrote the directory serializer. It removed
80% and 78% of the requests in the measured Git clone windows, but
in eight mixed one-vCPU pairs shell execution was slower seven times
and the median increased 13.3%. An isolated shell control moved −2.9%.
The host clock confirmed the mixed increase. Raw clock_gettime
also moved +28.8% on one vCPU and +27.2% on CPU 1 of four. The
four-vCPU archive extraction median rose 13.4%, with the Linux
control up 36.9%. The results do not establish which changes were
causal. Keep that prototype separate from the following comparison.

In `4722eabd`, the only runtime change relative to `f7ff82e2` is
to validate the transfer window and block range in place of the
initial read. The same code clears the entire block including slack,
encodes both entries and sends a metadata write. The existing write
path handles cache replacement, invalidation of directory state,
ordering and errors. Editing existing entries still uses their
previous contents. The server ELF files have the same addresses
for all 249 sized text symbols. All changed bytes in the 198,789-byte
text section fall inside `create_node`. This is a check on code layout.
Timing changes outside this function can still arise from differences
in I/O, cache state or host load.

### How to repeat the comparison

Use the Debian 13 runner in this checkout, with runtime revision A
`f7ff82e2` and B `4722eabd`. The new archive plan needs the runner
from `c64881bb` or later. Its first attempt with `583bba75` exceeded
the 4,096-byte limit for one Alter/Linux exec argument. Both systems
reran with identical archive bytes and base64 chunks of at most 4,000
characters. Keep the failed 12:09:44 attempt as a partial result.

The commands below assume a prepared base for A as described above.
Each pair of identical plans alternates the build order. Repeat the
one-vCPU mixed pair with `--reverse` to test the shell regression.
Use separate `--blocks-only` runs for device counts by command.

```sh
before=$(git rev-parse f7ff82e2)
after=$(git rev-parse 4722eabd)
mixed="read-hash copy-4k copy-8k copy-16k copy-64k zstd-compress git-status git-clone find shell-exec build-j1 build-j4-pipe sqlite-transaction"
for n in 1 4
do
    python3 -B tests/macro/contrast.py --wait-lock --build-ext2 \
      --before "$before" --after "$after" --base "out/macro/builds/$before" \
      --label "Full directory initialization, $n vCPU" --timeout 150 \
      --plan kvm "$n" 2 3 1 $mixed --plan kvm "$n" 2 3 1 $mixed \
      --plan kvm "$n" 2 3 1 git-clone tar-shards \
      --plan kvm "$n" 2 3 1 git-clone tar-shards
done
```

The recorded runs reused the same prepared Debian payload, replacing
the boot archive with the release build for each revision. Component
hashes and boot service hashes matched except for the ext2 server.
All guests used KVM, 4 GiB and host CPU 8 or CPUs 8, 10, 12 and 14.
QEMU helpers used CPU 2. There was no host-wide CPU reservation.
Check that ext2 reports the same 15 MiB cache for both builds.

Each plan uses Linux then Alter/Linux for the first pair, reversing
the guest order for the second. ABBA timing plans give four paired
boots per build, OS and topology. The one-vCPU mixed plan has eight
pairs after the additional BAAB run. Each measured command has one
warmup and three subsequent trials per boot. Compute the median of
the three and then the median across boots. Keep setup and validation
outside the command interval. READY to DONE includes them, warmups
and final sync. Disk totals include boot and all of those phases.
These are virtual disk operations and decimal MB. The measurements
cannot identify physical host storage activity.

### Mixed workload results

| Quantity | 1 vCPU A | 1 vCPU B | 4 vCPU A | 4 vCPU B |
|---|---:|---:|---:|---:|
| Disk reads | 1,923.5 | 1,175.5 | 1,746 | 1,062.5 |
| MB read | 114.58 | 112.20 | 113.52 | 112.23 |
| MB written | 157.10 | 157.09 | 152.32 | 151.81 |
| Host READY to DONE, s | 13.176 | 12.639 | 17.708 | 17.019 |
| Host resume to DONE, s | 20.428 | 19.957 | 25.228 | 24.329 |
| Alter/Linux Git clone, ms | 304.63 | 273.12 | 392.12 | 325.86 |
| Linux Git clone, ms | 109.87 | 97.58 | 109.53 | 116.42 |
| Alter/Linux shell, ms | 116.51 | 104.60 | 220.65 | 213.16 |

All twelve paired boots issued fewer reads. The reductions were
38.9% and 39.1% by count and 2.1% and 1.1% by volume. Bytes read
fell in six of eight pairs and two of four pairs. The change mainly
removes small requests. Traces on A and the earlier prototype found bulk rereads during
setup. Small changes in these larger transfers matter for the byte
totals. No cache capacity or writeback threshold changed.

Clone time fell in all twelve pairs. One-vCPU ABBA and BAAB medians
fell 10.0% and 9.5%, respectively. Across both orders the median
fell 10.3%. On four vCPUs it fell 16.9%. The Linux control also
moved substantially. The median of matched changes in the ratio
to Linux was −18.8% and −24.1%, with improvements in five of eight
and three of four pairs. The ratio of the group medians produces a
different statistic. On one vCPU the Linux median itself fell 11.2%,
slightly more than the Alter/Linux median.

The adverse mixed shell result from the first experiment did not
repeat. Shell time fell in seven of eight one-vCPU pairs, although
its change was just −0.4% in the BAAB group. Time to READY moved
−9.0% in ABBA and +8.9% in BAAB. READY to DONE improved in six
of eight and two of four pairs. Resume to DONE improved in half
the pairs at both CPU counts. The evidence for a shorter clone
is stronger than for faster boot or general shell performance.
The largest increase in a mixed per-command median was 0.3% for
SQLite on one vCPU and 1.0% for 8 KiB copies on four.

### Git clone followed by GNU tar

The second plan ran Git clone then GNU tar. Keep setup, extraction
and integrity checks for each invocation. Use the same compressed
archive across trials and a fresh destination. Report the first
extraction separately. The repeated result is the median of the
three later invocations within each boot. The four-command result
is the sum of the four extraction times within each boot. The table
reports medians over the four boots in each arm.

| Alter/Linux | 1 vCPU, main → trial | 4 vCPUs, main → trial |
| --- | ---: | ---: |
| First extraction, ms | 1304.4 → 880.3 | 1904.6 → 1279.0 |
| Repeated extraction, ms | 498.2 → 513.6 | 610.6 → 748.4 |
| Four extractions, ms | 2831.6 → 2395.7 | 4001.6 → 3484.6 |
| Git clone, ms | 281.4 → 265.6 | 359.5 → 341.6 |
| Whole drive reads, operations | 25237.5 → 22035 | 25594.5 → 21731 |
| Whole drive reads, bytes | 146153984 → 133491200 | 149344768 → 135688704 |
| READY to DONE, s | 15.47 → 14.87 | 19.88 → 20.08 |
| Resume to DONE, s | 22.68 → 21.66 | 27.22 → 27.97 |

First extraction improved in every pair. Repeated extraction took
longer in three of four one-vCPU pairs and every four-vCPU pair.
The four-vCPU Linux control also moved sharply, from 363.4 to 192.8
ms on repeats. Keep all observations. QEMU reported a lower read
duration across the whole boot in all four four-vCPU pairs. That
counter includes unrelated phases and can sum overlapping work.
It cannot explain the extraction times on its own.

Separate QMP snapshots put the median read count during Git clone at
160.5 → 46 on one vCPU and 180.5 → 31.5 on four. Across the first
tar invocation the count moved from 3372 to 2056.5 on one and 4212.5
to 2091 on four. Summing just the three subsequent extractions in
each boot gave 2278 → 2903 on one vCPU and 3167.5 → 2877 on four.
These come from separate guests, so attribution of timing differences
to particular disk requests is uncertain. Directory listing and
hash verification together still needed about sixteen thousand
reads per boot. These results left the isolated change unmerged.

### Microbenchmark checks and records

Twelve pinned boots exercised 34 latency metrics per boot, seven
functional probes, 68 CPU placement checks and 24 forks with a
populated working set. Median getpid stayed near 0.411 µs on one
vCPU. Raw clock_gettime moved +16.9% on one vCPU, −10.3% on CPU 0
of four and +15.8% on CPU 1 of four. With only two boots per arm
and placement, these checks leave substantial uncertainty. No kernel
or clock code changed. All 4071 enabled native tests, 70 tools tests
and 187 Python tests passed. Another 36 native tests were ignored.

The local aggregate in
`bench/2026-12-23T13:41:52+09:00-ext2-directory-read-elision-evaluation.json`
indexes 40 raw runs and 11 analyses. The local plots are in
`bench/figures/2026-12-23T13:41:44+09:00-ext2-directory-read-elision-boot-costs/index.html`.

## Compact clean ext2 blocks after eviction

### Following the same allocation from mkdir to first use

The archive contains the directory entries before the files. A
directory block can leave the primary cache before tar adds the
first file to it. A subsequent lookup then has to fetch the block
that the same ext2 instance initialized earlier in the extraction.
The two verification commands can also evict blocks needed by
the next traversal.

A separate diagnostic build of `4722eabd` followed each first
directory block from formatting through the next write to the same
allocation. It cleared its record on release and on reallocation.
It recorded synchronous reads submitted to the block driver,
including retries, and sampled the counters at mount, sync, every
256 allocations, every 512 frees and every 256 read submissions.
For each measured tar invocation, count only the difference between
the first and last samples inside that command. This misses the
edges of the interval. None of these diagnostic timings enter
the latency results.

| vCPUs | Boot | Reads of empty directories / all reads between samples during repeated tar | Single-block reads matching a compact tag / synchronous calls since mount |
| --- | --- | ---: | ---: |
| 1 | 0 | 2328 / 2421 | 22233 / 23279 |
| 1 | 1 | 2595 / 2646 | 24663 / 25664 |
| 4 | 0 | 2490 / 2598 | 20932 / 21962 |
| 4 | 1 | 3663 / 3757 | 21036 / 22155 |

The last column simulates tags over the actual eviction stream
without serving any reads. The denominator covers the whole
Git and tar plan through the final sync. All four runs are indexed
in `bench/2026-12-23T13:45:36+09:00-ext2-directory-lifetime.json`
alongside the counter definitions. A physical block released and
reused for file data does not count as the earlier directory.

### Implementation and costs

Revision `c292244e` adds an optional direct-mapped table in each
ext2 server. Each of 4096 slots holds the physical block number
and 128 bytes. The extra allocation is 544 KiB per mounted server
on 64-bit targets. A failed reservation leaves the table disabled.
Both builds keep a 15 MiB primary cache, a 6 MiB dirty limit and
a 1 MiB transfer window. These are buffer sizes. Neither guest
RSS nor allocator overhead was measured.

* On a clean eviction, check every byte following the prefix. Save
  the prefix only if the entire tail is zero. This covers short
  files, sparse contents and directory records regardless of name.
  The scan and extra copies are charged to the workload.
* Every primary admission removes a matching compact copy before
  installing the block. All writes go through the primary cache.
  A dirty slot cannot be evicted. A batched fill can wrap and reuse
  a selected slot before the data copy. Skip such victims because
  the slot still contains the previous owner's bytes.
* After normal range checks and a primary miss, a single-block
  request can restore the prefix and clear the tail in device
  scratch. Matching requires the full block number. A collision
  or a longer run follows the existing device path. The caller
  retains the original cache admission, range assembly and error
  handling. No additional device requests split a contiguous run.

Storage tests cover tag collisions, allocation failure, nonzero
tails at different offsets, dirty reuse, delayed copies on a wrap,
mixed reads including a failed later gap and 2048 deterministic
operations with durable bytes compared to a separate reference.
The earlier mkdir optimization remains in this build. Repeat the
preceding comparison with `after=$(git rev-parse c292244e)`. Keep
the same tar input, content validation, pinned CPUs and memory.
The control in this comparison is a fresh build-matched run of
`f7ff82e2`. The two comparisons ran at different times.

### Git clone and tar timings

Each comparison has four matched pairs per CPU count. The first
extraction and the three repeats use fresh trees. Times are medians
over boots, with each boot represented by the median of its three
repeats. The sum of four extractions is computed before taking the
median over boots. Disk totals cover the entire drive from launch
through the final sync. These timing runs have no per-command QMP
sampling.

| Alter/Linux | 1 vCPU, main → trial | 4 vCPUs, main → trial |
| --- | ---: | ---: |
| Git clone, ms | 282.8 → 256.9 | 378.7 → 322.3 |
| First extraction, ms | 1327.1 → 529.5 | 1962.4 → 569.2 |
| Repeated extraction, ms | 479.2 → 313.0 | 706.4 → 339.2 |
| Four extractions, ms | 2817.8 → 1475.5 | 4043.2 → 1602.5 |
| Entire drive reads, operations | 24732 → 1153.5 | 24325 → 1187 |
| Entire drive reads, bytes | 144318976 → 49005056 | 142098944 → 48728576 |
| Entire drive writes, bytes | 221210624 → 221034496 | 221306880 → 221114368 |
| Verification, s | 5.97 → 2.77 | 8.29 → 2.85 |
| READY to DONE, s | 15.40 → 10.38 | 20.14 → 11.75 |
| Resume to DONE, s | 22.95 → 17.84 | 28.46 → 19.37 |

All eight pairs improved for each timed command, the first tar
invocation and READY to DONE. Whole-drive writes stayed within
0.1% by volume at both CPU counts. Native Linux first extraction
moved −1.7% and +2.1%. The Linux repeat control moved −28.6% and
+92.4%. Keep those runs and avoid inferring a stable ratio to
Linux from these small groups. The absolute medians for the Linux
control paired with the new build were 257.4 and 326.0 ms on
repeats. The workload favors short files and directories.

### Mixed workloads

Across the thirteen commands, read count fell in all twelve
pairs. Absolute changes include boot and end-of-plan activity.
Per-command changes use the same boot medians as above.

| Alter/Linux | 1 vCPU, eight pairs | 4 vCPUs, four pairs |
| --- | ---: | ---: |
| Whole drive reads, operations | 1894.5 → 1035.5 | 1583 → 925.5 |
| Read volume | −4.3% | −8.3% |
| Write volume | −0.4% | +1.6% |
| Combined volume | −2.0% | −2.8% |
| Measured commands | −2.6% | −3.9% |
| Git clone | −8.1% | −8.8% |
| READY to DONE | −1.2% | −2.1% |
| Resume to DONE | −2.1% | −2.2% |

Git clone improved in eleven of twelve pairs. READY to DONE improved
in nine. On one vCPU the two groups in opposite orders had similar
read savings, 45.0% and 45.4%. The second group's median resume to
DONE time rose 0.3%. A faster boot is uncertain. The one-vCPU
four and eight KiB dd requests merit a separate check. Copying
the 4 MiB input took 21.74 → 22.33 ms and 15.86 → 16.20 ms
respectively. Seven and six of eight pairs were slower. For 64 KiB
requests, seven pairs improved and the median fell 6.3%. On four
vCPUs the largest median increase across the thirteen commands
was 2.3% for the 4 KiB copy. Three of four paired times fell.

### Separate I/O profiles

These eight plans have command-boundary QMP snapshots. The
unobserved timings above use separate guests. Medians of per-boot
totals need not equal sums of phase medians.

| Read operations per Alter/Linux boot | 1 vCPU, main → trial | 4 vCPUs, main → trial |
| --- | ---: | ---: |
| Four Git clones | 634.5 → 71.5 | 549 → 79.5 |
| First tar extraction | 3843 → 174.5 | 4125 → 173 |
| Three repeated tar extractions | 2552 → 89.5 | 2285.5 → 79 |
| Validate paths and types | 4571 → 70 | 4859 → 76 |
| Validate file hashes | 11153.5 → 200 | 10828.5 → 176.5 |
| Boot through final sync | 24767.5 → 1138.5 | 23707.5 → 1096 |

Each listed command group had fewer reads in all eight matches.
The single repeated-command medians for Git were 168 → 10 and
76 → 10 requests, and for tar 838.5 → 29 and 745.5 → 26.
The large effect on verification is visible separately from the
application timings.

### Short copy control

A separate control repeated just the first five workloads with
the same data, commands and verification on one vCPU. Over four
matched boots the 4 KiB dd median rose 2.9% (21.73 → 22.35 ms)
and the 8 KiB median rose 1.7% (16.01 → 16.29 ms). The 4 KiB
case slowed in every pair. Linux also moved +6.5% and +10.3%
in this control. The corresponding command-boundary diagnostic
runs had zero drive read and write operations in the three measured
repeats for every request size, in both arms on all four boots.
This leaves a small repeatable cost for buffered copies on one
vCPU. The samples do not identify its CPU-side cause. The setup
steps and final sync remain in the whole-drive results.

### Checks and records

Twelve additional KVM boots covered 34 syscall latency metrics,
seven functional checks, 68 CPU checks and 24 populated forks
per boot. Fork parent medians moved −2.7%, −1.5% and −0.3% on
one vCPU, CPU 0 of four and CPU 1 of four respectively. Raw clock
time on CPU 1 of four rose 10.3%. These are two boots per arm and
placement. Timing variability limits attribution to ext2. The
kernel, Alter/Linux and all other boot services matched by digest.
Of the native tests 4077 passed and 36 were ignored. All 70 tools
tests and 187 Python tests passed.

The local evaluation in
`bench/2026-12-23T14:57:42+09:00-ext2-compact-victims-evaluation.json`
covers 48 raw runs and 11 analyses with SHA-256 checks, the previous
trial and the separate allocation lifetime measurements. Local
figures and per-boot values are in
`bench/figures/2026-12-23T14:57:33+09:00-ext2-compact-victims-boot-costs/index.html`.

## Avoiding synchronous ext2 writeback on short dirty bursts

### Which requests force the drive to flush

In a separate serial census, the ext2 service recorded the caller
and phase of each successful synchronous barrier and each submitted
periodic barrier. For each of four boots the sum matched QEMU's
whole-drive count, including startup and final sync. The Linux guest
issued 26 flushes per boot on this 13-workload plan. It mounts the
same ext2 image through its ext4 driver. The guests have different
memory managers and writeback policies.

| Service | vCPUs | Dirty limit reached | Periodic | File sync | Global sync | All |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 36f5dc25 | 1 | 151, 154 | 43, 39 | 34, 36 | 2, 2 | 230, 231 |
| d2e994a5 | 1 | 0, 0 | 24, 26 | 36, 36 | 2, 2 | 62, 64 |
| 36f5dc25 | 4 | 146, 147 | 42, 36 | 36, 36 | 2, 2 | 226, 221 |
| d2e994a5 | 4 | 0, 0 | 30, 30 | 34, 36 | 2, 2 | 66, 68 |

Each pair of cells lists successive independent boots. Reaching
the dirty limit in `cache_write` could block the single filesystem
owner for the data writes and fence, followed by metadata writes and
a second fence. On four vCPUs the pressure data fences alone occupied
8.47 and 1.30 seconds in the service. These elapsed intervals include
scheduling and host storage delays. They can overlap other activity.

An earlier experiment (`e2939423`) borrowed clean capacity to raise
the 6 MiB dirty limit to 10 MiB. On four vCPUs the median flush count
fell from 221.5 to 121, but read volume rose 17.3% and time through
sync fell only 0.9%. The 16-pass hash reread 49.92 MiB in one
diagnostic boot. We dropped that policy.

### Memory, ordering and failure handling

A full mount still starts with 15 MiB of block payload. On pressure
the ext2 server first drains outstanding writeback, then rechecks
admission. If necessary it appends eight transfer windows of storage
at a time. The maximum additional payload is 32 MiB. The new dirty
limit replaces the previous allowance, preserving the original
capacity for reads even at the limit. The 1 MiB transfer window and
the periodic deadline are unchanged. Existing slots keep their
numbers and payload allocations. Coalesced copies split at allocation
boundaries. Allocation failure disables further growth and leaves
the old ordered pressure path available.

The server retains dirty data until a successful fence. File sync,
global sync, shutdown, data-before-metadata ordering and sticky
writeback errors still use the original device protocol. The service
can still incur pressure flushes under heavier sustained workloads.
There is no new journal or power-loss guarantee.

All four diagnostic boots reached 47 MiB of block payload. Heap
capacity grew by 33.02 MiB including allocator overhead during the
four allocations, which together took 46–52 ms per boot. The storage
remains allocated for the mount's lifetime. The heap measurement
excludes later index insertions and does not measure machine RSS.

### Uninstrumented comparison

On Debian 13 amd64 under KVM with 4 GiB per guest, we changed only
the ext2 server in the original release archive. Host CPUs were
8 or 8/10/12/14 with helper CPU 2. Both guests used fresh host-backed
qcow2 overlays with writeback and flush enabled. Each configuration
used two pairs per launch order. The 32 boots completed 8,192 command
events with validation. Timing excludes the diagnostic builds.

The table shows medians across four boots per arm. The plan interval
includes setup, warmup, three repeats, verification and the final sync.
Device counts also include boot. A smaller value is better.

| vCPUs | Metric | 36f5dc25 | d2e994a5 | Change |
| ---: | --- | ---: | ---: | ---: |
| 1 | Time through sync (s) | 28.78 | 16.68 | −42.0% |
| 4 | Time through sync (s) | 31.95 | 19.94 | −37.6% |
| 1 | Flushes | 232.5 | 64 | −72.5% |
| 4 | Flushes | 236 | 67.5 | −71.4% |
| 1 | Read (MiB) | 132.46 | 55.87 | −57.8% |
| 4 | Read (MiB) | 130.76 | 55.87 | −57.3% |
| 1 | Written (MiB) | 498.44 | 299.01 | −40.0% |
| 4 | Written (MiB) | 499.33 | 309.89 | −37.9% |

All eight pairs finished sooner through sync. The corresponding
Linux medians moved from 9.51 to 8.90 s and from 9.08 to 9.10 s.
Median paired Alter/Linux time relative to Linux moved from 3.09× to
1.92× and from 3.70× to 2.37× respectively. Host I/O pressure varied,
particularly in the single-vCPU trials. Four boot pairs cannot provide
a distribution-free 95% interval for the median difference.

The per-command median excludes warmup and takes the median of the
three repeats within each boot first. Git clone fell from 331 to
229 ms and from 506 to 203 ms. The 4 KiB dd command rose 7.3% and
2.9%, and the single-vCPU 16-pass hash rose 2.8%. In separate traces
all measured 4 KiB copies did zero drive reads. One of 12 candidate
copies overlapped writes. Four-vCPU write-sync and SQLite rose 2.8%
and 2.1%, with their Linux controls rising 72.0% and 31.7%. Individual
synchronous timings have substantial host-side variation.

### Copy control

A second plan started with a hash and dd at 4, 8, 16 and 64 KiB,
with no preceding stream write. It used one warmup and five measured
repetitions. The 4 KiB medians fell from 22.38 to 22.07 ms on one
vCPU and from 22.97 to 22.41 ms on four. On four vCPUs the 8 and
16 KiB medians increased by 2.0% and 2.3%. The initial four pairs
showed a 17.9% increase through sync on four vCPUs. One candidate
64 KiB dd lasted 976 ms, with 971 ms of accumulated drive write time
over that boot. Those intervals can overlap. Four additional pairs
brought the eight-pair whole-plan median to 1.629 vs 1.652 s (+1.4%),
including the slow boot. Five of eight pairs finished sooner.

In one extra four-vCPU launch the measurement process exited with
status 123 after 70 of 78 command events reached the host. That exit
is on the report socket write path. The guest did not record errno.
We retained both arms and repeated the complete pair in the same
order. The failed launch contributes no paired performance estimate.
The raw records, including the incomplete launch, are indexed in
`bench/2026-12-23T18:25:08+09:00-ext2-copy-controls.json`.

### Checks and reproduction

The storage suite covers multi-allocation reads and writes, partial
edges, overwrite admission at the limit, preserved scratch, barrier
order and failure retention. Native tests had 4,079 passes and 36
ignored. All 70 tools tests and 187 Python tests passed. The packaging change also passed all 111 macro tests.
A 12-boot
KVM syscall comparison flagged a 12.2% increase in single-vCPU
`brk_query`. Adding four reverse-order boots and retaining all original
results reduced that difference to 2.4%. Across 34 syscall metrics
and three placements no median increase exceeded 10% in the expanded
comparison. Each boot also checked 68 CPU placements, seven functional
probes and 24 populated forks.

To repeat the isolated timings from a prepared release bundle, use
the standard contrast runner. The old bundle must correspond to
`36f5dc25`. The runner verifies the other boot members, all loaded
segments and external symbols if local symbols must be removed to
fit the fixed boot archive.

```bash
base=$(git rev-parse 36f5dc25)
cases=(stream-sync write-sync zstd-decompress openssl-encrypt openssl-decrypt
       tar-create tar-extract git-clone tar-shards read-hash read-hash-16
       copy-4k sqlite-transaction)
args=(--base "out/macro/periodic-builds/$base" --build-ext2
      --before "$base" --after d2e994a5 --wait-lock --timeout 210
      --label "ext2 writeback reserve" --plan kvm 1 2 3 1 "${cases[@]}"
      --plan kvm 4 2 3 1 "${cases[@]}")
taskset -c 0,4,6 python3 -B tests/macro/contrast.py "${args[@]}"
taskset -c 0,4,6 python3 -B tests/macro/contrast.py "${args[@]}" --reverse
```

The local record
`bench/2026-12-23T17:40:32+09:00-ext2-reserve-evaluation.json`
links the trials, SHA-256 identities and retained negative results.
The device census is in
`bench/2026-12-23T17:30:41+09:00-storage-attribution.json`.
See
`bench/figures/2026-12-23T17:39:36+09:00-ext2-reserve-live-costs/index.html`
for the boot and clock checks, figures, CSV and raw results.

## Avoiding repeated scans of occupied ext2 block groups

### Why allocation cost several microseconds per 4 KiB

On the 1.5 GiB test filesystem the first seven groups have every
valid block allocated. Each group bitmap fits in one 4 KiB block.
The first free block in the next group is at bit 20,379. For each
allocation the old code visited all seven full bitmaps, copying their
bytes to the shared scratch area and scanning them again even on a
cache hit.

A separate diagnostic on the writeback change (`d2e994a5`) counted
successful block allocations in windows of 256. We attributed a
window to a command only if both endpoints fell inside that command.
During the 4 KiB dd workload the median cost of the seven full groups
per allocation fell from 4.30–4.35 to 0.55–0.62 µs on one vCPU and
from 4.20 to 0.58–0.60 µs on four. These are ranges of boot medians
from two boots per configuration, including scheduling delays.
The traces are in
`bench/2026-12-23T18:11:23+09:00-ext2-allocation-costs.json` and
`bench/2026-12-23T18:17:03+09:00-ext2-allocation-costs.json`.

The cache now remembers how many consecutive bits from zero have
been proven set in the current bitmap. The summary shares storage
with the directory name summary. A successful first-fit claim
extends the prefix through the claimed bit. A complete scan of a
bounded interval can prove only that interval. The allocator still
checks the block and geometry and visits groups in the same order.
All stores, including clearing a bit in an already dirty block, and
all replacements invalidate the summary. A failed read or store
cannot extend it. Inode bitmap searches are unchanged.

### Paired application runs

The new baseline is the full build of `10f31638`. Its ext2 image has
different code placement from the earlier isolated writeback build.
The A9N entry, program table and loadable bytes match the previous
main. See
`bench/2026-12-23T18:40:25+09:00-ext2-main-demangled.json`.
We replaced only ext2 with `5bc1aef2` in the common boot archive.
The thirteen-workload plan above ran in both orders with a new Linux
control for each arm. All 8,192 events across 32 boots passed the
checks. Times are medians of four boots per arm and vCPU count.
Command times use three timed repetitions after one warmup. The
whole plan includes setup, warmup, verification and the final sync.

| vCPUs | Work | Main | With prefix | Change | Faster pairs |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | 4 MiB dd with 4 KiB requests | 23.88 ms | 18.89 ms | −20.9% | 4/4 |
| 4 | 4 MiB dd with 4 KiB requests | 24.61 ms | 20.15 ms | −18.1% | 4/4 |
| 1 | tar extraction | 29.63 ms | 25.07 ms | −15.4% | 4/4 |
| 4 | tar extraction | 31.27 ms | 26.23 ms | −16.1% | 4/4 |
| 1 | All timed commands | 4.44 s | 4.05 s | −8.9% | 3/4 |
| 4 | All timed commands | 4.66 s | 4.05 s | −13.1% | 4/4 |
| 1 | Whole plan | 18.14 s | 16.20 s | −10.7% | 3/4 |
| 4 | Whole plan | 18.78 s | 17.14 s | −8.8% | 4/4 |

The paired Linux whole-plan medians also moved, from 9.19 to 8.89 s
and from 9.43 to 8.26 s. The median of per-boot Alter/Linux to Linux
ratios went from 2.18× to 1.82× and from 2.02× to 2.08×. The dd
ratios improved from 4.23× to 3.34× and from 4.12× to 3.29×.
Median guest read volume stayed at 55.87 MiB. FLUSH counts went from
62 to 64 and from 68 to 67, with 26 on Linux. Host I/O pressure fell
in both candidate arms. The total runtime change cannot be attributed
solely to the bitmap optimization. Four pairs give limited precision.

Single-vCPU stream-sync rose 13.0% and write-sync rose 3.0%.
The Linux stream-sync control rose 40.8%. The four-vCPU 16-pass
hash rose 2.4% across medians, with all four pairs slower.
See `bench/2026-12-23T19:12:34+09:00-ext2-bitmap-time.json` and
`bench/figures/2026-12-23T19:12:34+09:00-ext2-bitmap-live-costs/index.html`
for the individual runs, guest and host clocks, plots and CSV.

### Synchronous writes and device counts

We repeated stream-sync, write-sync and SQLite with command-level
QMP counters in both orders. Each arm ran two fresh boots of each
OS per order and CPU count, one warmup and five repetitions. This
gave 480 measured command windows. In both CPU configurations, median
drive counts for the old and new allocators were identical.

| Command | Nanami WRITE | Nanami FLUSH | Linux FLUSH |
| --- | ---: | ---: | ---: |
| stream-sync | 34 | 2 | 1 |
| write-sync | 9 | 2 | 1 |
| SQLite transaction | 13 | 5 | 4 |

For example, 76 of 80 stream-sync windows on Nanami had exactly 34
writes and two flushes. Four windows included two extra flushes.
A window can overlap periodic writeback. The single-vCPU slowdown
did not recur in the diagnostic. Median accumulated FLUSH duration
in those stream-sync windows changed from 153 to 8 ms, with the
same 25,214,976 bytes written at the median. No speed estimate for
synchronous commands follows from those diagnostic timings. See
`bench/2026-12-23T19:36:19+09:00-ext2-bitmap-sync-commands.json`.

### Short copy control and regression checks

The short plan ran a hash followed by GNU dd at four request sizes,
without an earlier stream write. The initial four boot pairs showed
a single-vCPU whole-plan increase of 11.7%. We added four pairs at
each CPU count, keeping the original four. In the expanded comparison
each dd command finished sooner in all 16 pairs. Its ratio to the
corresponding Linux control also fell in every pair.

| vCPUs | 4 KiB | 8 KiB | 16 KiB | 64 KiB |
| ---: | ---: | ---: | ---: | ---: |
| 1 | −19.0% | −25.9% | −31.1% | −36.9% |
| 4 | −15.7% | −22.7% | −28.6% | −30.2% |

The whole plan through sync went from 1.200 to 1.129 s on one vCPU
and 1.433 to 1.467 s on four. Five of eight and four of eight pairs
finished sooner. On four vCPUs the median combined measured interval
fell from 392 to 321 ms while time outside commands, including the
final sync, rose from 510 to 610 ms. Individual medians do not add.
The 64 boots and 4,992 events are indexed in
`bench/2026-12-23T19:48:35+09:00-ext2-bitmap-copy-followup.json`.
See also the clock checks and phase breakdown at
`bench/figures/2026-12-23T19:48:41+09:00-ext2-bitmap-copy-costs/index.html`.

The syscall control ran 12 fresh boots in ABBA order, covering guest
CPU 0 at one vCPU and CPUs 0 and 1 at four. We verified 68 placement
checks, seven functional probes, 24 populated forks and 34 syscall
metrics per boot. No median rose more than 10%. Four-vCPU CPU 0
getpid rose from 0.411 to 0.436 µs. Native tests passed 4,081 with
36 ignored. All 70 tools and 77 native harness Python tests passed.
After integrating main's packaging support, all 111 macro tests and
137 storage and bitmap tests passed again. The local result index
`bench/2026-12-23T19:48:53+09:00-ext2-bitmap-evaluation.json`
links the raw runs, hashes, CPU placements and other experiments.

For reproduction, use the preceding contrast commands with
`base=$(git rev-parse 10f31638)` and `--after 5bc1aef2`. For the
copy control use `read-hash copy-4k copy-8k copy-16k copy-64k`,
five repetitions, and run each order twice. For the three synchronous
commands use five repetitions and `--blocks-only` to activate the profile
mode supported by the runner.

### Separate directory placement experiment

A second experiment (`4d6a9307`) against the same integrated
`10f31638` base placed the first block of a new directory starting
from high-numbered groups. The idea was to allow long writes while
keeping the data and metadata passes separate. The five workloads
were stream-sync, git clone, tar-shards, tar extraction and 4 KiB dd.
For the counters see
`bench/2026-12-23T19:29:06+09:00-ext2-directory-placement.json`.
The drive counts and bytes agreed with the write runs counted in
the server. A single interposed metadata block split the data stream
1,205 times on one vCPU and 1,370–1,379 times on four. Placement
reduced those counts to seven per boot. It read one extra 4 KiB block.

In the separate uninstrumented runs the median number of drive writes
fell from 2,832 to 408.5 on one vCPU and from 3,039.5 to 439.5 on
four. Median time through sync rose 4.9% on one vCPU and fell 3.5%
on four. Only one of four pairs at each CPU count was faster through
sync. Single-vCPU aggregate device FLUSH time increased 44.6%
despite the same median count of 30. The reduction in requests
was reproducible, but whole-plan speedup was not. We kept the
placement change out of main. The timing index is
`bench/2026-12-23T19:47:10+09:00-ext2-directory-group-time.json`.

### Comparing newly initialized file data with its durable image

After the bitmap change on `c6726481`, our thirteen-workload plan
still issued a median 61 and 66 FLUSH requests on one and four vCPUs.
Linux issued 26 on each. WRITE counts were 2,954 and 3,113.5 on
Alter/Linux, versus 306.5 and 300.5 on Linux. These drive totals cover
boot through final sync. The reference is
`bench/2026-12-23T20:06:41+09:00-ext2-bitmap-main-baseline.json`.

A separate diagnostic build (`9f64f540`) recorded byte equality to the
resident clean image across consecutive identical writes. The sum of
submitted bytes and the number of passes matched the drive counters
on all four Alter/Linux boots. Of 34–36 data passes per boot, 7–8
consisted entirely of unchanged data. Only 8–16 of 12,749–14,845
metadata writes in units of 4 KiB were unchanged by this definition.
The diagnostic does not detect a change that a later operation undoes.
It includes physical reuse across unrelated files. See
`bench/2026-12-23T21:36:59+09:00-ext2-stable-census.json`.

The implementation under test (`3c1f414a`) compares the complete
initialized payload only at the same file offset, in the same inode
lifetime, on the same physical block. A previous initialization can
supply this proof only after a successful writeback. Other stores
and evictions discard the summary. Each mount has 64 inode generation
counters, using 256 bytes. Before freeing an inode we invalidate its
bucket, even on an error path. Collisions lose opportunities. An
exhausted counter disables reuse for its bucket. We still validate
and reserve the write, initialize partial blocks with zero padding,
invalidate the file version and advance the async read generation.
Pending writes, failures, the one-second timer, metadata submission
and the durability protocol retain their original semantics.

#### Repeated fdatasync and SQLite

The fixed KVM setup uses host CPU 8 or 8/10/12/14, helper CPU 2,
4 GiB and fresh writeback overlays with flush enabled. Each of the
four pairs per CPU count includes an independent Linux guest for
each arm. Two pairs start with the candidate. The plan consists of
`stream-sync`, `write-sync` and `sqlite-transaction`, one warmup and
five measured iterations. All 32 boots and 1,344 command events passed.
These medians include every pair. Smaller values are better.

| vCPUs | Metric | Linux control A → B | Alter/Linux A → B |
| ---: | --- | ---: | ---: |
| 1 | WRITE | 234 → 234 | 348.5 → 202 |
| 1 | FLUSH | 38 → 38 | 56.5 → 49 |
| 1 | Through sync | 3.47 → 3.56 s | 3.31 → 1.67 s |
| 4 | WRITE | 239.5 → 241.5 | 349.5 → 198 |
| 4 | FLUSH | 38 → 38 | 57 → 48 |
| 4 | Through sync | 4.15 → 3.47 s | 4.07 → 2.77 s |

Alter/Linux wrote 172.08 → 32.05 MiB on one vCPU and 172.08 →
32.04 MiB on four. All eight pairs issued fewer writes and flushes
and finished sooner. Read counts stayed at 263. SQLite median time
changed by −0.7% and −1.2%. The Linux four-vCPU control also finished
16.5% sooner. Host load varied, including long pauses before guest
launch in one single-vCPU comparison. Startup time precedes the plan
interval. Setup, warmup, verification and final sync are included.
The timing improvement cannot all be attributed to the code change.
See `bench/2026-12-23T22:29:19+09:00-ext2-initialization-time.json`
and `bench/figures/2026-12-23T22:29:25+09:00-ext2-reuse-live-costs/index.html`.

The two dd commands rewrite the same bytes at the same offsets.
The first invocation still pays for allocating and writing them.
For a changing-data control use `write-sync-changed` (`bbe9791a`).
Before every timed invocation it writes 4 MiB of zeros, calls
fdatasync and verifies the checksum. The timed command truncates
the same file, writes records with nonzero bytes in every 4 KiB block
and calls fdatasync. We check the new checksum after each command.
Record the entire plan as well as the command window when comparing
this case. It includes two durable writes per iteration.

#### Device counts by command

We ran the two dd commands, the changed-data case and SQLite with
QMP counters for two independent boots per arm and CPU count. The
candidate ran first at one vCPU and second at four. First invocations
of the 24 MiB and 4 MiB writes issued 36 and 11 WRITE requests,
respectively, and two FLUSH requests each in both builds. The table
shows medians of within-boot medians for three further invocations.
The two numbers in each cell are WRITE and FLUSH counts. Other
activity, including periodic writeback, can overlap command windows.

| Command | Linux with B, 1 / 4 vCPUs | A, both sizes | B, 1 vCPU | B, 4 vCPUs |
| --- | ---: | ---: | ---: | ---: |
| stream-sync | 16, 1 / 16, 1 | 34, 2 | 9, 1 | 9, 1 |
| write-sync | 9, 1 / 9, 1 | 9, 2 | 4, 1 | 4.5, 1.5 |
| write-sync-changed | 9, 1 / 8, 1 | 9, 2 | 9, 2 | 9, 2 |
| sqlite-transaction | 12, 4 / 12, 4 | 13, 5 | 13, 5 | 13, 5 |

The 24 MiB repeated command on B sent a median 45,056 bytes.
All first and subsequent changed-data invocations sent at least
4 MiB. The two phases on changed data preserve the dependency of
metadata publication on data persistence. Linux uses its ext4 driver
on this ext2 volume. Its barrier count alone cannot establish which
of the two phases Nanami can omit. The full counters are in
`bench/2026-12-23T22:38:07+09:00-ext2-initialization-commands.json`.

The native suite passed 4,084 tests with 36 ignored. Another 70 tool
tests and 189 Python tests passed. The first attempt to compile the
native tests lacked loader sources in the temporary checkout. We
restored them at the recorded submodule revision before the full run.

The 12-boot syscall comparison covered 34 latency metrics, 24 populated
forks, seven functional tests and 68 placement checks per boot. Raw
clock latency rose 33.7% on one vCPU, prompting eight more boots in
BAABABBA order on the same host CPU. In the combined six pairs,
the median moved from 28.19 to 32.10 µs (+13.9%). Two of the four
additional pairs were faster. Main alone ranged from 24.59 to 34.22 µs.
The probe invokes CLOCK_MONOTONIC directly. Its time query does not
use the ext2 cache. The reason for the variability remains unresolved.
No other median increased more than 10% in these controls. See
`bench/2026-12-23T22:13:33+09:00-ext2-initialization-syscall-followup.json`.

#### Wider transfer and application mix

We appended the changed-data control to the original thirteen
workloads. Four boot pairs per CPU count included both orders, one
warmup and three measured iterations. The extra setup and fdatasync
calls in the fourteenth case increase drive totals, so compare the
two arms of the same plan. All 32 boots passed.

| vCPUs | Metric | A | B | Fewer or faster |
| ---: | --- | ---: | ---: | ---: |
| 1 | Written | 322.49 MiB | 244.38 MiB | 4/4 |
| 4 | Written | 351.72 MiB | 261.78 MiB | 4/4 |
| 1 | WRITE | 3,132 | 3,114 | 2/4 |
| 4 | WRITE | 3,465 | 3,354 | 3/4 |
| 1 | FLUSH | 78 | 75 | 4/4 |
| 4 | FLUSH | 84 | 78.5 | 4/4 |
| 1 | Through sync | 18.03 s | 15.60 s | 4/4 |
| 4 | Through sync | 20.40 s | 17.80 s | 3/4 |

The Linux controls fell from 9.45 to 8.70 s and from 10.89 to 9.09 s.
The median of matched whole-plan ratios moved from 1.86× to 1.78×
on one vCPU and 1.90× to 2.05× on four. The latter configuration
did not close the gap with Linux. The repeated 4 MiB unchanged write
improved in every pair. With changed data it took 193.16 → 192.06 ms
on one vCPU and 205.29 → 190.30 ms on four, faster in half of the
pairs in each case. On one vCPU zstd decompression and the short hash
rose 3.5% and 3.3% with all four pairs slower. Four-vCPU 4 KiB copy
rose 3.2% with three pairs slower. The number of drive reads remained
745 at the median. The data support a reduction in repeated write
volume. Most of the excess WRITE requests remain after this change.

See `bench/2026-12-23T22:54:50+09:00-ext2-initialization-evaluation.json`
for sources and matched ratios and
`bench/figures/2026-12-23T22:54:49+09:00-ext2-reuse-mixed-costs/index.html`
for graphs and individual boots.

### Keeping ext2 metadata writes contiguous

The original directory placement experiment measured 1,205 to
1,379 breaks at a single metadata block within the data stream.
The active disk's first seven groups are full. In group 7 the 12,390
free blocks form one run, as do the 32,636 free blocks in group 11.
See `bench/2026-12-23T21:38:05+09:00-ext2-initial-space.json`.
The physical interleaving therefore arose during allocation even
with long extents available. The service must write payloads before
publishing dependent metadata. It cannot merge adjacent blocks from
these separate passes into one device write.

Trial `2d61715f` against `c6726481` places new directories, directory
extensions, single-indirect tables, double-indirect roots and their
leaves starting from high-numbered groups. File data still starts
at group zero. Both paths consult the same cached bitmap prefixes
and fall back to searching the whole volume. Neither reserves blocks
from the other. The placement can lose locality on a fragmented or
rotational device. A one-group volume still uses ordinary first fit.

The five-workload comparison used stream-sync, git-clone, tar-shards,
tar-extract and copy-4k. Four pairs per configuration each included
an independent Linux control per arm. All 4,864 events across 32 boots
passed. Results are medians with one warmup and three measured commands.

| vCPUs | Metric | Linux A → B | Alter/Linux A → B |
| ---: | --- | ---: | ---: |
| 1 | WRITE | 179 → 179 | 2,839 → 381.5 |
| 4 | WRITE | 177.5 → 180.5 | 3,010.5 → 390.5 |
| 1 | FLUSH | 6 → 6 | 30 → 30 |
| 4 | FLUSH | 6 → 6 | 32 → 31 |
| 1 | Through sync | 5.71 → 5.51 s | 12.35 → 11.22 s |
| 4 | Through sync | 5.78 → 5.58 s | 12.71 → 11.90 s |

WRITE count fell and the plan completed sooner in all eight pairs.
The new group cost a median one extra 4 KiB read. Write volume fell
2.0% and 2.8%. Aggregate FLUSH duration rose 53.2% on four vCPUs.
The median paired time ratios were 2.08× → 2.08× and 2.20× → 2.21×.
Git clone rose 4.4% on one vCPU. The 4 KiB copy rose 4.0% on four.
The unchanged ratio and the earlier placement result limit the evidence
for runtime improvement. The reduction in requests was consistent.
See `bench/2026-12-23T23:11:26+09:00-ext2-metadata-streams.json`
and `bench/figures/2026-12-23T23:11:34+09:00-ext2-metadata-stream-costs/index.html`.
The 12-boot syscall test flagged the raw clock (+14.5%), 64 KiB file
mapping (+11.3%) and parent fork (+10.8%) on CPU 1 of four, with two
boots per arm. The other two placements had no increase above 10%.
See `bench/2026-12-23T22:51:19+09:00-ext2-metadata-streams-syscall-regression.json`.

### Combining metadata placement and durable data reuse

We combined the two changes on `1220c7ea`. The comparison used the
fourteen-workload plan and changed only ext2 within the fixed
`c6726481` boot bundle. Each configuration alternated the OS order
and tested both implementation orders. All 8,704 events in 32 boots
passed the output, exit and fallback checks. The syscall control used
24 additional boots. Means of timings from individual commands do
not reconstruct a whole plan. The totals below include warmup, setup,
verification and final sync. Drive counts also include startup.

| vCPUs | Metric | Linux with B | Alter/Linux A | Alter/Linux B |
| ---: | --- | ---: | ---: | ---: |
| 1 | WRITE | 378.5 | 3,056 | 531 |
| 4 | WRITE | 373 | 3,184.5 | 569 |
| 1 | FLUSH | 34 | 79 | 73 |
| 4 | FLUSH | 34 | 83.5 | 78 |
| 1 | Written | 206.06 MiB | 327.45 MiB | 244.03 MiB |
| 4 | Written | 205.77 MiB | 338.42 MiB | 254.52 MiB |
| 1 | Through sync | 10.69 s | 16.79 s | 15.19 s |
| 4 | Through sync | 9.60 s | 19.10 s | 16.39 s |

All eight pairs issued fewer WRITEs and FLUSHes, wrote fewer bytes
and finished sooner. Matched full-plan time ratios moved from 1.62×
to 1.37× and from 1.85× to 1.65×. Device READ counts rose from 745
to 746 at both CPU counts. The median four-vCPU Linux control fell
9.4% and its accumulated FLUSH duration fell 26.2%. Host storage
variation can explain part of the end-to-end differences. The large
synchronous write speedups specifically depend on the repeated data.
The remaining FLUSH gap exceeded a factor of two on both configurations.

On one vCPU the short hash rose 4.9% and the 16-pass hash rose 0.9%.
On four vCPUs tar creation rose 3.7%, extraction 2.8% and the short
hash 2.2%. The single largest adverse change was four-vCPU zstd
decompression, from 65.95 to 76.50 ms (+16.0%, slower in three pairs).
The 4 KiB copy fell 3.2% on one vCPU and was within 0.2% on four.

Native tests passed 4,087 with 36 ignored. All 70 tools tests, 112
macro tests and 77 native harness Python tests passed. The expanded
syscall comparison covered 34 latency metrics and populated forks in
ABBA and BAAB order at one vCPU and on CPUs 0 and 1 at four. No median
increased by more than 10%. The largest raw clock increase was 8.0%.
At four vCPUs on CPU 1, file mapping and parent fork rose 1.6% and
0.8%. We verified the pinned ESP hashes, restored the separate test
image and ran e2fsck. See
`bench/2026-12-23T23:55:59+09:00-ext2-joint-boot-checks.json`.

The paired comparison and figure inputs are in
`bench/2026-12-23T23:55:59+09:00-ext2-streams-and-reuse.json`.
See `bench/2026-12-23T23:56:08+09:00-ext2-streams-evaluation.json`
for hashes and matched observations, and
`bench/figures/2026-12-23T23:56:06+09:00-ext2-streams-and-reuse-costs/index.html`
for the plots and clock checks.

#### Following up the four-vCPU decompression result

We retained the original four pairs and ran two more plans in both
orders with five repetitions, for 32 more boots. With the two
synchronous commands preceding decompression, the median changed
from 81.97 to 65.68 ms (three of four faster). With decompression
first in a fresh guest, it moved from 76.78 to 80.86 ms (two of
four faster), while Linux moved from 12.33 to 13.38 ms. The host
receipts tracked the changes in direction. Across all twelve pairs
with equal weight per boot, six were faster and the median was
76.78 → 76.20 ms. The initial slowdown did not reproduce consistently.
The first-command plan's combined runtime rose 0.8%. Decompression
still takes several times as long as Linux. See
`bench/2026-12-24T00:03:48+09:00-ext2-streams-zstd-controls.json`.

#### Reproducing the comparisons

Run from a checkout containing `write-sync-changed`, with the
original release prepared. Each pair uses fresh Linux and Alter/Linux
overlays. Only the ext2 executable in the Nanami archive changes.
Keep command-level QMP profiling in a separate run with
`--blocks-only`. The local launcher allowed up to 120 seconds for
QMP setup while paused, then used the usual timeouts after pinning.

```bash
base=$(git rev-parse c6726481)
cases=(stream-sync write-sync zstd-decompress openssl-encrypt openssl-decrypt
       tar-create tar-extract git-clone tar-shards read-hash read-hash-16
       copy-4k sqlite-transaction write-sync-changed)
args=(--base "out/macro/periodic-builds/$base" --build-ext2
      --before "$base" --after 1220c7ea --wait-lock --timeout 210
      --label "ext2 metadata placement and durable reuse"
      --plan kvm 1 2 3 1 "${cases[@]}" --plan kvm 4 2 3 1 "${cases[@]}")
taskset -c 0,4,6 python3 -B tests/macro/contrast.py "${args[@]}"
taskset -c 0,4,6 python3 -B tests/macro/contrast.py "${args[@]}" --reverse
```

To separate placement from reuse, substitute `--after 2d61715f`
with the five-workload plan above, or `--after 3c1f414a` with all
fourteen. For the first-command control, use
`--plan kvm 4 2 5 1 zstd-decompress zstd-compress read-hash`.
For the other control, use
`--plan kvm 4 2 5 1 stream-sync write-sync zstd-decompress`.

### Changes undone before ext2 writeback

Truncating and repopulating a file can change allocation counters,
bitmaps, indirect tables and inode records several times before one
fdatasync. A comparison at each individual store misses a block
that returns to the original bytes after several edits.

On `fa111e80` we traced the actual blocks submitted at each fence.
The diagnostic build (`fddc6287`) kept the last submission for up
to 256 metadata blocks, invalidated by intervening data writes.
Unknown blocks counted as changed. Device write bytes and FLUSH
totals matched the trace on all four Alter/Linux boots. On each boot
102–106 of 188–194 submitted metadata blocks matched a prior image.
In 12–13 of the 50–52 passes, every block matched. These counts
bound the opportunity in this workload. The release implementation
has less history available. The trace only covers the four workloads
below. See `bench/2026-12-24T00:17:42+09:00-ext2-preimage-census.json`.

The candidate (`b1738648`) saves the first clean resident image before
a metadata update. Each mount retains up to 64 KiB of payload plus
a sorted index, enough for 16 blocks on this image. A missing image,
allocation failure or a full buffer retains normal ordered writeback.
A change to data invalidates that block's original image before
range writes can reach the device. The cache pins dirty entries.

After draining earlier I/O and checking writeback errors, the server
compares all bytes while selecting a new generation. A block that
matches its clean image no longer requires a write. A class with no
remaining dependencies requires no device fence. The server consumes
the comparison records before submission. A pending metadata version
has separate storage and the continuation after a data fence never
uses this optimization. The interval stays at one second. Directory
invalidation, the data-before-metadata order, and barriers for
submitted data are unchanged.

#### Four synchronous workloads

The plan runs `stream-sync`, `write-sync`, `write-sync-changed` and
`sqlite-transaction` in that order. The first two write identical
24 MiB and 4 MiB payloads after the first invocation. The third
alternates a durable zero overwrite and a durable 4 MiB transfer with
different data in each block. Both are verified. SQLite uses FULL
synchronization, an integrity check and a 50,000-row result check.
The guests run Debian 13 binaries on fresh writeback overlays with
FLUSH enabled. Linux mounts the ext2 volume through ext4. Alter/Linux
uses the ext2 service. The only component replaced between arms is
ext2. KVM uses 4 GiB, host CPU 8 or CPUs 8/10/12/14, and helper CPU 2.

Separate command-level QMP profiling covered two Alter/Linux boots and
two Linux controls per arm and CPU count. For the first 24 and 4 MiB
writes, both ext2 builds submitted 31 and 11 writes, respectively,
and two FLUSH requests each. Repeated identical 4 MiB commands had
zero drive writes in eight of twelve windows, and one 4 KiB write
with a fence in the other four. A command window can overlap a timer.

All twelve measured 4 MiB *changed* transfers went from 10 WRITE and
two FLUSH requests to five WRITE and one FLUSH. Bytes submitted were
4,222,976 and 4,198,400, respectively. The four first invocations
also showed these counts. Each preceding zero overwrite still issued
at least 4 MiB and a fence. Linux used eight or nine writes and one
FLUSH on the measured transfers. SQLite's medians were 14 → 12 writes
and five flushes in both ext2 builds, against 12 writes and four
flushes on Linux. One new SQLite window had 19 writes and seven
flushes. All observations are in
`bench/2026-12-24T00:45:05+09:00-ext2-net-metadata-commands.json`.

Separate timing runs used four independent pairs per CPU count,
both A/B and B/A orders, one warmup and three measured invocations.
All 32 boots passed. Values are medians of boot medians. Lower is
better. Counts include startup. The plan interval includes setup,
warmup, checks and final synchronization.

| vCPUs | Metric | Linux A → B | Alter/Linux A → B |
| ---: | --- | ---: | ---: |
| 1 | WRITE | 234 → 234 | 216 → 147 |
| 1 | FLUSH | 34 → 34 | 50 → 38.5 |
| 1 | Repeated 24 MiB, ms | 56.03 → 91.13 | 44.38 → 32.93 |
| 1 | Repeated 4 MiB, ms | 132.23 → 89.04 | 23.19 → 8.28 |
| 1 | Changed 4 MiB, ms | 73.96 → 206.19 | 87.11 → 37.43 |
| 1 | SQLite, ms | 72.77 → 191.07 | 113.79 → 68.33 |
| 1 | Through sync, s | 2.39 → 3.82 | 2.36 → 2.39 |
| 4 | WRITE | 231.5 → 233 | 216 → 144 |
| 4 | FLUSH | 34 → 34 | 50 → 37 |
| 4 | Repeated 24 MiB, ms | 37.83 → 153.09 | 47.84 → 34.48 |
| 4 | Repeated 4 MiB, ms | 59.57 → 198.42 | 22.58 → 9.16 |
| 4 | Changed 4 MiB, ms | 67.32 → 76.54 | 105.41 → 148.52 |
| 4 | SQLite, ms | 179.77 → 214.12 | 139.47 → 150.23 |
| 4 | Through sync, s | 2.53 → 3.66 | 3.38 → 3.79 |

In all eight pairs the repeated identical writes completed sooner
and device WRITE and FLUSH counts fell. Drive reads stayed at 265.
Changed transfers finished sooner in four pairs. There is no consistent
plan-level speedup. Linux control times rose 59.6% and 45.0%.
Cumulative FLUSH time on four vCPUs rose 23.5% on Alter/Linux and
67.3% on Linux. An 11.03 s Alter/Linux boot on one vCPU included
a single 8.74 s SQLite invocation, confirmed by the host. Cumulative
FLUSH time was 9.86 s for that boot. This does not isolate a single
command's I/O wait. Every boot and command is retained.

See `bench/2026-12-24T00:50:21+09:00-ext2-unchanged-metadata.json`
and `bench/figures/2026-12-24T00:50:21+09:00-ext2-net-metadata-costs/index.html`.

#### Independent changed-data control

The changing-file case had opposite timing changes across CPU
counts and across plan contexts. We repeated it alone with seven
measured commands after one warmup, both orders, four pairs per CPU
count. All 1,024 command events passed in 32 boots. Zero overwrite,
synchronization and checksum validation remain in the full plan.

| vCPUs | Metric | Linux A → B | Alter/Linux A → B |
| ---: | --- | ---: | ---: |
| 1 | WRITE | 147 → 147 | 165 → 90 |
| 4 | WRITE | 153.5 → 151.5 | 165 → 90 |
| 1 | FLUSH | 18 → 18 | 34 → 19 |
| 4 | FLUSH | 18 → 18 | 34 → 19 |
| 1 | Through sync, s | 2.62 → 2.90 | 1.78 → 0.71 |
| 4 | Through sync, s | 2.03 → 2.46 | 2.29 → 2.22 |

All eight pairs had fewer WRITE and FLUSH operations. The four
single-vCPU pairs also had shorter command medians, 17.19 → 14.66 ms
overall. Four-vCPU command medians changed 149.64 → 16.82, 21.91 →
17.90, 184.23 → 174.27 and 18.55 → 176.01 ms. Although three pairs
finished sooner, the median across boots rose 12.0%. Linux control
medians rose 72.4%. The improved submission counts are reproducible.
The four-vCPU timings are inconclusive. See
`bench/2026-12-24T01:18:16+09:00-ext2-unchanged-metadata-changing-writes.json`.

#### Fourteen-workload control

The first 32 boots compared the same fourteen workloads as the
preceding evaluation. Both implementations read 746 times per boot
at the median. All eight pairs sent fewer writes and flushes. All
four single-vCPU pairs finished sooner. On four vCPUs, three pairs
took longer, 17.63 → 19.48 s at the median (+10.5%), with cumulative
FLUSH time of 5.16 → 6.62 s. Linux control time rose 8.8%. The
four-vCPU OpenSSL file encryption command rose 7.2% with all four
pairs slower. See
`bench/2026-12-24T01:10:46+09:00-ext2-unchanged-metadata-mixed.json`.

We added four pairs on four vCPUs under the same configuration and
in both orders. Those four pairs alone were 3.9% faster at the median.
The table includes the original pairs at both CPU counts. It covers
all 13,056 command events across 48 boots. Smaller values are better.

| vCPUs | Metric | Linux A → B | Alter/Linux A → B | Fewer or faster pairs on Alter/Linux |
| ---: | --- | ---: | ---: | ---: |
| 1 | WRITE | 376.5 → 376 | 549 → 452.5 | 4/4 |
| 4 | WRITE | 363.5 → 368 | 575.5 → 486.5 | 8/8 |
| 1 | FLUSH | 34 → 34 | 74.5 → 60 | 4/4 |
| 4 | FLUSH | 34 → 34 | 77.5 → 65 | 8/8 |
| 1 | Through sync, s | 10.50 → 10.83 | 15.72 → 14.27 | 4/4 |
| 4 | Through sync, s | 10.27 → 10.75 | 18.22 → 18.42 | 3/8 |

The observed four-vCPU paired differences ranged from −109 to −44
WRITE requests and −15 to −6 FLUSH requests. Repeated identical
24 MiB and 4 MiB commands improved in all twelve pairs. Alter/Linux
write volume changed from 248.76 to 244.53 MiB on one vCPU and from
253.30 to 256.46 MiB on four. The four-vCPU changing-file command
rose 24.2% at the median, with four pairs faster and four slower.
The paired median difference interval spans −119.17 to +98.19 ms.
Cumulative FLUSH time changed from 5.67 to 6.09 s on four vCPUs.
These data support fewer device submissions and faster repeated
identical commands. The four-vCPU plan still has no demonstrated
end-to-end improvement. See
`bench/2026-12-24T01:21:33+09:00-ext2-net-metadata-all-mixed.json`
and `bench/figures/2026-12-24T01:21:34+09:00-ext2-net-metadata-costs/index.html`.

OpenSSL file encryption rose 3.4% on four vCPUs across all eight
mixed pairs with seven slower. We repeated encryption, decryption
and the 16-pass read hash together on four vCPUs, alternating orders.
All 16 boots passed with one warmup and seven measured invocations.
Medians rose 2.5%, 2.3% and 0.9%, respectively. The measured command
total rose 1.4% with four slower pairs. Through sync rose 1.4% with
two slower pairs and Linux control time rose 28.9%. The small
encryption increase remains a concern on four vCPUs. The single-vCPU
mixed result was 5.2% faster. The aggregate mixed and file timings
do not show a large repeatable regression. Report the overhead
alongside the reduction in requests. See
`bench/2026-12-24T01:24:57+09:00-ext2-net-metadata-regular-files.json`.

The evaluation with per-boot matched Linux ratios is
`bench/2026-12-24T01:24:57+09:00-ext2-net-metadata-evaluation.json`.
For the full mixed plan these ratios changed from 1.50× to 1.39×
at one vCPU and 1.90× to 1.69× at four vCPUs. The operating systems
ran in separate boots and their storage delays can differ.

#### CPU placement and clock variation

The first 12 KVM boots tested 34 syscall metrics, seven functional
checks, 24 populated forks and 68 CPU placement checks per boot.
Four-vCPU guest CPU 0 showed increases above 10% on raw clock_gettime,
newfstatat and statx. On this placement we added eight boots, BAAB
then ABBA, preserving the original ABBA. Median increases for the two
stat calls fell to 0.11% and 0.21%. The raw CLOCK_MONOTONIC call
rose 29.72 → 33.21 µs (+11.7%, five of six pairs slower). The paired
median difference interval spans −1.16 to +8.29 µs. No other syscall
median rose more than 10% in the expanded comparison. See
`bench/2026-12-24T00:48:25+09:00-ext2-net-metadata-syscall-followup.json`
and `bench/2026-12-24T00:55:25+09:00-ext2-net-metadata-boot-checks.json`.

We also ran the existing `vdso-clock.c` diagnostic from `1dc251da`
with argument `hpet`, four vCPUs on guest CPU 0, ABBA then BAAB.
A first launch omitted the argument and ran the default suite with a
missing exec target. It exited 16 without producing counter timings.
Its record is `bench/2026-12-24T00:55:42+09:00-hpet-failed-launch.json`.
All eight correctly configured boots passed placement and clock
checks for ten paths, each with 48 warmups and 1,024 measurements.

| Median of boot medians, µs | A | B |
| --- | ---: | ---: |
| Two 64-bit HPET reads | 30.892 | 26.794 |
| vDSO monotonic | 30.962 | 26.955 |
| glibc monotonic | 31.057 | 27.025 |
| Raw clock_gettime | 34.454 | 30.351 |
| Raw clock_getres with output | 2.109 | 2.109 |

The raw clock reversed direction. Its correlation with the two
counter loads across boots was 0.9998. This demonstrates sensitivity
to virtual device latency. The cause of the original clock increase
is unresolved. Keep the syscall and HPET populations separate.
See `bench/2026-12-24T01:05:47+09:00-ext2-net-metadata-hpet.json`.

#### Reproduction

Start from a prepared `fa111e80` release bundle with its matching
submodules. The comparison keeps the loadable image and exported
symbols intact when stripping local symbols to fit the archive.
The local launcher allowed 120 seconds to greet QMP while paused.
Normal command timeouts applied once running.

```bash
base=$(git rev-parse fa111e80)
sync_cases=(stream-sync write-sync write-sync-changed sqlite-transaction)
mixed=(stream-sync write-sync zstd-decompress openssl-encrypt openssl-decrypt
       tar-create tar-extract git-clone tar-shards read-hash read-hash-16
       copy-4k sqlite-transaction write-sync-changed)
args=(--base "out/macro/periodic-builds/$base" --build-ext2
      --before "$base" --after b1738648 --wait-lock --timeout 210
      --label "ext2 restored metadata")
for cases in sync_cases mixed; do
    declare -n items="$cases"
    plans=(--plan kvm 1 2 3 1 "${items[@]}" --plan kvm 4 2 3 1 "${items[@]}")
    taskset -c 0,4,6 python3 -B tests/macro/contrast.py "${args[@]}" "${plans[@]}"
    taskset -c 0,4,6 python3 -B tests/macro/contrast.py "${args[@]}" "${plans[@]}" --reverse
done
```

Repeat the four-vCPU mixed plan once in each order. For separate
command profiling use the synchronous plan with `--blocks-only`.
For the changing-file control use `--plan kvm 1 2 7 1 write-sync-changed`
and the corresponding four-vCPU plan in both orders. For the other
control use `--plan kvm 4 2 7 1 openssl-encrypt openssl-decrypt read-hash-16`.

### Verifying the UnderTheDesk path

All timing runs start Debian through Negoto in UnderTheDesk mode. The
session selector, receiver code in the Alter/Linux ELF, fast syscall
context supplied by A9N and local syscall completions describe four
different observations. A program can run entirely in UnderTheDesk
mode and still issue thousands of calls to the supervisor.

The macro image builder records the size, SHA-256 and offset of the
freestanding receiver found in each server. Image preparation reads
the session list back from ext2 and verifies the receiver at that
offset in the final server. The JSON records this evidence under
`metadata.utd`. Archived release bundles can lack receiver metadata.
The absence of this field means the older build did not record a
reference for the binary check. Build a fresh diagnostic or provide
`--alter-only` when the cached profile predates the receiver check.

In earlier diagnostic builds, both the legacy syscall profiler and the
scoped ledger suppressed receiver installation to observe all dispatches.
The macro profiling scripts now request local dispatch. The supervisor
can only time calls that reach it. Never infer a reduction in application
work from the disappearance of supervisor entries. Use uninstrumented
release builds for timing and compare the same profile versions for
attribution.

For a diagnostic control, use a fresh build and the same host CPU
affinities as in the timing runs. The command below runs Perl and
Make on both systems. Repeat with one vCPU. Use the TSC frequency
reported by QMP on this host when selecting a calibrated clock.

```sh
python3 -B tests/macro/run.py --prepare HEAD --alter-only HEAD --phase profile \
  --scope --scope-tsc-hz 3194099000 --accel kvm --vcpus 4 --boots 2 \
  --iterations 1 --warmup 1 --timeout 260 --workloads utd-probe build-j1 build-j4-pipe
```

The control uses Debian Perl to call getpid 4,096 times and checks every
return against its own PID. It is excluded from the default suite.
Use `profiles.intervals` to read the following fields under
`attribution`.

* `utd_routes` counts supervisor entries by context type, successful
  private and shared receiver installations, and declined attempts.
  The instrumentation reads the context before dispatch. Its boundary
  includes the stopping request. A missing observation is distinct
  from a measured zero.
* `peer` records the number of eligible samples, maximum admission
  depth and reported local responses on normal handback. Depth
  comes from the existing per-task routing state. An unrelated
  operation breaks a run of eligible responses. The receiver increments
  its private register on local syscall replies. It reports its lifetime
  total when it hands control back. A forced detach can omit this count,
  and the receiver lifetime can cross the scope boundary. Local memory
  continuations do not increment this register.
* `placements` records Alpha's replies to requests for temporary
  co-location and restoration. A placement reply is separate from a
  receiver installation and does not measure an interprocessor interrupt.

For interrupt diagnostics, KVM IRQ injection counts include timer and
device interrupts. An A9N reschedule sent for a remote runnable task
and a TLB invalidation sent to a remote address space owner have
different triggers. The host TLB flush field cannot distinguish them.
The fixed CPU control removes potential parallelism and is excluded
from reported application speedups.

#### Coverage on the December 24 build

The launch and diagnostic checks used the Debian bundle from main
`ee149fe5`. The observer at `acfd599a` used the same 3,112 receiver
bytes as the release server. Each system booted twice per CPU count.
The observer ran one warmup and one measured command per boot. Host
CPU 8 ran the one-vCPU guest, with CPUs 10, 12 and 14 added for SMP.
The observed TSC frequency was 3,194,099,000 Hz.

| Workload | vCPUs | Supervisor dispatches | Eligible samples | Maximum depth | Local replies at handback |
| --- | ---: | ---: | ---: | ---: | ---: |
| Perl control | 1 and 4 | 191 | 29 | 8 | 4,089 |
| Serial Make | 1 and 4 | 7,440–7,441 | 47 | 5 | 0 |
| Make with pipes | 4 | 7,488–7,496 | 145–148 | 5 | 0 |

Every observed Linux supervisor entry used the fast UnderTheDesk
context. Each Perl invocation had eight getpid entries in the
supervisor ledger, one installation and one handback. The command
also includes Perl startup. The getpid counts therefore include work
outside the explicit loop. The loader and Make commands generated
many calls whose answers depend on live process, filesystem or VM
state. On both four-vCPU serial trials, 924 of 1,193 readlink calls
came from cc1 and 988 of 1,116 lseek calls came from ld.bfd. Neither
operation has a local responder in this revision. Lowering the
eight-response threshold alone would still leave these calls with
the supervisor.

The timing comparison uses release binaries without syscall
instrumentation. Two independent boots of each OS ran three measured
commands after one warmup. Values are medians of boot medians, in ms.
Lower is better.

| Workload | Linux 1 vCPU | Alter/Linux 1 vCPU | Linux 4 vCPUs | Alter/Linux 4 vCPUs |
| --- | ---: | ---: | ---: | ---: |
| Serial Make | 154.67 | 329.66 | 170.93 | 569.61 |
| Make with pipes | 157.03 | 335.35 | 74.81 | 510.18 |
| Shell launches | 41.57 | 111.57 | 56.62 | 203.04 |
| Command substitutions | 50.91 | 204.04 | 65.91 | 214.13 |
| HTTP download | 27.22 | 76.08 | 25.96 | 269.82 |

A separate four-vCPU KVM diagnostic with the release servers compared
the normal policy with `@placement 4 0`. Injected interrupts fell from
5,588 to 524 during parallel Make and from 6,584 to 581 during serial
Make. Command substitutions changed from 318 to 340 and HTTP download
from 4,118 to 4,083. QMP samples surround the host's receipt of the
command boundaries. These counts include asynchronous activity.
The placement experiment cannot attribute a specific number of cycles
to the interprocessor path.

See `bench/2026-12-24T02:22:53+09:00-utd-dispatch.json` and the
corresponding directory under `bench/figures`. The index links the
release measurements, counter controls, entry observations, firmware
and server metadata and the separate microbenchmark checks. The
earlier supervisor-only profiles at 01:43, 01:46 and 01:49 are
retained separately and excluded from the application timings.

#### Serial loader placement experiment with local dispatch enabled

The baseline and candidate observers were `966517b9` and `5c7cee19`.
An unmodified release kernel and Alpha ran in every trial. After a
vfork child replaces its image, Alter can request a temporary CPU
assignment while the parent is waiting. On main the assignment ends
after at most 32 loader responses. The trial extended the ceiling to
128 with the same guard conditions. The initial estimate was 10 to
25 ms saved per serial build by avoiding repeated transfers. The
8-response sampling rule for installing a local receiver did not change.

In the serial build, the median number of accepted placements and
returns combined fell from 294.5 to 219. Early returns at read and
pread64 fell from 19 to zero. Parallel builds changed from 330 to
281.5 requests. The shell loop had 63 accepted placements and 63
returns in each arm. All entries observed on these three workloads
used the fast UnderTheDesk context. These counters cannot establish
a change in the number of IPIs.

Compare the release revisions `ee149fe5` and `18f91eb2` with
`tests/macro/contrast.py` using the same base disk. Use the following
workloads in order.

```text
build-j1 build-j4-pipe shell-exec shell-substitution pipeline unpack-build-j1 unpack-build-j4-pipe
```

Run two fresh boots per OS per arm, one warmup and three timed commands
per boot. On four vCPUs alternate the two implementations in ABBA and
then BAAB order. On one vCPU use BAAB. Match boots by order within
each comparison. All 48 boots completed and passed command validation.
The following table reports the median percentage change within
matched pairs, with negative values indicating a shorter duration.

| Workload | 1 vCPU, four pairs | 4 vCPUs, first four | 4 vCPUs, last four | 4 vCPUs, all eight | Faster pairs on SMP |
| --- | ---: | ---: | ---: | ---: | ---: |
| Serial Make | −1.1% | −13.4% | −2.5% | −8.0% | 5 |
| Make with pipes | −1.7% | −9.2% | +6.3% | −0.5% | 4 |
| Shell launches | −1.8% | −4.7% | +7.8% | +1.8% | 3 |
| Command substitutions | −2.3% | −0.7% | +2.0% | +0.7% | 4 |
| Pipeline | −2.3% | −0.2% | +2.4% | +1.3% | 3 |
| Unpack and serial Make | +3.1% | −12.5% | −1.3% | −5.2% | 5 |
| Unpack and Make with pipes | −2.8% | −7.3% | +4.4% | −1.1% | 4 |

The conservative sign interval at 95% coverage for the serial build
spans −21.6% to +26.2%. Every four-vCPU interval includes zero.
The one-vCPU comparisons also vary, even though the loader placement
rule is disabled there. Some first measured builds on both systems were
unusually slow. All observations are retained. The result does not
support increasing the limit. Keep 32 replies on main.

The separate 12-boot microbenchmark compared one vCPU and four vCPUs
on CPU 0 and the SMP guest on CPU 1. No median increased by more
than 10% over the two boots per arm for each configuration. Every boot
completed all 34 measurement rows, 68 CPU placement checks, 24 populated
fork trials and seven functional probes. A clean full build of the
observer revision also passed 16 boot checks across release and
diagnostic modes. Replaying a copy without the required UnderTheDesk
evidence failed validation.

The local index is `bench/2026-12-24T02:40:34+09:00-macro-utd-evaluation.json`.
Use its `sjpair` reference for the observations in acquisition order
within each CPU count. The earlier file at 02:40:13 grouped records
by arm order. The matched pairs are identical, but its sequence does
not represent the two chronological replications.

### Placing a synchronous network driver

The x86-64 virtio-net driver advertises batch receive. The network
service still issues a synchronous request to collect a batch. Sending
a frame, including a TCP acknowledgment, can require a synchronous
call in the reverse direction of the packet flow. The driver's interrupt
route follows its process affinity. Keeping those two services together
removes a remote scheduling dependency on the packet path. It does
not change Linux process placement or assign memory ownership to a
different service.

In the embedded boot list, virtio-net selects placement class 22,
the preference used by network-service. Its scheduling priority stays
at 23. The class consumes the ordinary round-robin slot. Other
drivers keep their own preferences and explicit affinity still wins.
An unavailable preferred CPU leaves the ordinary choice in place.
The Intel NIC already supports asynchronous packet rings and retains
its independent placement. The policy is static. Multi-client traffic
or sustained CPU saturation may favor a dedicated network CPU.

#### Isolating the source of the delay

The diagnostic uses curl, a 4 MiB in-memory HTTP origin on host CPU 6
and a file on the guest filesystem. The VM has four vCPUs on host
CPUs 8, 10, 12 and 14. The QEMU helper runs on CPU 2. Virtual CPU
numbers in the table refer to the guest. Each row covers two fresh
boots per OS and three measurements per boot after a warmup. Values
are medians of boot medians. QMP counter reads can overlap the next
operation. The runtime column sums per-vCPU host thread medians and
includes concurrent work. Only the last two rows use an experimental
provider of the existing asynchronous transport.

| Driver / network service CPU | Transport | Transfer (ms) | vCPU runtime (ms) | IRQ injections |
| --- | --- | ---: | ---: | ---: |
| 2 / 0, automatic | Synchronous | 348.56 | 705.7 | 4,157 |
| 2 / 0, explicit preference | Synchronous | 296.86 | 588.5 | 4,081.5 |
| 3 / 0 | Synchronous | 365.44 | 722.6 | 4,186.5 |
| 2 / 2 | Synchronous | 95.13 | 170.0 | 425.5 |
| 3 / 3 | Synchronous | 92.03 | 168.2 | 421.5 |
| 0 / 0 | Synchronous | 87.48 | 96.8 | 257.5 |
| 2 / 0 | Asynchronous | 92.34 | 172.8 | 750 |
| 0 / 0 | Asynchronous | 88.62 | 100.1 | 257.5 |

Moving the driver alone moved most of the second busy vCPU's work
with it. Moving the pair together was also effective. The lowest
total CPU demand in this test came from sharing the network service
preference with the driver on the processor used by the compatibility
services. KVM IRQ injection totals include timers, devices and IPIs.
Neither the number of guest reschedule IPIs nor guest TLB shootdowns
can be recovered from this table.

The independent prototype uses one bounded SPSC ring per direction
with release publication and acquire consumption. The driver owns
all DMA buffers. It submits a prefix, kicks the NIC once per batch
and leaves any suffix queued. If TX has no free chains it enables
completion interrupts and rechecks the used index before sleeping.
The network service and driver still wake each other when data or
space becomes available. This can help when services must run apart.
It gave no clear gain on the preferred shared CPU. Keep the trial
separate pending tests of sustained concurrent TX and RX, link
changes and failure recovery.

#### Release comparison

The controlled comparison uses the release from `ee149fe5` and
the boot directives from `e377a249`. Only the embedded boot-list
member changes. A comment absorbs the length difference. Kernel,
driver, network service, receiver and all other executable bytes
match. The test checks Negoto's UtD mode and the embedded receiver.
It omits per-command profiling. Each run reverses the guest order
on the second pair of fresh boots. The four-vCPU comparison uses
AB, BA, BA, AB and the one-vCPU comparison uses BA, AB. Each boot
has three timed trials after warmup with a new output file, HTTP
200, length and digest checks. Linux and Alter/Linux process the
same object on every invocation. The origin used about 1.5 to 1.6 ms
of CPU per transfer in the four-vCPU comparison.

| vCPUs | Linux before / after (ms) | Alter/Linux before / after (ms) | Time relative to Linux before / after |
| ---: | ---: | ---: | ---: |
| 1 | 28.78 / 27.14 | 79.80 / 86.19 | 2.77 / 3.18 |
| 4 | 27.28 / 27.37 | 329.30 / 84.97 | 12.07 / 3.10 |

On four vCPUs all eight matched boot comparisons improved. The
median paired decrease was 73.6%. Its conservative sign interval
with at least 95% nominal coverage spans 68.3% to 82.0%. The host
receipt interval fell from 330.05 to 85.57 ms. The whole eleven-case
plan through final sync went from 23.18 to 20.85 seconds. Other
cases also varied on Linux. Do not attribute those changes to
network placement.

On one vCPU both policies use CPU 0. The 8.0% increase in the broad
plan warrants caution. In a separate four-pair run with HTTP and a
read-only hash, the increase was 4.1% while Linux also got slower.
The full one-vCPU plan through sync changed by −0.6%. We claim a
transfer improvement only on four vCPUs.

SQLite with FULL synchronization initially looked slower in the
first four pairs. The direction reversed over all eight pairs.
The separate four-vCPU, SQLite-only ABBA profile recorded medians
of five flushes and twelve writes per transaction in both arms.
Across 16 observations per arm, total device flush time correlated
with command duration (r = 0.97 and 1.00). Linux showed similar
variation. These intervals can overlap. We retain every observation
and make no claim of a change in database throughput.

For an independent integrated comparison, build each revision from
a clean checkout with the same prepared Debian inputs and use the
following command with the corresponding phase. Repeat in both
orders with one and four vCPUs. Independent builds can differ in
link layout. The controlled comparison above holds that layout fixed.

```sh
python3 -B tests/macro/run.py --prepare HEAD --phase baseline --accel kvm \
    --vcpus 4 --boots 2 --warmup 1 --iterations 3 \
    --workloads http-download read-hash build-j1 build-j4-pipe unpack-build-j4-pipe \
    shell-exec git-clone tar-shards sqlite-transaction zstd-decompress copy-4k
```

Timing, the single-vCPU repetition and placement diagnostics are
indexed locally by the December 24 files under `bench/`.

- `2026-12-24T03:26:25+09:00-macro-network-paired.json`
- `2026-12-24T03:27:58+09:00-network-single-control.json`
- `2026-12-24T03:28:37+09:00-macro-network-diagnostics.json`

The combined release and observer revision `0927327e` passed the
eleven-case plan on both CPU counts. Four-vCPU HTTP time was 74.03 ms
on the guest and 74.42 ms on the host. The separate diagnostic
recorded 4,089 local replies out of the 4,096-call getpid probe on
each of four Alter/Linux boots. Curl entered through UnderTheDesk
but reached at most three consecutive eligible calls. Its receiver
was never installed. This distinguishes driver locality from changes
in the number of locally completed Linux syscalls.

The microbenchmark covered one vCPU on CPU 0 and four vCPUs on
CPUs 0 and 1, with two fresh boots per policy per configuration.
Only the raw monotonic clock on one vCPU showed an increase above
10% (33.88 to 37.89 µs). The follow-up on that CPU in BAAB ABBA
order measured 31.12 and 29.76 µs. Retain both results. Each of
the 20 boots passed 34 measurement rows, 68 placement checks,
24 populated forks and seven functional probes. The validation index
is `bench/2026-12-24T04:13:11+09:00-network-placement.json`.

### Keeping mixed file operations together

On main `e941184a`, a diagnostic parallel Make command took 345.76 ms
on one vCPU and 520.10 ms on four. The time from replying to a fault
to receiving the next event rose from 130.02 to 279.50 ms. In contrast,
the interval for replacing a shareable executable in Alpha measured
44.54 and 43.95 ms. Each number is a median of two fresh boots after
one warmup. Reply intervals include guest execution, scheduling and
other intervening work. An inclusive interval inside a syscall can
overlap its parent. Comparing the two CPU counts motivated the
experiment. These intervals do not isolate IPC latency.

All 7,483 supervisor dispatches in each four-vCPU parallel build
used the fast UnderTheDesk context. The longest sequence eligible
for the in-process receiver had five replies. Admission requires
eight. The control Perl invocation with 4,096 getpid calls reported
4,089 local replies at handback on every boot. A temporary placement
beside the supervisor can help operations that still need access
to a live file cursor. It conveys no authority to the receiver.

The temporary placement policy follows repeated synchronous completions.
A short write used to reset the count or end an active placement.
After a reset, a run shorter than eight eligible replies could stay
on a different CPU even if it kept returning to the supervisor.
The diagnostic build at `4c76fcc0` recorded the task, syscall,
incoming and outgoing placement states and a coarse return bucket.
It buffered these records in memory and emitted them after timing.
The analysis reconciled each stream with the independent syscall
ledger. Both boots identified a successful write of at most one page
as the last reset before 268 of the 320 seeks without an active hint.

`967e9c37` counts a successful write or pwrite64 of 1 to 4,096 bytes
on a POSIX file just like a short read. It uses the completed byte
count. Zero, errors, larger completions and operations that park
do not qualify for this rule. Pipe and socket handling is separate.
The existing sampling threshold, gap limit, placement permissions,
receiver, data path, durability and file offset rules are unchanged.
The rule applies only when SMP file placement is enabled.

#### Observer comparison

Both servers used the same diagnostic changes. The second observer
was `77069b94`. Each boot ran one warmup and one measured parallel
build. The count columns show both boots. The time columns give the
median cumulative interval in ms from a reply to the next syscall
fault when the caller stayed the same.

| Syscall | Active at reply before | Active at reply after | Interval before | Interval after |
| --- | ---: | ---: | ---: | ---: |
| lseek | 796, 796 | 1,064, 1,064 | 28.48 | 11.93 |
| read | 406, 405 | 516, 515 | 14.52 | 8.54 |
| write | 0, 0 | 132, 132 | 7.01 | 0.40 |

Both builds issued 1,116 seeks and 604 reads per command. Neither
post-change boot had a seek or read interruption attributed to the
short writes. Accepted placement and return requests combined were
326 and 332 before, 326 and 330 after. These replies describe the
requested state and can be idempotent. They do not measure processor
migrations.

In a separate ABBA run, QMP observed the uninstrumented servers
using `0d516365` for the host counter reader. Each arm had four fresh
boots per OS and three measurements per boot after warmup. The counts
below sum over all vCPUs before taking medians of boot medians.

| Command | IRQ injections before / after | VM exits before / after | Total vCPU runtime before / after (ms) |
| --- | ---: | ---: | ---: |
| Parallel Make | 5,559 / 4,584 | 29,536 / 24,692 | 1,063.4 / 956.9 |
| Serial Make | 6,349 / 5,203 | 32,999.5 / 27,224 | 1,011.5 / 897.7 |
| Shell launches | 1,911.5 / 1,916 | 12,434 / 12,583.5 | 343.8 / 344.4 |

The QMP intervals are approximate and can include adjacent work.
KVM counts timer and device interrupts as well as IPIs. Neither
rescheduling IPIs nor guest TLB shootdowns are individually observable
here. The shell control had similar counts across arms. Do not
attribute every time difference to a reduction in remote wakes.

#### Controlled release comparison

Use the same prepared Debian disk and compare Alter/Linux binaries
built by the same script at `e941184a` and `967e9c37`. The 3,112-byte
receiver matches by digest. Verify that the only changed service
is Alter/Linux. Independent links can change code layout as well as
the placement decision. Repeat the following plan with one vCPU.
Run both orders twice per vCPU count. Pair by boot position within
each comparison.

```sh
python3 -B tests/macro/contrast.py --base "$BASE" --before e941184a --after 967e9c37 \
  --timeout 210 --label 'Placement during mixed POSIX operations' --wait-lock \
  --plan kvm 4 2 3 1 build-j4-pipe build-j1 shell-exec unpack-build-j4-pipe copy-4k read-hash-16
```

Here `BASE` is a prepared disk directory for `e941184a`. Pass
`--reverse` for candidate first. Each arm booted twice per OS per
comparison on host CPUs 8, 10, 12 and 14, or CPU 8 alone. The helper
ran on CPU 2. Each boot ran three commands per case after one warmup.
The harness verified exit status and outputs, including the generated
program. Each boot used a fresh overlay. The table reports medians
of eight boot medians per arm and OS, in ms. Lower is better.
The paired change is the median of within-pair percentage changes.
All samples remain in the raw documents, including a 3.26 s Linux
serial build. No profile enters this comparison.

| Command | vCPUs | Linux before / after | Alter/Linux before / after | Paired change | Faster pairs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Parallel Make | 4 | 81.41 / 78.15 | 549.01 / 456.36 | -17.2% | 8 / 8 |
| Serial Make | 4 | 170.73 / 167.54 | 614.64 / 505.01 | -17.6% | 7 / 8 |
| Shell launches | 4 | 59.03 / 57.24 | 222.16 / 192.13 | -12.1% | 7 / 8 |
| Unpack and parallel Make | 4 | 79.15 / 80.41 | 566.52 / 479.67 | -13.7% | 8 / 8 |
| File copy | 4 | 6.00 / 5.90 | 19.48 / 19.09 | -1.4% | 4 / 8 |
| Read and hash | 4 | 53.36 / 51.98 | 69.73 / 67.89 | -2.0% | 7 / 8 |
| Plan through sync | 4 | 2,275.65 / 2,347.62 | 9,130.42 / 8,089.24 | -11.0% | 7 / 8 |
| Parallel Make | 1 | 158.86 / 161.64 | 337.92 / 335.04 | +1.4% | 3 / 8 |
| Serial Make | 1 | 159.46 / 163.17 | 332.52 / 320.68 | -3.7% | 5 / 8 |
| Shell launches | 1 | 47.00 / 49.97 | 116.90 / 115.95 | -1.4% | 5 / 8 |
| Unpack and parallel Make | 1 | 162.88 / 165.01 | 362.07 / 356.89 | -3.2% | 5 / 8 |
| File copy | 1 | 5.77 / 5.85 | 18.67 / 18.48 | -0.7% | 6 / 8 |
| Read and hash | 1 | 51.71 / 51.52 | 68.35 / 67.34 | -1.4% | 5 / 8 |
| Plan through sync | 1 | 2,748.22 / 2,920.96 | 5,981.47 / 5,972.64 | +0.5% | 4 / 8 |

On four vCPUs the time for parallel Make relative to Linux changed
from 6.74 to 5.84. The conservative sign interval for the paired
median change at 95% confidence spans -26.2% to -2.2% under
the independent pairs assumption. Timings through sync include
setup, output checks and warmups. The shell control and the separate
KVM run show why the measured time difference alone is insufficient
to quantify the cost of IPIs.

On one vCPU all four initial parallel build comparisons got slower.
The median paired change was +2.9%. Repeating with the order
reversed gave -8.0%. All eight pairs appear in the table. The
single CPU bypasses the placement predicate in both versions.

The microbenchmark used the same Alter/Linux binaries as the
controlled comparison, with priority and CPU pinned for the probe.
A further eight boots repeated the four-vCPU CPU 1 check because the
first two pairs showed a 13.5% increase for raw clock_gettime.
The additional four pairs measured 36.85 and 30.24 µs
(-18.0%). All 20 boots passed the 34 measurement
rows, 68 placement checks and seven functional probes, including
24 fork and CoW trials with populated memory.

The local indexes below refer to separate diagnostic, release and
regression runs. Each source command is preserved with its timestamps,
binary hashes and input manifest under `bench/`.

- `2026-12-24T04:34:35+09:00-macro-utd-placement-analysis.json`
- `2026-12-24T04:47:32+09:00-macro-utd-file-profile.json`
- `2026-12-24T04:59:03+09:00-macro-utd-file-kvm.json`
- `2026-12-24T05:19:58+09:00-macro-utd-file-paired.json`
- `2026-12-24T05:05:52+09:00-utd-file-traffic-syscall-regression.json`
- `2026-12-24T05:17:45+09:00-utd-file-traffic-cpu1-clock.json`

## Deferred snapshot faults on the supervisor CPU

The uninstrumented service comparison uses Nanami `ee8dfc11` and
`2be91729`. The latter negotiates version 4 of the optional user-space VM
worker endpoint. Both arms use the same kernel, firmware, disk donor,
Debian payload, embedded UtD receiver and QEMU CPU pins. The receiver is
3,112 bytes in both builds. Its location in the outer executable moves
by 48 bytes. Check its bytes at the offset recorded for each arm.

### Where the cross-core call occurred

The first four CPU 1 boots logged ten non-overlapping intervals in Alter
for each small fork. In the control the median child creation interval
was 193.38 µs and task installation took 48.44 µs. The last timestamp is
before the parent returns. The cost of running the child is outside all
ten intervals. A separate build recorded logical calls on the worker and
primary supervisor ports. In the first CPU 1 boot all 112 fork creation
requests reached the worker, but snapshot population went to the primary.
The faulting thread needs the deferred page populated before it can
resume. The trace does not identify the faulting instruction.

Before this change the supervisor requested the missing PTE from CPU 0
even with a bound local worker. The guest cannot resume at that address
until Alpha verifies the current backing, permissions and frame references
and publishes the PTE. Putting that operation in a remote queue would still
require a completion before resuming the guest. Instead the local Alpha
handles the original four-word and five-word requests, including the
optional VMA bounds. The authenticated supervisor and sealed task checks,
grant reconciliation, manager lock and per-worker scratch space are shared
with the existing lifecycle operations. The same handler runs on both
routes. Failure to bind leaves the primary route available. Only a
pre-dispatch decline with both details zero allows retry. Neither a service
error nor an ambiguous IPC result permits replay. The one-time zero-PID
feature check stays on the primary. No change to the in-address-space
receiver or A9N is needed.

Each diagnostic boot selected 64 exit intervals following the 48 warmups,
using the child IDs reported by the unique parent with 112 complete fork
records. Each of those 64 intervals contained exactly one snapshot
operation. The exit identifies the reporting boundary. It does not
establish ownership of every other request within the interval.

| Supervisor CPU | Protocol | Boots | Snapshot operations on primary | On local worker | Median per boot, µs |
| --- | --- | ---: | ---: | ---: | --- |
| 1 | v3 | 3 | 192 | 0 | 173.43, 186.34, 171.75 |
| 1 | v4 | 2 | 0 | 128 | 14.56, 14.01 |
| 0 | v3 | 1 | 64 | 0 | 14.23 |
| 0 | v4 | 1 | 64 | 0 | 14.25 |

The primary is local on CPU 0. Over the full reported period including
startup, warmup and other probes, both v4 CPU 1 boots had 168 snapshot
calls handled by the worker, one probe and one retry on the primary.
The trial with v3 also showed a fork creation decline in one boot.
These are user-space port decisions. There is no direct count of
rescheduling IPIs or TLB shootdowns. Serial output affects subsequent
operations. Only use uninstrumented runs for the end-to-end comparison.

Diagnostic sources, scripts, KVM frequencies and raw results are indexed
by `bench/2026-12-24T08:35:18+09:00-utd-snapshot-routing.json`. The
phase records are in
`bench/2026-12-24T08:06:59+09:00-utd-cpu1-fork-phases.json`.
The earlier control also varied stack protection in Alpha. The version 4
comparison uses the original stack code in both arms.

### CPU 1 clock control

Eight boots compared a volatile pair of virtual HPET counter reads with
the guest vDSO and raw monotonic clock syscall. Within each boot the order
rotated over 1,024 samples after 48 warmups. Across boot medians the
correlations with the HPET pair were 0.9999 for the vDSO and 0.9991 for
the raw syscall. The minimum timer bracket was about 0.05 µs. CPUID
reported neither an invariant TSC nor a rate in leaves 0x15, 0x16 or
0x40000010. A KVM frequency available to the host benchmark does not
provide a production time source to the guest. This experiment retained
the guest's counter coherence checks. See
`bench/2026-12-24T08:04:41+09:00-utd-cpu1-clock-source.json`.

### Repeating a paired supervisor protocol experiment

Use a clean checkout with the submodules corresponding to the disk
donor. Set `BASE` to the absolute directory of the prepared `ee8dfc11`
image and input bundle. The following two plans reverse the launch order.
Run again with CPU 0 for the primary and with one vCPU for the single-core
control. Keep those configurations separate.

```sh
python3 -B tests/macro/contrast.py --base "$BASE" \
    --before ee8dfc11 --after 2be91729 --vm-worker --supervisor-cpu 1 \
    --wait-lock --timeout 240 --label 'Local snapshot population' \
    --plan kvm 4 2 3 1 build-j4-pipe shell-exec build-j1 shell-substitution pipeline unpack-build-j4-pipe \
    --plan kvm 4 2 3 1 build-j4-pipe shell-exec build-j1 shell-substitution pipeline unpack-build-j4-pipe
```

The command checks the donor, both Alpha copies, the Alter/Linux server
and the embedded receiver. The two versions bind their matching VM worker
protocols. Only the class 21 preference changes between placement
experiments. This includes ext2 in addition to the supervisor. It does
not isolate the cost of moving either component alone. The ordinary `@fork-local 4` rule lets a new fork start by
its supervisor and permits workers to spread to other CPUs. The raw
latency study instead pins priorities 4 and 21 and verifies the guest
APIC ID on both sides of each row. The two studies answer different
questions. Keep the results of the normal deployment separate from the
CPU 1 study.

### Placement and asynchronous work

An UtD receiver answers eligible faults in the guest address space. For
a request that still needs the supervisor, the relevant Alpha endpoint
is the one on the supervisor's CPU. The receiver and the supervisor can
be on different CPUs. The existing service owner and task affinity
checks decide whether the supervisor can bind. CPU 0 already has the
primary. An AP can use its local worker after version negotiation.
This preserves each Alpha address space and its private scratch windows.

Keep the supervisor and the short synchronous setup work together.
The initial fork preference is temporary. Once a worker has independent
work, its assigned CPU remains available. Moving all class 21 tasks
to CPU 1 also moves the ext2 server away from the primary. Evaluate
that placement separately and keep the default preference on CPU 0.
A class preference does not establish the execution CPU of every task.

| Work | Earliest safe completion | How to avoid waiting on another CPU |
| --- | --- | --- |
| Eligible local syscall | The UtD receiver has validated its cached state | Reply in the guest address space |
| Snapshot fault | The PTE and its backing agree, or the fault has failed | Use the nearest authorized supervisor endpoint and keep the guest stopped until the result |
| File data needed for a future mapping | The bytes have arrived and the mapping still belongs to the waiting task | Queue the read on the existing source reader, retain the file and recheck the task before resuming |
| Virtual address reuse | The old translation is invalidated and ownership is settled | Wait for the invalidation, retain references to any deferred frame aliases |
| Retirement of unused aliases | The last owner has released the corresponding capability | Batch deferred reclamation under slot pressure or during process teardown |

A posted fault request would still need a completion before the guest
could retry the instruction. A posted unmap without a reuse barrier
could race a new mapping at the same address. For either case, first
remove the cross-core call where possible. An asynchronous queue is
useful when other tasks can progress while the request is outstanding.
For a new queue, measure waiting time through completion, queue depth,
fallback under pressure, and the number of notifications. A notification
for every message could preserve the original cross-core wakeup cost.

### Release measurements with the supervisor on an AP

The CPU 1 runs used four AB or BA comparisons with two independent
boots per system and arm in each comparison. Each boot discarded one
warmup and timed three commands. Pair boot positions within each
comparison. The time columns are medians of boot medians in ms. The
change column is the median of the eight paired percentage changes.
Linux was booted for each arm. The Linux column shows the reference
for the candidate arm.

| Workload | v3 | v4 | Linux | Paired change | Faster pairs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Shell command substitution | 479.23 | 272.29 | 66.57 | −43.4% | 8/8 |
| Shell exec | 402.55 | 351.64 | 58.67 | −15.6% | 5/8 |
| Pipeline | 152.73 | 139.73 | 12.97 | −13.8% | 5/8 |
| Serial build | 785.87 | 702.50 | 165.38 | −10.2% | 6/8 |
| Parallel build with pipes | 712.48 | 653.37 | 74.98 | −6.9% | 5/8 |
| Unpack and parallel build | 756.99 | 685.94 | 80.91 | −10.4% | 6/8 |

For command substitution the signed median interval at 95% confidence
was −50.5% to −34.4%, assuming independent pairs. Its ratio to Linux fell
from 7.32 to 4.09. The other five intervals include zero. Pressure
on the host during the early runs and long outliers, including a 3.29 s
parallel build, remain in the data. The two guest clocks and the host
timer are available in the JSON. Warmups, validation and final sync are
also included in a separate per-boot elapsed time.

The default class 21 preference stays on CPU 0. Four pairs per
configuration gave these controls with the same service hashes.

| vCPUs | Workload | v3 ms | v4 ms | Paired change |
| --- | --- | ---: | ---: | ---: |
| 1 | Command substitution | 204.21 | 211.62 | +4.8% |
| 1 | Parallel build with pipes | 342.11 | 342.52 | −0.6% |
| 1 | Unpack and parallel build | 350.21 | 354.19 | +1.2% |
| 4 | Command substitution | 207.13 | 214.01 | +3.4% |
| 4 | Parallel build with pipes | 514.31 | 496.80 | −1.3% |
| 4 | Unpack and parallel build | 499.67 | 520.76 | +2.9% |

No general improvement was established for CPU 0. One four-vCPU v4
boot took 20.68 s through final sync. The other three took 8.22 to
11.05 s, with two of the four pairs slower than v3. Do not extrapolate
the benefit on CPU 1 to the default placement.

An independent build of both arms ran the eight additional checks on
CPU 1. In the first four pairs, git clone and zstd compression were
slower by 13.3% and 14.1% on the paired measure. With the exact same
executables in reverse order and a shorter command plan, the paired
medians were −2.8% and −9.4%. Command substitution improved in all four
additional pairs. These two plans are separate comparisons. The first
series still warrants monitoring, particularly for I/O tails.

The post-change diagnostic counted 2,057 snapshot operations on the
local worker in each CPU 1 substitution run. In the two parallel builds
628 initialized maps and 411 changes to mapping protections still used
the primary in each run. Git clone sent 2,810 scalar releases to the
primary in each run. The two release totals were 198.7 and 284.0 ms.
The Perl probe reported 4,089 UtD receiver replies on both CPUs. The
builds used the fast UtD supervisor context and did not install a local
receiver. Scope records cover all tasks in the measured interval.

The following local indexes include source and binary hashes or refer
to the raw records under `bench/`.

- `2026-12-24T10:49:16+09:00-macro-utd-snapshot-snmac.json`
- `2026-12-24T10:14:41+09:00-macro-utd-snapshot-guards.json`
- `2026-12-24T10:47:42+09:00-macro-utd-snapshot-snrepeat.json`
- `2026-12-24T10:41:04+09:00-macro-utd-scope-alpha-endpoints.json`
- `2026-12-24T09:33:43+09:00-utd-host-pressure.json`

### Syscall controls for the same protocol change

The regular 31 operations ran alongside three VM controls and the
optional fork-and-wait row. All 20 Alter/Linux boots passed 70 APIC
checks each and the seven functional probes. The separate populated
fork probe made 24 children per boot. Six native Linux boots supplied
the reference. The table shows boot medians of fork through observed
child exit and wait, in µs.

| vCPUs | Guest and supervisor CPU | Pairs | v3 | v4 | Linux |
| --- | --- | ---: | ---: | ---: | ---: |
| 1 | 0 | 2 | 296.59 | 298.65 | 79.15 |
| 4 | 0 | 2 | 300.63 | 308.06 | 81.60 |
| 4 | 1 | 6 | 508.15 | 305.68 | 80.64 |

On CPU 1, the parent-only fork interval fell from 269.30 to 243.47 µs.
Raw clock_gettime initially increased by 12.5% over four pairs. Two
additional pairs brought the aggregate difference to +3.3%. The CPU 0
four-vCPU control was +6.4% over two pairs. The snapshot change does
not alter the time source. Keep the clock row in subsequent checks.
Raw records and scripts are indexed by
`bench/2026-12-24T10:53:12+09:00-utd-snapshot-lifecycle.json`.

## Local VM operations after snapshot placement

### Baseline and selection

The scheduled run on Nanami `c9c9d890` used the release UtD receiver
and the default placement. For each workload the table reports the
median of two independent boot medians in ms. Each boot ran one
warmup and three measured iterations. The host pinned vCPUs to 8 or
8/10/12/14 and the helper to 2. Smaller times are better.

| Workload | Linux 1 | Alter/Linux 1 | Linux 4 | Alter/Linux 4 |
| --- | ---: | ---: | ---: | ---: |
| Parallel build with pipes | 160.23 | 363.59 | 78.93 | 491.58 |
| Unpack and parallel build with pipes | 159.33 | 376.19 | 80.21 | 489.95 |
| Serial build | 157.71 | 324.98 | 173.03 | 552.78 |
| Git clone | 89.61 | 190.23 | 86.58 | 191.70 |
| Shell substitution | 51.72 | 194.64 | 64.50 | 199.66 |
| zstd decompression | 13.35 | 25.62 | 12.08 | 63.13 |
| find | 5.88 | 18.07 | 4.45 | 18.92 |

The periodic comparison covered 40 of 46 workloads on each machine.
Keep all six failures outside the timing aggregates. xz compression and
FFmpeg reported unsupported system calls 444 and 239. The xz package
check also excluded decompression. The FIFO and ordinary parallel
build failed setup. The Nginx loopback test could not bind to
127.0.0.1. The parallel builds in the table use the separate pipe plan.

The four-vCPU parallel build had a 412.65 ms gap. Even the serial
build had a 379.75 ms gap on four vCPUs. This motivates looking at
coordination during process startup and page management. Elapsed time
alone cannot distinguish scheduling, TLB shootdowns and reschedule
IPIs. Keep the CPU 1 placement experiments separate from this table.

- `bench/2026-12-24T11:53:20+09:00-macro-suite.json`
- `bench/2026-12-24T11:53:20+09:00-macro-summary.json`
- `bench/2026-12-24T12:15:45+09:00-macro-main-linux-gaps.json`
- `bench/2026-12-24T11:31:07+09:00-utd-snapshot-merged-syscalls.json`

### Separate address spaces and request lifetimes

The first CPU 1 trial of the initialized map path stalled at guest
startup before the probe wrote any results. The identical binaries
reproduced the stall. Four HMP samples showed CPU 1 with CR2 equal to
`0x358000`, the address of `PROCESS_MEMORY_IMAGE_BUFFER`. Worker mappings
of the Alpha image ended at `__alpha_shared_end` (`0x147000`). CPU 0
remained at `0xc522` in the loop reading the shared `MANAGER` mutex.
These addresses are specific to the trial ELF. CR2 records a fault
address, not the instruction pointer at the time of the fault.

Mapping descriptors are small control records. Read them into the
current Alpha's stack by resolving the caller's current frames, even
when a word crosses a page boundary. An ordinary initializer needs
two words and a protected initializer needs three. Only a validated
deferred initializer reads the fourth word. This avoids an extra
mapping of the 16 MiB primary image buffer in every worker. The
request and its backing remain live until the local result is known.
Diagnostic records and the matched ELF symbols are indexed by
`bench/2026-12-24T12:17:10+09:00-utd-worker-descriptor-fault.json`.

The repaired Alpha also completed the original guest image with the
exact Alter/Linux executable from the failed run. The only changed
executable was Alpha. The 37 rows, 74 APIC checks, seven guest probes
and populated fork checks passed. This check is indexed by
`bench/2026-12-24T12:26:27+09:00-utd-worker-descriptor-retest.json`.

### Which calls still crossed cores

The two scoped builds use the same kernel, CPU pins, input plan and
embedded UtD receiver. In both, the class 21 preference is CPU 1 and
the primary Alpha is on CPU 0. Each entry below is the number of
synchronous requests to the primary during a scoped command, shown
separately for two boots. The scope includes other running tasks.

| Workload | Version 4 | Version 6 with batched releases |
| --- | ---: | ---: |
| Parallel build with pipes | 1535, 1544 | 300, 311 |
| Unpack and parallel build with pipes | 1642, 1628 | 311, 325 |
| Serial build | 1617, 1617 | 383, 383 |
| Git clone | 3969, 3969 | 22, 22 |
| Shell substitution | 414, 414 | 391, 391 |

The parallel builds completed 628 and 629 initialized mappings,
411 protection changes each and 193 sparse releases each on the
worker. None of those requests reached the primary. In Git clone,
2,810 scalar self releases per boot disappeared. The new path
issued 1,840 view release calls on the worker, including the former
batches. In shell substitution 259 scalar writes and 129 scalar
reads per boot still crossed cores. The positive control logged
4,089 receiver replies in the guest address space in each boot.
There were no direct receiver replies in the application workloads.
The supervisor continued to use UtD. These are logical calls and
handbacks. The data cannot yield an interrupt count.

The supervisor must know when a guest's mapping is safe to reuse.
It marks outgoing views unavailable before sending any revocations,
keeps the references for unconfirmed entries and waits for a bitmap
before installing new views. An asynchronous enqueue alone cannot
acknowledge VA reuse. Likewise a read into a caller buffer has to
finish before the caller consumes it. Work with independent lifetime,
such as queued file reads and deferred frame reclamation, can overlap
the next dispatch. Completion and error handling must still precede
a conflicting reuse or a persistence barrier.

- `bench/2026-12-24T12:33:12+09:00-macro-utd-scope-local-map-endpoints.json`
- `bench/2026-12-24T12:35:11+09:00-utd-supervisor-map-routing.json`

### Storage placement control

The four-vCPU KVM experiment on `c9c9d890` changed only the AHCI
placement rule in a constant-size boot archive. Service priority 23
and the automatic assignment sequence were preserved. The serial logs
confirmed CPU 3 in the control and CPU 0 alongside ext2 with placement
class 21. Each arm had four boots per system in ABBA order across
four runs, each with two boots per OS. One warmup preceded three
timed iterations per boot. The last row uses host time from ready
through completion, including verification and the final sync.

| Workload | Automatic, ms | With ext2, ms | Median paired change |
| --- | ---: | ---: | ---: |
| Parallel build with pipes | 480.54 | 469.62 | −4.9% |
| Unpack and parallel build with pipes | 469.62 | 477.99 | +3.7% |
| Sync after changing data | 102.52 | 47.18 | −64.5% |
| Stream through sync | 35.06 | 35.87 | +3.1% |
| Full plan through sync | 12932.43 | 12154.73 | −0.4% |

The sync-after-change deltas were −78.6%, −67.8%, +21.3% and −61.2%.
Across the whole Alter/Linux plan the median QMP read, write and flush
counts changed from 676, 325 and 55.5 to 679.5, 319.5 and 56.5.
Placement alone did not address the number of flush requests. Keep the
automatic driver placement. The existing asynchronous read and writeback
paths still allow device processing and the filesystem to overlap.
The experiment did not time IPC inside the driver.

- `bench/2026-12-24T12:45:46+09:00-macro-utd-ahci-placement.json`

### Incremental CPU 1 experiments

Each comparison used fixed KVM pinning, service class 21 on CPU 1
and the same UtD receiver. Each arm had four Alter/Linux boots and
four Linux boots, one warmup and three timed repetitions per boot.
The two orders were balanced. The percentages are medians of
per-pair percentage changes. The times are medians of boot medians.
Different command plans and binary pairs are separate experiments.

| Change | Workload | Before, ms | After, ms | Paired change | Faster pairs |
| --- | --- | ---: | ---: | ---: | ---: |
| v4 to v5 sparse release | Git clone | 631.79 | 519.21 | −12.2% | 4/4 |
| v4 to v5 sparse release | Parallel build | 686.59 | 656.56 | −1.7% | 3/4 |
| v5 to v6 local initialization and protection | Parallel build | 648.95 | 538.28 | −14.5% | 4/4 |
| v5 to v6 local initialization and protection | Serial build | 709.17 | 595.50 | −14.1% | 4/4 |
| v5 to v6 local initialization and protection | Unpack and parallel build | 673.30 | 544.86 | −18.9% | 4/4 |
| View revocation on v4 | Parallel build | 605.14 | 700.20 | +17.2% | 0/4 |
| View revocation on v4 | Git clone | 507.67 | 400.06 | −18.5% | 4/4 |
| View revocation on v6 | Parallel build | 549.15 | 491.12 | −10.0% | 4/4 |
| View revocation on v6 | Git clone | 499.24 | 188.50 | −62.2% | 4/4 |
| View revocation on v6 | Full plan through sync | 18525.00 | 12538.08 | −31.6% | 4/4 |

The v5 and v6 protocol steps each change both Alpha and Alter/Linux.
For each view experiment only Alter/Linux changed. The view policy
groups several victims into one revocation request and uses the
local view endpoint for singleton victims when available. The v4
result rules out adopting the view change on its own. On v6 the
Linux Git clone control also shifted from 73.69 to 113.97 ms.
The direction of the paired Alter/Linux time changes was consistent
on v6, but the sample is small. Check the combined change independently.
Do not sum the incremental percentages.

- `bench/2026-12-24T12:25:35+09:00-macro-utd-sparse-release-snunmac.json`
- `bench/2026-12-24T13:00:08+09:00-macro-utd-local-map-snlocalmac.json`
- `bench/2026-12-24T12:38:49+09:00-macro-utd-view-snview.json`
- `bench/2026-12-24T13:05:12+09:00-macro-utd-view-snretire.json`

### Scalar-copy experiment kept separate

After the mapping changes, scalar copies accounted for 388 of the
391 remaining primary calls in shell substitution. A separate trial
(`bc6b6de0`) admitted five-word scalar memory reads and writes on
the local worker. Both diagnostic boots reduced primary calls to
three. In the parallel build the counts fell from 300 and 311 to
219 and 218. The number of local worker requests in the build rose
from 4,112 and 4,804 to 5,031 and 5,889. These counts alone do not
explain the end-to-end change.

The release comparison used four pairs on CPU 1. Shell substitution
fell from 272.69 to 212.07 ms with a median paired change of −21.7%.
Parallel build time rose from 515.78 to 590.19 ms (+21.5% paired).
Git clone time rose in all four pairs (+12.8%). Full plan time
through sync rose in all four pairs (+7.1%). Retain the primary
path for these copies. Caller buffers may be consumed immediately
after a copy completes. Future asynchronous submission would require
independent ownership of the buffers and a completion before affected
threads resume.

- `bench/2026-12-24T13:02:58+09:00-utd-supervisor-copy-routing.json`
- `bench/2026-12-24T13:25:01+09:00-macro-utd-scalar-copy-sncopymac.json`
- `bench/2026-12-24T13:36:48+09:00-utd-scalar-transfer-lifecycle.json`

### Combined release control for VM lifetime

The direct v4 to v6 comparison used 16 independent Alter/Linux boots
and six Linux boots. The 31 standard rows were accompanied by three
VM probes, fork through child exit and wait, and two file lifetime
probes. Each guest passed 74 placement checks. All 16 Alter/Linux
boots also passed the seven functional probes and the populated
fork checks. The tests preserve the complete two-system results in
`bench/2026-12-24T13:55:45+09:00-utd-local-supervisor-lifecycle.json`.

The file cases map 64 KiB privately and read one byte. The first
row per machine times only the release after the read. The second
starts before mapping and ends after release. Each boot used 48
warmups and 256 measured file iterations. Compare medians of boot
medians in µs. Linux uses an initramfs fixture with different backing.
An extra two boot pairs on one vCPU check the initial uname increase.
The early +12.1% became +3.4% over all four pairs. All observations
remain in the aggregate.

| vCPUs | CPU | Operation | Pairs | v4 | v6 | Linux |
| ---: | ---: | --- | ---: | ---: | ---: | ---: |
| 1 | 0 | Release | 4 | 12.71 | 11.94 | 4.25 |
| 1 | 0 | Full file cycle | 4 | 24.05 | 23.12 | 9.03 |
| 1 | 0 | Fork and wait | 4 | 302.31 | 302.01 | 93.28 |
| 4 | 0 | Release | 2 | 14.00 | 12.53 | 3.16 |
| 4 | 0 | Full file cycle | 2 | 25.04 | 24.00 | 6.95 |
| 4 | 0 | Fork and wait | 2 | 307.71 | 299.21 | 82.60 |
| 4 | 1 | Release | 2 | 90.37 | 12.39 | 4.50 |
| 4 | 1 | Full file cycle | 2 | 101.76 | 23.84 | 9.29 |
| 4 | 1 | Fork and wait | 2 | 309.08 | 307.80 | 82.22 |

The earlier v4 to v5 and v5 to v6 file measurements are independent
of this comparison. They are indexed by
`bench/2026-12-24T13:14:04+09:00-utd-sparse-release-lifecycle.json`
and `bench/2026-12-24T13:28:46+09:00-utd-local-initialization-lifecycle.json`.

### Direct v4 and v6 macro comparison

Both arms keep the release receiver, disk donor, kernel, CPU pins,
firmware, service placement and application plan fixed within each
configuration. Only the two matching VM service executables change.
The v4 service source at `2be91729` matches `c9c9d890` under
`nanami/`. The v6 pair is from `bc3e7203`. The candidate maps
initialized pages, updates protections and releases sparse mappings
on a bound worker. It also batches view retirement. CPU 0 retains
the primary and no service priorities change.

Each arm has four independent boots per OS for one vCPU and eight
per OS for each four-vCPU configuration. Each boot has one warmup
and three timed repetitions. The first four CPU 0 pairs showed a
+3.0% median paired change for the parallel build. The reverse-order
replication brings it to −1.9% with all pairs retained. The table
reports boot medians in ms, followed by the median paired change.
The last column uses the Linux control from the v6 arm.

| vCPUs | Class 21 CPU | Workload | v4 | v6 | Paired change | v6 / Linux |
| ---: | ---: | --- | ---: | ---: | ---: | ---: |
| 1 | 0 | Parallel build | 340.10 | 333.61 | −1.8% | 2.14 |
| 1 | 0 | Git clone | 193.45 | 186.03 | −3.9% | 2.06 |
| 1 | 0 | Full plan through sync | 10690.02 | 10123.48 | −6.2% | 1.95 |
| 4 | 0 | Parallel build | 502.62 | 485.58 | −1.9% | 6.15 |
| 4 | 0 | Git clone | 190.61 | 183.43 | −3.7% | 1.74 |
| 4 | 0 | Full plan through sync | 12961.99 | 12464.81 | −4.3% | 2.62 |
| 4 | 1 | Parallel build | 665.99 | 538.25 | −17.0% | 6.98 |
| 4 | 1 | Git clone | 568.69 | 196.55 | −64.3% | 1.93 |
| 4 | 1 | Full plan through sync | 21442.19 | 13936.64 | −32.0% | 2.99 |

On CPU 1, all eight pairs improved for each of the three rows.
The conservative sign intervals for the median changes are
[−33.8%, −3.1%], [−71.5%, −56.8%] and [−44.4%, −21.6%] at
95% confidence, assuming independent pairs. CPU 0 intervals
cross zero for the same three rows. Keep class 21 on CPU 0 by
default. Lower communication cost on an AP does not imply it
should host every service. The remaining parallel build gap merits
further investigation. Shell substitution on CPU 1 changed by
+0.4% in the paired comparison.

The index includes boot samples, raw JSON hashes, clock checks,
host times, pair order and both Linux controls. The PGFPlots
fragments use the same verified observations. Whiskers show the
full range of boot medians.

- `bench/2026-12-24T13:58:50+09:00-macro-utd-local-supervisor-snfixedmac.json`
- `bench/figures/2026-12-24T13:58:50+09:00-utd-local-supervisor/report.tex`
