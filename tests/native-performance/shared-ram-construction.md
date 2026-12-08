# Batch final protection for fresh shared RAM

System V `shmat` and anonymous/memfd `MAP_SHARED` previously created/shared a
page and issued a separate protection request for every page. An inclusive
diagnostic run found long `shmat` handlers in both Surf and Xorg, independently
of readonly file-cache admission. The ordinary shared-RAM constructor now
shares all valid pages while the target's VM peers are quiescent, then applies
the mapping's uniform final rights in one existing Alpha request.

For N populated pages this changes protection requests from N to one; an
empty/beyond-EOF mapping needs none and does not stop VM peers. Source creation
and SHARE requests remain page-granular. A single page retains its original
constructor without an extra peer barrier, since no request can be amortized.
No payload copy, Kernel change, new
ABI, new backing owner or persistent index is introduced. Existing one-page
objects remain independently releasable on partial unmap and truncate.
Read-only VFS page-fault mappings and private memfd constructors are unchanged.
Fork inheritance still honors split per-page permissions through its existing
path; this optimization is limited to a fresh, uniform-rights constructor.

Before SHARE, the existing VM barrier stops runnable address-space peers and
invalidates overlapping cached guest views. Final rights are acknowledged
before those peers resume. An uncertain failed SHARE is included in rollback,
not just earlier successful SHAREs. A failed or partially applied final
protection rolls back every attempted alias. If rollback cannot be confirmed,
all live members of that VM are killed before the barrier resumes peers, as in
the existing coherent file-page failure path. An unacknowledged peer stop
performs no SHARE or permission update. Whole-VMA cleanup and exact source
ownership follow the existing constructor failure path.

## Checks

The production memfd code is exercised by `linux-readiness`. New cases compare
shared backing pointers and bytes (including nonzero offsets and a partial
EOF page), final R/W/X/none rights, one protection call, and absent EOF pages.
Injected failures cover each SHARE prefix before/after an apparent commit,
final protection before/after partial application, failed peer stop, and failed
rollback with another live VM member. Original source pages survive failures.

`tests/alter-linux/sysv-shm-constructor.c` checks initially zero RAM, RW/readonly
coherence, page-tail zeroing, inherited shared bytes across fork, IPC_RMID
lifetime and final detach for small, non-page-sized and 4-MiB segments. It logs
inclusive attach/detach elapsed time, not CPU time.

The normal Surf comparison uses the same HTTP/JS/HTTPS and loaded-window ping
fixture, six launches per variant in A/B/B/A order, snapshot writes and one
owned image. Heavy builds/tests do not overlap those VMs. Separate native
ownership checks use the final rebuilt binary, not the diagnostic executable.

## Observations

All 12 Surf launches completed window/HTTP/JS/HTTPS checks. The control and
candidate each supplied 60 loaded-window replies. Medians and maxima include
every sample, including outliers; there was no retry-until-pass filtering.

| Endpoint | Control | Batched protection |
| --- | ---: | ---: |
| Window median, ms | 10102.4165 | 9779.2545 |
| Document median, ms | 20557.484 | 19903.7815 |
| HTTPS median, ms | 2143.4495 | 2177.371 |
| Loaded-window reply median, ms | 3.978 | 4.292 |
| Loaded-window reply maximum, ms | 772.419 | 408.935 |

The window/document endpoints improve approximately 3.2%. HTTPS and the
already-short loaded median do not improve. The worst sampled reply is lower,
but hundreds-of-ms stalls remain: this does not establish a general tail bound,
commercial-OS parity, or real-hardware speed.

Window samples, ms, in execution order within each variant:

- Control: 9470.091, 10810.390, 9941.043, 9095.737, 10619.139, 10263.790.
- Candidate: 9202.757, 10538.976, 9841.749, 9163.578, 10666.852, 9716.760.

Document samples, ms:

- Control: 19109.236, 21105.624, 21146.284, 18730.695, 20009.344, 21551.046.
- Candidate: 18133.198, 19968.771, 19945.936, 18105.411, 21171.440, 19861.627.

The separate native fixture passed in both variants, as did the two-mapper
coherence check. Its 4-MiB-plus-17-byte first attachment took 238.754 ms in the
control and 173.048 ms in the initial final build (27.5% less). These are single
observations, not a distribution; detach was 157.932/150.028 ms and remains on
the original per-page path. All final protections, shared bytes, inherited
bytes, zero tails and removed-segment lifetimes passed. The initial full host
suite passed 3,187 tests with 25 opt-in cases ignored; an explicit immutable,
unmapped, streamed-source matrix passed all 64 loader/cache cases.

Control ELF: `6ef8d70f2b751eb405d0ff511f29adb02f8bfb76b9358fb8f49be1ecdb904cd2`.
Normal comparison candidate:
`bc14e272962eec042f4bd568c7e40e0ee2bda3a8dfe9267aaff32f7af09bc1ab`.
Initial final native fixture:
`c01dda8256bb53dd0026b57faef48f26c06955b0870c986b89b727268b8b21ab`.
Final binary including the singleton fast path:
`b19979ba42772ac1efcb2d24a8330210b83ae5235d7560bf6c2cf6fa75e5f04b`.
It passes the same native segment/coherence fixture and two-mapper check;
the final affected host suite passes 127 cases. x86_64/AArch64 Alter/Linux
and x86_64 Alter/FreeBSD release builds pass. Normal binaries contain no
`alter.slow`, `loader.stage`, `zero-create` or `post-dispatch` strings.
The comparison candidate predates removal of the disabled admission experiment
and the zero/single-page barrier fast paths; large shared mappings use the same
batch constructor. Full sample output and terminal producer results are under
`out/vm-peers-8t4X3i/shared-constructor-*`. No Kernel or Alpha source was changed.
