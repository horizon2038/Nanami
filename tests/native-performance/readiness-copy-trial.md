# Readiness wake snapshot trial (not adopted)

The compact-snapshot production prototype is **not included**. Its initial
startup improvement did not reproduce in reverse order. It increased the
executable's text/readonly data by 5,696 bytes, while the final combined startup
median differed by only 0.54%. The normal production executable remains the
baseline below. Keep the independent wait-boundary regressions and diagnostic
evidence rather than introducing extra generic wake paths for an unconfirmed
whole-browser benefit.

Three separate diagnostic runs each completed three stock Surf launches. The
diagnostics attribute inclusive local-counter ticks to dispatch phases, not
CPU utilization or calibrated wall seconds; nested rows must not be added to
their parents. Startup, children and teardown are included. They isolate
repeated readiness work rather than demonstrate whole-browser speedup.

The final diagnostic recorded 1,021,480 readiness scans, 998,121 with at most
eight interests, including 998,040 ordinary poll/select/epoll waits. An earlier
run recorded 992,514 pending outcomes out of 1,012,257 scans. Most admitted
rescans therefore keep waiting. Release disassembly of the normal baseline
also shows a 616-byte copy before every admitted wake, even for one interest.

The rejected trial kept the persistent 64-interest wait layout and all wake-source,
descriptor lookup, retry, timer, output and resume policies. Only the owned
temporary snapshot for an ordinary wait with at most eight interests is
narrowed. It copies the active prefix without rereading guest memory. Larger
sets and blocked-I/O retry contexts retain the full snapshot. No heap,
protocol, Alpha, ABI or Kernel change is introduced. The compact native
snapshot was 168 bytes; this is its object size, **not** a claim about all
executed copy instructions. The compiler still moves metadata and initialized
entries between temporaries. Candidate disassembly confirms that the small
branch's bulk copy length is `count * 8`, with the 616-byte copy retained in
the full branch.

The retained host regression covers empty, 1/8/9/64-entry boundaries, repeated
pending scans and guest interest changes after parking. Prototype-only tests
also checked inactive sentinels, metadata, malformed counts and
narrowing/expansion. Existing tests cover epoll mutation/rotation/ONESHOT, output
faults, stopped tasks, signal masks, remaining-time writes and PTY deadlines.
The real-trap `small-wait.c` fixture covers poll/ppoll with 1/8/9/32/64 duplicate
interests, unrelated pipe notifications, data, timeout and EOF. Duplicate FDs
are intentionally counted individually; they are not deduplicated.

The one owned disk is reused only after each producer has closed and waited
for its QEMU. Guest writes stay in QEMU snapshots. User images and USB are not
used. Raw logs, diagnostic patch and disassembly use `small-wait-*`,
`signal-scan-profile-*`, `readiness-scan-profile-*` and
`readiness-copy-profile-*` under `out/vm-peers-8t4X3i/`.

Frozen baseline: `a88c177a826fe4c94e7054cb307ae30e2f92dd5dfa84e4ac3d360de048fb67ea`.
Frozen trial: `75d2b135ba0cc9b506dc40a25210e75db708e8fa67bd2357aea874bfb7437832`.
Diagnostic hashes, in run order:

- `9ec7d2352a0412cfb9463cc7a48266d660e8afdd348f76163ec98b5ae3f4cfbb`
- `ec36b90b8c96d599ff86650a67c7f81715f3577d4d3f1673b7a8328bb0792204`
- `84741a4d44395df06703018e5c92fd46b111b4803fb8f46f6ff9810709bf2459`

The final diagnostic source patch is preserved separately; none of its runtime
counters are in the normal build. Completed diagnostic executables can be
removed after their hashes and raw logs have been retained.

## Results and validation

Normal, uninstrumented comparison order was A/B/B/A, followed by B/A; each VM
completed three Surf launches. A is the baseline, B is the compact trial.
Every launch passed the fixture, application, JavaScript callback, local page
and HTTPS guards. Local-counter intervals below are milliseconds, not hardware
CPU measurements. There are nine launches and 90 loaded pings per variant.

| Combined median | Baseline | Trial |
| --- | ---: | ---: |
| Window | 6,967.095 | 6,929.754 |
| Local document | 15,302.270 | 15,211.000 |
| HTTPS navigation | 2,089.013 | 2,124.184 |
| Loaded ping | 4.401 | 4.380 |
| Startup ping | 871.566 | 848.176 |

The first A/B/B/A window median improved 6.83%, but the B/A confirmation was
6,944.094 baseline versus 6,969.122 trial: 0.36% slower. Its local-document
medians were 15,205.826 versus 15,211.000. Loaded-ping p95 in the full series
was 16.080 versus 17.597 ms; maxima were 616.212 versus 106.313 ms. Startup-ping
maxima were 1,132.133 versus 1,840.248 ms. These variable tails and the reversed
startup result do not establish an interactive or startup speedup. Do not
present reduced object size or the first comparison as a browser-speed claim.

The prototype passed 3,244 serial host tests, with 25 ignored across 173
targets; its focused readiness suite passed 142 cases on both ARM and x86_64
hosts, including the optional wait-shape configuration. Linux x86_64/AArch64
and FreeBSD builds passed. Separate baseline/trial native snapshot VMs passed
the small-wait, streamed-file ELF, shared cohort and cancellation fixtures.
The rejected source diff is archived as `small-wait-rejected.patch`; its
generic-only unit test is not part of the retained baseline regression.

After removing the prototype, the retained readiness suite passes 141 cases
on both ARM and x86_64 hosts with wait-shape enabled. The rebuilt normal Linux
executable and owned image readback exactly match the frozen baseline SHA-256.
Kernel and Booter image readbacks also match their unchanged hashes recorded
in `streamed-file-mmap-trial.md`. No trial code or diagnostic binary remains in
the owned image. Disposable host/ARM build targets and superseded trial/profile
executables are removed; source, logs, the one owned image and recovery/user
data are retained.
