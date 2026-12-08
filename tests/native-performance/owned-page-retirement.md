# Bounded retirement of unreachable RAM-file pages

Owned memfd/anonymous/System V pages already have independent one-page Alpha
reservations. Their collector now reuses the existing caller-local release
vector instead of one IPC round trip per page. At most 17 page keys and 17
addresses live in stack arrays; the collector copies no payload and allocates
no temporary heap storage. One ordered B-tree traversal fills each bounded
batch. The existing cache, file, socket, mapping, DRM and io_uring retention
gates all run before retirement. VFS-backed files retain the original scalar
release/lease-unmap/FD-close path, including its zero sentinels and retry order.
No Kernel, Alpha or ABI change is involved.

## Acknowledgements and lifetime

A well-formed vector reply acknowledges independent releases. Only those exact
page keys are removed; failed and unattempted owners remain. The existing
Alpha shared-object release validates ownership before cleanup and returns
success only after recycling its reservation. A negative per-entry ACK thus
retains the reservation for a later collection. There is no in-handler retry
loop on partial failure. Legacy zero sentinels can be removed without an RPC.

A missing/malformed whole reply is different: any requested reservation may
already have been recycled. Alpha's native allocator can reuse that virtual
address for a *different* object before a later collection. Blindly retrying
the old VA could therefore release another allocation. Such replies quarantine
the memory object's remaining metadata and produce one diagnostic; subsequent
collection does not rerelease those addresses. Unconfirmed remaining physical
allocations are retained until the owning server restarts, not guessed freed.
This exceptional failure policy does not add a normal memory-capacity limit.

The separate SysV lifetime fix rejects a removed ID after its final detach even
if failed cleanup retained an internal memory object. Reattachment while live
attachments remain is preserved. This separates logical destruction from
physical cleanup, matching the documented final-detach lifetime in
[Linux shmctl(2)](https://www.man7.org/linux/man-pages/man2/shmctl.2.html).

## Checks

The production collector runs inside `linux-readiness`; the SysV lifetime
decisions run inside `linux-sysv-shm`. The enabled matrix passes 131 and 10
cases. An explicit `NANAMI_MEMFD_PAGE_RETIRE=0` comparison build retains scalar
retirement and also passes the affected suites; vector-specific failure cases
are run in the enabled matrix, not inferred from the disabled one.

For 0/1/2/17/18/128/1,024 sparse owned pages, collection performs zero temporary
heap allocations, releases the exact original owners and issues respectively
0/1/1/1/2/8/61 vector calls. VFS lease releases and closes remain untouched.
Fault cases cover every failed entry in a 17-entry batch, retained unattempted
suffixes, lost replies after every 0..17-entry prefix, malformed ACK masks,
legacy zero sentinels, and a model in which an already-released VA is reused
for a different owner. Quarantined retries issue no second release.

The unchanged native fixture checks zero RAM, RW/readonly coherence, fork,
partial EOF-page zeroing, IPC_RMID lifetime, final detach and concurrent file
mappers. Both scalar-control and vector candidate pass those checks. Its
4-MiB-plus-17-byte final detach took 141.661 ms with scalar retirement and
83.785 ms with vectors (40.9% less). These are single elapsed observations,
not CPU times or a latency distribution. Source creation, guest-alias releases
and PTE operations remain page-granular.

The control and candidate use identical source with only
`NANAMI_MEMFD_PAGE_RETIRE=0` versus the default changed. The same owned image
is reused only between terminal snapshot producers, with no heavy builds,
tests, profiler or other VM overlapping normal timing runs.

Control ELF: `346757d0bdc08413bdd04b856ddd15b3291fc3639a7ea6f4b2f1b6f804629490`.
Candidate ELF: `ead694b197133b465cc3f25886dde0043fa7cb4371066867b85c28a6088eb5ba`.
Native output and normal Surf comparison logs are under
`out/vm-peers-8t4X3i/memfd-retire-*`.

## Normal Surf A/B/B/A comparison

All four VM producers terminated successfully. Each variant completed six
window/HTTP/JavaScript/HTTPS checks and 60 loaded-window replies. Every sample
and outlier is retained; none was rerun until passing.

| Endpoint | Scalar control | Vector retirement |
| --- | ---: | ---: |
| Window median, ms | 9607.029 | 9905.2075 |
| First reply endpoint median, ms | 11134.1255 | 11387.4445 |
| Document median, ms | 19910.481 | 19656.6065 |
| HTTPS median, ms | 2155.844 | 2143.612 |
| Initial browser reply median, ms | 1387.167 | 1175.7005 |
| Initial browser reply maximum, ms | 2538.153 | 1449.773 |
| Loaded reply median, ms | 4.453 | 4.9185 |
| Loaded reply maximum, ms | 383.440 | 29.756 |

The worst observed loaded reply is much shorter and the isolated final detach
is faster, but the window median regresses 3.10%. The already-short loaded
median also does not improve. Document readiness is 1.28% faster and HTTPS is
nearly unchanged. This is an operation-count/retirement improvement, **not an
established startup speedup**, statistical tail guarantee, hardware comparison
or commercial-OS parity claim. Page creation and guest-alias teardown still
have their original separate costs.

Window samples, ms, in execution order within each variant:

- Scalar: 9307.816, 10838.376, 9603.624, 9090.144, 11149.270, 9610.434.
- Vector: 8938.925, 10903.801, 10032.666, 9194.199, 10655.519, 9777.749.

Document samples, ms:

- Scalar: 18084.825, 19891.955, 20031.032, 18053.849, 20043.542, 19929.007.
- Vector: 17838.548, 19674.899, 20180.150, 17994.943, 19638.314, 19732.596.

HTTPS samples, ms:

- Scalar: 2130.795, 3944.311, 2080.355, 2052.575, 2186.725, 2180.893.
- Vector: 2182.275, 2251.420, 2067.246, 2061.658, 2334.890, 2104.949.

The final default build has the same SHA-256 as the measured candidate.
The complete host suite passes 3,193 tests (25 opt-in/timing cases ignored),
including all new lifetime and retirement cases. x86_64 and AArch64 Alter/Linux
and x86_64 Alter/FreeBSD release builds succeed. All owned VM/build producers
were collected as terminal before reusing the image or retiring their caches.
