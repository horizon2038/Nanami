# Batched sparse file-page protection

Alter now submits one protection request for contiguous, resident VFS-backed
`MAP_SHARED` pages with the same previous logical rights, instead of one request
per page. A run stops at a hole or VMA boundary. Every record is checked before
the first protection request; rollback retains the previous run rights.

Native shared aliases remain separate objects. They must still be released
individually: batching their release is rejected by Alpha's existing object
boundary contract. This was detected by the real Debian partial-unmap fixture,
and the attempted release batching was withdrawn. No Alpha, Kernel or ABI
changes are part of this implementation.

Page metadata distinguishes acknowledged residency from pending construction or
release. A failed release retains its key until a retry is acknowledged. Faults
and checked reads cannot turn that uncertain page into anonymous zero backing.
Protection also rejects uncertain records before making any native changes.

## Normal latency comparison

Four disposable QEMU disk snapshots run A/B/B/A, with three trials in each VM.
All use four CPUs, 4 GiB, TCG, AHCI, the same Debian rootfs and unmodified Kernel
and Alpha. No profiler or host build runs during the comparison. Values are
guest `CLOCK_MONOTONIC` elapsed times, not CPU accounting.

`file-page-ranges.c --bench` first faults 128 shared file pages. It times 16
PROT_NONE/read-only cycles, then retains a child's file aliases while timing
the parent's unmap. Source-lease collection is outside that unmap interval;
the post-fork clock output is warmed before its starting sample.

| Six-sample median | Existing | Batched protection |
| --- | ---: | ---: |
| 32 protection calls, 128 pages each | 272.050 ms | 14.973 ms |
| Unmap while a child retains the source | 10.976 ms | 10.884 ms |

Protection is about 18.17 times faster in this focused workload. It reduces
guest-to-Alpha protection requests from 4,096 to 32; Alpha still validates and
updates every native page. Unmap is not claimed as faster. These results do not
establish whole-Debian, browser, real-hardware or commercial-OS parity.

Baseline Alter SHA-256 is
`c2e1bcbc111ede81201891e3afb18cbe804bc1478090764b484c7fb6e279c77a`;
the batched-protection ELF is
`f80f46f5b919afbc64bef3d3c7247ed347021e40e9c8382e87900bec762b1d2b`.
Kernel/Alpha/Booter hashes match the normal artifacts in
[the mmap diagnostic](alter-file-mmap.md). The identical C fixture ELF is
`2c45e5a2136400aee2fca834f84e120b8cc58c00a77be9263061e7fa34fe7b83`.
Producer logs, runner and injection scripts are in `out/private-file-sLhZLX/`.

## Regression coverage

`linux-readiness` executes the production sparse planner, checks one request for
eight contiguous pages, separate runs around holes, per-object release, failed
release quarantine and acknowledged retries. `fault-memory` prevents fallback
from file-owned failures. The normal real-Debian fixture additionally exercises
closing/unlinking the original file, access to an initially absent page after
protection, fork, PROT_NONE faults and partial/full unmap. It prints
`FILE-PAGE-RANGES-PASS` and exits zero.

The full host suite passed 3,135 tests (20 ignored); the 121-test readiness
target and fault routing were repeated after restoring object-bounded release.
x86-64 and AArch64 release cross-builds pass. Install the C fixture as
`/usr/bin/nanami-file-page-ranges`; run it without arguments for correctness,
or with `--bench` for the focused elapsed-time workload.

## Follow-up: direct planning from the range index

The planner now borrows the resident range index while building its stable
native-update plan. It no longer copies every page address into a temporary
snapshot, queries the VM group for each record, or looks each key up again to
recover its state. The borrow ends before protection RPCs begin. Unmap retains
its separate stable snapshot because it mutates the resident index.

The production allocator-count regression records temporary allocations for
1/4/8/16 resident pages in one dense VMA. They change from `[0, 0, 1, 2]` to
`[0, 0, 0, 0]`. This is not a no-allocation claim for arbitrary fragmented
protection plans. Readiness (122 cases), fault routing and both release
cross-builds pass again.

The follow-up ELF SHA-256 is
`8d0bf1bd5429afc1138acb48d5a6908ec2b17f3d85e6aa1c9d344850eeb8b257`.
One additional normal VM records protection totals of 17.298/13.697/13.361 ms
and unmap totals of 12.102/10.832/10.678 ms, with all three fixtures successful.
This confirms preservation of the earlier improvement, not a second interleaved
claim of additional latency speedup. Its log is `planner-perf.log` in the same
evidence directory.

The final normal Surf smoke also passes three HTTP/JavaScript acknowledgements,
three HTTPS navigations and all fixture/cleanup statuses. Window times are
9.810/11.101/10.311 seconds; document/JS times are 19.707/23.370/22.245 seconds.
These samples validate the browser path, not an additional browser speedup or
paint/input-latency claim. `surf-final.log` retains the complete producer output.
