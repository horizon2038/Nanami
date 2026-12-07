# VM-peer lookup and barrier scratch

Only Alter's user-level state and consumers change. The Kernel, A9N ABI,
Alpha, Booter, cache budgets and guest packages do not change in this trial.
Immutable source streaming remains off in both builds.

## Representation and lifetime

Each managed task stores a 16-byte set of its VM group's managed **slot**
indices, not truncated PIDs. Current process tables have 128 slots. Install
initializes an independent singleton; CLONE_VM joins the freshly installed
child, exec detaches it and reap removes it from surviving peers' sets.
Exited but unreaped rows retain their membership and resource ownership.
Neither a live original VM owner nor a PID-to-slot coincidence is required.

Updates touch only group members. Queries enumerate set bits in ascending
slot order without an allocation or full-table scan. Larger tables and
unindexed/imported rows retain the full-table fallback, not a new process
limit. An opt-out `NANAMI_VM_MEMBER_INDEX=0` preserves scan selection.
Consumers still check current PID/group, exited, prepared, parked and signal
state; none of these transient eligibility decisions is cached.

The index serves VM-quiescence and cold-view checks, shared-private markers,
program-break synchronization and exec's VM-owner check. Break synchronization
copies only the three needed words, not an entire managed-process record.
Thread liveness still scans by TGID: a nonleader exec can detach its VM while
retaining TGID, so VM membership is not a thread-group index. A dedicated
regression covers this boundary.

## Stop bookkeeping

Up to eight planned `(PID, PCB)` pairs live in initialized stack entries.
Larger groups spill to a fallible vector; there is no new peer-count limit.
Only initialized inline entries are copied on the first overflow. All scratch
growth completes **before** any peer is suspended, so allocation failure
returns EIO without leaving a stopped task unrecorded.

Eligible peers are still stopped in ascending slot order. A failed STOP
resumes only the acknowledged prefix, in reverse; the unacknowledged failed
target is never resumed. Operation failures also resume the acknowledged
peers. Failed resumes keep the existing kill policy. No handled parked wait
is stopped or replayed, and the COW/rights/Frame checks remain authoritative.

## Structural and functional evidence

- Production set updates are checked against an independent full-table oracle
  through creation, clone, exec, exit/reap, owner loss, large PID values and
  slot reuse, including tables of 129/257 slots and later shrinking.
- A 128-slot table with a three-member group enumerates 30,000 candidates over
  10,000 queries instead of 1,280,000. This is lookup work, not an app multiplier.
- Allocator observation verifies zero scratch allocations through eight
  stopped peers, and correct overflow through 127 peers. Injected scratch OOM
  performs no STOP or mutation; STOP failures around/after overflow preserve
  exact acknowledgement and resume order.
- The real suspended installer/resource-sharing code is exercised with
  exited-but-unreaped peers, owner removal, independent exec and reused slots.
- QEMU runs the integer-only `threads.c` and `fork-readonly.c` fixtures three
  times each: shared VM/FD/FS, TLS, clear-child-tid, futex/signalfd, owner exit,
  group exit, readonly fork/descendant isolation, and parked/running VM peers.

Final host suite: 3,162 passed, 24 opt-in cases ignored across 171 targets.
Linux x86_64/AArch64 and shared FreeBSD x86_64 release builds pass.
No host build/test runs during normal timing VMs.

## Frozen normal comparison

Owned snapshot copies use four CPUs, 4 GiB, x86_64 TCG, AHCI and the same Debian
rootfs. Four normal VMs run baseline/candidate/candidate/baseline, three stock
Surf launches each, checking HTTP/JS title/callback, HTTPS, EWMH and cleanup.
Only Alter differs; values from the canceled preliminary trial are excluded.

| Executable | SHA-256 |
| --- | --- |
| Unchanged Kernel, extracted from both images | `42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887` |
| Same Booter/Alpha embedding, extracted from both images | `b2dbf6c22e841df40fa006302b41ad8a76d10372c5561486e5bb3aea29ab7fe6` |
| Baseline Alter | `3912e837450220aeb166b82aab41891e101bc1c93c0da05443860e04a510ffdb` |
| Candidate Alter | `32e708db768b71906410719d153c816cd2b9950e7b09e837635b5f8d3cda19bb` |

All twelve final launches pass the functional checks. Medians are from six
launches per build; loaded replies have 60 samples per build.

| Observation | Baseline | Candidate |
| --- | ---: | ---: |
| Window | 11.4581455 s | 11.9671505 s |
| First reply since launch | 13.0211135 s | 14.189714 s |
| Local document / JavaScript title | 24.651290 s | 23.6316775 s |
| HTTPS navigation | 2.500591 s | 2.679451 s |
| Loaded EWMH reply | 5.698 ms | 4.623 ms |
| Maximum loaded EWMH reply | 37.460 ms | 857.342 ms |

Window samples, in run order:

- Baseline: 10.295134 / 11.899382 / 11.638002 / 11.116950 / 12.416075 / 11.278289 s.
- Candidate: 11.418510 / 12.568567 / 11.763160 / 10.753458 / 12.171141 / 13.046039 s.

Document samples, in run order:

- Baseline: 22.306128 / 24.745547 / 22.532304 / 25.240693 / 25.908671 / 24.557033 s.
- Candidate: 23.510341 / 23.438999 / 23.753014 / 21.458248 / 25.120710 / 26.546567 s.

Document and loaded-reply medians improve 4.14% and 18.87%, while window and
first-reply medians regress 4.44% and 8.97%. The per-VM samples vary, and the
large candidate reply outlier remains important. These mixed observations do
**not** prove an overall desktop startup or responsiveness win. Final
post-close free RAM is 2,856,512 / 2,840,056 KiB in baseline VMs and
2,846,316 / 2,847,344 KiB in candidate VMs.

The structural improvement is retained: exact membership reduces unrelated
candidate traversal, common barriers allocate no scratch heap, and scratch
OOM fails before suspension. No service RPC, permission/COW check or copying
operation is skipped to obtain those reductions. Commercial-OS-class speed
and acceptable application tail latency are not established by these results.

Evidence: `out/vm-peers-8t4X3i/` contains frozen ELFs/source copies, host and
QEMU producer logs, preparation scripts and exact temporary-log paths. User
images and USB devices are not used. The original `comparison.log` trial was
deliberately stopped while reviewing the TGID/VM boundary; its superseded
candidate is not performance evidence for the final implementation.
Older generated image copies are retired after measurements to bound disk
use; the current baseline/candidate/functional images and small source, ELF
and log evidence remain. Regenerable Alpha build caches are also disposable;
USB recovery metadata and user images are not cleanup targets.
