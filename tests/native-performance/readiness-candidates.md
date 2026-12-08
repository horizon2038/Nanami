# Parked readiness candidates (not adopted)

The parked-slot bitmap described below is a rejected prototype, not current
production code. It reduced process-record visits but did not improve the
measured Surf startup or loaded response. Keep the live-wake-order and reused
slot regressions, the measurements and the archived prototype; do not infer a
browser speedup from fewer record reads alone.

The preceding diagnostic work is recorded in `readiness-copy-trial.md`: a
desktop run visited 6,572,672 process slots for 1,663,354 parked-wait rows.
Those scattered process-record reads are distinct from the actual provider
queries. This trial indexes parked slots rather than narrowing copied waits.

`ReadinessCandidates` occupies two native words (16 bytes on both supported
architectures) in Alter's Runtime. It does not allocate. The persistent
`ManagedProcess` and its 616-byte wait snapshot keep their existing layout.
No Kernel, ABI, protocol, notification source or service is added or changed.

All wait installations use `Runtime::set_readiness_wait`: poll/select/epoll,
pipe/event-object I/O, UNIX socket I/O, PTY, flock and io_uring. An installation
publishes its slot hint before storing the wait. A source audit checks that
this is the only production `Some` assignment. Existing partial pending scans
only update an already registered wait.

The index is deliberately conservative. Signal cancellation, exec, exit and
slot retirement may leave stale positive hints; wake processing validates the
current record and removes stale/dead/completed candidates. It does not retain
process pointers, PIDs, descriptors or open-file identities in the index.
Reusing a slot and installing another wait publishes its hint again. A stopped
waiter retains its hint for continuation. Repeated scans preserve the existing
source, timer, descriptor, epoll and retry policies and completion order.

The cursor reads live bits after each visit, preserving increasing slot order.
A nested completion that installs a later waiter can therefore be observed in
the same pass. An earlier slot is not revisited in that pass. The original
table length is captured once, as with the former range loop. Slots beyond the
inline bitmap capacity fall back to linear visitation: the index introduces
no new process limit, silently truncated membership or growth allocation.

Debug builds and `NANAMI_READINESS_INDEX_CHECK=1` check the full table for any
live wait missing its hint. This audit is intentionally separate from normal
performance comparison. The trial cursor is selected with
`NANAMI_READINESS_INDEX=1`; the original linear cursor is used otherwise.

## Regression scope

The prototype's host model compared insert/remove/next against a linear reference across
empty tables, word boundaries, partial words and tables exceeding the inline
capacity. It covers live changes, removal, maximum start values, missing
owners, alarm rollback, cancellation/slot reuse, new earlier/later waits during
a readiness query, and real wake completion outside the inline capacity.
Existing tests retain descriptor reuse, stopped-task continuation, source
filtering, epoll mutation/rotation/ONESHOT, fault prefixes, signal masks,
remaining time, PTY deadline publication and cross-waiter progress coverage.

The retained regressions exercise wake-record slot reuse, query callbacks that
install earlier/later waiters during a pass, and completion after slot 127.
Bitmap-specific models and helper APIs are part of the archived rejected
patch, not the retained production source or final host test suite.

## Measurements

The checked diagnostic finished the native small-wait, streamed-file ELF,
shared-cohort and cancellation fixtures, followed by three Surf launches in a
separate snapshot VM. No missing-hint assertion fired. At its final power-of-two
sample, 32,768 wake passes visited 880,499 candidate records instead of
4,194,304 linear records, a 79.0% reduction. This is a cumulative prefix, not
all guest activity, and excludes the extra full-table validation scans. The
normal comparison executable contains neither the audit nor its log strings.

Normal comparison order was A/B/B/A, three Surf launches per VM. Every launch
passed the fixture, application, local rendering/JavaScript callback and HTTPS
guards. These are guest-reported elapsed intervals, not exclusive CPU time or
a Linux-versus-Alter hardware comparison.

| Combined median (ms) | Baseline | Indexed trial |
| --- | ---: | ---: |
| Window | 6,876.138 | 7,031.251 |
| Local document | 15,261.882 | 15,165.117 |
| HTTPS navigation | 2,087.888 | 2,159.216 |
| Loaded ping | 4.315 | 4.652 |
| Startup ping | 916.420 | 844.562 |

Window medians in each VM were 6,862.739/6,889.537 baseline and
6,975.974/7,086.527 trial. Combined startup was 2.26% slower. Loaded-ping p95
was 7.416/7.334 ms, but maxima were 115.021/686.338 ms; startup-ping maxima
were 1,009.257/1,865.886 ms. Sampling and tail variation do not prove the index
caused every difference, but they do not establish a whole-browser benefit.
The executable text/readonly-data total shrank 3,208 bytes and Runtime grew
16 bytes; these structural differences do not outweigh the missing speed win.

Prototype validation passed 3,249 serial host tests with 25 ignored across
173 targets. Focused ARM and x86_64-host readiness/UNIX suites passed 147/68
tests with wait-shape enabled, and the linear opt-out passed the same cases.
Linux x86_64/AArch64 and FreeBSD builds passed. No Kernel or ABI source changed.

Frozen normal baseline:
`a88c177a826fe4c94e7054cb307ae30e2f92dd5dfa84e4ac3d360de048fb67ea`.
Checked diagnostic:
`49515ef8129bf0dc8c66baff1c46f4c490f392edb838aea88591322073ee2c7b`.
Normal indexed trial:
`6aadf2599bdf5904c879e286f6c74f4aabbe9fd375e5486fa3363003679af6a2`.
Raw `ready-index-*` logs and `ready-index-rejected.patch` are retained under
`out/vm-peers-8t4X3i/`. One owned image was reused only between terminal QEMU
producers, with guest writes confined to snapshots. User images, USB and
recovery data were untouched.

After prototype removal, the retained readiness suite passes 144 cases on
both ARM and x86_64 hosts with wait-shape enabled. The full serial host suite
passes 3,246 tests with 25 ignored across 173 targets. The restored normal
Linux executable exactly matches the frozen baseline SHA-256. Prototype-only
executables and disposable build caches are removed after their producers
exit; raw logs, source patch, the owned image and recovery/user data remain.

## Design references

Linux epoll distinguishes watched interests from dynamically populated ready
entries, and requires event caches to tolerate descriptor removal. The slot
bitmap here is only a parked-task candidate set, **not** an epoll ready list;
it never substitutes cached readiness for the current provider state.
[Linux epoll(7)](https://www.kernel.org/pub/linux/docs/man-pages/book/man-pages-6.13.pdf#page=3268),
[event-cache lifetime discussion](https://www.kernel.org/pub/linux/docs/man-pages/book/man-pages-6.7.pdf#page=2517).

seL4 notification badges accumulate bits rather than a reliable count of every
signal. This supports treating notifications as reasons to inspect shared
state rather than inventing an I/O completion per notification.
[seL4 notifications](https://docs.sel4.systems/Tutorials/notifications.html).

L4Re provides blocking interrupt waits and an event-buffer consumer that drains
available events around notification handling. Alter likewise keeps its
existing notification/receive mechanism, without a new periodic poll or fixed
sleep. The bitmap and all Linux wake policy remain in userland.
[L4Re IRQ wait](https://l4re.org/doc/classL4_1_1Irq.html),
[event-buffer consumer](https://www.l4re.org/doc/classL4Re_1_1Util_1_1Event__buffer__consumer__t.html).
