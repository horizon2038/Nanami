# Managed wait deadlines: regression fixture and rejected index

The derived deadline index described here is **not shipped**. Production source
is restored to `94f54a1`; only the independent native fixture and this record
are retained. Kernel/ABI sources and their Git history were not changed. This
experiment does not establish practical real-hardware or commercial-OS speed.

## Retained native regression

`tests/alter-linux/managed-deadlines.c` performs 32 sequential fork/wait cycles,
providing opportunities to reuse process slots. A child announces readiness,
requests a sleep and writes a completion marker. The parent stops it and waits
for the stop acknowledgement, exercises timerfd/poll and sleeps past the child's
deadline, checks that the stopped child has not completed, then continues and
reaps it. Early normal exit before the stop acknowledgement is allowed, but at
least one acknowledged stopped cycle is required. The test does not claim that
all 32 children were stopped or that particular internal slot numbers were used.
Each iteration has a five-second guest alarm guard. These requested durations
are functional checks, not runtime polling intervals or latency measurements.

Build with host LLVM/LLD, without a guest libc or sysroot:

```sh
clang --no-default-config --target=x86_64-linux-gnu -O2 -nostdlib -static \
  -fno-builtin -fno-stack-protector -fuse-ld=lld -Wall -Wextra -Werror \
  -Wl,-e,_start,--image-base=0x400000 \
  -o /tmp/managed-deadlines tests/alter-linux/managed-deadlines.c
```

Run the resulting binary in a disposable Alter/Linux guest. Success requires
exit status zero and `MANAGED-DEADLINES-PASS fork-reuse=32 stopped-cycle-observed`.
It is opt-in, not an additional default-image package. Baseline and both trial
variants pass this fixture and the existing `tests/alter-linux/timer.c` fixture.
Their `managed-deadlines*-native-*.log` records retain both zero statuses.

## Rejected design and correctness checks

The trial kept direct immutable access to the existing process-row Vec. Mutable
index/get/iteration marked affected slots dirty before lending them. A derived,
fallibly allocated minimum tree cached only numeric sleep/readiness deadlines.
Stop/continue eligibility remained a live query: shared signal state can change
without a mutable process-row access. Failure of either metadata allocation
fell back to the original full scan. Other timer providers and unchanged-deadline
IPC suppression were preserved; no new process or mapping limit was introduced.

The first integration exposed an important cost: ITIMER expiry mutably borrowed
every row even when no timer expired, making the entire index dirty again. A
compiled production-expiry regression failed with three refreshes instead of
zero (`managed-deadlines-itimer-red-compiled.log`). The earlier `*-red.log` is
only a test compile error and is not red-test evidence. The second shape used
immutable row access and the existing shared timer cells. It passed with zero
unaffected refreshes and one actual signal-target refresh on expiry.

The final trial passes 239 related host tests on each of AArch64 and
x86_64/Rosetta, with none ignored. These include independent mutation/reuse
models, shared stop/continue changes, zero/maximum deadlines, allocation denial,
readiness, signal delivery, POSIX timers and resource cleanup. Linux and FreeBSD
cross-build for both architectures. Correctness and reduced row-refresh counts
alone do not establish an application speedup.

## Ordinary stock Surf results

Both comparisons use the sole owned image with `snapshot=on`, four-CPU/4-GiB
x86 TCG and unmodified Surf. Each variant has two VMs and six launches per
comparison. No build, profiler or second VM overlaps the timed runs. EFI,
Alter, session and Xorg bytes are checked; no browser features or packages are
disabled. All 24 launches pass the HTTP/JavaScript/title/HTTPS/EWMH gates. All
samples, including cold launches and slow maxima, remain in logs and JSON.

| Shape / order | Window median old → trial | Document median old → trial | Loaded RTT median / maximum old → trial |
| --- | ---: | ---: | ---: |
| Initial / old-new-new-old | 6214.926 → 6037.223 ms | 12381.483 → 12181.636 ms | 4.592 / 11.438 → 5.090 / 26.303 ms |
| Readonly ITIMER / new-old-old-new | 6269.748 → 6221.960 ms | 11614.574 → 11914.006 ms | 5.223 / 15.366 → 5.479 / 9.411 ms |

Post-HTTPS RTT medians worsen 29.935 → 92.862 ms in the first cohort and
39.274 → 84.271 ms in the second. The second cohort's cold window samples are
8023.852/7952.611 ms old and 8593.317/7069.612 ms trial. Variation and mixed
endpoints do not justify a consistent startup/responsiveness improvement claim.
Both shapes are rejected; neither the tree nor its ITIMER change is enabled.

## Diagnostic scope, restoration and retained evidence

The final trial's separate stopped-vCPU profile covers browser launch through
window/pings, HTTP/JS/title, HTTPS and browser-parent wait, not all descendant
cleanup. Both boundaries record stop, paused-state, plugin-snapshot and resume
acknowledgements. All 562,018 populated rows are exported: complete=1,
invalid=0, translation/phase drops=0. Counts are 1,187,980,979 TB entries and
5,819,925,567 translated-slot weights, **not CPU time or retired instructions**.
Its elapsed observations are excluded from normal comparisons.

Exact-TB attribution reduces the `arm_clock_timer` weight from the baseline's
52,630,817 to 30,906,508, but adds tree traversal and mutable-access bookkeeping.
Symbol totals cannot be compared naively: `scan_wait` grew from 242 to 1282
bytes as helper code moved inline. This profile does not prove a net speedup.

Evidence is under `out/vm-peers-8t4X3i/`: `managed-deadlines*` logs, analyses,
source snapshots and compressed profile. Tracked trial patches are relative to
`94f54a1`; restoring them also requires the matching `*-module.rs` and
`*-model.rs` snapshots. Patch SHA-256 values:

- First: `54d665d88bf56a44f9db31d1ac553121787981a27109103916cc83c771434360`.
- Readonly: `3f76a41f54ee84c1ec786d01f3d3829780340b8494738b35b6f3f223b64c17fe`.

Rejected Alter hashes are `37b1b18f61ba96e955cecdebba08b8ac839899dd369344766bd422e8f0ec857a`
and `20e2e8a6940f6eca0ef6fb216538c50fec7fbc9db3ec8f9fbfb130965724a3f3`.
After every producer was terminal and collected, production source was restored
and Linux/FreeBSD rebuilt for both architectures. The restored related suites
pass 232 tests per host architecture, none ignored. Rebuilt x86 Alter exactly
reproduces `1345edea2f520a67fdfcfb119f67937dc377c1e50bed6db6591166ddf8bb374b`.
Canonical and image Alpha/Booter remain `2c572eba6b2bbd79da58fdc5f23d572a1e6a00f76becb39540a1555c3bdc5bdb`
and `c82be2a59b3158674c75666728427e340f283981af198b62438facf7f7764276`;
Kernel remains `42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.

`managed-deadlines-retired.json` records removal of two rejected ELFs, twelve
byte-identical firmware-variable duplicates and the exact compressed profile's
raw duplicate: 15 files, 42,365,884 logical bytes, not an APFS free-space claim.
The gzip was fully compared before deletion. Current/previous accepted pairs,
the sole image, normal Alter, source/log evidence and representative firmware
remain. Candidate runners require rebuilding the retired ELFs. User images and
USB devices were not opened. Further optimization must reduce actual overall
lookup/update/IPC cost, not ship this rejected index on unit-work counts alone.
