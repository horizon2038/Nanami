# Avoid invalidating poll indexes for typed field updates

DRM device updates, inotify watch/event updates and pidfd readiness refreshes
used the generic enum mutation API despite only changing fields of an existing
variant. Each generic access invalidated timer, epoll and io_uring membership
and the timer expiry bound. Later queries could rebuild unchanged indexes and
rescan timers before their already-known next deadline.

Give those callers typed mutable accessors, as already used for counters,
timers, memfd and rings. The accessors retain the same ID lookup, variant check
and caller errno; they cannot replace the enum. Actual generic replacement
still invalidates every existing hint. A failed typed lookup changes nothing.

There is **no new index, metadata field, payload copy, allocation, dependency,
syscall, RPC or guest configuration** in the final change. `Objects` retains
its previous size. Kernel and ABI are untouched. The trial memory-membership
index is withdrawn completely; `memfd.rs` is byte-for-byte unchanged.

## Final validation

Release host suites pass 241 tests on AArch64 and 241 on x86_64/Rosetta:
`linux-readiness` (149), `linux-sysv-shm` (5), `linux-task-watch` (10),
`linux-unix` (68) and `linux-drm` (9). Linux and FreeBSD Alter cross-build for
x86_64 and AArch64. Normal x86_64 Linux ELF SHA-256:
`80c9067746ac546e314d6a38800f5bb81432253ae3162e553ab21ef0e5bad78a`.

The new mechanism test fills all 256 object slots, with one timer, epoll and
ring. It warms indexes and the timer bound, then performs 100 DRM/inotify/pidfd
field updates and queries. Each membership query visits only its one member,
not 256 variants; timer expiration does no extra work before its deadline.
Wrong/missing typed IDs preserve those facts. The real timer still expires at
the expected deadline. These are metadata-work checks, not CPU accounting or
an application-speed multiplier.

A separate final 4-CPU/4-GiB x86_64 TCG snapshot VM runs the unchanged real
`file-mapping.c` fixture. Its producer exits zero and both `FILE-MAPPING-PASS`
and `FILE-MAPPING-STATUS=0` are present. It checks shared zero backing, private
fork/COW, huge lifecycle, shared-vfork/exec, demand stack/ELF handling, snapshot
reuse, copyout faults, readlink kinds and rooted opens. The runner restores the
previous normal Alter and original six-fixture session with exact readback
after collecting the terminal producer. `typed-object-native.log` retains
every subcheck and its raw log path.

Evidence, frozen ELFs and owned runners use `out/vm-peers-8t4X3i/typed-object-*`.
The previous normal Alter is
`421f346d56d9a1fb75228a94a3eadb187169f61fca595a6f1ec0f15e335ed33e`.
The same normal Alpha/Booter remain
`f4ef37df11c58ad3d391ccdc3d8ca005531572e152293191418ee5ea3bf02e81` /
`88b46ff1b89041982fa3ff748454920376ed4b096f2221391c7850dd217999c3`.

## Reusing timer and display deadlines

The expiry pass now shares its next deadline with alarm programming.
A known empty queue and an unknown minimum have separate states. A new
timer or page flip can lower a known minimum. Removing the earliest
deadline, even in a tie, makes the minimum unknown until the next pass.
The same applies when a caller takes a mutable timer or enum reference.
Reading an expiration count leaves the deadline intact.

In `linux-readiness`, eight repeated deadline queries over three armed
timers went from 24 member visits to zero after the first query.
The 100 typed-update rounds above went from 100 visits in deadline
queries to zero. Eight counter replacements with one timer went from
25 counted inspections to 16, the same count as with no timer. The
remaining 16 are insertion and moved-slot checks. These counts describe
the operations in the tests. They do not measure playback speed.

## Final normal-browser comparison

Four uninstrumented 4-CPU/4-GiB x86_64 TCG snapshot VMs use old/new/new/old
ordering, three stock Surf launches each. All twelve launches finish the same
HTTP/JS/title, HTTPS, EWMH and cleanup checks. No host build/test, profiler or
second VM overlaps elapsed measurement. The Kernel, Alpha, Booter, packages,
Xorg configuration and launch script are identical between conditions.

| Final median endpoint | Previous normal | Typed accessors only |
| --- | ---: | ---: |
| Window, six samples each | 5497.2875 ms | 5462.6270 ms |
| First ping from launch, six each | 6053.9515 ms | 5988.8930 ms |
| Document/JS title, six each | 12049.3725 ms | 10705.0070 ms |
| Subsequent HTTPS, six each | 1491.1520 ms | 1521.7435 ms |
| Loaded EWMH reply, sixty each | 3.8965 ms | 4.1700 ms |
| Maximum loaded EWMH reply | 7.8050 ms | 6.7310 ms |

Window time is about 0.63% shorter, not evidence of a substantial launch gain.
The document control contains a 17837.942-ms observation and its six-sample
median is correspondingly sensitive; do not advertise its roughly 11% median
change as an established document speedup. Loaded-reply median is worse while
its maximum is lower. This is a mixed, small sample, not practical-hardware
parity, a paint-latency result, or proof of a whole-browser speedup.

The accepted change removes provably unnecessary index/bound invalidations
without adding state; its benefit is not claimed to dominate this workload.
All raw observations, including the unfavorable ones, remain in
`typed-object-surf-{baseline,candidate}-{a,b}.log` and
`typed-object-surf-analysis.json`. Actual frame rendering, real hardware and
the full performance objective still need stronger evidence.

## Rejected extra membership index

An initial prototype added memory membership to the existing slot-bitset
scheme and used it in memfd lookup/enumeration/cleanup. It passes semantic
checks, including independent linear-order mutation models, and eliminates
irrelevant variant inspections in controlled zero/two-memory-object cases.
However, it adds 40 bytes of per-server metadata and has no demonstrated
whole-browser benefit. A refinement combining it with the typed accessors
does not establish that benefit either. Remove the index and its dedicated
tests instead of retaining more state merely because mechanism tests pass.

Each comparison uses four uninstrumented 4-CPU/4-GiB x86_64 TCG snapshot VMs,
three stock Surf launches each. Initial order is old/new/new/old; refined
order is new/old/old/new. All 24 launches finish HTTP/JS/title, HTTPS, EWMH and
child cleanup with zero producer status. No profiler, host build/test or second
VM overlaps elapsed measurement. Same Kernel, Alpha, Booter, configuration and
guest packages; only the frozen Alter is changed and read back between
terminal producers.

| Rejected trial, median endpoint | Previous normal | Prototype |
| --- | ---: | ---: |
| Membership only: window, six each | 5456.9385 ms | 5569.1535 ms |
| Membership only: document, six each | 10644.3550 ms | 10640.8715 ms |
| Membership only: loaded reply, sixty each | 3.4580 ms | 4.2140 ms |
| Membership + typed: window, six each | 5463.6130 ms | 5463.6260 ms |
| Membership + typed: document, six each | 10755.9445 ms | 10750.6515 ms |
| Membership + typed: loaded reply, sixty each | 3.8475 ms | 4.1235 ms |

These data do not show a speedup; the loaded-reply medians are worse. Nor do
they isolate a causal cost of the bitmap versus every other timing difference.
Neither trial's numbers are attributed to the final typed-only executable.
Raw logs/analyses use `memory-membership-surf-*` and
`memory-membership-refined-surf-*`. Their distinct ELF hashes are
`5fe0cab5dae909bc5f3d4bcba2f3abbdabc8a343f2a52bc47cc0865f42bbb77e` and
`c5e7203cd17e2088d88c9ae0c2a47398c43e64a95da7d23b491157c936be7619`.

Both prototypes also pass the real `file-mapping.c` regression separately;
those results do not substitute for validation of the final executable.
The ordinary writable-file MAP_SHARED gap remains unchanged. There is no
claim of practical-hardware performance parity or complete Linux compatibility.

## Storage discipline

Reuse the single owned `functional.img`; every VM uses a QEMU disk snapshot.
User images, USB data and recovery files are untouched. No additional multi-GiB
image is produced.

After completed GL attribution and independent re-symbolization, retire the
reproducible `callsite-gallium.debug` download (65,544 allocated KiB, about
64 MiB). Its associated producers are terminal and collected and no handle
is open. Preserve the actual ELF, resolved sites, raw captures, Build ID,
download URL and SHA-256 in `memory-membership-retired-symbols.txt`.
After all corresponding producers terminate and are collected, also remove
the two rejected prototype ELFs (2,316 allocated KiB), preserving their hashes
and raw evidence. Total retired in this cycle is 67,860 allocated KiB, about
66 MiB. Preserve the current and previous normal Alter executables for future
comparisons; `typed-object-retired.txt` records the exact owned targets.
