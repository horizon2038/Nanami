# Bounded large private file mmap in Alter/Linux

This change removes a service-loop head-of-line stall, not a Kernel policy.
The original synchronous reproduction is recorded in `mmap-concurrency.md`.
The production implementation is `linux/deferred_mmap.rs`; the guest still
issues one ordinary mmap, not the experimental application's MAP_FIXED loop.

## Work and ownership

The first path covers regular, private R/RX mappings without MAP_FIXED or an
address hint, when both length and file size exceed the existing snapshot
cache budget and the target has one live managed VM member. Other mappings
retain their existing paths. Cache budget, image size and application packages
are not increased. There is no new application mapping-size/process limit.
Failure to allocate the optional queue/worker or pin an extra native FD falls
back before changing guest mappings; a full FD table does not create a new
mmap failure just because an optimization needs a duplicate.

One lazily started native actor submits an ordinary Work Call to Alter. Each
request reads and initializes at most 2 MiB before replying; remaining jobs
rotate through a fallibly reserved VecDeque. Only small job metadata moves;
file data goes directly from the existing read window into target backing.
Short reads retain the existing bounded partial-page buffer. There is no
read-window pointer across dispatch, whole-file staging buffer or per-piece
fstat/process-table clone. Each piece restores the previous reader context.

The mapper's original syscall context is retained separately, its reply is
dropped through the existing Park/Receive path, and final register publication
and resume use the existing deferred-completion APIs. The whole VMA and copied
file-origin proof are committed only after initialization. A native duplicate
pins the original OpenFile/read grant independently of the guest FD table.
The descriptor is closed once on completion, failure or cancelled-job removal.

PID, PCB, VM identity and the wait marker are checked before using a job.
Exited/reaped/reused targets are never dereferenced, unmapped or resumed by it;
Alpha owns their frame reclamation. Live partial failures use ordinary unmap
cleanup and return the error. Normal signal handlers are deferred until the
noninterruptible mapping completes; SIGKILL remains effective. VM barriers
exclude the accepted wait rather than Suspend/replaying its syscall. No
multi-task VM barrier is held across dispatch.

The actor's wake port is deliberately unbound. A notification arriving before
its last Work reply remains pending and cannot interrupt that Call. Queue state
is authoritative; a stale/coalesced wake permits one empty call. There is no
idle polling, busy wait or fixed millisecond sleep. An active-job five-second
one-shot health check shares Alter's existing deadline scheduler. An exited
actor fails pending jobs with EIO and disables this optional path, rather than
leaving guests parked. With no pending work it arms no alarm.

The helper embeds position-independent x86_64/AArch64 integer-only code and a
minimal ELF serializer: one RX code page plus the writable IPC page required
by the existing native loader. It needs no extra package, installed copy of
Alter, heap or runtime TLS. The first native trial correctly failed because a
minimal ELF omitted `__ipc_buffer_start`; supplying the required symbol/page
fixed the helper without changing Alpha/Kernel/ABI. Parent slot 34 is distinct
from services 20–33 and managed PCB slots beginning at 40.

## Validation and scope

Unchanged Kernel SHA-256:
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.
Unchanged Booter (including the same user Alpha):
`b2dbf6c22e841df40fa006302b41ad8a76d10372c5561486e5bb3aea29ab7fe6`.
Baseline Alter:
`46b8f795ebd628d1e024bd984a88f6387a4625032167bc84cff1e2fb9a8ba452`.
Measured browser candidate (before the optional-FD failure fallback refinement):
`81458f4210c6b9698cc0b024ea078f2fd4d0c34029bec50e68da4e27911357a5`.
Final binary with that optional-FD fallback:
`e4a0d1f9aae245879ff571be7a90948083a5d825a3991a7cab817858fd4d8114`.

The embedded-actor native gate completes 48 useful 2-MiB construction/release
steps, 70 PING replies, all 48 progress transitions and 68 PINGs during work.
Its observer retains the exact-injected-ELF entry patch solely as a test
fixture; the production worker no longer uses that technique. Linux x86_64,
Linux AArch64 and FreeBSD configurations build. Only x86_64 executes here.

The unchanged integer-only `mmap-latency.c` fixture passes twice with the
integrated path. These first measurements use candidate `e8cd320d…`; the final
candidate additionally restores mmap's strace result reporting (off normally).
For eight 96-MiB-plus-17-byte whole calls, mapper elapsed observations are:

- 147.845 / 143.674 / 117.730 / 119.686 / 145.266 / 124.851 / 111.775 / 118.137 ms.

Their longest independent-sibling intervals are:

- 9.587 / 29.812 / 5.135 / 5.817 / 9.450 / 17.294 / 5.115 / 5.515 ms.

The sibling completes 26–30 intervals per call, versus 2–3 in the synchronous
baseline experiment. Both runs check data/holes, partial EOF zeroes, syscall
return and release. The 2-MiB experimental app-side control also still passes.
These small local sparse-file TCG observations are not hardware/browser parity,
I/O latency guarantees, painted frames or a bound in milliseconds. The bound
is useful bytes per service step; an individual storage RPC may still wait.

`mmap-cancel.c` passes eight in-flight inherited-FD-close cases plus sixteen
SIGKILL/reap cases in one VM, with repeated task-slot reuse and data/zero checks
on the surviving mappings. It asserts the map has not already returned before
the parent closes/kills. An initial fixture used unsupported CLONE_FILES without
CLONE_VM; it was corrected to existing fork semantics, not used to justify a
new clone implementation. Thus this native test does not claim another thread
closed the mapper's own shared-table FD. The state-machine tests check the
pinned descriptor/once-only close, dead/reused target, rollback, helper failure,
startup failure, authenticated requests and round-robin jobs. Other tests cover
partial-piece offsets/reads/EOF and deferred signal/quiescence behavior.

Only the three existing owned test images are reused; all QEMU writes remain
snapshots. User images, USB devices and recovery metadata are untouched.

The final full host suite passes 3,178 tests with 25 explicitly ignored cases
across 172 targets (including doc tests). Final Linux x86_64/AArch64 and FreeBSD
builds pass. The final binary also completes both the unchanged latency fixture
and all 24 cancellation/inherited-close cases in one new snapshot VM. Its
functional image's Alter, Kernel and Booter bytes are extracted and verified
against the hashes above after the VM exits.
The final binary's four whole-map elapsed observations are
143.685 / 140.225 / 115.659 / 112.282 ms, with sibling maxima
9.700 / 20.309 / 5.371 / 5.171 ms and 27–29 progress intervals per call.
After all producers exit, 721.1 MiB of disposable test cache and obsolete
generated ELF copies are removed; source, user images and USB recovery files
are retained.

## Normal browser comparison

An unprofiled baseline/candidate/candidate/baseline sequence runs three stock
Surf launches in each fresh four-CPU/4-GiB TCG VM (six per variant), without
concurrent host builds/tests/VMs. It uses the same Xfce session, local HTTP/JS
fixture, title completion, EWMH pings and navigation to `https://example.com`.
The baseline image is refreshed to the exact `46b8f795…` Alter for this trial;
it no longer contains the older baseline used by earlier experiments.

All six candidate launches pass. Five baseline launches pass; baseline B's
second launch maps a window and answers its first ping but times out waiting
for the document title (`status=7`). Preserve that failure rather than retrying
until success. The comparison producer exits nonzero because its strict
all-checks-pass guard detects this baseline failure; all four VM producers
have completed and shut down. No baseline run is silently replaced.

| Elapsed endpoint / sample median | Baseline | Candidate |
| --- | ---: | ---: |
| Window map, n=6 each | 13,227.705 ms | 12,846.028 ms |
| Launch to first ping, n=6 each | 15,945.154 ms | 15,187.634 ms |
| Launch to document title, n=5 / n=6 successful endpoints | 27,374.862 ms | 25,835.815 ms |
| HTTPS navigation to title, n=5 / n=6 | 2,772.517 ms | 3,006.894 ms |
| Initial ping round trip, n=6 each | 2,265.948 ms | 1,968.343 ms |
| Loaded ping round trip, n=50 / n=60 | 3.776 ms | 3.713 ms |
| HTTPS ping round trip, n=5 / n=6 | 49.865 ms | 83.888 ms |

Loaded-ping maxima are 877.825/941.846 ms; HTTPS-ping maxima are
249.453/508.516 ms. HTTPS is not an improvement, and the unequal successful
document samples must not be mistaken for a clean paired comparison. Window
mapping changes by only about 2.9%; this is not an order-of-magnitude browser
speedup or commercial-OS parity. The clear result is removal of the isolated
large-mmap head-of-line stall, while browser/network/response bottlenecks and
long-tail pauses still require further work.

## Disjoint leases and busy-dispatch health

Deferred jobs now capture the existing BeforeMmap proof before reserving their
range. Admission has one live VM user, whose original fault remains parked.
Only successful completion with the same PID/PCB/VM/wait identity rebases Ready
leases from the exact old generation outside that range. Foreign owners and
newer generations are untouched. Failure, cancellation, death and reused slots
never revive a lease. This avoids reacquiring unchanged read/write page grants
after a successful large mapping; it does not retain a provider-window pointer.

A continuously nonempty IPC queue can delay the bound alarm notification.
Useful dispatch progress therefore checks the same active-job deadline once
per 64 events. No pending job means no clock RPC; setup and a successful health
check reuse their fresh timestamp instead of querying again in that event.
The existing five-second deadline, process-status check and EIO completion are
unchanged. This is not an idle loop, extra periodic timer, fixed sleep or Kernel
change, nor a guaranteed millisecond response bound.

The final Alter ELF is
`94540c66f9df31fec1aa504652d365c241ed74c740056df0f6f1d1ec07bf59e0`.
Its Kernel and Booter hashes still match those above. Linux x86_64/AArch64 and
FreeBSD builds pass; only x86_64 executes here. The serial full host run passes
3,180 tests, with 25 ignored cases across 172 targets. After the final redundant
clock-RPC refinement, both affected targets pass 55 tests (11 controller, 44
real read/write-window effects). The initial incorrectly parallel full-host
invocation failed four existing shared-global heap mocks; its failed log is
retained separately, and the documented serial invocation passes.

The final snapshot VM passes the unchanged latency fixture, two simultaneous
cold-file mappers with holes/EOF-padding/unmap checks, and all 24 inherited-close
and kill/reap cases. Its four 96-MiB-plus-17-byte whole calls take
130.383 / 102.126 / 106.930 / 100.994 ms, with sibling maxima
8.975 / 4.663 / 5.684 / 4.751 ms. These are final correctness-run observations,
not a new controlled speedup comparison. A 32-MiB cached fill still produces an
83.342-ms sibling interval: that path remains synchronous. The attempted cache
extension, mixed browser results and its removal are recorded separately in
`cached-file-mmap-trial.md`; no unproved cache extension is enabled by default.
