# Alter/Linux dynamic-loader regression

[CPU feature reporting](../native-performance/linux-cpu-info.md) records
short Linux reads, CPUID parity and guarded SSE3 execution in
`cpuinfo-x86_64.c`. The [CPU list test](../native-performance/linux-cpu-info.md#reading-cpu-lists)
checks system-wide CPU counts before and after restricting the caller.

`anonymous-hole.c` checks write-first anonymous pages, zero padding, fork/COW,
protection changes, shared fixed replacements and a sparse 256-GiB reservation.
After timing, it allocates six 1-MiB mappings, writes every page in the first
four and checks zero padding and fork isolation across all six.
Two threads then race their first stores to opposite ends of 256 sparse pages.
Both stores must survive each fault and untouched bytes must remain zero.
Build it with `build-glibc-fixtures.sh` and run `bin/anonymous-hole` in a disposable x86_64 guest.

`anonymous-handoff.c` interleaves two threads' anonymous 4 KiB and 2 MiB
reservations. One thread releases a range after its peer leaves it untouched,
writes to it, or reads a pipe into it. The test checks both `mincore` and
an actual faulting load after each release. Build with
`gcc -O2 -pthread anonymous-handoff.c -o anonymous-handoff`. Run it together
with `reservation-lifetime` in both isolated and UtD launches on 1 and 4 vCPUs.
Require status zero and `ANONYMOUS-HANDOFF-PASS`.

Build `gcc -O2 -Wall -Wextra -Werror -pthread anonymous-peers.c -o anonymous-peers`.
Run `./anonymous-peers` in the same four configurations. Four threads touch
different bytes on the same first and last pages of a 2 MiB reservation.
Each of the 96 rounds starts with stores, loads followed by stores, or
a pipe read racing three stores. After both pages fault in, the test checks
all bytes on both pages, including the untouched zeroes. Require status
zero and `ANONYMOUS-PEERS-PASS`.

`file-sync-progress.c` alternates fsync and fdatasync on a dirty file. A
child repeatedly asks the Linux controller for its process group. Build with
`cc -O2 file-sync-progress.c -o file-sync-progress` and run on a writable
ext2 test disk. Each line reports the entire sync duration in nanoseconds
and the number of child calls that started and finished within the middle
half of that interval. Compare multiple slow syncs with the queue enabled
and disabled. Short intervals may give the child no time to run. A sampled
count of 65536 means the recording buffer filled. `gap_ns` is the longest
interval within the sync without a recorded probe completion, including
both edges. It includes scheduling delay and the cost of reading the clock.
Discard saturated samples when comparing gaps. Exit zero checks file
contents, successful sync and process group stability independently of timing.
Run again with `--statx` to measure a warmed descriptor on a different file
on the same mount. This checks inode, type and size on every call and exposes
any remaining waits at the filesystem even when the controller can make progress.

Build both Alter/Linux and POSIX with `NANAMI_POSIX_QUEUED_IO=sync`
(the default on x86_64) to park only fsync and fdatasync callers. This
mode shares one control page and leaves reads and writes on their existing
paths. Compare duration and gap against `NANAMI_POSIX_QUEUED_IO=0`.
The sync caller can wait longer under load. If ext2 cannot register
asynchronous completions, POSIX performs the sync directly. The separate
`=1` transfer mode retains its usual queue ordering.

`ext2-bulk-read.c` checks cached data across large reads and a partial
overwrite spanning two 4 KiB blocks. Build it with
`cc -O2 -Wall -Wextra -Werror ext2-bulk-read.c -o ext2-bulk-read`.
Run `./ext2-bulk-read /tmp/bulk.dat` on a disposable ext2 guest with
at least 12 MiB free and an unused output path. The program verifies
five passes over 325 blocks, reads beyond the cache capacity, then
checks the full file and EOF after fsync and reopen. Expect exit 0 and
`BULK-READ-PASS`. After syncing and stopping the guest, extract the file
from the snapshot and compare it with the output of the same program
on the host. Both files are deliberately left for this comparison.

`queued-io-peers.c` checks regular-file reads into a private mapping after
fork. A sibling thread maps, protects and unmaps a separate page. The child
checks the bytes and file position for read, pread and readv. The parent
checks that its own pages retain their original contents.

Build with `cc -O2 -pthread queued-io-peers.c -o queued-io-peers`. Run in a
writable ext2 directory in the Debian guest. For the queued path, enable
`NANAMI_POSIX_QUEUED_IO=1` on Alter and POSIX, and
`NANAMI_POSIX_QUEUED_VECTORS=1` on Alter. Check the Alter queue registration
in the boot log, process exit zero and `QUEUED-IO-PEERS-PASS`. The guest
workload exercises scheduling races. The native tests in `linux-queued-io`
control the exact order of mapping changes and provider completions.

`deferred-protection.c` checks RX/R transitions, EOF padding and fork/COW.
The proposed journal was rejected after slower stock-Surf results.

The optional large-file case maps a private RX file of 65 MiB plus 17 bytes.
The first access to its last page must execute a function that returns 42.
The test then checks EOF padding and the parent's bytes after the child
changes its private copy. Build in this directory and run in a disposable
x86_64 guest with writable `/tmp`. Expect `DEFERRED-PROTECTION-PASS` and
exit status zero. Omit the define to run just the original timing cases.

```sh
cc -O2 -fno-stack-protector -ffreestanding -nostdlib -static -no-pie \
    -DNANAMI_LARGE_EXECUTABLE deferred-protection.c signals-x86_64.S \
    -o deferred-protection
```

[Pipe request/reply bursts](../native-performance/pipe-capacity.md) records
`pipe-duplex-burst.c`: forked two-pipe traffic, payload integrity and wait/reap,
including the previously deadlocked GStreamer-sized exchange.

Managed wait deadlines
records `managed-deadlines.c`: fork/reap repetition, stopped-child deadlines,
timerfd/poll and continue delivery. It is an optional freestanding functional
fixture; the derived deadline index tested alongside it was rejected.

[ELF initial working set](../native-performance/elf-initial-working-set.md)
records `small-file-elf.c`: small-file cold reads, fixed RX remaps, EOF and
fork/COW. Its optional `SMALL_ELF_MAP_BENCH` mode separates fixed-work timings
from stock Surf observations; neither is an OS-wide speedup claim.

[Stable mixed-provider readiness](../native-performance/stable-fd-readiness.md)
records `mixed-wait-fds.c`: unrelated UNIX traffic with shared-table dup2 and
close_range(CLOSE_RANGE_UNSHARE). It is an optional static fixture, not a
default-image package. The report separates fixed-work and stock Surf results.

[Write-fault provenance](../native-performance/write-fault-provenance.md)
records `fault-peers.c`: missing private stores with live CLONE_VM readers,
followed by zero-COW admission and coherent reads. It is an optional static
fixture, not a default image package; the linked report includes its build.

`copyout-peers.c` checks real syscall copyout with three runnable CLONE_VM
readers, fork/zero COW isolation, permission revocation and fixed shared/private
replacement. Build it with `threads-x86_64.S` and `signals-x86_64.S` using the
integer-only static command below; it is not included in the default image.

`fork-cow-write.c` checks write-first access to a fork child's deferred COW
tail with three live CLONE_VM readers. It verifies the child's new bytes,
unchanged neighboring bytes, parent isolation and complete joins/reaping.
After reap, the parent writes across the former aliases around a read-only page,
restores that page's write access and checks the original and modified bytes.
Build it with `threads-x86_64.S` and `signals-x86_64.S` using the same static
command; it is an optional functional fixture, not a default-image package.

`discard-peers.c` checks repeated MADV_DONTNEED with a live CLONE_VM peer.
It verifies an empty PROT_NONE reservation with mincore, writes at both ends
from the peer and discards the same rounded 64-page interval again. Both
neighbors must survive. A final 65-page discard checks the larger range.
Build with `threads-x86_64.S` and `signals-x86_64.S` using the static command
below.

[Coalesced source construction](../native-performance/coalesced-file-sources.md)
records `source-cohort.c`: four cold 96-MiB mappers, cancellation, per-piece /
per-version byte patterns, independent R/RX aliases and private writes.
Build it with `signals-x86_64.S`; it is an opt-in native fixture.
Adding `-DSOURCE_COHORT_READONLY` reopens the prepared file readonly before
forking, exercising positioned-read grants as well as descriptor reuse.
Adding `-DSOURCE_COHORT_EVICTION` also checks reading/COW after cache pressure
retires and recycles the original source owner while all four aliases remain.

[Completed large-file sources](../native-performance/completed-file-sources.md)
records the bounded readonly/RX construction, actual Surf comparison and
`large-source-peers.c` regression. Build that integer-only fixture with
`threads-x86_64.S` and `signals-x86_64.S`; it exercises shared-FD reuse and
concurrent VM mutation during a cold 96-MiB mapping, without adding packages
to the default image.

[Shared-file protection batching](../native-performance/file-page-protection.md)
records the normal focused comparison and native sparse-mapping regression.
Private-paging trials
records the rejected startup variants; none is enabled in production.

## Surf launch and event-loop observations

`surf-performance.c` launches Debian's unmodified Surf, discovers its mapped
X11 window by WM_CLASS and checks actual EWMH ping replies. Window visibility,
event-loop responsiveness and rendered-page completion are different endpoints;
this fixture does not describe a ping as a painted frame. Link the fixture with
the existing glibc startup assembly, guest libX11 and libc, and run it in a
disposable desktop guest. Its optional second argument `time` requires Alter's
`syscall-scope` feature and writes the diagnostic packet to `/tmp/surf-scope.bin`.
Normal latency comparisons must omit that feature, keep the Kernel, rootfs and
VM resources identical, and vary only the components under test. A separate
HTTP server can observe the page's JavaScript
callback. Source images and physical USB media must remain unchanged.

To exercise the WebKit worker FD regression, run
`python3 tests/alter-linux/serve-surf-performance.py` on the host and
`surf http://10.0.2.2:18086/workers` inside the disposable desktop.
The form posts only a fixed test value and follows a local 303. Require
the title `Workers complete`, visible sample images, and a successful
`GET /workers/done` after all 36 workers reply and the page scrolls.
A failed callback, a crashed web process or missing completion fails this
test. This standalone regression does not contribute latency samples.

For separate document/JS and real HTTPS endpoints, start
`python3 tests/alter-linux/serve-surf-performance.py` on the host, then run in
the disposable QEMU user-network guest:

```sh
nanami-surf-perf http://10.0.2.2:18086/page normal 60000 nanami-js-ready \
  https://example.com 'example domain'
```

The third argument is a timeout in milliseconds (at most 120000). The fourth
is a lowercase title marker: this page publishes it only after JavaScript
receives the independent server's `/rendered` acknowledgement. The optional
fifth/sixth arguments navigate using stock Surf's UTF8_STRING `_SURF_GO`
property and await a distinct HTTPS document title. `SURF-DOCUMENT-NS` is
elapsed from process launch; `SURF-HTTPS-NS` is from the later navigation
request. The fixture takes ten `loaded` event-loop pings and one `https` ping.
These title/JavaScript endpoints still do not establish painted-frame/input
latency; a loaded-page ping must not be confused with the much slower initial
browser ping. Without a title argument, the third argument instead controls
the legacy post-ping render grace (10000 ms by default). Timeouts fail the run,
and discarded/incomplete trials must remain separate from successful samples.

Earlier startup captures used unverified local-counter ticks; those values
must not be converted to seconds or described as CPU time. The current
[monotonic dispatch capture](../native-performance/monotonic-syscall-scope.md)
uses timer-service nanoseconds and separates measured handlers from the
unmeasured remainder. Startup responsiveness remains variable. A larger
snapshot cache and 64-KiB/2-MiB private-file demand-loading trials worsen launch
latency and were removed, not enabled as defaults. The later
grouped page-key indexes
were also rejected after ordinary browser regressions.

Whole event-loop intervals
further separates faults, notifications, mmap continuations and reply/receive
gaps. It does not classify the gaps as idle or Kernel CPU time.

Receive-gap provenance
adds bounded histograms/message observations and an optional host-only
receive-window code filter. It distinguishes long gaps from processing costs.

Concurrent loaders now keep independent, generation-checked remap hints per
VM group. Eviction only loses a hint; all identity/size/offset, permission,
COW and rollback checks remain. `linux-file-remap` and `linux-private-memory`
exercise isolated invalidation, CLONE_VM, stale generations and failures.

`linux-scheduler` checks normal-policy setters/getters, Linux priority bounds,
PID/domain validation and guest-memory failures. Realtime changes return EPERM
rather than pretending to grant native authority. `posix-io` also verifies that
dup2-created regular files at descriptors 0, 1 and 2 retain positioned I/O,
instead of being misclassified as console placeholders. Rebuild the POSIX
server in the rootfs as well as Alter to receive that fix.

## Kernel ABI boundary and Debian performance

Performance work uses the existing Kernel ABI only, without native execution
accounting extensions. `getrusage`
(x86-64 syscall 98, AArch64 165) returns EOPNOTSUPP for RUSAGE_SELF (0),
RUSAGE_CHILDREN (-1) and RUSAGE_THREAD (1). Other selectors, including
the wait-internal value -2, return EINVAL. The virtual CPU clocks cannot
separate user and system execution. `linux-resource-usage` checks this
boundary. The compatibility records from wait4 and waitid still contain
zeros for untracked resource usage.

### Orphan process groups and native resource lifetime

Alter now reparents children when their parent's final thread exits. Previously
the dead parent's PID remained in child metadata after it was reaped; nobody
waited for those orphans, so Alpha's VM/physical ownership could remain retained.
This is personality/supervisor behavior, not a Kernel change. The existing
native reap request still performs every resource-release acknowledgement.

The nearest live ancestor subreaper in the same execution context adopts the
children. Without one, Alter acts as the implicit reaper; an explicit orphan
marker distinguishes these children from externally supervised root processes,
whose status must remain available. A dead leader with a live worker does not
trigger group adoption. Already-dead children notify their adopter immediately.
Default SIGCHLD still preserves ordinary child wait status; explicit SIG_IGN and
SA_NOCLDWAIT retain their auto-reap semantics. Failed native reap keeps the
record/status for retry instead of discarding potentially owned backing.
Scoped context teardown also finds reparented orphans without crossing into
another context. Guest parentage is not native capability/reaper authority.

PR_SET/GET_CHILD_SUBREAPER operate on the thread group, with a checked four-byte
GET output. Fork does not inherit the setting and exec preserves it, following
the [Linux subreaper contract](https://man7.org/linux/man-pages/man2/PR_SET_CHILD_SUBREAPER.2const.html).
Installation/adoption conservatively marks a group that may have children.
Ordinary leaf exits skip the adoption table walk; the mark may overestimate
after children leave and is never a child-count limit. Notification also borrows
the needed task fields instead of copying complete rootfs/cwd/terminal buffers.

`waitid-reuse.c` checks the lifetime of a blocking `waitid(P_PIDFD)`.
Build with `cc -O2 -Wall -Wextra -pthread waitid-reuse.c -o waitid-reuse`
and run the binary in a disposable guest. A peer thread replaces the pidfd
with a reference to a different live child, then releases both children.
The parked WNOWAIT call must still report the original child. A new call
observes the replacement, and only one waiter can reap each child.
The expected output is `WAITID-REUSE-PASS`.

`orphans.c` uses real Debian glibc, pipes and pidfds to order parent/child exits.
Run it as `nanami-orphans`, then `nanami-orphans --subreaper` in a disposable
guest. The latter execs `/usr/bin/nanami-orphans` and verifies that the setting
survives. Each mode creates eight children with deliberately unfreed, touched
16-MiB private mappings. Both live-orphan and already-zombie adoption must pass;
the test checks getppid, wait4 ownership/status, pidfd IN/HUP and disappearance
from procfs. It prints live sysinfo free RAM after each trial, not CPU accounting.

The old runtime reproduces a stale adopted PPID and leaves a defunct process.
The final candidate passes all 16 cases and leaves no fixture zombies. In the
memory-observed run, the final eight trials remain at 3,544,708 KiB free rather
than losing 16 MiB per iteration. Initial system/pool growth is not zero, and
this controlled result does not prove a universally bounded desktop footprint.
Evidence is retained in `out/orphan-v6dWdn/{baseline,candidate-memory,candidate-final}.log`.

The final normal build passes 59 focused host tests (61 with syscall-scope),
the complete x86-64 server/image build and the AArch64 Alter/Linux build.
Three sequential stock Surf launches in one boot each pass local HTTP/JS,
HTTPS and event-loop pings; all three post-close process snapshots contain
neither WebKit tasks nor zombies. The reap-only diagnostic additionally
observes native reap completion for all 26 profiled exec events with PID >= 90,
and 133 native reaps in that range. Diagnostic timings are not benchmarks.
Alpha, Booter and Kernel normal-build hashes remain unchanged; only Alter is
replaced in the rootfs. See `surf-final.log`, `surf-reap-profile.log` and
`metadata.json` in the same evidence directory.

Repeated Surf still consumes more globally available RAM: the second/third
final runs retain roughly 16/24 MiB after closing, despite acknowledged VM
reaps. This does not prove a cache explanation or a fully bounded footprint.
No claim of browser speedup, complete memory-leak elimination or real-hardware
usability follows from this lifecycle fix.

Four-CPU/4-GiB normal QEMU TCG headless A/B/B/A runs use the same rootfs,
Kernel, Alpha and Booter, varying only Alter, without a profiler or concurrent
host build. All four pass content, shared-offset, exec and exit checks. Six
observations per variant retain all outliers and give these medians:

| Fixed work | Baseline | Candidate |
| --- | ---: | ---: |
| 2,048 getpid calls | 103.489 ms | 104.504 ms |
| 16 ordinary fork/wait operations | 112.635 ms | 111.893 ms |
| 16 ordinary fork/exec/wait operations | 291.790 ms | 296.750 ms |
| 16 fork/wait operations, 0 inherited files | 102.190 ms | 102.438 ms |
| 16 fork/exec/wait operations, 0 inherited files | 284.408 ms | 277.160 ms |
| 16 fork/wait operations, 8 inherited files | 131.560 ms | 131.007 ms |
| 16 fork/exec/wait operations, 8 inherited files | 306.327 ms | 308.034 ms |
| 16 fork/wait operations, 24 inherited files | 172.344 ms | 172.686 ms |
| 16 fork/exec/wait operations, 24 inherited files | 344.746 ms | 342.253 ms |

The short-workload results are broadly similar, not a demonstrated overall
speedup. Raw reports are `proc-{baseline,candidate}-{a,b}.log` in that directory.

### Userland lookup and descriptor costs

The 2026-12-08 optimization keeps the Kernel unchanged. Alter retains eight
generation-checked permission intervals per R/W/X mode instead of one, so
alternating stack, heap and DSO buffers do not continuously displace each other.
Every mapping mutation still revokes stale proofs, including CLONE_VM aliases;
backing and Alpha permission checks are not bypassed.

An active native POSIX descriptor 0, 1 or 2 is a valid file reference. Alter now
accepts the first backend duplicate rather than allocating these three numbers,
allocating another descriptor and closing the temporary references. That changes
the empty-low-descriptor case from seven backend RPCs to one. `linux-posix-dup`
checks this call count and error handling; `posix-io` checks actual low-numbered
backend descriptions, I/O, close and reference lifetime.

Alpha's user-level physical-allocation metadata activates an exact-key hash
index only after an ownership lookup walks 1,024 records. This is an optimization
threshold, not an allocation or mapping limit. Small owners do not allocate
buckets. Subsequent insertion, retirement and deferral update the index without
rebuilding it on each mapping change. Full owner/state/address/extent identity,
newest-duplicate selection and failed-release ownership remain unchanged. An
optional index allocation failure preserves the original complete walk. On
64-bit targets that lookup-index step grew each ownership node from 80 to 104 bytes, plus buckets
for indexed owners. Failure injection, randomized chain/index oracles and
extent/backing/recycling tests cover these paths in `core-process`.
Its two-owner, 16,384-page-per-owner workload performs 131,072 queries in
313,871 record inspections including index construction. The old successful
queries alone require 268,451,840 inspections. These deterministic work counts
describe the lookup algorithm, not elapsed CPU time or a whole-system speedup.

`fork-descriptors.c` adds real Debian glibc measurements with 0, 8 and 24
inherited ordinary files. Each child reads ELF magic from every descriptor;
the parent verifies the shared offset after wait. It takes three samples of
16 fork/wait and 16 fork/exec/wait operations for each descriptor count. Link
with the existing glibc startup assembly and guest libc, install as
`nanami-fork-fds` and run without a GUI or concurrent host build. Use disposable
QEMU snapshots and never modify their base images while QEMU is running.

Two normal Surf launches per variant on four-CPU, 4-GiB QEMU TCG, without a
profiling plugin or concurrent host build, give window-map times of
13.857/14.551 s before and 12.853/12.419 s after these three changes. The median
is 14.204 -> 12.636 s (about 11% less). Twenty steady EWMH ping replies per
variant have medians of 61.777 -> 19.854 ms, but these short, variable samples
are not frame-paint or real-hardware input-latency measurements. All four
launches execute the local page's JavaScript callback; both fixtures and
browser ping checks pass. Raw reports are `out/surf-userland-baseline-v2.log`,
`out/surf-userland-baseline-v5-repeat.log` and
`out/surf-userland-adaptive-v5{,-repeat}.log`. Kernel ELF SHA-256 is
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`
for both variants. Real-hardware and native-Linux comparisons are not included.

Headless process runs use the same Kernel and Debian rootfs. The medians below
retain nine baseline observations (three boots) and six candidate observations
(two boots), including outliers; no host builds run concurrently:

| Fixed work | Baseline median | Candidate median |
| --- | ---: | ---: |
| 2,048 getpid calls | 102.933 ms | 107.172 ms |
| 16 ordinary fork/wait operations | 132.967 ms | 122.207 ms |
| 16 ordinary fork/exec/wait operations | 323.579 ms | 314.908 ms |
| 16 fork/wait operations, 0 inherited files | 109.052 ms | 113.461 ms |
| 16 fork/exec/wait operations, 0 inherited files | 299.164 ms | 325.394 ms |
| 16 fork/wait operations, 8 inherited files | 152.465 ms | 138.145 ms |
| 16 fork/exec/wait operations, 8 inherited files | 345.122 ms | 324.559 ms |
| 16 fork/wait operations, 24 inherited files | 225.244 ms | 189.962 ms |
| 16 fork/exec/wait operations, 24 inherited files | 417.722 ms | 381.717 ms |

This supports less time in descriptor-heavy forks, not a universal process
speedup. The zero-extra-file exec case is slower in this sample, and ordinary
fork results vary across boots. Raw reports are `out/alter-proc-baseline-v3.log`,
`out/alter-proc-baseline-v3-repeat.log`, `out/alter-proc-baseline-final-v5.log`
and `out/alter-proc-candidate-adaptive-v5{,-repeat}.log`. Every run passes the
shared-offset, file-content, exec and exit-status checks (288 descriptor-fixture
children per run).

A sorted lookup cache which invalidates on mapping changes and a trial that
disables immutable snapshots were rejected after worsening Surf startup;
neither is enabled in this tree. No browser-specific flags, reduced memory
protection, fixed waits, extra default packages or default image growth are
used to obtain the accepted results.

### Indexed ownership retirement without predecessor searches

The following Debian mmap diagnosis
identifies file-source preparation as the next target and records a rejected
cache-budget expansion; it does not claim an additional runtime speedup.

The next userland change gives Alpha's physical ownership chains compact
backlinks. Finding an exact indexed record no longer requires a second walk
from its owner's head to locate the predecessor before unlinking it. Scalar
head retirement keeps its direct, no-bucket fast path; an expensive unindexed
retirement can activate the same optional complete owner index as lookup.
Duplicate keys still select the newest ownership-chain entry. Indexed hits
compare full owner/state/VA/extent identity and validate live neighbor links.
Failed optional index construction retains the complete scalar walk.

Small, strictly increasing page snapshots can preflight up to 64 unique exact
positions from an existing index, then defer/retire in reverse snapshot order,
matching the callers' scalar fallback even for shuffled insertion order.
Unindexed, ambiguous or larger snapshots retain the existing prefix-walk path.
The 64-entry stack buffer bounds optimization work, never mapping/result count.
Every allocation field is checked before mutation. Release callbacks still
precede unlink/refcount retirement, so a failed release preserves that record
and the unprocessed suffix. Native UNMAP/capability acknowledgements are not
removed. Deferral changes neither physical reference totals nor their backing.

All insertion, deferral, bulk join, partial-failure restoration and recycling
paths maintain both chain directions. Randomized lookup/chain tests now also
check every backlink and free-list node. Shuffled sparse batches, outside
aliases, callback failure prefixes, stale/duplicate snapshots, PID reuse
and index-growth failure/recovery are covered by focused production-code tests.
The added link costs eight bytes per ownership record on 64-bit targets:
104 -> 112 bytes. No dense per-PFN table or mandatory small-owner index is added.

For a 16,384-record owner, the first deep unlink activates the index after
1,024 scalar inspections and 32,771 construction/bucket inspections. The next
64 old-record removals would inspect 1,046,496 ownership-prefix records with
the scalar algorithm. The candidate inspects none of that prefix and performs
628 bucket inspections, including its find/failing-release/retry checks.
These are deterministic algorithmic work counts, not whole-system speedups.
Raw validation and normal-build native comparisons are retained separately in
`out/owner-unlink-GIZrHP/`; no user image or USB is changed.

Five focused host targets pass 657 tests (four existing ignored benchmarks),
including index-activation failure followed by a failed release and successful
retry. The full x86-64 image build and AArch64 Alpha release build pass.
The final native lifecycle fixture also passes all 16 implicit-reaper/subreaper
cases with the new Alpha, including retained private backing and pidfd checks
(`lifecycle-final.log`).
Normal four-CPU/4-GiB QEMU TCG comparisons use A/B/B/A order, identical Debian
rootfs/Alter/Kernel, no profiler and no concurrent host builds. Only Alpha and
the Booter that embeds it differ. All four headless runs pass content, shared
offset, exec and exit checks; all 12 Surf launches pass local HTTP/JavaScript,
real HTTPS navigation and event-loop checks. Six startup samples per variant
and 60 loaded ping samples per variant retain all outliers:

| Endpoint / fixed work | Baseline median | Candidate median |
| --- | ---: | ---: |
| Surf launch to mapped window | 10.614 s | 10.349 s |
| Surf launch through first EWMH reply | 13.140 s | 12.207 s |
| Surf launch to local document/JS title | 23.108 s | 21.331 s |
| Loaded EWMH round trip, not frame paint | 7.470 ms | 7.091 ms |
| Subsequent public HTTPS navigation/title | 2.266 s | 2.434 s |
| 16 ordinary fork/wait operations | 109.151 ms | 111.221 ms |
| 16 ordinary fork/exec/wait operations | 295.072 ms | 292.013 ms |
| 16 fork/exec/wait operations, 24 files | 351.907 ms | 348.101 ms |

The local document endpoint is about 7.7% faster in these samples, whereas
window mapping changes only about 2.5%. Short process-loop differences remain
small; HTTPS is slower and includes external network variation. This is not a
claim of commercial-OS parity, real-hardware input latency or a bounded global
memory footprint. Larger retained server pools/caches remain visible after
closing Surf; the previous orphan fix is not a general memory-leak proof.
Raw reports are `{proc,surf}-{baseline,candidate}-{a,b}.log`, and `analyze.py`
retains every observation. `metadata.json` identifies exact normal-build ELFs.

### Sparse userland buddy free-block index

Alpha's buddy allocator now keeps optional exact-position hash indexes for
orders with more than 64 free blocks. Slots refer to the existing dense vectors;
they do not copy addresses or allocate metadata for every PFN in RAM/MMIO.
Finding a buddy or an aligned covering block no longer scans that order's
whole vector. Swap-removal repairs the moved position, preserving first-fit
selection and the original vector order exactly. Lists deactivate below 32
entries and reactivate above 64, avoiding threshold churn. A per-order bitmask
bypasses index-management calls on tiny lists; auxiliary headers are allocated
only when an order first needs them. Deactivated bucket storage can be reused
without allocation, so memory use follows peak capacity rather than live count.
The design follows the direct buddy identification/state-validation principle
in [Linux's buddy helpers](https://github.com/torvalds/linux/blob/master/mm/page_alloc.h),
without changing the Kernel or introducing Kernel-owned policy.

Buckets use roughly 16-32 bytes per indexed free block on 64-bit targets, plus
the existing vectors and a small per-order header; growth temporarily keeps
both bucket arrays. Optional initial/growth allocation failure falls back to
the complete vector walk, never an allocation-count limit or lost free RAM.
Malformed duplicate, unaligned or overflowing legacy lists also retain the
original first-match/error behavior instead of trusting the index.

`physical-allocation-index` checks dense swap repairs, collision wraparound,
rehashing, independent linear coalescing, covering queries, allocation failure,
recovery and exact free-list equality. The 8,192-block fragmented return case
reduces search probes from 50,339,840 to 176,859, including index construction
and consistency checks. The 8,192 covering/gap queries require 16,785 probes
instead of 25,167,872 linear inspections. These are algorithmic search counts,
not whole-system timing or retired instructions. `physical-allocator` also
continues to run against the old source through its baseline override.

The first prototype appeared to reduce Surf startup by 7%, but a headless
fork/exec trial regressed, so it was not accepted. A deactivation-only trial
still taxed small pools. Reports for both rejected variants remain in
`out/buddy-{surf,proc}-*-v{1,2}.log`; their apparent startup gain must not be
attributed to the accepted implementation.

The accepted lazy-header variant changes only the Booter's embedded Alpha.
Four-CPU/4-GiB QEMU TCG A/B/B/A runs use the same unmodified Kernel hash above,
identical rootfs/resources, no profiler and no concurrent host build. Six
headless observations per variant give these medians:

| Fixed work | Baseline median | Candidate median |
| --- | ---: | ---: |
| 2,048 getpid calls | 103.790 ms | 104.328 ms |
| 16 ordinary fork/wait operations | 114.608 ms | 110.945 ms |
| 16 ordinary fork/exec/wait operations | 307.927 ms | 300.913 ms |
| 16 fork/wait operations, 0 inherited files | 105.802 ms | 104.431 ms |
| 16 fork/exec/wait operations, 0 inherited files | 294.597 ms | 292.625 ms |
| 16 fork/wait operations, 8 inherited files | 135.373 ms | 135.869 ms |
| 16 fork/exec/wait operations, 8 inherited files | 319.771 ms | 317.043 ms |
| 16 fork/wait operations, 24 inherited files | 181.947 ms | 182.571 ms |
| 16 fork/exec/wait operations, 24 inherited files | 372.957 ms | 359.281 ms |

These short samples do not establish a general process speedup. All four
headless runs pass content, shared-offset, exec and exit-status checks.
Normal Surf window times are 11.051/12.069 s before and 11.665/11.229 s after
(medians 11.560 -> 11.447 s). The roughly 1% difference is smaller than observed
variation and is not a demonstrated startup improvement. First-ping elapsed
medians are 13.484 -> 13.404 s; steady ping medians are 25.086 -> 13.356 ms,
again variable observations rather than painted-frame/input latency. Every
run executes the independent HTTP/JavaScript callback. Reports are
`out/buddy-{surf,proc}-{baseline,candidate}-{a,b}-v3.log`. This change addresses
fragmented-pool search scaling without the earlier small-pool regression;
real-hardware usability remains unverified.

### Small physical-ownership snapshots

Alpha now uses the existing complete exact-key ownership index for snapshots
of at most 64 relative 4-KiB pages in owners with at least 1,024 indexed records.
These numbers select an optimization, not mapping/ownership limits. Small
owners do not build a new index. The request borrows the index once, probes only
the requested addresses and produces ascending results without sort scratch.
No new persistent metadata, content cache, backing alias or authority is added.
Duplicate identities, large requests, excess rows and optional allocation
failure retain the complete original walk. Empty ranges allocate no result
storage. Shared-VM owner normalization, active/deferred state, backing changes
and recycled nodes are checked against current metadata, not cached contents.

`core-process` compares ordinary/bounded snapshots with independent full walks
under aliases, duplicate VAs, holes, extents, unaligned relative ranges,
deferral, retirement, replacement and failure injection. Two 16-page snapshots
from a 16,384-page owner inspect 74 point-index records and zero ownership-chain
range nodes, instead of two complete owner walks. This is an algorithmic work
count, not a claimed wall-time or whole-system speedup. The five related host
test targets pass 645 tests (four ignored); both Alpha architecture builds pass.

Normal four-CPU/4-GiB QEMU TCG A/B/B/A comparisons change only the Booter's
embedded Alpha, with identical Kernel/rootfs/resources and no profiler or
concurrent host build. All four Surf runs pass local HTTP/JavaScript, document
title, ten loaded-page pings and real HTTPS title/ping checks. Medians are:

| Endpoint | Baseline | Candidate |
| --- | ---: | ---: |
| Surf window mapped | 11.356 s | 11.135 s |
| First event-loop reply, from launch | 13.134 s | 12.298 s |
| Local HTTP/JavaScript document, from launch | 22.460 s | 22.273 s |
| Later HTTPS document, from navigation | 2.558 s | 2.491 s |

There are only two observations per variant. Window/document differences are
small compared with boot variation, so they do not demonstrate a general Surf
speedup or acceptable real-hardware responsiveness. Four headless runs pass
all content, shared-offset, exec and exit-status checks; six observations per
variant give these fixed-work medians:

| Fixed work | Baseline | Candidate |
| --- | ---: | ---: |
| 2,048 getpid calls | 103.332 ms | 102.593 ms |
| 16 ordinary fork/wait operations | 109.777 ms | 106.993 ms |
| 16 ordinary fork/exec/wait operations | 291.816 ms | 293.540 ms |
| 16 fork/wait operations, 0 inherited files | 102.999 ms | 102.856 ms |
| 16 fork/exec/wait operations, 0 inherited files | 284.599 ms | 276.702 ms |
| 16 fork/wait operations, 8 inherited files | 131.694 ms | 131.013 ms |
| 16 fork/exec/wait operations, 8 inherited files | 305.145 ms | 307.005 ms |
| 16 fork/wait operations, 24 inherited files | 175.864 ms | 174.597 ms |
| 16 fork/exec/wait operations, 24 inherited files | 347.993 ms | 350.300 ms |

This supports removing the unnecessary range walks without the earlier large
small-process regression, not universal process gains. Raw logs and binary
hashes are in `out/small-range-QhTgzB/` (`*-document-v3.log`, `metadata.json`).
The earlier baseline-only failed render-grace trial and the first invalid
XA_STRING navigation fixture trial remain separate in that directory; they
are not successful samples. No browser-specific flags or Kernel changes are
used. These comparisons precede the separate private-large-free optimization.

### Private-large physical-free selection

Returning a small RAM allocation no longer walks every private-large record in
node order. Alpha reuses its existing PFN-ordered `physical_frames` index to
find the covering range and ranges starting inside the request. It then selects
the minimum matching node identity, preserving the old demotion and failure
prefix order. There is no second persistent index, new metadata allocation or
change to conversion/revoke/unmap acknowledgements. Failed preparations that
only published a sentinel still prevent freeing their RAM, and mapped or
quarantined backing remains protected.

`physical-memory` checks the new selector against the original record scan
for partial-byte/page boundaries, small and large spans, demotion, mapping
changes and retained sentinels. A 256-record/4,096-query workload inspects 4,104
candidate ranges; every 4-KiB query inspects at most two, independently of the
unrelated record count. Lookup issues no capability operation or RAM free.
The test's AArch64 host uses an explicitly enabled capability mock for this
architecture-independent metadata path, not actual AArch64 large-page support.
All five related host targets pass 647 tests (four ignored); the final extended
`physical-memory` target passes all 52 tests. Both Alpha architecture builds pass.

Normal A/B/B/A QEMU comparisons again keep the same Kernel, rootfs and resources
and vary only Alpha. All four Surf and four headless runs pass. Six headless
observations per variant give these fixed-work medians:

| Fixed work | Baseline | Candidate |
| --- | ---: | ---: |
| 2,048 getpid calls | 104.415 ms | 104.328 ms |
| 16 ordinary fork/wait operations | 115.910 ms | 111.176 ms |
| 16 ordinary fork/exec/wait operations | 307.184 ms | 300.354 ms |
| 16 fork/wait operations, 0 inherited files | 105.477 ms | 104.955 ms |
| 16 fork/exec/wait operations, 0 inherited files | 292.535 ms | 283.775 ms |
| 16 fork/wait operations, 8 inherited files | 143.582 ms | 137.010 ms |
| 16 fork/exec/wait operations, 8 inherited files | 324.635 ms | 321.836 ms |
| 16 fork/wait operations, 24 inherited files | 186.517 ms | 176.326 ms |
| 16 fork/exec/wait operations, 24 inherited files | 382.246 ms | 354.895 ms |

The roughly 7% reduction in the descriptor-heavy exec loop is a short-workload
observation, not a general Debian gain. Surf window medians are effectively
unchanged, 10.517 -> 10.458 s, while local HTTP/JavaScript document completion
is slightly slower, 21.148 -> 21.543 s. First-ping elapsed medians are
11.661 -> 12.230 s and later HTTPS document medians 2.252 -> 2.560 s. With only
two observations per variant and visible boot variance, no browser speedup is
established. Raw reports and hashes are in `out/private-free-LDm2ck/`.

## UtD local syscall queries

Build the x86-64 fixtures from the repository root.

```sh
mkdir -p out/utd
for test in utd-queries utd-settings utd-clock utd-file utd-futex utd-readiness posix-library posix-descriptors posix-reads; do
    cc -O2 -pthread -static -no-pie -Wall -Wextra -Werror \
        "tests/alter-linux/$test.c" -o "out/utd/$test"
done
```

Run each executable in a writable Debian guest on 1 and 4 vCPUs.
Compare `negoto run --mode utd` with `negoto run --mode isolated` on
the same disk. Require status zero and the corresponding `-PASS` line.

- `utd-queries` checks getpgid, getsid, sched_yield, cross-task lookups
  and delivery of a blocked signal after unmasking.
- `utd-settings` changes task names, scheduling, limits and signal masks
  between runs of read-only calls. It includes changes made by another task,
  signal action replacement, an enabled alternate stack and a running timer.
- `utd-clock` calls the kernel ABI directly. It checks monotonic progress,
  realtime, clock resolution, CPU clocks and invalid arguments.
- `utd-file` checks descriptor flags, status flags and zero-displacement
  seeks before and after dup, cross-process changes and final close. It also
  checks getcwd at a page boundary and observes chdir from a CLONE_FS
  sibling with a separate address space.
- `utd-futex` checks untimed private wait mismatches, a matching wait
  interrupted by a signal, alignment, timeouts and a real pthread wake.
- `utd-readiness` varies poll interests, closes descriptors and checks both
  local and cross-process socket wakeups for poll and epoll. It also
  checks nonblocking recvmsg and recvfrom across vector changes, data
  arrival and shutdown.
- [`posix-library`](../native-performance/posix-io.md) checks file operations,
  advisory locks and the replacement of a symlink by a child process.
- `posix-reads` checks short reads across aliases, fork, same-size writes,
  writes through shared mappings, truncate, unlink and file replacement.
- `posix-descriptors` opens 4,096 regular files and duplicates each
  descriptor. It checks the lowest free FD, OFD locks across aliases and
  the lifetime of an unlinked file. Use a hard file limit above 8,224.

For a separate diagnostic run, build Alter with `NANAMI_UTD_DIAG=1` and
look for `[alter.utd.peer]` local reply counts on serial. Handbacks caused
by asynchronous interruption can omit a count. Turn off diagnostics and
tracing for timing. See [the dispatch rules](../../nanami/servers/apps/alter/linux/utd.md)
for receiver eligibility.

Build the mixed syscall check with
`cc -O2 -Wall -Wextra -Werror -o utd-syscalls utd-syscalls.c`. Run the same
binary in both Linux modes and require exit 0 and `UTD-MIX-PASS`. Each
of five samples times 512 iterations of nine calls using /dev/null,
/dev/zero, F_GETFD, a program break query, the scheduler priority bounds
and getpid. The test then checks a real copyout, close-on-exec flags, FD
reuse, one pipe byte and EOF after a handback. Compare identical launches
with diagnostics disabled. This test measures syscall overhead. Measure
storage transfer and desktop startup independently.

Build the vector check with
`cc -O2 -Wall -Wextra -Werror -o utd-vector-input utd-vector-input.c`.
Run the same binary in both modes and require status 0 and
`UTD-VECTOR-INPUT-PASS`. Each of five samples contains 256 pairs of
writev and readv calls. The program changes the first iovec length on
every iteration. It also checks a longer vector, protection changes,
FD replacement and a real pipe transfer after handback. Use a separate
`NANAMI_UTD_DIAG=1` run to check local completions.

Build the direct output test with
`cc -O2 -Wall -Wextra -Werror -o utd-memory utd-memory.c`. Require
`UTD-MEMORY-PASS` and exit 0. Each sample alternates 256 fstat and
/dev/zero reads, varying the destination and length. The program compares
the entire ABI object to the controller result, checks adjacent bytes,
checks page-sized reads at offsets 1 and 4,095, revokes WRITE on each
page in turn, replaces the mapping and reuses
the FD for a pipe. Also require `GUEST-RECORDS-PASS` for unaligned
cross-page uname, clock, prlimit, signal mask, eventfd and socket records.
The eventfd read must report a protected tail page, and aliased signal mask
arguments must capture the input before returning the old mask.
Require `FIXED-OUTPUT-PASS` for the five-query loop covering uname, real,
effective and saved user and group IDs, scheduling parameters and affinity.
Each `FIXED-NS` sample includes 256 iterations. Check the handback count in
a separate diagnostic run
to distinguish local execution from the controller fallback.

Build `sched-affinity.c` with
`cc -O2 -Wall -Wextra -Werror -pthread -o sched-affinity sched-affinity.c`.
Run it by path on x86-64 QEMU with 1 and 4 vCPUs, one socket, one thread
per core and dense APIC IDs starting at zero. Run both isolated and UtD.
Require `SCHED-AFFINITY-PASS` and matching online and available counts.
The test compares CPUID, raw getcpu, the effective mask and the thread's
procfs status and stat fields after self and remote changes, fork, exec
and thread creation. It reads procfs before the new task's first explicit
affinity query. It also checks an offline CPU, a sparse mask and untouched
bytes past the raw syscall's result.

Build `sched-attributes.c` with
`cc -O2 -Wall -Wextra -Werror -o sched-attributes sched-attributes.c`.
Run with the default nice level and require `sched-attributes PASS`.
The probe checks the 48 and 56 byte Linux ABIs, extension handling,
unchanged output guards and agreement with getpriority. It lowers the
priority of the test task and expects EPERM when attempting to restore it.
It also sets RESET_ON_FORK, checks that an unprivileged task cannot clear
it and verifies that the child inherits the nice level with the flag clear.
Alter supports SCHED_OTHER without utilization clamps or real-time privileges.

For x86-64, build the fault routing check with
`cc -O2 -Wall -Wextra -Werror -o utd-fault-peer utd-fault-peer.c` and run
the same binary by absolute path in both `--mode isolated` and `--mode utd`.
Use a disposable guest. The test explicitly places a mapping at
`0x7ffffe800000` and protects two adjacent pages. It checks the original
contents and unmaps this range before the next run of identity queries.
It checks PID, TID and four credential getters, exact pipe contents after
handback, a fork followed by a private write and exec, and signal delivery
during a run of identity requests. Require exit 0 and `UTD-FAULT-PEER-PASS`.
In a separate diagnostic build set `NANAMI_UTD_DIAG=1` and check the serial
log for `[alter.utd.peer]` at `entry=0x7ffffe803000` and then
`entry=0x7ffffe800000` for the same PID in a fresh test VM.
A functional pass alone cannot prove that the guest
used the same-address-space peer.

For shared address spaces on x86-64, build both checks statically.

```sh
cc -O2 -Wall -Wextra -Werror -pthread -static -no-pie utd-shared.c -o utd-shared
cc -O2 -Wall -Wextra -Werror -static -no-pie utd-clone-vm.c -o utd-clone-vm
```

Run `utd-shared`, `utd-shared window` and `utd-clone-vm` in both launch modes.
Only use `window` inside a disposable test guest. It reserves 192 pages
starting at `0x7ffffe800000` with MAP_FIXED while sibling threads issue
identity queries. Check for exit status zero, two `UTD-SHARED-PASS` lines
and one `UTD-CLONE-VM-PASS` line. The first test uses four pthreads with
one TGID and separate TIDs. The second test uses CLONE_VM with separate
TGIDs and forks while the other group is active. It checks that the VM
peers see each other's writes and that the fork child's writes remain
private. Run the [throughput benchmark](../native-performance/syscall-latency.md)
separately from the functional checks and instruction traces.

`debian-performance.c` times three complete samples of 2,048 getpid calls,
16 fork/wait operations and 16 fork/exec/wait operations using Debian's real
`/usr/bin/true`. Each result/status is checked. Install it with a guest basename
of at most 24 bytes, e.g. `nanami-debian-perf`, and run without concurrent Xfce
startup, host builds or other VMs. Use the same Kernel, Booter and rootfs for
both Alter variants and retain all observations, including outliers. This is a
process-path benchmark, not evidence of faster networking or desktop rendering.

The PID hint table now grows with the managed process table and still validates
every cached live identity. In the deterministic 96-process round-robin host
check, 96,000 warmed lookups require 96,000 identity checks rather than the old
16-bucket table's 4,752,000. This work-count reduction is not a whole-desktop
speedup. Fork/CLONE_VM additionally keep one owned parent-register snapshot
across Alpha calls, using it for TLS and child installation instead of a second
native PCB read. The parent remains fault-blocked throughout this snapshot.

Successful raw forks no longer force a serial trace in the normal path. Each
character previously required a native debug call and synchronous UART output;
use `NANAMI_PROCESS_TRACE=1` at build time to restore success traces. Failures
remain unconditional, and startup diagnostics are unchanged.

By default, each Alter server logs the first unsupported Linux call for
each number from 0 through 511. Numbers outside this diagnostic table
always produce a message. Build with `NANAMI_LINUX_UNSUPPORTED_TRACE=1`
to trace every rejection or `NANAMI_LINUX_UNSUPPORTED_TRACE=0` to silence
these messages. This setting leaves the syscall result, signal delivery,
fault diagnostics and FreeBSD tracing unchanged.

Build `unsupported-syscall.c` with `signals-x86_64.S` as a static x86-64
guest fixture. Run it once on a fresh server for each Alter build. All
runs must exit with status zero. Expect one message each for 510 and 511
and eight each for 512 and 2147483646 by default. With full tracing expect
eight each and with quiet tracing expect none. The guest checks raw `-ENOSYS`
and a successful `getpid` immediately after each rejection.

On 2026-12-07, the baseline/candidate/candidate/baseline comparison completes
all process checks on four-CPU QEMU, with the same Kernel/rootfs and no GUI or
host build running during measurement (six observations per variant):

| Fixed work | Baseline median | Candidate median |
| --- | ---: | ---: |
| 2,048 getpid calls | 99.769 ms | 100.337 ms |
| 16 fork/wait operations | 120.820 ms | 109.846 ms |
| 16 fork/exec/wait operations | 307.544 ms | 303.961 ms |

This supports about 9% lower latency for this ordinary-fork workload, not a
general Debian speedup. The roughly 1% fork/exec difference is not treated as
a demonstrated improvement. The earlier PID/TLS-only comparison did not show
a convincing end-to-end improvement; its results were not discarded. Raw
reports are retained under `out/rusage-perf-*`. These historical reports predate
the current Kernel ABI boundary and do not measure the current tree. Networking,
full desktop startup and rendering are not measured by this comparison.

## Native Debian compiler tools

Run `sh compiler-smoke.sh clang gcc` inside a disposable Debian guest with
those compilers, binutils and libc development files installed. It lists the
compiler's libgcc archive, exercises a buffered backwards regular-file seek
through `head`, then compiles, links and executes a C program with each tool.

On 2026-12-07, Clang 19/binutils 2.44 reproduce `libgcc.a: file not recognized:
file format not recognized` with the old Booter. `head` also reports a failing
negative relative seek. The same rootfs base, Alter binary and archive hash
(`c53c33f587ceaf0fc9a4b6bb5c5437082068f64ac70eb3b7a0d899e7ac5ffd3d`)
pass archive listing, Clang compilation/linking and generated-program execution
with the fixed Booter. This requires the ext2 provider cursor fix inside the
Booter along with the POSIX cursor fix. Replacing Alter alone leaves the
provider unchanged. The reported `getrusage` ENOSYS still occurs on the successful
run, independently of archive parsing. These checks do not provide CPU-usage
accounting, and neither compiler is added to the default image.

GCC 14's `posix_spawn: Invalid argument` is a different failure: the child
reaches `EXEC_MEMORY`, but its roughly 33-MiB `cc1` ELF exceeds Alpha's old
16-MiB scratch-buffer admission limit. Exec now obtains fallible request-local
storage for larger inputs, and sparse staging extends its loaded-page bitmap
as needed. The small-exec path retains its reusable scratch allocation. Image
filling may borrow this storage only until exec completes; persistent lazy
plans still require static storage, so a completed exec cannot retain a
dangling staging reference. `alpha-page-fill` exercises both extended bitmap
boundaries, failed-copy retry, the last partial page and borrowed page filling.
On 2026-12-07, GCC 14.2 and Clang 19.1 both compile, link and execute the same
C program on four-CPU Debian QEMU with the fixed Booter and Alter. The original
Debian image and physical USB were not modified during these checks.

## POSIX timers and Vim timeouts

`timer-postpone.c` is an optional freestanding x86-64 fixture using
`signals-x86_64.S`. It checks repeated one-shot postponements, no early
readiness, earlier replacement, cancellation and stale notifications.

`timer-load.c` checks short waits while eight other threads repeatedly
call `getpid` through the syscall ABI. It alternates 100 sleeps and 100
one-shot timerfd polls at 800 µs. Each wait must reach its monotonic
deadline, each timerfd read must return one expiration, and both paths
must make progress while all eight workers are active. Workers stop
after 1.5 s even if a wakeup is delayed. Compare the reported excess
time in microseconds and the number of loaded samples across runs.
The percentiles include dispatch and scheduling time.

Build on Linux and run the binary inside the guest on one and four vCPUs.

```sh
cc -O2 -Wall -Wextra -Werror -std=gnu11 -pthread -static -fno-pie \
  tests/alter-linux/timer-load.c -o out/timer-load
```

Use `timer-placement.c` to check a different kind of load. It pins a
compute-bound thread to the waiting thread's initial CPU. The waiter
first runs with a single allowed CPU, then repeats with its inherited
CPU set. Both it and the peer check their CPU placement. The waiter
also checks that its allowed set survived all three kinds of wait.

```sh
cc -O2 -Wall -Wextra -Werror -std=gnu11 -pthread -static -fno-pie \
  tests/alter-linux/timer-placement.c -o out/timer-placement
```

Run on one and four vCPUs. Each trial alternates 1.6 ms sleeps, one-shot
timerfd polls and private futex timeouts for up to 96 rounds. The peer
stops after 850 ms or when the waiter finishes. `n` counts waits started
under load. `late-us` gives the median, 95th percentile and maximum excess
time in microseconds. `moves` counts observed CPU changes between samples.
A fixed waiter must stay on its initial CPU. No migration or latency
threshold is required for an unrestricted waiter. Look for
`TIMER-PLACEMENT-PASS` at the end.

`posix-timers.c` links against the guest's unmodified glibc. It repeatedly
arms/disarms a `SIGEV_THREAD` timer and checks real callback threads, then
checks `SIGEV_SIGNAL`, full-width `sigval`, `SI_TIMER`, periodic overruns,
fork isolation and deletion. The Linux implementation provides timer_create,
timer_settime, timer_gettime, timer_getoverrun and timer_delete for REALTIME,
MONOTONIC and BOOTTIME. CPU-time timers remain unsupported rather than using
wall time in their place. Notifications use Alter's existing one-shot timer
service; no kernel polling or fixed-period wait is added. Pending periodic
notifications suppress further wakeups until consumed.

The host `linux-posix-timers` checks both syscall-number ABIs, 32-bit kernel
timer IDs, thread targeting, input/output aliasing, absolute deadlines, error
rollback, lazy overruns and fork/exec lifetime. `linux-readiness` checks the
signalfd timer record too. On 2026-12-07 the glibc fixture passes on four-CPU
Debian QEMU; Debian Vim 9.1 with `+reltime` also accepts keyboard input, saves
the edited file and quits without the timeout error. Vim was installed only
inside a disposable test snapshot, not added to the default Debian image.

With the fixture glibc library available, a macOS cross-build can use:

```sh
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib \
  -fno-stack-protector -fno-builtin -fPIE -pie -O2 -Wall -Wextra -Werror \
  -Wl,--dynamic-linker=/lib64/ld-linux-x86-64.so.2,-e,_start \
  tests/alter-linux/glibc-start-x86_64.S tests/alter-linux/posix-timers.c \
  out/alter-glibc-root/lib/x86_64-linux-gnu/libc.so.6 -o out/nanami-posix-timers
```

Install it in a disposable guest rootfs and run `/usr/bin/nanami-posix-timers`.

## Xorg shared-memory drawing

`xshm.c` checks the real Xorg MIT-SHM extension in a disposable graphical
Debian context, using its installed Xlib, Xext and glibc. It verifies every
pixel of a nonuniform client image after `XShmPutImage`, server-to-client
`XShmGetImage`, and direct server writes to a shared pixmap when advertised.
X errors are synchronized before accepting each result. This tests the Xorg
path in addition to the isolated SysV memory regressions; it is not a browser
performance benchmark or proof of which path GTK selects.

Check the LP64 declarations against local development headers before a
header-free cross-build:

```sh
cc -std=c11 -Wall -Wextra -Werror -DNANAMI_XSHM_CHECK_LAYOUT \
  -I/opt/X11/include tests/alter-linux/xshm.c -o out/xshm-layout
out/xshm-layout
```

Link `glibc-start-x86_64.S` and `xshm.c` with the guest's actual `libXext.so.6`,
`libX11.so.6` and `libc.so.6`, using the compiler flags in the POSIX timer
example above and `-Wl,--allow-shlib-undefined`. Run the resulting executable
inside the disposable Xorg session with `DISPLAY` set. Run as the
regular desktop user as well as root. On the user desktop expect
`XSHM-OWNER client=1000:1000 owner=1000:1000 creator=1000:1000`.
Xorg checks the peer credentials before attaching a private segment.
Require exit status zero, `XSHM-TRANSFER-PASS` and `XSHM-STATUS=0 errors=0`. Require
`XSHM-PIXMAP-PASS` only if shared ZPixmap pixmaps are advertised.

## Mesa rendering in the Debian desktop

Build `mesa-render.c` for the guest ABI with development headers for EGL, GL,
GLX and X11. Run the three commands separately inside an Xfce terminal with
the session's normal environment.

```sh
cc -O2 -Wall -Wextra -Werror mesa-render.c -lEGL -lGL -lX11 -o mesa-render
./mesa-render surfaceless
./mesa-render egl
./mesa-render glx
```

The first two modes use an EGL pixel buffer. The first requests the Mesa
surfaceless platform and the second uses the default display. GLX uses an
X11 window and swaps buffers after the readback. Each mode compiles and
links shaders, draws a green triangle on red and checks both pixels before
releasing the context. Require exit 0, `inside=0,255,0 outside=255,0,0`
and `error=0` for each supported mode. Exit 21 means the X server did not
advertise GLX. Record it as unavailable.

The initialization time starts in main and the draw time includes shader
compilation and readback. These diagnostics establish the rendering path.
Measure actual page presentation with Surf's separate title and pixel checks.
The renderer string identifies the implementation. Mesa llvmpipe uses the CPU.

## Interactive browser paint markers

Run `node tests/alter-linux/surf-input-paint.cjs` on the host to check that
`surf-interactive.html` reserves its input-completion color for the complete
`nanami` value. Earlier keystrokes must not satisfy the final paint gate.
This checks the JavaScript contract only; actual drawing still needs the
graphical guest's independent native-pixel and title checks.

## Browser memory-pressure information

`linux-meminfo` checks the production `/proc/meminfo` formatter, including
zero, large and inconsistent accounting inputs. `MemAvailable` is the live
free-byte count, a conservative estimate until reclaimable cache is accounted
separately; virtual reservations are not treated as resident RAM. Linux
slab/LRU/zone statistics are not fabricated.

On 2026-12-07, an installed Debian Xfce/Surf session on four-CPU QEMU received
an HTTP page, ran its JavaScript callback and navigated to external HTTPS.
After adding `MemAvailable`, direct `surf https://example.com` also displayed
the external page without WebKit's `Failed to get the memory usage` warning.
The source image stayed unchanged under a disposable snapshot. This establishes
those paths, not compatibility with every website. No browser flags, WebKit
monitor disable switches or additional default Debian packages were used.

## First package installation and file integrity

`qemu-apt-install.py` runs `apt-get update` and the first
`apt-get install -y --no-install-recommends surf` against a stopped, fresh Debian
image. QEMU uses a disposable disk snapshot; the source image is never modified.
The complete output, package states and native serial log go into a new output
directory. An image which already contains Surf is rejected by the guest check.
This needs outbound network access, unlike the isolated syscall fixtures.

```sh
python3 -B tests/alter-linux/qemu-apt-install.py \
  --image thirdparty/debian/build-desktop/nanami-debian.img \
  --storage usb --output out/apt-first-install
```

`--storage ahci` compares the other storage path. `--desktop` additionally runs
Xfce. On 2026-12-07 both console configurations complete the first install on
four-CPU QEMU. This does not reproduce or explain the reported hardware archive
hash mismatch; success with an already-installed browser is not a replacement
for this check.

`file-integrity.c` writes an 8-MiB, position-dependent byte pattern with unaligned
buffers and requests, fsyncs/reopens it, and checks reads using several sizes
and a forked pipe consumer. It crosses double-indirect allocation boundaries
with both 1-KiB and 4-KiB ext2 blocks. Backwards SEEK_CUR/SEEK_END check the
provider-owned cursor; host `posix-io` also checks the legacy POSIX cursor.
Invalid seeks must leave position unchanged.
Build with `signals-x86_64.S`, install as `nanami-file-integrity`, and run with
`qemu-smoke.py --storage usb --program nanami-file-integrity`. Only its private
`/tmp/nanami-file-integrity` directory is created, and existing data is never
overwritten. The 4-KiB ext2 fixture passes on four-CPU USB QEMU on 2026-12-07.

## Long package paths

`long-paths.c` reproduces dpkg's cleanup and replacement operations on the
reported `alsa-ucm-conf` MediaTek pathname, under a disposable `/tmp` directory.
Missing `.dpkg-new`/`.dpkg-tmp` files must return `ENOENT`, not `EINVAL`.
Create, fsync, rename, hard-link, read and unlink must work after translating
the guest path to its backing root. Build with `signals-x86_64.S` as shown below,
install as `nanami-long-paths`, and run it with `qemu-smoke.py --program
nanami-long-paths`. Host `posix-path` tests use the exact Debian backing path
(129 bytes, or 138 with `.dpkg-new`) and also cover 4096-byte paths, deep
directories and the non-overlapping VFS forwarding buffers.

## Desktop file information

`statx-desktop.c` exercises GIO's file information query on an existing
directory. It also compares the basic fields of pathname and descriptor
`statx` with `stat` and `fstat` for the directory and a regular file. Build
against the guest's GIO version. For example, in a Debian build environment
with libglib2.0-dev and pkg-config installed, run the following commands.

```sh
cc -O2 -Wall -Wextra -Werror tests/alter-linux/statx-desktop.c \
  -o statx-desktop $(pkg-config --libs gio-2.0)
./statx-desktop /usr/bin/dash
```

The guest needs a writable `/tmp`. Use an existing regular file as the argument
or launch the program by its pathname to check its executable. Expect
`folder=1 file=1 gio=1` and `DESKTOP-STAT-PASS`. Defining `STAT_REPORT` as a
quoted absolute filename writes and synchronizes the report there. A test
file with distinct timestamps and IDs above 65535 also exercises the high
owner bits and timestamp order. Compare its output with `debugfs stat` on
the test partition. The query checks GIO compatibility independently of X11.

## Hard links and shadow-utils locks

`hard-links.c` checks `link`/`linkat`, inode identity, shared contents, `EEXIST`,
live link counts through `stat`/`lstat`/`fstat`/`newfstatat`/`statx`, and open
files after their last unlink. Both writable POSIX handles and read-only grants
must see link-count changes immediately. The fixture includes shadow-utils'
temporary-file hard-link lock sequence and checks that a replacement pathname
cannot reuse an inode still held by an open descriptor.

```sh
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -ffreestanding -fno-builtin -fno-stack-protector -mno-sse -mno-sse2 \
  -mno-red-zone -O2 -Wall -Wextra -Werror -Wl,-e,_start,--image-base=0x400000 \
  tests/alter-linux/hard-links.c tests/alter-linux/signals-x86_64.S \
  -o out/nanami-hard-links
cargo xtask build --skip-cpp --no-linux-bins --no-freebsd-bins \
  --linux-bin out/nanami-hard-links --size-mib 128 \
  --rootfs out/hardlink-rootfs.img --output-image out/hardlink.img
python3 -B tests/alter-linux/qemu-smoke.py --image out/hardlink.img \
  --smp 4 --program nanami-hard-links
```

Repeat with `--smp 1`. Host `linux-stat-metadata` tests the production x86-64,
AArch64 and statx layouts, including zero links on an open-unlinked inode.

## Random-device reads

`random.c` links against the guest's unmodified glibc. It checks getrandom,
mkdtemp with occupied historical names, independent fork output and renewed
AT_RANDOM after exec. It also opens `/dev/random` and `/dev/urandom` without a
graphics grant, checks character-device mode and native device numbers, and
verifies fresh data after reads and no-op seeks. Invalid writes and writable
opens must fail: these devices currently implement read-only access, not
entropy submission. Install as `/bin/nanami-random`; on merged-/usr Debian,
the actual backing file belongs in `/usr/bin/nanami-random`.

The host `linux-random` tests inject missing/unavailable hardware entropy and
check that neither interface copies placeholder bytes on failure. On
2026-12-06 the glibc fixture passes on four-CPU x86_64 QEMU with the installed
Debian rootfs. Real Surf also passes its former bmalloc `/dev/urandom` crash.

## Sparse anonymous reservations

`noreserve.c` reserves 128 GiB with `MAP_PRIVATE | MAP_ANONYMOUS |
MAP_NORESERVE`, without touching most pages. It checks `mincore` before/after
access, a high-address zero fault, ordinary mmap placement outside the reserved
range, whole-range mprotect, denied accesses, fork separation, concurrent
CLONE_VM page faults, pipe copy-in/copy-out, mixed anonymous/file protection,
MAP_FIXED replacement, MADV_DONTNEED, munmap and PROT_NONE upgrades. Discard
must not affect a fork sibling; POPULATE must retain the eager path. Reusing
an old initial-stack zero-plan also checks that a readonly checked copy cannot
materialize pages with old/default writable rights.

```sh
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -ffreestanding -fno-builtin -fno-stack-protector -mno-sse -mno-sse2 \
  -mno-red-zone -O2 -Wall -Wextra -Werror -Wl,-e,_start,--image-base=0x400000 \
  tests/alter-linux/noreserve.c tests/alter-linux/signals-x86_64.S \
  tests/alter-linux/capability-sealing-x86_64.S -o out/nanami-noreserve
```

Build a separate small test image with `--linux-bin out/nanami-noreserve`, then
run `qemu-smoke.py --image IMAGE --smp 4 --program nanami-noreserve`, and repeat
with `--smp 1`. The host protection tests also cover 128-GiB sparse transitions,
authorization and rollback; guest-copy tests retain ordered faults and check
that retries operate only on copies, never on guest I/O.
On 2026-12-06 the fixture passes on both one- and four-CPU x86_64 QEMU with
4 GiB of RAM, including reuse of initial-stack lazy plans.
These reservation checks alone do not establish full browser operation.

## Process metadata after RAM pressure

`arena-pressure.c` allocates RAM in a child, reaps it to retire deferred RAM,
then keeps 96 CLONE_VM tasks live at once. It checks cache reuse with another
32-MiB mapping after task teardown. This differs from sequential fork/reap,
which repeatedly reuses one already-created arena and misses metadata growth.

```sh
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -ffreestanding -fno-builtin -fno-stack-protector -mno-sse -mno-sse2 \
  -mno-red-zone -O2 -Wall -Wextra -Werror -Wl,-e,_start,--image-base=0x400000 \
  tests/alter-linux/arena-pressure.c tests/alter-linux/signals-x86_64.S \
  tests/alter-linux/arena-pressure-x86_64.S -o out/nanami-arena-pressure
```

Build a separate image with this `--linux-bin`, then run `qemu-smoke.py --image
IMAGE --memory-mib 1024 --smp 4 --program nanami-arena-pressure`. Repeat with
one CPU. On 2026-12-07 the old Alpha fails at process-arena allocation with
66,798 free physical pages; the fixed implementation completes all 96 tasks
on both CPU configurations. Host `physical-memory` checks 2/4/8-MiB pool reuse,
live-page and temporary-alias exclusion, both identity hints and revoke failure
quarantine. An installed Debian Xfce session also displays a local Surf HTML
page and runs its JavaScript after a pressure-only build of the fixture
(`-DNANAMI_PRESSURE_ONLY=1`); this is not a full web compatibility check.

## Process maps and glibc stack discovery

`procfs.c` checks sorted `/proc/self/maps` ranges, initial-stack coverage and
a nonresident 128-GiB reservation, along with process directories, short reads,
seeks and fork/reap. Build with `signals-x86_64.S`, install as `nanami-procfs`,
then run `qemu-smoke.py --image IMAGE --smp 4 --program nanami-procfs`.
The host `linux-procfs` tests cover more than 4 KiB of rows, byte-sized reads,
EOF, permission intersections, shared-object offsets and context isolation.

glibc's initial-thread `pthread_getattr_np` needs `/proc/self/maps`. Without
it, WebKit receives empty stack bounds and aborts at `VM::setLastStackTop`;
Surf subsequently crashes while handling the failed web process. The proc view
uses actual logical VMAs, including sparse reservations; it does not populate
their pages. Private copied file mappings have no retained source pathname or
offset, so their rows use anonymous backing fields.
On 2026-12-06 the native build, 38 targeted host tests and the extended procfs
fixture pass. Installed Debian Surf displays a local HTML page and executes
its JavaScript on four-CPU QEMU without the diagnostic preload; the former
WebKit abort and subsequent Surf SIGSEGV no longer occur in this check.

To compare the cost of generating maps, keep the browser open after
the YouTube replay. Read the same browser PID's `/proc/PID/maps` through
EOF in unbuffered 4096-byte reads. Include the EOF read. Compare the
bytes in each pair before interpreting timing differences. A new mapping
or a disappearing thread can change the output between reads.

On 2026-12-30 an instrumented four-vCPU x86_64 KVM run alternated the
original scan and the ordered walk from `36cf8039` for six pairs, reversing
the order each time. All pairs matched at 1,153 rows, 64,568 bytes and
17 reads. Median time inside Alter's `maps` calls for a complete listing
fell from 74.32 to 2.19 ms. The slowest individual call took 8.63 and
0.27 ms respectively. These are elapsed counter samples at 806.4 MHz,
including descheduling. Median wall time from open through close fell
from 78.61 to 4.78 ms. During the three preceding
replays, the same counter logged 0, 29 and 0 maps reads respectively.

## Read-only private fork sharing

`mapping-growth.c` exercises DSO-style mapping pressure with 180 independent
file extents, fixed R/X and R/W LOAD remaps, and a read-only RELRO page in each.
It exceeds the former 512-VMA ceiling, forks, checks private writable data and
original file contents, then unmaps every extent. Build with `signals-x86_64.S`,
install as `nanami-mapping-growth` in a separate test image, and run:

```sh
python3 -B tests/alter-linux/qemu-smoke.py --image IMAGE \
  --smp 4 --program nanami-mapping-growth
```

Repeat with `--smp 1`. Host `linux-mappings` tests also inject both buffer-growth
allocation failures, check CLONE_VM aliases, independent fork metadata,
permission bitmap words beyond the old bound, and low-memory coverage fallback.
On 2026-12-06 the fixture exits successfully on both one- and four-CPU x86_64
QEMU. The host DSO-pattern test fails at library 127 before the change and
completes all 180 afterwards; this is not a full Surf/browser execution test.

`fork-readonly.c` tests a two-MiB private read-only mapping through fork,
PROT_NONE restoration, child write upgrades and a descendant fork. Parent
contents must remain unchanged. It also detaches with a shared-VM peer parked
in read and another peer running without syscalls; the parked read must complete
exactly once, only after data is written. Build with `signals-x86_64.S` and
`capability-sealing-x86_64.S`, install as
`/alter/linux/bin/nanami-fork-readonly` in a separate test rootfs, and run:

```sh
python3 -B tests/alter-linux/qemu-smoke.py --image IMAGE --network \
  --smp 4 --program nanami-fork-readonly --program nanami-cap-seal
```

Repeat with `--smp 1`. Require a successful initial-process exit, not just child
creation. Host `core-process` tests include production sharing/detach with real
ownership indices and aliased backing. `linux-private-memory` tests production
quiescence, acknowledged-stop cleanup and preservation of handled waits.

To time the sharing pass, build Alpha with `NANAMI_EXEC_PROFILE=1` and
collect `[fork.profile]` rows. The `check` field covers validation of
owners, frame descriptors, references and reservations. Add `plan`,
`collect`, `check`, `share`, `copy` and `rest` **per row** before computing
the median for the whole pass. These local counter ticks include time
while Alpha was descheduled. Guest syscall entry and return are outside
the measured interval.

On 2026-12-30 three four-vCPU KVM boots used the same Debian disk and
Chromium workload, changing only Alpha. Filtering to
`93000 <= pages < 96800` yielded 42 rows per boot, spanning 94,202 to
96,788 pages. Medians in millions of counter ticks were as follows.

| Alpha build | Owner checks | Whole sharing pass |
| --- | ---: | ---: |
| Baseline | 2.665 | 15.361 |
| Reuse normal frame nodes only (intermediate build) | 2.107 | 15.291 |
| Reuse normal and large frame nodes (`861d9c0d`) | 2.072 | 14.854 |

## Native capability isolation

`capability-sealing.c` calls A9N's native CapabilityCall directly, independently
of Linux syscall emulation. Every legacy top-level descriptor must return
InvalidDescriptor in the initial guest, an ordinary fork child, a shared-VM
child, and after exec. The fixture also checks Linux mmap/mprotect/munmap,
private fork writes, shared-VM writes, and complete child exit/wait status.
The child first attempts a missing executable and must continue with ENOENT;
after its successful self-exec, the parent's two-MiB read-only mapping must
remain intact. This also checks bulk exec retirement with surviving aliases.
Build with `signals-x86_64.S` and `capability-sealing-x86_64.S`, install as
`/alter/linux/bin/nanami-cap-seal`, and run:

```sh
python3 tests/alter-linux/qemu-smoke.py --image IMAGE --smp 4 --program nanami-cap-seal
```

The self-exec path inside the guest is `/bin/nanami-cap-seal`. An unsealed
baseline must fail with status 10, so a passing process-exit test alone is not
mistaken for evidence that native capability access was actually removed.

## Permission changes and Tiny Core userspace

Build `xattr.c` with `cc -O2 -Wall -Wextra -Werror -o xattr xattr.c` and
run it in Alter/Linux. Require `XATTR-PASS`. The current VFS providers
do not store extended attributes. Valid set, get, list and remove requests
return EOPNOTSUPP. The probe checks file descriptors, dangling symlinks,
bad input buffers, missing paths and unchanged output buffers.

`file-mapping.c` maps an ordinary file through the VFS and Alpha. It checks
that an O_RDONLY descriptor rejects shared writes and mprotect upgrades.
A separate O_RDWR mapping must update the read-only alias and preserve the
changed byte across msync and unmap. The fixture also checks pwrite, fork,
FD close, unlink, partial unmap, final-page zero fill and lease reclamation.
Shrinking a pinned file returns `EBUSY`, then succeeds after unmap.
The Tiny Core `--desktop --with-tests` recipe runs this fixture before
starting Xfbdev and wbar.

The same fixture emits `READLINK-KIND-PASS` after checking regular files,
directories, bound UNIX sockets, symlink truncation/dangling targets, dirfd and
absolute-path rules, regular-to-link-to-regular replacement, NULL/zero output,
protected output pages and `/proc/self{,/exe}`.
The fixture additionally emits `ROOTED-OPEN-PASS` for read-only open/read,
CLOEXEC, relative/absolute dirfd, NOFOLLOW, dangling symlink, directory mismatch,
invalid guest pointer, virtual mount priority and repeated FD pressure. It
holds a pure-virtual spare so the Linux FD slot is available when checking a
symlink into `/dev` with POSIX capacity exhausted. `/` has a POSIX backing FD
for its merged listing and is not a pure-virtual capacity assertion.
`NANAMI_REQUIRE_ROOTED_OPEN=1` makes the strict native probe require this marker
in the same collected buffer as generic mapping completion and emit
`TINYCORE-ROOTED-OPEN-PASS`. Use it with the readlink and recvmsg requirements.

`NANAMI_REQUIRE_READLINK_KIND=1` checks `READLINK-KIND-PASS` in the same console buffer as
`FILE-MAPPING-PASS`, then emits `TINYCORE-READLINK-KIND-PASS`. Guest console output
is consumed by the probe. Look for the probe marker in the host serial log.
Default probe behavior is unchanged. The strict marker and UNIX fault
marker are independent.

The same fixture checks private file mmap through cached and over-2-MiB uncached
paths, partial-EOF zero fill and MAP_FIXED replacement of dirty backing. It
unlinks its own running executable inside the QEMU snapshot and then forks:
the child must preserve modified read-only data and retained PROT_NONE backing,
while private writes remain isolated. Only the parent emits the final PASS.
Host tests `alpha-private-pages` execute the production page-construction code
with poisoned backing and allocation/map failures; `linux-file-initialization`
executes the production streaming path with arbitrary short reads and errors.

Run `file-owner.c` on a disposable writable ext2 root as the initial
Linux user. It checks the high UID/GID bits, unchanged fields, symlink
ownership, *at flags, descriptor aliases and unlinked inode lifetime.
The test also checks that a regular executable loses its set-ID bits.
It prints `FILE-OWNER-PASS` on success.

```sh
cc -O2 -ffreestanding -fno-stack-protector -nostdlib -static -no-pie \
    file-owner.c signals-x86_64.S -o file-owner
```

Build `syscall-filters.c` with the same options, `signals-x86_64.S` and
`threads-x86_64.S`.
Install the static binary as `/usr/local/bin/syscall-filters` in the
disposable guest. It re-executes this path to verify inheritance. Expect
exit 0 and `SYSCALL-FILTERS-PASS` after filter validation, TSYNC on a
running thread, repeated
gettid/getpid, synchronous SIGSYS handling and fork/exec checks.

Build `file-access.c` with the same options and `signals-x86_64.S`.
Run as root on a disposable writable ext2 root. Expect exit 0 and
`FILE-ACCESS-PASS`. This checks all three access entry points, including
directory-relative paths, invalid modes and flags, symlink traversal and
an unlinked FD that outlives replacement of its pathname.

`chmod.c` checks persistent permission and special bits, umask independence,
file type preservation, already-open/duplicate/hard-link aliases, read-only FDs,
dirfds after rename, symlink follow/nofollow, fchmodat's three-argument ABI,
fchmodat2 empty paths, invalid addresses/FDs/flags and unlinked-inode lifetime
across replacement-file creation. `-DCHMOD_READONLY` builds the same fixture's
readonly-context checks. Existing ext2 writeback/fsync persists mode updates;
an inode cannot be reused while an open handle still refers to it.
Relative *at calls also cover zero-extended `AT_FDCWD` (`0xffffff9c`), as used
by stock x86-64 glibc, alongside sign-extended raw callers. Directory regression
checks run Tiny Core's stock BusyBox `ls`, `ls .`, `ls /` and `ls /bin`, including
after `cd`; explicit-file `ls -l` alone does not cover `opendir`/`getdents64`.

The [Tiny Core recipe](../../thirdparty/tinycore/README.md) builds both fixtures
and checks them through real Negoto/Alter execution alongside the distribution's
official dynamically linked BusyBox, console init profile and interactive shell:

```sh
python3 thirdparty/tinycore/build.py --image --with-tests
python3 tests/negoto/qemu-smoke.py --tinycore --smp 1 \
  --image thirdparty/tinycore/build/nanami-tinycore.img
python3 tests/negoto/qemu-smoke.py --tinycore --smp 4 \
  --image thirdparty/tinycore/build/nanami-tinycore.img
```

Use `--rebuild` only to intentionally discard that recipe's generated build
directory, test images and saved guest data. No standard rootfs is overwritten.

The desktop profile's `--with-tests` build also installs `desktop-apps.sh` as
`/usr/local/bin/nanami-desktop-test`. Run it through BusyBox explicitly rather
than relying on executable-script loading. The Negoto QEMU runner's
`--tinycore-apps` mode launches the installed GUI programs, checks new viewable
X11 application windows, retains screenshots and checks
desktop Exit/context cleanup. See the recipe for the full command and pinned
application list. Merely starting a PID is not counted as a working GUI.

## Unix98 PTYs and Neovim :terminal

`pty.c` checks master/slave allocation and locking, signed ioctl commands,
canonical/raw input and zero-length reads, shared flags, readv record boundaries,
poll/epoll, VMIN/VTIME, blocked-reader wakeup, EOF/EIO, Ctrl-C, SIGWINCH,
controlling terminals, SIGTTIN with O_NONBLOCK, foreground-group recovery,
output-drain waits, full-queue backpressure and ownership of queued SCM_RIGHTS
descriptions. It also writes a Lua integration test into the guest's
`/tmp/nvim-pty.lua`.

```sh
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -ffreestanding -fno-builtin -fno-stack-protector -mno-sse -mno-sse2 \
  -mno-red-zone -O2 -Wall -Wextra -Werror -Wl,-e,_start,--image-base=0x400000 \
  tests/alter-linux/pty.c tests/alter-linux/signals-x86_64.S -o out/nanami-pty
# Prepare the matching Neovim runtime overlay as described below, then use
# new image paths so existing guest data is preserved.
cargo xtask build --no-linux-bins --linux-bin out/nanami-pty \
  --linux-bin shared-linux/nvim --linux-bin shared-linux/busybox \
  --linux-rootfs-dir out/nvim-runtime-overlay --size-mib 128 \
  --rootfs out/pty-rootfs.img --output-image out/pty.img
python3 tests/alter-linux/qemu-smoke.py --image out/pty.img \
  --nvim-pty --nvim-editor --nvim-colors --diagnostics --smp 4
```

Repeat with `--smp 1`. `--nvim-pty` runs the fixture, launches unmodified Neovim
headless with a real `:terminal /bin/busybox sh -i`, and checks actual terminal
buffer output, Ctrl-C of a foreground sleep, resize to 91x27 and shell exit.
An independent BusyBox reads the result marker. With `--nvim-editor`, a visible
PTY shell is also opened, exercised and closed before returning to the original
edited file; screenshots are retained as `nvim-pty-visible.png`. The optional
color checks exercise the visible GUI too. BusyBox-containing rootfs builds
now add `/bin/sh` and `/usr/bin/sh` aliases if absent; Neovim uses its configured
shell even when a `:terminal` command names BusyBox explicitly. Recompiling
Alter alone does not update old rootfs images.

## Neovim colors

Shell and Alter default to `TERM=nanami-256color` and `COLORTERM=truecolor`.
Fresh rootfs images include this profile under both `n/nanami-256color` and
`6e/nanami-256color`; the old monochrome `vt100` profile remains unchanged.
Existing images need the new terminfo files: build a separate rootfs to preserve
guest data, or explicitly replace a disposable image using `--rebuild-rootfs`.

```sh
python3 tests/alter-linux/qemu-smoke.py --image out/alter-memory-boot.img \
  --nvim-editor --nvim-colors --diagnostics --smp 4
```

The color check first verifies RGB pixels without forcing `termguicolors`, then
disables that option and checks the 256-color palette. QEMU PPM screenshots are
checked directly, without requiring Pillow or a host image library. Editing,
saving, quitting and independent BusyBox readback are still verified. Repeat
with `--smp 1` for the same-core path.

## Neovim startup syscalls

`nvim-syscalls.c` is an integer-only Linux ABI regression for `umask`, `flock`
and `io_uring_setup/enter/register`. It checks persisted creation modes including
mode zero, forked masks, description-shared locks, nonblocking contention,
blocking release notifications, signal interruption, real SQ/CQ/SQE mappings,
positioned vectored I/O, completion overflow/backpressure, duplicate lifetime
and accurate unsupported-feature/probe results.

```sh
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -ffreestanding -fno-builtin -fno-stack-protector -mno-sse -mno-sse2 \
  -mno-red-zone -O2 -Wl,-e,_start,--image-base=0x400000 \
  tests/alter-linux/nvim-syscalls.c tests/alter-linux/signals-x86_64.S \
  -o out/nanami-nvim-syscalls
# Include --linux-bin out/nanami-nvim-syscalls in a disposable xtask image build.
python3 tests/alter-linux/qemu-smoke.py --image out/alter-memory-boot.img \
  --program nanami-nvim-syscalls \
  --program 'nvim --headless -u /dev/null -i NONE -c q' \
  --nvim-editor --diagnostics --smp 4
```

Repeat with `--smp 1`. These changes do not modify A9N or require FPU support.

## Shared memory, namespace and thread regressions

The integer-only fixtures `memory-events.c`, `namespace.c` and `threads.c`
exercise the actual Linux ABI without libc or FPU. Build each with the matching
x86_64 entry stubs; the thread fixture also needs `threads-x86_64.S`:

```sh
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -ffreestanding -fno-builtin -fno-stack-protector -mno-sse -mno-sse2 \
  -mno-red-zone -O2 -Wl,-e,_start,--image-base=0x400000 \
  tests/alter-linux/memory-events.c tests/alter-linux/signals-x86_64.S \
  -o out/nanami-memory-events
# Repeat for namespace.c -> out/nanami-namespace.
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -ffreestanding -fno-builtin -fno-stack-protector -mno-sse -mno-sse2 \
  -mno-red-zone -O2 -Wl,-e,_start,--image-base=0x400000 \
  tests/alter-linux/threads.c tests/alter-linux/threads-x86_64.S \
  tests/alter-linux/signals-x86_64.S -o out/nanami-threads
cargo xtask build --no-linux-bins --linux-bin out/nanami-memory-events \
  --linux-bin out/nanami-namespace --linux-bin out/nanami-threads \
  --rootfs out/alter-memory-rootfs.img --output-image out/alter-memory-boot.img
python3 tests/alter-linux/qemu-smoke.py --image out/alter-memory-boot.img \
  --program nanami-memory-events --program nanami-namespace \
  --program nanami-threads --diagnostics --smp 4
```

Use `--rebuild-rootfs` only when intentionally replacing that test rootfs. The
runner uses disk snapshots; it requires each fixture's successful exit status.
Repeat with `--smp 1` to cover same-core scheduling as well.

- Memory/events: physical sharing across aliases/fork/SCM_RIGHTS, protection
  faults, retained anonymous PROT_NONE through fork/remap, checked copyin/out,
  memfd EOF SIGBUS/truncate/regrowth/seals, futex wake, timerfd/epoll and signalfd.
  The copy checks warm Alpha's alias before read-only/PROT_NONE transitions;
  a denied eventfd read must not consume its queued value. Keep fixture
  basenames within the legacy launch metadata's 24-byte UTF-8 limit; the host
  runner rejects empty/overlong names before starting QEMU.
- Namespace: rooted relative/absolute links, link-before-`..` semantics,
  `O_NOFOLLOW`, inline/block-backed links, loops, dirfds after rename,
  mkdirat/symlinkat/readlinkat/linkat/renameat/fchdir, and root-escape rejection.
- Threads: real CLONE_VM, distinct TIDs/shared PID, TLS, shared mmap/FD/cwd,
  clear-child-tid joins, local/group signal queues via signalfd, leader exit
  before its worker, and worker-initiated exit_group.

The native suite also exercises VM ownership/reclamation, namespace walking,
mapping-table split capacity, event/FD lifetime, signal masks and robust futex
owner-death behavior:

```sh
cargo test --manifest-path tests/native-performance/Cargo.toml -- --test-threads=1
```

Validated with one and four QEMU CPUs: all three fixtures, the existing UNIX
socket and eventfd/epoll fixtures, Neovim headless startup, and interactive
edit/save/quit followed by independent BusyBox readback. The native suite passes
886 tests (7 timing tests ignored); all 27 xtask tests pass. Release builds for
x86_64 and AArch64 checks for Alter, POSIX, ext2 and Alpha pass. A9N sources and
the kernel IPC fastpath are unchanged. The raw guest fixtures are x86_64-only.

## Executable links and route dumps

Build `proc-exe.c` and `route-netlink.c` with `cc -O2 -Wall -Wextra -Werror`
and run the binaries in a Debian bundle with a user-mode NIC. The former
checks that the executable link opens the ELF, distinguishes stat and
lstat, reads the thread count through a proc directory FD and re-executes
the same binary in a child. The latter exercises route dump readiness,
peek, truncation and nonblocking reads across recvfrom, read and recvmsg.
Expect `PROC-EXE-PASS` and `ROUTE-NETLINK-PASS`, both with exit code zero.

## UNIX domain socket regression

Build the freestanding fixture, then install it in a fresh image:

```sh
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -fno-stack-protector -fno-builtin -mno-sse -mno-sse2 -O2 -Wall -Wextra -Werror \
  -Wl,--image-base=0x400000,-z,norelro,-z,separate-loadable-segments \
  tests/alter-linux/unix.c tests/alter-linux/signals-x86_64.S -o out/unix-test
cargo xtask build --no-linux-bins --linux-bin out/unix-test --linux-bin shared-linux/busybox \
  --size-mib 64 --rootfs out/unix-rootfs.img --output-image out/unix.img
python3 tests/alter-linux/qemu-smoke.py --image out/unix.img \
  --program unix-test --diagnostics --smp 1
python3 tests/alter-linux/qemu-smoke.py --image out/unix.img \
  --program unix-test --diagnostics --smp 4
```

`unix.c` exercises actual Linux syscalls without libc, FPU or networking:
stream/datagram/seqpacket pairs, pathname and binary abstract names, real socket
stat mode, socket owner and umask, rename/hardlink/unlink/rebind, peer
credentials, half-close, fork and
epoll, `poll` followed by `FIONREAD` on the audio synchronization path,
unread byte counts after partial and truncated reads, `SCM_RIGHTS` for
regular files and eventfd (including across fork),
`MSG_CMSG_CLOEXEC`, in-flight pipe status changes, record truncation, and 160 ancillary reference-cycle
create/close iterations. Success prints `unix-socket-ok` and exits zero.
The runner requires the exit status and uses a QEMU disk snapshot.

Native tests execute the production local-socket handlers with memory/IPC
mocked, covering backpressure, backlog retry, failed accept/recvmsg copyout,
descriptor exhaustion, FD ownership/truncation/GC, stream barriers, abstract
namespace separation and sockaddr length handling:

```sh
cargo test --manifest-path tests/native-performance/Cargo.toml --offline \
  --test linux-unix --test linux-readiness --test posix-io -- --test-threads=1
```

The POSIX/VFS tests also check the socket creation request's fourth word,
socket-vs-directory mode discrimination, and deferred close during filesystem
freeze. Scope and explicit compatibility limits are in
[the syscall support document](../../nanami/servers/apps/alter/linux/linux-supported-syscalls.md#unix-domain-sockets).

Validated on x86_64 QEMU with one and four CPUs, together with the eventfd/epoll
fixture. The Neovim edit/save/quit regression and independent BusyBox readback
also pass on both CPU configurations. The native suite passes 772 tests
(7 timing tests ignored), all 18 UNIX socket tests also pass in release mode,
and all 24 xtask tests pass. Native services build for x86_64 and AArch64;
the raw guest fixture is x86_64-only. The prepared combined test image is
`out/unix-final.img`; it leaves the default guest image/rootfs unchanged.

## Static Neovim and libuv regression

The existing, unmodified `shared-linux/nvim` is an x86_64 static musl executable.
Its original fault at `0x8883bd` is `hlt` inside musl's `abort`, following
failed libuv initialization, not an FPU instruction. Libuv requires
`clock_getres`, epoll, eventfd, nonblocking `pipe2`, `FIONBIO`, and correct
pipe/terminal access modes from `F_GETFL`. Reporting a write end as read-only
prevents TUI RPC, while a read-only terminal mode disables libuv's TTY writes.
Nonblocking terminal reads must also return `EAGAIN`, not park the event loop.

A static binary still needs its **matching Neovim runtime data**. The checked
payload identifies itself as `v0.13.0-dev-1895+g0851e7dabe`; do not substitute
an unrelated host installation's runtime. Prepare a staging tree containing
`usr/local/share/nvim/runtime` from that build, then create a fresh test image:

```sh
mkdir -p out/nvim-runtime-overlay/usr/local/share/nvim
cp -R /path/to/matching/neovim/runtime out/nvim-runtime-overlay/usr/local/share/nvim/
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -fno-stack-protector -fno-builtin -mno-sse -mno-sse2 -O2 -Wall -Wextra -Werror \
  -Wl,--image-base=0x400000,-z,norelro,-z,separate-loadable-segments \
  tests/alter-linux/events.c tests/alter-linux/signals-x86_64.S -o out/events-test
cargo xtask build --no-linux-bins --linux-bin shared-linux/nvim --linux-bin shared-linux/busybox \
  --linux-bin out/events-test --linux-rootfs-dir out/nvim-runtime-overlay \
  --size-mib 128 --rootfs out/nvim-rootfs.img --output-image out/nvim.img
python3 tests/alter-linux/qemu-smoke.py --image out/nvim.img \
  --program events-test --program 'nvim --headless -u /dev/null -i NONE -c q' \
  --nvim-editor --smp 1
python3 tests/alter-linux/qemu-smoke.py --image out/nvim.img \
  --program events-test --nvim-editor --smp 4
```

The event fixture checks counter semantics, packed epoll data, readiness across
fork, final-close cleanup, and pipe nonblocking/access flags through real guest
syscalls. The editor test types text, saves with `:wq`, then requires a separate
BusyBox process to read back the exact saved line. Screenshots alone are not a
passing test. QEMU uses snapshots and does not modify the supplied image.
`--diagnostics` sends explicit `-t -d` traces to serial without corrupting the
curses screen; ordinary `-t` continues to trace to the terminal.

Inside Nanami, launch without terminal tracing:

```sh
alter /alter/linux/bin/nvim -u /dev/null -i NONE --noplugin /tmp/example.txt
```

Use `-i NONE`, not `-i /dev/null`: the latter asks Neovim to write ShaDa
temporary files beside `/dev/null` when quitting.

This is a bounded editor/libuv compatibility target, not complete Linux or
plugin compatibility. The kernel and FPU/signal-frame implementation are
unchanged. See the syscall support document for explicit epoll limits.

Validated on x86_64 QEMU with one and four CPUs: the raw event fixture,
headless startup/exit, and untraced interactive editing, save/quit and independent
BusyBox readback all pass. The native suite passes 772 tests (7 timing tests
ignored), and all 24 xtask tests pass. Native services build for x86_64 and
AArch64; the supplied Neovim executable itself was exercised only on x86_64.
The prepared local image is `out/nvim-verified.img`, with matching runtime data;
the default guest image/rootfs is not replaced.

```sh
cargo xtask run --image out/nvim-verified.img --storage ahci --net none --snapshot
```

## Terminal Ctrl-C regression (2026-10-25)

The Negoto smoke includes a real terminal control byte interrupting a foreground
BusyBox `sleep 100`; the interactive BusyBox shell must survive and execute the
next command. The fixture also installs the unchanged BusyBox at
`/alter/linux/bin/busybox` for standalone Alter networking tests.

```sh
python3 tests/negoto/build-fixture.py \
  --rootfs out/ctrl-c-rootfs.img --image out/ctrl-c.img
python3 tests/negoto/qemu-smoke.py --image out/ctrl-c.img --smp 1
python3 tests/negoto/qemu-smoke.py --image out/ctrl-c.img --smp 4
python3 tests/alter-linux/qemu-smoke.py --image out/ctrl-c.img --network \
  --program 'busybox ping 10.0.2.2' --ctrl-c-after 3 --smp 1
python3 tests/alter-linux/qemu-smoke.py --image out/ctrl-c.img --network \
  --program 'busybox ping 10.0.2.2' --ctrl-c-after 3 --smp 4
```

Use fresh build paths. The ping runner sends an actual Ctrl-C keyboard event,
rejects an early guest exit, and requires status zero from ping's own exit
syscall rather than a forced native kill. Networking is restricted to the
isolated QEMU user-mode network.

## Asynchronous signal delivery (2026-10-25)

`task-lifetime.c` checks an actual x86 `INT3`: an installed SIGTRAP handler
receives `SI_KERNEL` and returns at the instruction after the trap; an
unhandled child trap ends only that child, without breaking Alter's service
port. It then waits for 1,024 private forks and 1,024 CLONE_VM tasks, checking
parent-memory isolation. Neither test needs libc, a Debian image or a network.

```sh
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -ffreestanding -fno-builtin -fno-stack-protector -mno-sse -mno-sse2 \
  -mno-red-zone -O2 -Wall -Wextra -Werror -Wl,-e,_start,--image-base=0x400000 \
  tests/alter-linux/task-lifetime.c tests/alter-linux/signals-x86_64.S \
  -o out/nanami-task-lifetime
cargo xtask build --skip-cpp --no-linux-bins --no-freebsd-bins \
  --linux-bin out/nanami-task-lifetime --size-mib 128 \
  --rootfs out/task-lifetime-rootfs.img --output-image out/task-lifetime.img
python3 -B tests/alter-linux/qemu-smoke.py --image out/task-lifetime.img \
  --smp 4 --program nanami-task-lifetime
```

On 2026-12-06 both one- and four-CPU candidates complete all 2,048 task lifetimes.
The same test disk with only the Kernel replaced by the reported Debian
image's old Kernel stops at the first INT3 with the FATAL diagnostic and
times out. This establishes trap isolation, not reproduction of the original
large Debian `fork` allocation failure. Fork failure logs now include the
construction phase, root slot and free-page snapshot for that distinction.

Alter uses A9N 0.3.11's synchronous Suspend and continuation contract to deliver
signals to running processes without another syscall. Parked syscall waits keep
their EINTR/SA_RESTART behavior; unaccepted syscall faults replay after the
handler.

On x86_64, link `signal-simd-x86_64.S` with `signals-x86_64.S` as a static
executable. A peer sends SIGUSR1 twice via tgkill, interrupting a running
thread and then its handler in rt_sigsuspend. The nested handlers clobber
SIMD registers. The test checks both returns, x87, MXCSR, the Linux xstate
markers and the sender PID. Status 72 specifically means YMM15 changed.

```sh
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -Wl,-e,_start,--image-base=0x400000 tests/alter-linux/signals-x86_64.S \
  tests/alter-linux/signal-simd-x86_64.S -o out/signal-peer
```

Install it as `/alter/linux/bin/signal-peer` in a disposable image and run
`tests/alter-linux/qemu-smoke.py --image IMAGE --smp 4 --program signal-peer`.

For the synchronous fault check, substitute `signal-fault-x86_64.S` and
`signal-fault` in the build and run commands above. The guest recovers from
an unmapped read and write by advancing RIP in each handler. Status 73
indicates failure to observe the expected si_addr, CR2, trap number, user
and write bits, or interrupted instruction address.

The raw `signals.c` / `signals-x86_64.S` fixture is included in the Negoto smoke
image. It checks SIGALRM during a syscall-free assembly loop, preservation of
RCX/R11 and callee-saved registers, and STOP/CONT plus a pending handler during
a child's busy loop. Existing signal-frame, blocking pipe, timer and interactive
BusyBox tests run alongside these checks.

```sh
cargo test --manifest-path tests/native-performance/Cargo.toml \
  --test linux-signals --test linux-signal-delivery
python3 tests/negoto/build-fixture.py \
  --rootfs out/async-signals-rootfs.img --image out/async-signals.img
python3 tests/negoto/qemu-smoke.py --image out/async-signals.img --smp 1
python3 tests/negoto/qemu-smoke.py --image out/async-signals.img --smp 4
```

The fixture builder requires new output paths and refuses to replace existing
guest data. QEMU uses snapshot disks. For the complete host suite, use
`cargo test --manifest-path tests/native-performance/Cargo.toml -- --test-threads=1`;
the heap fixtures share mock allocation state between tests.

## Fullscreen edges and Xfce pointer

Compile `xfce-pointer.c` with `cc -O2 -Wall -Wextra -Werror xfce-pointer.c
-o xfce-pointer -lX11`. Run it in a disposable Xfce terminal on a
1920×1080 display with the [matching guest resolution](../../docs/honoka-fullscreen.md).
Expect `X11-SIZE 1920 1080`. Press F11, leave fullscreen and enter it
again. In both fullscreen captures, the first row should be blue
(`#1675e0`) and the last row pink (`#ff4091`) across the full 1920 pixels.
Keep the pointer off both edges for the color check. Move to the lower
right and check for `X11-POINTER 1919 1079 0x0`.

For the backlog check, set the pointer to (621, 511) in fullscreen.
In a separate guest shell, stop the guest Xorg process for five seconds
and resume it automatically. During that pause, use QEMU's monitor to
send 75 `mouse_move 8 3` commands, 60 `mouse_move -5 2` commands and one
`mouse_move -2 -1`. After Xorg resumes, the probe should report (919, 855).
Send `mouse_move 11 13` to reach (930, 868). Hold the left button, move
by (−24, −14) and release. Check for mask `0x100` during the drag and
mask `0x0` at (906, 854) after release. The probe reads X11's position
and button state. It never injects motion or draws a second cursor.

On a VirtIO display with a cursor plane, add
`-trace enable=virtio_gpu_update_cursor` to QEMU and save its stderr.
Check the final `scanout 0` coordinates after each motion burst against
`X11-POINTER`. A screenshot can omit the hardware cursor. If a sequence
of relative USB motions crosses an edge and immediately reverses, check
where the native pointer actually stopped before issuing the next move.
The nominal sum of clamped deltas is unreliable under load.

In a four-vCPU fullscreen run the native trace and X11 agreed at
(1919, 1079), (621, 511) after F11, (919, 855) after the stall,
(930, 868) at press, (906, 854) at release and (305, 563) after the
next move. During the stall the native plane reached (919, 855) before
the X server could report it.

Under sustained load a drag can start and finish between two calls to
`XQueryPointer`. Start the probe with `--drag` to collect X11 button and
motion events as well. This adds an 80×80 input-only window at (880, 820)
for this test. It intercepts pointer input in that area until the probe
exits. It does not warp the pointer or draw over the test page.

For a live workload, start [the worker page](#surf-launch-and-event-loop-observations)
in Surf. Keep its window clear of the input target. Leave Xorg running
and start the motion burst when the server receives `/workers/job.js`.
Use the same coordinates as in the stall test. Expect the following
events before the final move to (305, 563).

```text
X11-BUTTON press 1 930 868 0x0
X11-DRAG 906 854 0x100
X11-BUTTON release 1 906 854 0x100
```

X reports the mask immediately before each button transition, so the
release still carries `0x100`. A motion report can repeat at the same
coordinates. Verify exactly one press and one release, then a final
`X11-POINTER 305 563 0x0`. Check the worker completion and visible
tiles separately.

With four vCPUs at `5b462ee0`, both the display-only and Venus runs
recorded one press, two motions to (906, 854) and one release. The
native cursor and X11 agreed at each stop, including the final move.
The top and bottom rows each retained all 1,920 test pixels. The worker
page completed and the browser passed the visible tile checks.

To combine the two checks, stop Xorg for five seconds as soon as the
server receives `/workers/job.js`. Send the 136 motions while Xorg is
stopped. Check the native coordinates before both the Xorg resume and
the `/workers/done` request. Once Xorg resumes, check X11 and perform
the drag. Keep the worker completion and visible tile checks enabled.

On four KVM vCPUs with both Venus and display-only VirtIO, the native
cursor reached (919, 855) during the pause. The worker request completed
before Xorg resumed. The X11 position caught up on resume, and the probe
recorded one press and one release at the expected coordinates in each
run. All 1,920 pixels on both edge rows matched during the pause.

### Xfce pointer shapes

Run this in a disposable desktop with `NANAMI_WINDOW_CURSOR=1` in the
launch environment. Keep the pointer near the middle of the window.
The test covers the X11 screen with a solid color for about 11 seconds.
It switches among text, crosshair, link, horizontal resize, arrow and
move cursors, then returns to text. It never injects motion.

```sh
cc -O2 -Wall -Wextra -Werror xfce-cursor-shapes.c -o xfce-cursor-shapes -lXfixes -lX11
./xfce-cursor-shapes new-reference.bgra
```

Each line starting with `frame=` identifies a record in the new file.
Record N begins at N × 16,384 bytes and contains a transparent-padded
64×64 BGRA image from XFixes. During the 1.2 seconds after each line,
on the host call `venus_capture.capture_window_cursor(path)` with a
fresh path next to the running test's private `vnc.sock`. The result
is a tuple of hotspot x, hotspot y and the raw BGRA bytes. Compare
both coordinates with `hot=` and every byte with that record. Verify
the last visible cursor resource in the QEMU trace is at `pos=`.
Use `venus_capture.capture` to check that the corresponding 64×64
primary rectangle, starting at position minus hotspot, remains solid
RGB (7, 55, 80). This catches a second cursor embedded in the desktop.

On four KVM vCPUs at 1920×1080 the display-only VirtIO and Venus
profiles both matched all seven records, hotspots and positions. All
14 primary regions retained their background color. The text cursor
had hotspot (11, 12) and the link cursor (7, 5). The exact shapes
depend on the guest cursor theme.

## Large thread groups

Build `thread-burst.c` with `cc -O2 -Wall -Wextra -Werror -pthread` and run
the executable in a Debian console with one and four vCPUs. Expect
`THREAD-BURST-PASS` in isolated and UtD modes. Each of two rounds keeps
272 pthreads alive, forks, execs and waits for `/bin/true`, then wakes
and joins the group. This crosses both the 192-entry flat PCB range and
the 256th task, checks distinct thread IDs and reuses the freed slots.

For a nearly full table build the same program with `-DTHREAD_COUNT=440`
and use a fresh console with no desktop or extra services. The 448 slots
include the shell, test program and fork child. After each burst Alter
drops only trailing empty rows from subsequent scans. Live tasks keep
their PCB numbers and the reserved storage is reused for the next round.
The readiness bitmap covers all 448 slots.

Three optional runs exercise different paths with the same binary.

```sh
cc -std=gnu11 -O2 -Wall -Wextra -Werror -static -no-pie -pthread \
    -DTHREAD_COUNT=440 thread-burst.c -o thread-burst
./thread-burst --shared-exec
./thread-burst --measure
./thread-burst --exec-each
```

`--shared-exec` adds a `CLONE_VM | SIGCHLD` child
while all workers are alive. The child makes 96 calls to `gettid`,
writes its PID into shared memory and executes `/proc/self/exe`. The
new image must see a zero marker and return 42. The parent must still
see the child's PID. Require `THREAD-BURST-SHARED-EXEC-PASS` and
`THREAD-BURST-PASS`.

For comparable measurements run `--measure` in a fresh boot. It times
the creation loop with `CLOCK_MONOTONIC` and samples `MemFree` in KiB
before creation, after the normal fork/exec/wait with all workers still
alive, and after the joins. The second round tests reuse of the same
slots. A retained pool can keep `MemFree` below its initial level.

Use `--exec-each` in another fresh boot to exercise a different slot
for every private exec. After each new worker, the parent creates and
waits for one shared child with the same marker checks as `--shared-exec`.
Only one of these children runs at a time. Compare `before-kib` with
`joined-kib` across builds. The first round should reuse the same
private VM storage as it moves through 440 slots. The `loop-ns` value
includes all 440 child lifetimes. Require `THREAD-BURST-EXEC-PASS` and
`THREAD-BURST-PASS`.

For a longer run, add `-DTHREAD_ROUNDS=32` to the 440-thread build.
Run `--measure` once in a new console. Require rounds 0 through 31,
`THREAD-BURST-PASS` and a working shell afterwards. This creates 14,080
threads and 32 private fork children. It crosses the first
[IPC identifier boundary](../../docs/architecture.md) even though the
same root slots are reused. Before Alpha skipped the IPC source bits,
the first failing thread reported `target=8192` and
`stage=fault-resolver`. The shell could no longer fork a process to
collect the test log.

## Private futex wakeups

Use a fresh console with one or four vCPUs. Build the test on x86-64
and copy the executable into the guest.

```sh
cc -O2 -std=gnu11 -Wall -Wextra -Werror -pthread -static -no-pie \
    futex-wake.c -o futex-wake
./futex-wake
```

Expect `FUTEX-WAKE-PASS`. With 0, 64 and 256 threads waiting on one
private word, each of one or four callers issues 1,024 wakes on its own
unrelated word. Every call must report zero. A second workload passes
a turn between two threads for 256 round trips. Each side waits only
while the other owns the turn, so it can observe the change before
entering the kernel. The final wake on the original word must release
exactly 256 sleepers. All of them check the word and exit before success.

Each case runs two warmups and prints seven timed trials including the
two barriers. Divide `ns` by the printed `calls` or `pairs` and compare
per-boot medians. Thread creation and join run outside those intervals.

To measure just the supervisor lookup, run the release host benchmark
from the repository root.

```sh
cargo test --locked --release --manifest-path tests/native-performance/Cargo.toml \
    --test linux-readiness futex_wake_miss_benchmark -- --ignored --nocapture
```

This times 20,000 unrelated private wakes with 8, 64, 256 or 1,024 tasks.
Each sleeper waits on a different word. The two cases use no deadlines
or a timeout on every fourth task covered by an earlier alarm. Candidate
masks cover 64 task slots at a time. A key hash only selects candidates
for a full key and bitset comparison. The completion pass also checks
pending results and timed waits in slot order. These timings exclude
guest IPC, scheduling and the cost of resuming a waiter.

For a separate diagnostic run on four CPUs, add `-DCHECK_PLACEMENT`.
Each handoff thread records its starting and ending CPU, successful
waits (`blocked`) and waits that saw an already changed word (`raced`).
Every trial checks that the wake count from each thread equals the
other thread's successful wait count. A round trip can complete without
either thread entering a wait.

With 64 sleepers the test also pins both threads to each CPU in turn,
then tries all six pairs of different CPUs. The barriers keep the CPU
queries and affinity changes outside the measured interval. Require
91 paired samples, 13 `last-cpu` lines and `FUTEX-WAKE-PASS`. The
diagnostic counters add work inside the loop. Compare like builds.

For a separate blocking test compile `futex-wake.c` with
`-DCHECK_BLOCKING`. Each independent caller now attempts 512 waits on a
word whose value differs from the expected value. All must return
`EAGAIN`. In the paired case, each thread waits on its own zero word.
The other thread retries the wake after a yield until it releases a
waiter. Each of 64 round trips must produce two sleeps and two
successful wakes. Check all 21 paired samples for `blocked=128` and
the final `FUTEX-SLEEP-PASS`. The interval includes retries, reported
as `retried`, and both barriers. Run this variant on one and four CPUs.
Adding `-DCHECK_PLACEMENT` on four CPUs extends it to 91 paired samples.

Build `futex-wake-mask.c` with the same flags and run it separately on
one and four CPUs. The test alternates private waits and shared waits
through two virtual addresses of one memfd. It tries every bit of the
32-bit mask, including a wake that found no waiter before registration.
Wakes on the other scope, offset and disjoint masks must select zero
waiters. The final wait must time out even during repeated unmatched
wakes. Expect `FUTEX-WAKE-MASK-PASS` before the 20-second watchdog.

Run `futex-wake-scope.c` with the same build options. Two threads wait
on the same anonymous word. Both `FUTEX_WAKE` and `FUTEX_WAKE_BITSET`
must respect the private flag and the low 32 bits of the count. With
the original `futex` syscall, a signed limit of zero or less wakes one
matching thread if present. The host Linux check and the guest should
both print `FUTEX-WAKE-SCOPE-PASS`.

Run `futex-wake-race.c` with the same flags. After 128 unsuccessful
private wakes, a peer starts a wait on the same or the adjacent word.
Half of the 48 trials require a successful sleep and wake. In the other
half, a store can make the waiter return EAGAIN before it sleeps. The
wait result must agree with the wake count in every trial. An invalid
bit mask or unaligned address must still produce EINVAL. Check for
`FUTEX-WAKE-RACE-PASS` with at least 24 blocked waits and 48 total
blocked and raced waits.

Build `futex-registers.c` with the same GCC flags on x86-64. With Clang,
use `-fno-pie` in place of `-no-pie`. A peer retries each wake until it
releases exactly one waiter. The waiter alternates
between an absolute deadline and an untimed wait for 256 rounds. It
checks all six syscall argument registers on return, including after
a timeout and an immediate `EAGAIN` on a mismatched word. It also
checks timed `poll`, `nanosleep` and `clock_nanosleep` calls. Each
call puts a different value in RBX so the check detects a reply that
restores the previous wait's registers. Run with one and four CPUs.
Expect `FUTEX-REGISTERS-PASS` on Linux and on Alter/Linux.

Build `receiver-sync.c` with the same compiler options to check filter
synchronization. Two running peers first issue 128 `getpgrp` or private
wake calls. The main thread installs a TSYNC filter that rejects those
two operations with `EACCES` and allows a different wake count. Both
peers must observe the new policy on the very next call. Require
`RECEIVER-SYNC-PASS` on one and four CPUs.

### Pthread broadcast and reply

Build `cond-handoff.c` with the same flags as `futex-wake.c`.
The producer broadcasts a new sequence number under a mutex. Each worker
must acknowledge that number exactly once before the producer can advance.
The last worker signals a second condition variable. Every participant
checks its predicate again after waking.

Run the test on one and four CPUs. For each of 1, 4 and 16 workers,
it warms up twice and times seven trials with 512 replies apiece.
Worker creation and teardown are outside the measured interval.
Check for 21 sample lines and `COND-HANDOFF-PASS` within 60 seconds.
Divide `ns` by `replies` for the amortized cost per reply. The time
includes mutex contention and scheduling. The number of underlying
futex calls can differ between runs.

### Aligned word access

Build `futex-word.c` with the same flags. Run it on a single NUMA node
numbered zero with one and four CPUs. On multiple CPUs it puts the
caller and its peer on different CPUs. On one CPU the peer yields every
256 iterations. Each subtest checks 8,192 operations at offset 0 or 4
within a cache line. Require `mismatch=0` on all four lines and
`FUTEX-WORD-PASS`.

- A writer alternates between `0x000000ff` and `0xff000000`. A private
  futex wait for zero with a zero timeout must return `EAGAIN` every
  time. A timeout means the comparison observed an impossible zero.
- The caller alternates between storing `UINT32_MAX` and requesting
  NUMA node zero through `getcpu`. The reader counts observations of
  any other value. A single store can produce multiple observations.

Run a second build with `NANAMI_GUEST_READ_VIEWS=0` and
`NANAMI_GUEST_WRITE_VIEWS=0` to exercise the checked Alpha copy path.
On the previous four-vCPU disk (`4f25a81d`), the default test saw 175
timeouts in 16,384 waits and 9,601 partial values during 16,384 stores.
On the updated disk both counts were zero. The counts depend on
interleaving and serve as a regression check.

## Thread CPU clock

Build `thread-clock.c` with `cc -O2 -Wall -Wextra -Werror -pthread`.
Run it on an otherwise idle desktop or console with one and multiple
vCPUs. Expect `THREAD-CLOCK-PASS`. A worker spins for about 300 ms while
its parent waits at a barrier. The parent samples the worker through
`pthread_getcpuclockid` while the worker is still alive, then joins it
and reads the group balance through `clock_getcpuclockid`. The check
distinguishes the active thread from the parked one and allows for
setup and teardown time. The native `linux-clocks` tests also exercise
oversubscription, repeated clock reads, stale IDs, failed resumes,
duplicate transitions and timer failure.

Build `thread-clock-placement.c` with the same compiler flags. Run with
one and four CPUs and require `THREAD-CLOCK-PLACEMENT-PASS`. Three workers
spin for 400 ms each. On one CPU their clock deltas should sum to about
400 ms. With more CPUs the two workers pinned to the first share about
400 ms and the third worker on the last CPU receives about 400 ms. The
process CPU clock after joining the workers must include those samples
and a small allowance for thread creation, teardown and the main thread.

Build `thread-clock-bursts.c` with the same flags. Four threads pass
a semaphore around a ring for 64 rounds. Their work per round takes
at least 200, 400, 800 and 1,600 microseconds respectively. Each thread
samples its CPU clock just before and just after the loop. Require
`THREAD-CLOCK-BURSTS-PASS` on both one and four CPUs. The check allows
for wake latency, rejects clocks that include the other workers' waits
and checks that the group still includes all four balances after join.

Build `thread-clock-priority.c` with the same flags and run with a
default nice value of zero. Require `THREAD-CLOCK-PRIORITY-PASS`.
The main thread and a nice 19 worker share one CPU. The main thread
spins for 300 ms, then sleeps for 150 ms. The worker counts completed
loops independently of either CPU clock. In the first phase the normal
thread should receive most of the CPU time. In the second the worker
must make progress and its clock must advance.

On one and four x86-64 KVM vCPUs the worker completed zero loops while
the main thread was spinning. The earlier equal split credited both
threads with about 150 ms. With native priority classes the main clock
advanced by 300.07–300.13 ms and the worker clock stayed still across
three trials on each VM. During the sleep the worker completed over
200,000 loops per trial and gained 150.07–150.18 ms of virtual CPU time.
The loop count depends on the host and is only a check for progress.

## Browser GPU rendering

Build a [browser disk](../../thirdparty/debian/README.md#browsers-in-xfce)
and start the regular Xfce user session with a render provider.
On the test host run `python3 tests/alter-linux/serve-surf-performance.py`.
These commands use QEMU user networking. For physical machines bind the
server to a reachable test interface with `--bind` and use its address.

```sh
test -c /dev/dri/renderD128
glxinfo -B
command -v surf
surf http://10.0.2.2:18086/webgl
chromium http://10.0.2.2:18086/webgl
```

Keep the window visible. Both canvases must show a moving green triangle
on blue, finishing on the right. Each WebGL version first uploads a
1920×1080 RGBA texture, overwrites a subrectangle with 127, 128, 129 and
127 KiB payloads, and checks updated pixels and preserved edges by readback.
The page then links shaders and checks both
background and triangle pixels at the two ends of each motion. It reports
the renderer if exposed. Expect the title `Nanami-WebGL-Passed`.
The callback counts include scheduling delays and do not measure scanout.
In Chromium check `chrome://gpu` for compositing, rasterization and WebGL.
For the GPU image check the GL implementation and ANGLE renderer for
Vulkan and the Venus device. Record the Vulkan feature status separately.
After quitting Chromium, repeat with `NANAMI_CHROMIUM_VULKAN=0 chromium`
to check the normal Chromium defaults. A Zink renderer uses Vulkan
below OpenGL even when Chromium's own Vulkan backend is off.

For proof of execution, compare the browser's render engine counters
before and during this test. With VirtIO Venus, sample the new renderer
children using [IntelEngine](venus_engine.py). Exclude the existing
desktop and Honoka clients. For direct Intel see the
[hardware guide](../../docs/gpu-bare-metal.md). Rendering the triangles
does not establish hardware video decoding.

Keep the sampling interval and the capture method fixed when comparing
runs. Scanning QEMU's renderer processes competes with the guest for host
CPU time. The sampler waits 25 ms between scans. It checks the Vulkan
library mapping, skips known non-device descriptors and reads the i915
driver, PCI address, client ID and render time from Linux fdinfo. A client
must advance its own counter during the observation window.

## GBM scanout import

Run this optional check on the GPU browser image with Venus, linear DRM
format modifiers and external semaphore file descriptors. See the
[context fence requirements](../../docs/gpu-linux-kvm.md#optional-context-fences)
before enabling timeline dispatch. Build on Debian trixie amd64 with
`libgbm-dev`, `libdrm-dev` and `pkg-config`. Run the resulting binary as
the desktop user inside Alter/Linux.

```sh
cc -std=c11 -Wall -Wextra -O2 tests/alter-linux/gbm-scanout.c \
  -o gbm-scanout $(pkg-config --cflags --libs libdrm gbm)
( . /etc/chromium.d/nanami-zink && ./gbm-scanout )
```

Expect `GBM-SCANOUT-PASS`. The test exports 1920×1080 ARGB and XRGB
buffers from the render node, imports their DMA-BUFs on the Nanami
display node and repeatedly creates and removes opaque framebuffers.
It leaves the active mode and framebuffer untouched. Check actual
presentation independently with the browser tests.

## Browser video and input

Use the same desktop with audio enabled. On the test host install FFmpeg
with the libvpx-vp9, libopus, libx264 and AAC encoders. Generate the
fixtures and keep the server running during the test.

```sh
python3 tests/alter-linux/serve-surf-performance.py --video
```

Open `http://10.0.2.2:18086/video` in each browser in turn. Click
**Play patterns** and type a short test string in the focused field.
Keep the window visible. Look for moving test patterns, listen for a
quiet tone and check the typed string. No typed text leaves the page.
Each four-second clip has 96 frames at 640×360. The first uses ordinary
WebM playback. The next two use Media Source Extensions, first with
separate VP9 and Opus streams and then with fragmented H.264/AAC MP4.

Expect `Nanami-Video-Passed` only when all clips reach the end with
the expected size, duration and changing pixels. Check sound and GPU
execution separately. The test also works with CPU video decoding.
Record dropped and total frames as reported by the browser, gaps between
video callbacks, and the longest delay from a keydown handler to the
second animation callback. These measure different parts of playback.
Callbacks can miss presented frames, and the key timing excludes input
delivery before the handler and display scanout. Compare runs with the
same window size, display resolution, CPU count and load. A pass alone
does not establish smooth playback or responsive typing.

### Full HD playback and typing

To measure a 60 fps source, start a fresh server with

```sh
python3 tests/alter-linux/serve-surf-performance.py --video 1080p60
```

Open the same page on a 1920×1080 desktop. Use the browser's fullscreen
mode first if it refuses fullscreen requests from the page. Start playback
and keep typing during each clip. Each source has 480 frames and eight
seconds of audio. WebM uses VP9 Profile 0, the fragmented MP4 uses
H.264 High at level 4.2, and both target 6 Mbit/s for video.

`Nanami-Video-Results` means that all three clips ended with the expected
dimensions, duration and changing pixels. Compare the rows for each browser.
If playback needs a fresh user gesture, select the affected stream and
press **Play patterns** again. A successful individual run sets the title
to `Nanami-Video-Single`. Choose **All streams** to repeat the full check.

* **Video area** estimates the displayed picture in device pixels, excluding
  letterboxing. Check for 1920×1080 throughout. Repeat a resized run.
* **Dropped / total** comes from the browser. A partial or inconsistent
  counter cannot establish a drop rate. **Sent/s** uses the change in
  `presentedFrames` between the first and last video callbacks, including
  the first observed frame. Elapsed time includes stalls after playback
  starts. Callbacks may miss frames at either end of a clip.
* **Key p95** is the 95th percentile of completed key timings for that clip.
  The counts show completed samples and keydowns during playback.
  A missing callback at the end can hide a slow response.

Check the actual video decoder and GPU activity separately. Verify visible
frames and key-to-screen latency at the display before claiming 1080p60.

### YouTube replay on a Full HD desktop

Run `nanami-youtube-check` in an Xfce terminal on the ordinary
`debian-desktop-user` profile of a disk built with `--with-browsers`.
Use a 1920×1080 desktop, 100% scaling and a network connection.
For an older image with Python 3, copy [the script](chromium-youtube.py)
to the guest and run `python3 -IS chromium-youtube.py`.

This manual check opens [a numbered 60 fps clip](https://www.youtube.com/watch?v=OLxY0HDakRk)
in Chromium with a temporary profile. It controls this instance through
inherited pipes. It uses the desktop's normal graphics configuration
and opens no debugging port. Handle any consent screen yourself.
The player controls must be in English or Japanese and include the
ordinary 1080p option. Keep the window visible and untouched through
warmup and both replays. Use `--replays 1` for one replay. If the video
clock stops for eight seconds in the final half second of warmup,
the check announces a single restart. Timed replays never retry.

To reproduce failures across browser restarts, use
`nanami-youtube-check --launches 3 --replays 1`. The three launches reuse
one disposable profile. Each opens a fresh Chromium process, warms up the
player, measures one replay and closes the browser. The check waits for
that child to exit before starting the next. The first failure stops the
series. The profile is removed when the command finishes.

* Group records by `launch`. `devToolsReadyMs` measures elapsed time from
  just before starting Chromium until its first version reply. It excludes
  page navigation. `exitCode` is zero on a clean exit. A negative value
  gives the signal number with its sign reversed.
* Check `renderer`, `compositor` and `vulkan` before and after playback.
  Compare `gpuPids` within a launch. Different IDs indicate that the
  GPU process list changed. Inspect the GPU log to learn why.
  In `players`, look for `kResolution` of `1920x1080` and the decoder name.
  A Vulkan renderer can still use a CPU decoder such as Dav1dVideoDecoder.
* Compare `clocksource` between boots. A change from `tsc` to `hpet`
  can make frequent timer queries more expensive. `timer-server`
  indicates IPC reads. Older images without this sysfs file report
  `null` and still run the playback check.
* Each row needs a fresh increment of 1800 frames at normal speed.
  `nonDroppedFps` divides the increment minus Chromium's dropped frames
  by elapsed wall time from the replay request to the end event.
  This includes startup and stalls. `waits` counts waiting events.
  `callbacks` counts JavaScript video frame callbacks, which can lag
  behind playback. `firstCallbackMs` measures the gap from the replay
  request to the first callback timestamp. `maxBetweenCallbacksMs` is
  the longest gap between subsequent timestamps. `maxCallbackGapMs`
  includes the initial gap as well. `callbackGapsOver50Ms` counts
  intervals over 50 ms between successive callbacks, excluding startup.
* `submissions` covers only the first through the last observed
  [frame submitted for composition](https://wicg.github.io/video-rvfc/#dom-videoframecallbackmetadata-presentedframes).
  `frames` includes both endpoints. `fps` divides the number of intervals
  by the difference between the two submission timestamps in seconds.
  `unobserved` counts intermediate submissions without a callback.
  `gapsOver50Ms` counts known gaps over 50 ms between consecutive
  submissions. A skipped callback leaves those intervals unknown.
  Missing or inconsistent metadata can make `submissions` null.
* On Nanami KMS, `display.kmsCommits` counts publications to the current
  Honoka window. The mailbox can replace a publication before Honoka
  consumes it. `display.windowMs` brackets the DevTools replay command,
  including its two pipe transfers. It can exceed the player duration.
  `display.renderBufferCommits` counts the subset whose primary buffer
  came from a render lease. Full-screen DRI3 flips can use this path.
  Present copies, cursor-only updates and switches back to Xorg's
  ordinary front buffer do not increment it. This counter measures
  the KMS source, independently of video decoding and physical scanout.
  Compare with `NANAMI_X11_DRI3=false nanami-youtube-check` on an
  otherwise idle desktop. Older counter layouts omit the subset.
  Sessions without an image stream omit `display`.
* On Intel, the replay samples physical display counters without
  enabling driver timing. `pipeRefreshes`
  counts refreshes even when the same front stays visible. `latched`
  counts observed primary flips on distinct refreshes. `consecutive`
  counts those one refresh after the preceding observed flip. All three
  cover the entire monitor, including desktop updates. A mode change or
  a profile restart invalidates this part of a sample. To collect stage
  timings as well, run `nanami-info display --profile start` before
  launching Debian and `nanami-info display --profile stop` after leaving it.
  During profiling Honoka also reports how many full frames started and finished
  composition while the preceding flip was pending. This is an
  aggregate for the entire profile. A frame can start before the
  acknowledgement and finish after it. Compare these counts with
  the latch counts to distinguish rendering ahead from displaying
  a new frame. VirtIO without queued scanout reports zero overlap.
* The warmup waits for a visible 1920×1080 video box and can re-enter
  fullscreen if the player exits it. A layout change during a measured
  replay fails that run. Compare the video dimensions and the displayed
  box in the error message when checking desktop size and scaling.
* Exit zero means the measurements completed. To confirm display cadence,
  record the changing numbers on the actual screen independently.
  Capture `nanami-info display --gpu` in Nanami Shell after the run.
  The clip checks video timing. Use the local sources above for audio
  continuity and key latency.

### Isolating the OpenGL video upload

Use the same 1080p60 server. In the GPU desktop terminal run this in a
subshell to select the browser's private Zink vendor. The service address
below is the QEMU user network host. Fetch the files first to exclude
network delays.

```sh
(
    set -e
    . /etc/chromium.d/nanami-zink
    glxinfo -B
    cd "$(mktemp -d)"
    curl -fsS -O http://10.0.2.2:18086/video/picture.webm
    curl -fsS -O http://10.0.2.2:18086/video/pattern.mp4
    upload() {
        gst-launch-1.0 -v "$@" ! glupload ! glcolorconvert ! \
            'video/x-raw(memory:GLMemory),format=RGBA' ! fakesink sync=false
    }
    upload filesrc location=picture.webm ! matroskademux ! vp9dec threads=1
    upload filesrc location=pattern.mp4 ! qtdemux ! h264parse ! avdec_h264 max-threads=1
)
```

Check that the renderer includes Zink, Venus and Intel. Both pipelines
must negotiate 1920×1080 RGBA in GL memory at the sink, reach EOS and
exit cleanly. Watch the serial log for a failed GPU context. The sink
takes frames as fast as the pipeline supplies them. It omits presentation,
audio and browser work, so use the browser checks above for playback.

## Chromium window and navigation

Start `python3 tests/alter-linux/serve-surf-performance.py` on the KVM host.
Build the X11 observer with `cc -O2 -Wall -Wextra -Werror chromium-interactive.c
-o chromium-interactive -lX11 -lXtst` and copy it into a disposable Debian
desktop guest. The observer never starts Chromium or changes its settings.
It looks for a Chromium window at 100% zoom with the fixture title and
visible blue SVG. It positions the X11 pointer over the link, waits for
the browser to paint its hover background (`#ffd580`), clicks once and
checks the same window for the new title and purple SVG. It then sends
`WM_DELETE_WINDOW`. Keep the entire window visible and unobstructed.
Check both `CHROMIUM-INTERACTIVE-PASS` and the browser's exit status.

For a fullscreen pointer test, run `./chromium-interactive --external-pointer`
and use the [QEMU cursor trace](#fullscreen-edges-and-xfce-pointer). This
mode sends no XTest motion or button events. On each `Chromium link target X Y`
line, move the native pointer to the reported X11 screen position using
the QEMU monitor. The target can change as browser controls appear. Wait
for `Chromium painted Nanami-Interactive-Ready`, which requires both the
X11 coordinates and the hover color. Confirm the same position in the
native trace and send one `mouse_button 1` followed by `mouse_button 0`.
Check for a single request to `/latency/second` and the usual pass marker.

For normal startup use the [regular-user Debian desktop](../../thirdparty/debian/README.md#browsers-in-xfce)
and the local fixture. Test without extra command-line flags or a wrapper.

```sh
test "$(id -u)" = 1000 || exit 1
chromium http://10.0.2.2:18086/latency &
browser=$!
./chromium-interactive && wait "$browser"
```

Use the address of the test server if using a different network. Both
display-only VirtIO and VirtIO Venus on four KVM vCPUs at 1920×1080
passed this check with `--external-pointer` on the observer and Debian
Chromium 156.0.8078.159. The X11 and native cursors reached (330, 329).
The browser fetched the second page once and exited with status 0.
This checks launch and navigation. Alter supports only a subset of Linux
namespaces and filters, so it does not establish Linux-equivalent isolation.

For Surf, install `suckless-tools` and `x11-utils` or use the
[`--with-browsers` disk](../../thirdparty/debian/README.md#browsers-in-xfce).
Start the same server, then run this in an unobstructed Xfce terminal.

```sh
test "$(id -u)" = 1000 || exit 1
surf http://10.0.2.2:18086/latency &
browser=$!
./chromium-interactive --surf-address && wait "$browser"
```

Wait for `Surf painted Nanami-Interactive-Ready`. With Surf focused,
press Ctrl+G, type `http://10.0.2.2:18086/latency/second` and press Enter.
This exercises the actual dmenu prompt and xprop update. The observer
sends no input. It checks the blue square on the first page, then the
new title and purple square in the same X11 window. Expect one request
to `/latency/second`, `SURF-ADDRESS-PASS` and a clean exit.

Also repeat both commands without the initial URL. With the browser
focused, press Ctrl+L in Chromium or Ctrl+G in Surf, type
`http://10.0.2.2:18086/latency` and press Enter. Continue with the same
observer checks. On both display-only VirtIO and Venus, the two browsers
each painted the blue and purple squares and exited with status 0.

To exercise the same Chromium profile across restarts, keep the regular-user
desktop open. Use the observer's default X11 input for five launches and
then run the worker page. Run from a terminal with the browser closed.

```sh
(
    set -e
    test "$(id -u)" = 1000
    server=http://10.0.2.2:18086
    for run in 1 2 3 4 5 workers; do
        set --
        page=latency
        if [ "$run" = workers ]; then
            page=workers
            set -- --workers Chromium
        fi
        chromium "$server/$page" &
        browser=$!
        trap 'kill "$browser" 2>/dev/null || :' EXIT
        ./chromium-interactive "$@"
        wait "$browser"
        trap - EXIT
    done
)
```

With the same Chromium version on both VirtIO configurations, each
session produced five successful navigations, five requests for
`/latency/second`, one `WORKERS-X11-PASS` and six clean exits.
Surf also passed the separate worker check below on both displays.

The original Debian profile runs as root. To check Chromium's own
startup policy, run the following in a fresh disposable guest.

```sh
id
chromium --user-data-dir=/tmp/check-plain --no-first-run \
    --disable-background-networking --host-resolver-rules='MAP * ~NOTFOUND' about:blank
echo "$?"
```

On Debian 13, Chromium 156.0.8078.159 reported that running as root
without `--no-sandbox` is unsupported and returned 1. The upstream
[Linux zygote host](https://chromium.googlesource.com/chromium/src/+/HEAD/content/browser/zygote_host/zygote_host_impl_linux.cc)
checks the user ID before selecting a [sandbox](https://chromium.googlesource.com/chromium/src/+/HEAD/sandbox/linux/README.md).
The process stops before creating a window. The desktop launcher and
the browser's default flags are unchanged.

For the root-only compatibility test, use a fresh VM with
network access restricted to the trusted local fixture and no personal
data. The following test disables Chromium's sandbox for this invocation.
Do not use it for general browsing or put these flags in a desktop launcher.

```sh
chromium --disable-background-networking --no-sandbox \
    --host-resolver-rules='MAP * ~NOTFOUND, EXCLUDE 10.0.2.2' \
    http://10.0.2.2:18086/latency &
browser=$!
./chromium-interactive && wait "$browser"
```

Start with an empty default profile in the disposable guest. Repeat the
launch, observation and clean close five times without rebooting or
removing the profile. Debian Chromium 156.0.8078.159 passed all five
cycles on four KVM vCPUs at 1920×1080 with VirtIO Venus. Previously the
third launch could fail with `execve load failed` even with over 1 GiB
free. A 129,673,080-byte library had evicted the 331,463,512-byte main
executable, and another contiguous allocation of that size failed.

On a display-only VirtIO device the default profile passed two launch,
navigation and close cycles after the root policy check.

At `ead06833`, one display-only run with a click immediately after the
first paint stalled on the blue page. The HTTP log contained no request
for the second document. With the hover check, two display-only runs
and five Venus runs reached the purple page and exited cleanly.
Separate fullscreen runs with `--external-pointer` also passed on both
devices. X11 and the native trace agreed at (330, 385) on the link,
and each click produced one request for the second document.

In the large readonly cache, ordinary file snapshots share a 512 MiB
budget. They include completed asynchronous reads. Synchronous mmap
admission remains limited to 64 MiB. For small fills the cache favors
keeping the last large main ELF and the largest streamed library that
can coexist with it. When there is no large main ELF, a cache hit on
a streamed library over 64 MiB favors retaining it even after a burst
of small mappings. Only the most recently reused library gets this
preference. It still counts against the ordinary budget.

On an exec miss, one versioned main ELF over 64 MiB and up to 512 MiB
can use a separate allowance in the existing owner table. The sum of
the ordinary budget and the page-rounded main file must fit within
one quarter of physical RAM and half the free bytes at admission.
If either check fails or Alpha cannot report memory usage, ordinary
replacement applies. Invalidated owners remain accounted for until
release. A new version or a competing main may still force a reload.

For example, Chromium's 331,463,512-byte executable formerly displaced
desktop libraries while other processes still mapped their pages.
Starting Surf alongside Chromium could then require new physical copies
of the same library and fail with an error mapping a shared object.
The extra allowance lets the original library pages serve both programs.
It reserves no RAM in advance. A cold launch can still fail under pressure.

Run the worker test below as a sixth launch in the same session. A
visible window alone can miss a GPU process failure. With only the main
ELF retained, reloading the library could fail to allocate contiguous
memory and ANGLE reported `glXQueryExtensionsString returned NULL`.
With both sources retained the six launches completed without that
error. In a diagnostic build with `NANAMI_MAPPING_CACHE_DIAG=1`, the
129,673,080-byte source was reused across all five relaunches.

Check for `Gpu Cache Creation failed` in
the log as well. The block cache keeps an 8 KiB header mapped while
extending the file, as exercised by `shared-file-resize.c`. With ext2
growth enabled this error disappeared in a fresh profile. On Mesa 25.0.7,
also check that `glXGetSyncValuesOML failed` does not recur with the
Zink profile. Missing system D-Bus, udev and OOM score adjustment still
produced warnings. This page test does not establish sandbox support,
profile persistence or GPU acceleration for every layer.

To test a burst of threads in a real browser, use the same isolated
setup with `/workers` in place of `/latency` and run
`./chromium-interactive --workers Chromium`. For the Surf test above,
use `./chromium-interactive --workers surf`. Use one unobstructed window
at 100% zoom on a 1920×1080 X11 screen. The observer checks the completion
title and samples the visible colors of tiles 3 and 4, then sends
`WM_DELETE_WINDOW`. Require `WORKERS-X11-PASS`, the server's
`GET /workers/done` and a clean browser exit. Before the extended task
table, Chromium could report `pthread_create` failures on this page.

### Repeated Surf launches on a fragmented guest

Use a 4 GiB guest with four vCPUs and VirtIO Venus. In one desktop
session, start a fresh Surf for each pair of 1080p60 MSE clips (WebM,
then MP4) and close it after the pair. Repeat 12 times. Then ask the
loader to map the dependencies without starting another WebKit process.

```sh
for i in $(seq 1 15)
do
    LD_TRACE_LOADED_OBJECTS=1 /usr/lib/nanami/surf/libexec/surf || break
done
```

With Debian WebKitGTK 2.54.5, one of the segments reads 97,185,552
bytes from the library. Before Alpha could stream that data into
multiple physical runs, launches 10 through 12 and all 15 loader
checks failed to map the segment (exit 127). Repeating the run with
the fragmented allocation path in `fcb50fa3` gave 12 clean process
exits and 15 successful loader checks. Each browser launch still had
to fill the library on a cache miss. Check the player separately.
All 24 clips started, but the first MP4 reached 8.033 s without the
page seeing the end event before its timeout.

With preference for a reused library in the absence of a large
executable, the diagnostic recorded one initial fill of the WebKit
segment and 50 hits across the 12 launches, their helper processes
and the 15 loader checks. All exited successfully. All 24 clips
started and accepted 18 keystrokes each. Two MP4 runs reached
8.033 s and timed out waiting for the end event. This is a loader
and cache regression check. It does not measure frame rate.

### Two browsers on one desktop

Use the same server, observer and UID 1000 desktop. Arrange for the
following commands to run in the same shell without a terminal in front
of either browser. Wait until Chromium's title contains
`Nanami-Interactive-Ready` before launching Surf. Keep Surf in front.
After Surf closes, Chromium must be visible again.

```sh
server=http://10.0.2.2:18086
chromium "$server/latency" &
chrome=$!
```

```sh
surf "$server/latency" &
web=$!
./chromium-interactive --surf-address && wait "$web" &&
    ./chromium-interactive && wait "$chrome"
```

After the observer reports the initial Surf paint, press Ctrl+G and
enter `http://10.0.2.2:18086/latency/second`. Require both pass markers,
two requests to the second page and exit status 0 from both processes.

In a fresh desktop, repeat the two launches with `/workers` in place
of `/latency`. Start Surf as soon as the Chromium window shows the
worker page. Wait for both titles to report `Workers complete`.
Use the following checks in place of the last two lines. No typing in
the browser is needed.

```sh
./chromium-interactive --workers surf && wait "$web" &&
    ./chromium-interactive --workers Chromium && wait "$chrome"
```

Check two `/workers/done` requests, two `WORKERS-X11-PASS` results and
two clean exits. Each page starts 36 workers and renders 32 images.
The windows must overlap in lifetime. The phases where the workers
compute can occur at different times.

Also try starting Surf first. In this case observe and close Chromium
first, wait for it to exit and then observe Surf. With `/latency`, send
the Ctrl+G sequence only after the observer reports Surf's first paint.

See the [memory checks](../native-performance/browser-workers.md#two-browser-windows-in-4-gib)
for both startup orders on a 4 GiB guest.

## One and four Web Workers

Start `python3 tests/alter-linux/serve-surf-performance.py` on the host.
Use [Xfce as UID 1000](../../thirdparty/debian/README.md#browsers-in-xfce)
and open one browser at a time. Change the host address if necessary.

```sh
chromium http://10.0.2.2:18086/parallel
surf http://10.0.2.2:18086/parallel
```

Keep the page in the foreground. Expect `Worker scaling complete` and
seven timing pairs in the table. The server logs `/parallel/done` with
the browser's reported logical CPU count and the raw times in milliseconds.
`/parallel/failed` or a missing completion is a failed run.

[The page](parallel-workers.html) applies 640 diffusion steps to four
independent 128 × 128 grids with fixed boundaries. One worker processes
the grids in sequence or four workers process one grid each. Both cases
check the final sum of every grid. Two warmup pairs precede seven measured
pairs. The four-worker case runs first in odd-numbered measured rounds.
Each time includes sending the tasks and receiving the sums. Worker
creation, verification and table updates are outside the timed interval.
Speedup divides the median one-worker time by the median four-worker time.
Repeat on one and four vCPUs with each vCPU pinned to its own host core.
See [the Debian worker test](../native-performance/browser-workers.md)
for the timed runs on VirtIO with and without Venus.

Use `/parallel#steady` for a second comparison. This waits five seconds
before creating the pool, runs eight warmup pairs and displays all rows
after the last measurement. It reduces overlap with browser startup
and table repaints. Keep `mode=steady` separate from `mode=startup`.
Record the vCPU count independently. On this Debian guest, Surf can
report four logical CPUs even with a single vCPU and `nproc` equal to 1.

To inspect placement, open `/parallel#inspect` with no other tabs or
browser windows. The page keeps all four workers alive for one minute
after reporting the result. In another guest terminal, read field 39
of each worker's `stat` record. Strip the name first because it can
contain spaces. The two output columns give the thread ID and the
assigned CPU at the time of the read.

```sh
awk '/\((DedicatedWorker|WebCore: Worker)\) / {
    tid = $1
    sub(/^.*\) /, "")
    print tid, $37
}' /proc/[0-9]*/task/[0-9]*/stat
```

This samples idle workers. Use the [transition test](../native-performance/syscall-latency.md#parallel-computation-after-a-syscall-burst)
to check CPU assignments during native computation.

## time(2), clock_nanosleep and ncurses regression (2026-10-15)

The x86_64 `time` syscall (201) returns Unix seconds and optionally stores the
same 64-bit value at `tloc`; invalid destinations return `EFAULT`. It shares the
existing RTC epoch anchor and fresh timer-service samples with `CLOCK_REALTIME`.
AArch64 has no separate `time` syscall; its libc uses `clock_gettime`.

The real static `shared-linux/sl` reproduced `Error opening terminal: vt100.` because the
launcher selected `TERM=vt100` but the standard filesystem had no terminfo entry.
The rootfs builder now writes a small, deterministic legacy-format entry to
`/alter/linux/usr/share/terminfo/v/vt100`, hard-linked under `76/vt100` for ncurses
builds using hexadecimal directories. The shared launcher sets `TERMINFO` to
the guest path. The FreeBSD guest receives the same terminal data/environment.
No host `tic`, personal terminfo, ncurses install, or new build dependency is
required. The entry describes only Shell's supported controls, not a fictitious
xterm or full DEC graphics implementation.

After terminal initialization succeeded, the same `sl` revealed that glibc
`usleep` uses syscall 230, `clock_nanosleep`, rather than syscall 35. Implementing
relative/absolute REALTIME, MONOTONIC and BOOTTIME waits through the existing
one-shot alarm fixes the missing animation delays as well. The saved original
syscall context is used on resume and in completion tracing. Signals and CPU
accounting are not replaced with success-returning stubs.

References: [time(2)](https://man7.org/linux/man-pages/man2/time.2.html),
[clock_nanosleep(2)](https://man7.org/linux/man-pages/man2/clock_nanosleep.2.html),
[compiled terminfo format](https://invisible-island.net/ncurses/man/term.5.html).

```sh
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -fno-stack-protector -fno-builtin -O2 -Wall -Wextra -Werror \
  -Wl,--image-base=0x400000,-z,norelro,-z,separate-loadable-segments \
  tests/alter-linux/time.c -o out/alter-glibc-root/bin/time-test
cargo xtask build --rootfs out/alter-time-ncurses-rootfs.img \
  --output-image out/alter-time-ncurses.img \
  --linux-bin out/alter-glibc-root/bin/time-test
python3 tests/alter-linux/qemu-smoke.py --image out/alter-time-ncurses.img \
  --program time-test --program 'sl -l' --smp 4
python3 tests/alter-linux/qemu-smoke.py --image out/alter-time-ncurses.img \
  --program time-test --program 'sl -l' --smp 1 --visual-program 'sl -l'
cargo test -p nanami-xtask
cargo test --manifest-path tests/native-performance/Cargo.toml \
  --test linux-clocks -- --test-threads=1
```

The build uses `shared-linux/sl` as an existing Linux payload and leaves it unchanged.
Use fresh output filenames or explicitly pass `--rebuild-rootfs` to replace
only this disposable test rootfs. The existing default rootfs is intentionally
not overwritten: rebuilding services without rebuilding that rootfs will not
install the new terminal data.

The freestanding fixture bypasses libc/vDSO to check NULL/unaligned/bad `tloc`,
eight-byte writes, realtime agreement, advancing seconds, and relative/absolute
clock sleeps that do not wake early. Host tests cover 2038+, low/non-divisor
tick rates, error propagation, invalid/unsupported clocks, context preservation,
alarm rollback, and independent parsing of the entry by host `infocmp` when
available. Traced guest runs verify exit status; `--visual-program` separately
captures untraced frames because terminal-directed strace output disrupts curses
screen updates. Every QEMU run uses snapshots, private firmware variables, and
no network or physical disks.

Validation: all 551 native tests pass (7 timing tests ignored), as do 22 xtask
tests including the independent host-ncurses parser check. The 15 clock tests
pass in debug, release and AddressSanitizer builds. x86_64 and AArch64 Alter/Linux
compile successfully. The raw time/clock-sleep fixture and the unchanged static
`sl -l` both exit with status zero on one- and four-CPU x86_64 QEMU; untraced
frames show the train moving with no terminal-definition error. The rebuilt
image is `out/alter-time-ncurses.img`; default images and A9N source are unchanged.

## Dynamic loader fixtures

The fixtures exercise real glibc startup, PIE relocation, executable/DSO TLS,
`malloc`, `dlopen`/`dlsym`/`dlclose`, `fork`/`wait`, and dynamic `execve`.
They also check positioned I/O through duplicate descriptors, append status,
`CLOEXEC` preservation on failed exec, `AT_EMPTY_PATH`, private file mappings,
`MAP_FIXED` replacement across a hole, and `munmap` with holes.

Build in a Linux environment with GCC and glibc development files:

```sh
sh tests/alter-linux/build-glibc-fixtures.sh out/alter-glibc-root
```

On macOS, an isolated amd64 Ubuntu container can build them instead:

```sh
mkdir -p out/alter-glibc-root
docker run --rm --platform linux/amd64 \
  -v "$PWD/tests/alter-linux:/tests:ro" \
  -v "$PWD/out/alter-glibc-root:/export" ubuntu:24.04 sh -c \
  'apt-get update && apt-get install -y --no-install-recommends gcc libc6-dev && sh /tests/build-glibc-fixtures.sh /export'
```

Build the image and test:

```sh
LINUX_ROOTFS_DIR="$PWD/out/alter-glibc-root" cargo xtask build --rebuild-rootfs
python3 tests/alter-linux/qemu-smoke.py \
  --image spencer/out/x86_64-pc99-release/spencer.img --smp 4
```

The runner uses a temporary OVMF variables file, disables networking, and boots
the disk with `snapshot=on`; guest file tests do not modify the supplied image.
It runs the existing static syscall smoke, glibc `true`, and the dynamic
regression, requires exit status zero, and retains serial logs/screenshots in
the printed temporary directory. Repeat with `--smp 1` to check single-core.
No physical disks are accessed. For interactive testing, run
`alter /alter/linux/bin/glibc-regression` in Nanami's shell.

## BusyBox networking regression

Build the freestanding fixture with the static-fork ELF base used by Alter:

```sh
clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
  -fno-stack-protector -fno-builtin -O2 \
  -Wl,--image-base=0x400000,-z,norelro,-z,separate-loadable-segments \
  tests/alter-linux/network.c -o out/alter-glibc-root/bin/network-test
```

Include `shared-linux/busybox` through repeatable `--linux-bin` options, seed this fixture through
`LINUX_ROOTFS_DIR`, and rebuild the rootfs (`--rebuild-rootfs`). Run:

```sh
python3 tests/alter-linux/qemu-smoke.py \
  --image spencer/out/x86_64-pc99-release/spencer.img \
  --network --program network-test --smp 4
```

This uses restricted user-mode networking. It verifies repeated `busybox
--install`, installed hard-link identity and errno, Linux interface ioctls,
DHCP-derived resolver defaults and explicit-file precedence, loopback/gateway
ICMP, the real ARP table, and warning-free `ip a`/`ip addr`/`ip link` output
(including `SIOCGIFTXQLEN`, which returns the software queue length, not the
driver's TX ring capacity). A separate opt-in test
uses outbound NAT (no port forwards) for public DNS/ICMP interoperability:

```sh
python3 tests/alter-linux/qemu-smoke.py \
  --image spencer/out/x86_64-pc99-release/spencer.img --internet \
  --program 'busybox nslookup google.com' --program 'busybox ping -c 1 google.com'
```

Signal delivery remains outside this change: ordinary repeated ping, alarm
timeouts, and Ctrl-C still depend on the deferred signal implementation.
ARP inspection and interface queries are supported; ARP/interface mutation,
IPv6, and a general Linux routing configuration API are not implemented here.
These tests do not overwrite the supplied image or access physical disks.

Validation (2026-09-24): the network fixture passes with one and four CPUs;
BusyBox `nslookup google.com` and `ping -c 1 google.com` pass with outbound NAT.
The host suite passes 370 tests (7 ignored). Hardware has not been retested.
Separately, read-only `e2fsck -fn` reports pre-existing group-layout, bitmap,
and reference-count inconsistencies in the built-in image writer. These were
reproduced with the unmodified writer as well; this change does not claim to
make generated images pass e2fsck.

## Directory visibility and sendfile regressions

Build the two freestanding fixtures (LLVM with the x86-64 target and LLD):

```sh
for fixture in directory sendfile; do
  clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
    -fno-stack-protector -fno-builtin -O2 \
    -Wl,--image-base=0x400000,-z,norelro,-z,separate-loadable-segments \
    tests/alter-linux/$fixture.c -o out/alter-glibc-root/bin/$fixture-test
done
```

Seed these through `LINUX_ROOTFS_DIR`, with `shared-linux/bash` and `shared-linux/busybox` in
repeatable `--linux-bin` options. Use a disposable rootfs/image: the fixtures create, rename,
and delete guest files. Run on snapshots without network access:

```sh
python3 tests/alter-linux/qemu-smoke.py --image /path/to/test/spencer.img \
  --program directory-test --program sendfile-test --smp 4
```

`directory-test` reproduces bash-created files readable by `cat` but absent from
`ls /` on the old implementation. It checks merged mountpoints, rename/unlink
visibility, small-buffer pagination, and shared root offsets through dup/seek.
`sendfile-test` checks explicit/implicit offsets, EOF, a 100-KB transfer, append
and access-mode errors, bad pointers, and pipe/terminal output. Host sendfile
tests also inject short output writes and EAGAIN to check input-position
preservation. Repeat the guest tests with `--smp 1`.

Validation (2026-09-24): both fixtures pass on x86_64 QEMU with one and four
CPUs. The host suite passes 375 tests (7 ignored), and Alter/Linux builds for
x86_64 and AArch64. The old image fails the directory fixture specifically at
the assertion that the newly created file appears in `ls`. Hardware and
AArch64 runtime behavior have not been tested.

## Host-only ELF validation and storage startup tests

```sh
rustc --test -A dead_code tests/alter-linux/elf-tests.rs -o out/alter-elf-tests
out/alter-elf-tests
rustc --test tests/alter-linux/block-startup-tests.rs -o out/block-startup-tests
out/block-startup-tests
```

The loader/library fixtures are generated artifacts, not committed binaries.
The rootfs importer rejects symlinks/special files and conflicting files;
copy the intended loader and DSOs as regular files at their guest paths. It
does not implicitly copy host `/lib` contents or follow host symlinks.

Validation after the storage startup and approved FPU/SIMD fixes: the static
syscall smoke, glibc `true`, and the full dynamic regression pass with both one
and four CPUs on x86_64/QEMU. A separate four-CPU boot also passes the standalone
dynamic regression, matching the launch order that previously timed out on
glibc's exit-handler lock via futex. These runs use no temporary diagnostic
instrumentation. Eight host ELF/range tests and seven storage startup tests
also passed. The AArch64 Alter/Linux and ext2 targets compile, but were not
runtime-tested.

Before the FPU/SIMD fix, four-CPU runs were intermittent: one full run passed,
a standalone dynamic regression timed out, and a diagnostic run passed. The
timeout has not reproduced in the post-fix runs above; these finite regression
runs do not establish that every possible SMP interleaving is correct.

Read-only investigation found an independent critical issue in A9N's x86_64
FPU/SIMD context switching: `floating_point.hpp` declared `x_save_mask` as
`inline static`, so the CPU initialization and process-switch translation units
had distinct masks. The latter remained zero and its switch helper returned
without saving/restoring the context. Before the fix, disassembly of
`spencer/out/x86_64-pc99-release/a9n/kernel.elf` contained initialization
`xsave64` instructions but no `xsaveopt64` or `xrstor64`.

With explicit approval, the declaration was changed to `inline uint64_t
x_save_mask = 0;`. The rebuilt kernel has one shared mask symbol and both
`xsaveopt64` and `xrstor64` in its context-switch path. Verify with:

```sh
llvm-objdump -d spencer/out/x86_64-pc99-release/a9n/kernel.elf | rg 'xsave|xrstor'
```

That disassembly observation was specific to the inspected local Release
artifact, not proof that all previously used Nanami kernels lacked these
instructions. The user reported a different observation on their working
kernel; the artifacts have not been matched. The glibc timeout's cause was not
established by these finite tests. At the time, Alter's futex handler
returned success without blocking. See [private futex wakeups](#private-futex-wakeups)
for current coverage of Linux wait and wake operations.

## IPC fastpath follow-up (2026-09-08)

The revised implementation retains the original priority queues and scheduling
functions. The earlier 32-bit bitmap, separate direct-reply APIs and compound
fastpath eligibility check have been removed. Reply-Receive retains its
`and_then`/`switch` structure:
complete the reply once, then either enqueue the client if the server continues,
or block the server and try to return directly to the client. WAIT and
READY_TO_SEND are both marked likely. Notification/fault handling and remote-core
routing remain on their existing paths.

A same-core normal reply returns directly only when no **strictly higher-priority
ready process** is queued. A higher-priority peer forces the existing
enqueue-and-schedule fallback; an equal-priority peer does not exclude direct
return. This condition is checked at the return, including work made ready while
the server handled the call. The caller/server priority relationship does not
authorize bypassing higher-priority ready work.

`try_direct_schedule` no longer raises the ready-queue search bound to the directly
selected process's priority. If an ordinary dequeue left an empty highest queue,
it trims the cached bound only as far as needed for the target comparison.
Consequently the running server does not force an empty-priority scan on every
round trip. No fixed-width priority bitmap or caller/server comparison is added.

The existing direct-switch implementation is specialized with a compile-time
`IS_REPLY` parameter solely for quantum handling: replenish the client's quantum
without Call-style donation, including when another process is selected. Both
specializations use the same scheduler checks and context-switch code. Call keeps
its existing IPC flow. The server still joins the IPC receive queue. Both payload
and capability transfer must finish successfully before committing the normal
reply.

On x86_64, a syscall which returns to a different process skips the FS/GS base
writes at syscall exit because switch_context already performed them. A
same-process return still writes the saved bases, preserving self-TLS updates.
Boot/interrupt exits, GPR writeback, XSAVEOPT/XRSTOR and their masks are unchanged
by this follow-up. In a same-core two-process round trip, the FS-base writes and
GS-base WRMSRs each go from four executions to two; this is an instruction-path
observation, not a measured latency improvement.

Run host regressions (HAL effects mocked; production scheduling/IPC code linked):

```sh
CXX=clang++ SANITIZE=1 sh tests/alter-linux/test-ipc-fastpath.sh
```

Both UP and SMP variants check 20,000 scheduler operations (including direct
selection) against a FIFO/priority oracle, all supported peer priorities, 1,000
IPC round trips, higher-priority fallback, equal/lower-priority direct returns,
stale bounds from dequeued servers, work queued before/during a call, and quantum
handling when a peer is selected. They also cover buffered/register payloads,
capability moves, nested replies, pending/absent bound notifications, nonblocking
receive, queued senders/receivers, missing reply targets, fault replies, failed
transfers, and remote-core replies (SMP). Host tests do not execute privileged
FS/GS writes. The quantum choice is compile-time, not a runtime branch. Existing
capability/reply validity and notification checks remain.

Validation: the UP/SMP host tests pass with AddressSanitizer and UBSan, both with
the production range 0..31 and with a temporary include overlay changing only
`PRIORITY_MAX` to 256 (range 0..255). `TEST_INCLUDE_ROOT` can point the host runner
at such an overlay. The production priority limit has not been changed. The
x86_64 image builds, and all three guest fixtures (static syscall smoke,
`glibc-true`, `glibc-regression`) pass with both one and four QEMU
CPUs. The AArch64 kernel also compiles; AArch64 execution and bare-metal IPC
latency have not been tested.

Known pre-existing limitation, not changed here: PCB CONFIGURE assigns a new
priority without moving an already queued process to its new priority queue.
This can violate the queue-ordering invariant used by both ordinary scheduling
and the direct-return eligibility check. For example, enqueue a peer at priority
2, change its PCB priority to 4, then directly schedule a priority-3 caller: the
caller is selected. The same reproducer fails with the baseline scheduler logic.
The priority regressions above keep each queued process's priority stable; fixing
live priority changes requires a separate PCB/scheduler update.

## Storage startup ordering

ext2 retries both block-device and timer-service discovery during startup.
Only successful 100-ms timer sleeps consume its 64-wait budget; yield-only
retries cannot exhaust the timeout before the drivers have registered. Storage
is checked first, so an available block-device does not require a timer.
Transport/protocol errors and failed sleeps are reported immediately.

Without a registered timer there is no elapsed-time deadline: ext2 yields and
continues discovery. If neither service ever registers, it remains waiting.
Once timer-service is connected, missing storage times out after 6.4 seconds of
successful sleeps, with a final storage check after the last sleep. This uses
the platform timer service, not a user-visible architecture counter.

Seven host tests exercise the production connection loop with deterministic
service responses, including late timer/storage registration, storage without
a timer, the final retry, timeout accounting, and error propagation.

## Performance changes in this iteration

- Runtime process queries borrow metadata instead of returning the complete
  descriptor/mapping tables by value; snapshots remain on mutating fork paths.
- Mapping release/materialization uses one IPC per contiguous tracked range,
  instead of one per 4-KiB page.
- Short guest paths start with a 128-byte read, growing subsequent reads rather
  than copying a whole page for every path.
- Launch stack buffers are reused, and replaced ELF buffers are released.
- Positioned I/O is one POSIX request, with direct-buffer reads where available;
  it does not emulate offsets using seek/read/seek.

These are structural reductions, not a claimed measured speedup percentage.
The Alter architecture-specific register writeback code is unchanged. A9N changes are
limited to the separately approved `x_save_mask` declaration and the IPC fastpath
follow-up described above. The only register-writeback change in that follow-up
is skipping redundant FS/GS base programming after a process switch.

## First vector output to a shared file

Build the libc fixture with
`cc -O2 -Wall -Wextra -Werror tests/alter-linux/shared-recvmsg.c -o shared-recvmsg`.
Run it on a disposable desktop with writable ext2 storage at `/tmp`.
Require `SHARED-RECVMSG-PASS` and exit status 0 in both UtD and isolated
mode. Two iovecs point into the same untouched page of a large shared
file mapping. The fixture checks the gap between the fields, reads the
result back through the file, and checks that the socket queue is empty.

## Exclusive creation under the guest root

Build the libc fixture with
`cc -O2 -Wall -Wextra -Werror tests/alter-linux/rooted-create.c -o rooted-create`.
Run it in a disposable, writable ext2 directory in the Debian guest.
Require exit status 0 and `ROOTED-CREATE-PASS`. The test uses relative
directory FDs, checks umask and owner fields, writes and reads through
the original description, and checks that a second exclusive open
cannot truncate a file or follow a live or dangling symlink.
It renames a temporary file across directories over an open file, checks
both descriptions and moves a symlink without following its target.
The test also reopens the file for reading and writing through a symlink,
checks rejection with O_NOFOLLOW, verifies that truncation through a second
descriptor is visible to the first and checks the mode on nonexclusive creation.

## Execution and directory access

Build `exec-access.c` with `cc -O2 -Wall -Wextra -Werror` and run it as a
non-root user in a writable directory on an executable filesystem. Require
`EXEC-ACCESS-PASS`. This checks owner precedence during chdir, fchdir,
execution through a symlink and script interpreter lookup. An execute-only
ELF can run but cannot be opened for reading. After removing owner execute
permission the same ELF and script must fail with EACCES even if cached.

## Re-exec through procfs

Build with `cc -O2 -Wall -Wextra -Werror tests/alter-linux/exec-self.c -o exec-self`.
Run the binary in a Debian rootfs as a non-root user. Require exit status
0 and `EXEC-SELF-PASS`. A forked worker re-executes twice, checking that
the original executable remains visible through readlink while argv[0]
and AT_EXECFN retain the names supplied by the caller.

Build `cc -O2 -Wall -Wextra -Werror tests/alter-linux/proc-cmdline.c -o proc-cmdline`
and run the binary without arguments on Linux and in Debian. Expect
`PROC-CMDLINE-PASS`. It re-executes with an empty argument, shortens
the argv table as an option parser might, edits the original strings and
checks short reads in the parent and a forked child. The child also reads
the parent's cmdline. The last case checks a rewritten process title.

For a fixed amount of dynamic loader work, build a separate executable
with `cc -O2 -Wall -Wextra -Werror tests/alter-linux/exec-parallel.c -o exec-parallel`.
Run it from a file inside the Debian guest. Each sample forks one or four
children, executes the same program 64 times in total and waits for all
children. It compares the absolute filename with `/proc/self/exe`. Each
restart uses the previous `AT_EXECFN`. One warmup per case precedes five
measured samples with rotating order. Check for 20 `EXEC-PERF` rows and
`EXEC-PERF-PASS`. Use `exec-access` and `exec-cache` to check authorization
and freshness separately before measuring.

## Parallel append and shared offsets

Build `cc -O2 -Wall -Wextra -Werror tests/alter-linux/append-parallel.c -o append-parallel`
and run it inside a writable directory on guest ext2. The initial checks
use `dup`, a separate description, `pwrite` on an append descriptor and
`ftruncate`. A subsequent write must choose the new EOF even when the
shared cursor is beyond it.

One or four child processes then write 1,024 records of 64 bytes per
sample in total. Each writer uses an independently opened descriptor.
Timed work starts when the parent releases the children and ends after
reaping them. Outside the timer the parent checks total size, every
byte and per-writer record order. For a control, the same writers use
positioned writes to interleaved locations. One warmup per case precedes
five measured rounds with rotating order. Expect 20 `APPEND-PERF` rows
and `APPEND-PERF-PASS`.

## Paired recvmsg on a shared VM

Build with
`cc -O2 -Wall -Wextra -Werror -pthread tests/alter-linux/paired-recvmsg.c -o paired-recvmsg`.
Run the binary in both UtD and isolated mode. Require exit status 0 and
`PAIRED-RECVMSG-PASS`. A child process sends pairs of 56-byte Unix
sequenced packets. A worker thread checks both payloads, their guards,
the output fields of the message header and an empty nonblocking receive.
The main thread checks the second payload after an eventfd notification
before acknowledging each pair. Across 256 rounds the receiver rotates
through eight locations and crosses page boundaries with the header,
the payload, both or neither.

Run `./paired-recvmsg --heap` separately and require
`PAIRED-RECVMSG-HEAP-PASS`. Keep the dynamic libc link for this test.
The main thread allocates the first receive buffer of each pair. The
worker verifies and frees it, then allocates the second buffer. The main
thread checks the second payload and its guards before freeing it. The
header still rotates through the eight locations. This checks cross-thread
buffer reuse independently of the original page-boundary test.

## POSIX record locks

Build the x86-64 fixtures from the repository root and run each binary in a
disposable Alter/Linux guest with writable ext2 storage at `/tmp`.

```sh
for test in record-locks metadata-abi proc-fd-link wide-fds shared-temporary shared-named browser-memory unix-passcred; do
  clang --target=x86_64-unknown-linux-gnu -fuse-ld=lld -nostdlib -static \
    -ffreestanding -fno-builtin -fno-stack-protector -mno-sse -mno-sse2 \
    -mno-red-zone -O2 -Wall -Wextra -Werror -Wl,-e,_start,--image-base=0x400000 \
    "tests/alter-linux/$test.c" tests/alter-linux/signals-x86_64.S -o "$test"
done
```

Require status 0 and the markers `RECORD-LOCKS-PASS` and `METADATA-ABI-PASS`.
The first fixture forks contenders, checks the conflicting PID and byte range
through a hard link, and exercises release on close and exit, blocking waits,
signal interruption and restart. It also exercises OFD locks across duplicate
descriptors, fork, partial unlock, descriptor reuse, and final close. The
second checks the statx mask and queries a traditional lock through OFD_GETLK.
Require `PROC-FD-LINK-PASS` from the third fixture. It checks bounded readlinkat
on a duplicate, tracking a renamed file, and the error after close. It
also enumerates both FD directories with short getdents64 buffers and
checks the link type and relative readlinkat.
Require `WIDE-FDS-PASS` from the fourth fixture. Run it with a soft
RLIMIT_NOFILE of 1024 and a hard limit of 65536. It checks raising and
lowering limits, fork isolation, raw select and poll through FD 65535,
exhaustion at both limits and reuse of a hole at FD 32768. The full table
uses pipe aliases and checks EOF after close_range retires all extra writers.
It also checks the low 32 bits of mmap FDs.

For the shared-table test on x86-64, build `fd-growth.c` with
`cc -O2 -pthread tests/alter-linux/fd-growth.c -o fd-growth` and run it
with a hard limit of at least 65536. Require status zero and
`OPEN-1100-PASS`, `FD-PROVIDERS-PASS` and `FD-GROWTH-PASS`. It opens
1100 independent descriptions of an existing regular file, exercises
eventfd, UNIX sockets and pipes, grows a shared FD table while a thread is
live, and uses a high FD after its peer lowers the shared soft limit.

Build `poll-snapshot.c` with
`cc -O2 tests/alter-linux/poll-snapshot.c -o poll-snapshot`. Run it in a
fresh process with at least 385 free descriptors below FD_SETSIZE. Require
status zero and `POLL-SNAPSHOT-PASS`. It tests poll, ppoll, select and
pselect across the 64-entry inline snapshot and 256-entry wake filter
boundaries. Every alias of the same timerfd must become readable. Reading
one expiration through any alias must clear readiness for the whole set.

On the default ext2 build require `SHARED-TEMPORARY-PASS` from the
temporary-file fixture. It uses two independent opens, unlink, a partial last page, fork,
read/write, msync and final unmap. A mapping made before unlink shares
the same page with a mapping made after unlink. Read-only descriptions
still reject write requests and pinned files reject resizing.

`shared-named` expects `SHARED-NAMED-PASS` after exercising five file sizes
up to 8 MiB plus 17 bytes and keeping over 1024 pages resident,
including a partial final page and a first access through pread copyout.
It checks independent descriptors, shared stores after fork, synchronization
and contents after unmap and reopen. `browser-memory` expects
`BROWSER-MEMORY-PASS` after xattr error checks, sparse page population,
overlapping locks, fork, partial unlock and reuse of the unmapped address.

The last fixture sets and reads `SO_PASSCRED` on a seqpacket socket pair.
It requires `UNIX-PASSCRED-PASS` after the parent receives the sending
child's PID, UID and GID following exit and wait4.

For the APT regression, use the Debian profile including its existing
`99nanami` configuration and a signed repository. Verify that `apt update`
reads its index successfully. Have another process hold a whole-file
`F_SETLK` write lock on `/var/lib/apt/lists/lock`. A competing update must
fail and identify that process. Close the holder's descriptor and repeat
the update successfully without removing the lock file.

## Readiness regression fixture

`readiness.c` is a freestanding x86-64 fixture for poll/ppoll/select timeouts,
pipe wakeups/EOF, empty terminal readiness and clock IDs. Build into a **test**
Linux rootfs and run with the existing snapshot-disk smoke runner:

```sh
clang --target=x86_64-linux-gnu -fuse-ld=lld -nostdlib -static \
  -fno-stack-protector -O2 -Wall -Wextra -Werror -Wl,--image-base=0x400000 \
  tests/alter-linux/readiness.c -o out/alter-glibc-root/bin/linux-readiness
# Rebuild the image using a separate ROOTFS_IMAGE and this LINUX_ROOTFS_DIR.
python3 tests/alter-linux/qemu-smoke.py \
  --image spencer/out/x86_64-pc99-release/spencer.img --smp 4 --program linux-readiness
```

### File truncation

`truncate.c` exercises real `ftruncate(2)` traps through Alter, POSIX, VFS and
ext2: direct/single/double-indirect shrink boundaries, sparse extension and
zero-filled tails, unchanged dup offsets, sizes visible through another open
descriptor, invalid/read-only descriptors, and fsync/close/reopen contents.
It writes only `/tmp/truncate-test` in the disposable guest disk.

```sh
clang --target=x86_64-linux-gnu -fuse-ld=lld -nostdlib -static \
  -fno-stack-protector -fno-builtin -O2 \
  tests/alter-linux/truncate.c -o out/alter-glibc-root/bin/truncate-test
# Rebuild using a private ROOTFS_IMAGE and this LINUX_ROOTFS_DIR.
python3 tests/alter-linux/qemu-smoke.py \
  --image spencer/out/x86_64-pc99-release/spencer.img --smp 4 --program truncate-test
```

The USB terminal smoke test also saves an explicitly named file from BusyBox vi,
shortens an existing file, exits with `:x`, and checks both files byte-for-byte;
see [USB tests](../usb/README.md#shell-terminal-and-gui-resize).

## Route socket receive paths

Build `netlink-route.c` with `cc -O2 -Wall -Wextra -Werror` and run it in
the Debian bundle with the network service available. The same binary can
run on a Linux host. It requests RTM_GETLINK and RTM_GETADDR on a blocking
route socket, peeks with both scalar and vectored buffers, checks truncation
and the sender address, then consumes each dump through recvfrom or read.
An empty queue must return EAGAIN with MSG_DONTWAIT and stop reporting
POLLIN. Success prints `NETLINK-ROUTE-PASS`. This test covers solicited
dumps on one descriptor. It does not exercise multicast notifications.

On a networked guest, add `--require-carrier` to require a non-loopback
link with `IFF_UP`, `IFF_RUNNING` and `IFF_LOWER_UP`. Chromium checks
[all three flags](https://github.com/chromium/chromium/blob/main/net/base/address_tracker_linux.cc#L548-L549)
when building its set of online links. The last flag lives above the
16-bit field returned by `SIOCGIFFLAGS`. Alter reports the state of the
virtual interface to the network service. This check does not test
reachability of a remote site.

## Process inspection

`procfs.c` exercises numeric `/proc` directories, PID-relative `openat`, correct
directory metadata, byte-sized reads and rewind, NUL-terminated command lines,
`task/<tid>/stat`, an inherited `/proc/self` directory FD across fork, disappearance after wait4,
and small-buffer directory enumeration. The Tiny Core `--with-tests` fixture
runs it before stock BusyBox `ps`, checks a real sleeping child's arguments in
the saved output, then terminates and reaps the child.

Build `task-status.c` with `cc -O2 -Wall -Wextra -Werror` in the non-root
Debian bundle. Pass the expected UID and GID as decimal arguments, for
example `./task-status 1000 1000`, and require `TASK-STATUS-PASS`.

Compile `pid-namespace.c` with `cc -O2 -Wall -Wextra -Werror` and run
it in the same non-root bundle. It checks the clone3 TID stores, the
namespace reaper's PID, parent visibility, pidfd and signal targeting,
peer credentials, encoded process and thread CPU clocks, the PID namespace
handle and the outer proc mount's NSpid line. It also checks orphan adoption
and cleanup on reaper exit.
The current implementation uses Alpha's non-recycled numbers for all
tasks except each namespace's own init. A new PID namespace requires
a new owning user namespace in the same clone or CAP_SYS_ADMIN inside an
existing user namespace. PID namespace reassignment and mounting another
proc instance are unsupported.

Build `namespace-root.c` with the same flags and run it in the same
non-root bundle. A short-lived CLONE_FS helper changes the shared root to
its own `/proc/self/fdinfo` and changes directory to `/`. The fixture checks
root confinement after the helper exits, retained descriptor access,
capability drops and inheritance. Success prints `NAMESPACE-ROOT-PASS`.

Only CAP_SYS_CHROOT and CAP_SYS_ADMIN are represented inside a new guest
user namespace. Neither changes the backing VFS identity. The supported
chroot target is the caller's proc fdinfo directory. This implementation
also confines cwd-relative lookup immediately. Ordinary procfs still
reports the caller's fdinfo entries. A retained root does not expose the
helper's descriptors. Enumerating that root while the helper is alive
returns EOPNOTSUPP. General disk chroot is unsupported.

Compile `user-namespace.c` with `cc -O2 -Wall -Wextra -Werror` and run it
by absolute path in a disposable Debian bundle with UID 70001, GID 70002
and a writable `/tmp`. It checks parent-installed and self-installed
single-ID maps, nested namespaces, rejected writes, file permissions, peer credentials,
namespace links and retained namespace handles, and the auxiliary vector
after exec. A successful run prints
`USER-NAMESPACE-PASS`. The child retains the original filesystem
credentials even when its mapped UID is zero. This fixture covers the
user ID mapping interface only. It does not establish PID, network or
mount isolation.

## Tiny Core desktop ABI

The related fbdev/UNIX-socket performance changes, allocation/copy counts and
fixed-work QEMU benchmark are documented in
Tiny Core desktop performance.

`desktop-syscalls.c` and `desktop-syscalls-x86_64.S` exercise the real 64-bit
Linux syscall ABI without libc or FPU. A child process tests temporary
UID and GID changes, saved IDs, failed changes and permanent privilege
drops. The parent keeps its original IDs. Other checks cover
getresuid/getresgid contiguous/reversed outputs, null and protected-page error
ordering (including unaligned cross-page words),
prctl task names/procfs/no_new_privs, live ext2 fstatfs and virtual statfs,
sysinfo layout/padding/canaries/live RAM/uptime and checked cross-page copyout,
fadvise64's six hints, invalid FD/length/advice errors and pipe error precedence,
clone3 structure versions/errors/fork/shared VM with a protected stack guard,
and System V shared RAM aliases. Shared-memory cases include zero initialization,
fork coherence, readonly protection, IPC_STAT layout/canaries, deferred RMID,
partial unmap/replacement/detach and 270 object allocate/remove cycles.

The fstatfs check expects Tiny Core's 1024-byte ext2 blocks by default.
For a Debian test image built with `--rootfs-block-size 4096`, compile this
fixture with `-DEXPECTED_EXT2_BLOCK_SIZE=4096`. Both builds check that clone
and clone3 reject unsupported namespace flags before creating a child.
They also compare an ordinary child with CLONE_FS children using separate
address spaces. Only the CLONE_FS children change the parent's working
directory and umask. Closing a descriptor and writing to private memory
in the child leave the parent unaffected in all three cases.

The Tiny Core `--with-tests` build includes the fixture and both console and
desktop probes run it. Desktop verification subsequently uses the unmodified
Xfbdev/GLib/FLWM/wbar/aterm packages, so a successful raw clone3 test alone cannot
hide a pthread/guard-page incompatibility in real userspace.
The desktop probe now performs two sessions in the same boot with the same
container name, verifies fresh Terminal/Information commands in each, and reaps
each session. The restart's Information check closes other interactive terminals
first and waits for a guest-written marker before requesting desktop Exit.
Before starting X it also runs the rooted `namespace.c` fixture, including
renamed dirfds, symlink follow/nofollow, statx, fresh chmod modes, missing
files, /proc metadata and a missing-hosts fallback through a symlink. The
fixture restores any temporarily renamed hosts file before checking results.

`desktop-performance.c` times three samples of 512 successful and 512 missing
newfstatat calls against the same directory, followed by AF_UNIX read/write,
send/recvmsg and EOF-recvmsg loops of 2,048 iterations. Before timing it checks
unaligned msghdr outputs across protected pages, whole-u64 versus flags failure
order, untouched input pointers/padding and successful retry of queued payload.
It validates every return value, includes guest-memory copying and
the entire emulated syscall path, and samples monotonic time only outside
each fixed-work loop. It is not a whole-desktop FPS benchmark.

The `--tinycore-perf` runner waits for the captured report's final
`DESKTOP-PERFORMANCE-PASS`, not its preceding summary prefix, before quitting
QEMU. Host predicate regressions run without booting a VM:
`python3 -B -m unittest discover -s tests/negoto -p test_qemu_smoke.py`.

The application probe also runs `desktop-pointer.c`, an integer-only X11
client that connects to the real Xfbdev server and issues QueryPointer. The
host checks three known window-local positions and a burst of 160 reversing
USB mouse movements followed by a fresh sentinel position before launching
the GUI applications. This checks the nested X pointer, not only Honoka's
visible cursor. Native `linux-input`, `linux-console` and `honoka-motion` tests
add evdev-ring overflow, stalled PS/2 readers, final button release and viewport
clipping coverage.

```sh
python3 thirdparty/tinycore/build.py --desktop --image --with-tests --offline \
  --output-dir thirdparty/tinycore/build-desktop-syscalls
python3 tests/negoto/qemu-smoke.py \
  --image thirdparty/tinycore/build-desktop-syscalls/nanami-tinycore.img \
  --tinycore-desktop --normal-devices --smp 4 --timeout 240
```

Use a new output directory; rebuilding a disk replaces its guest data. The
QEMU smoke runner uses a private snapshot and does not modify the input image.

## Simultaneous epoll events

Build with `cc -std=c11 -O2 -static -Wall -Wextra -Werror -o epoll-pair epoll-pair.c`.
Run in a Linux guest with 4 KiB pages. Each of 256 rounds makes a UNIX
stream and an event counter readable together. Two packed records straddle
a page boundary in fresh memory. Check both cookies in either order, drain
both descriptors and verify that the next poll is empty. Require 512 events
each in level, one-shot and edge modes and the final `EPOLL-PAIR-PASS`.

## Private writable memory and RLIMIT_DATA

Build with `cc -std=c11 -O2 -static -Wall -Wextra -Werror -o data-limit data-limit.c`.
Run the binary by path on Linux and in Debian with a hard data limit of
at least 8 GiB. The test lowers this limit for its own process. Check that
prlimit returns the old limits, fork and exec retain the new limits, and
an unprivileged child cannot raise its hard limit. The parent must retain
its original hard limit after the child exits.

The test reserves 2 MiB without touching all its pages. A limit reduction
must preserve existing bytes while denying growth of private writable
mappings through mmap, mprotect, mremap and brk. Read-only and shared
mappings remain usable. Also check that munmap releases the charge before
the next private mapping. Require `DATA-LIMIT-PASS`.

## Passing process memory statistics over a UNIX socket

Build with `cc -std=c11 -O2 -static -Wall -Wextra -Werror -o proc-rights proc-rights.c`.
Run on Linux and in the guest. After fork the parent opens its own
`statm` and `status`, sends both in one SCM_RIGHTS message and closes them.
The child waits for confirmation of the close before reading either file.
It checks read-only access, close-on-exec, a positive page count and the
parent's PID in the status record. Require `PROC-RIGHTS-PASS`.

## Poll on a one-way UNIX socket pair

Build with `cc -std=c11 -O2 -static -Wall -Wextra -Werror -o unix-half-close unix-half-close.c`.
Run on Linux and in the guest. The sender shuts down reads and the receiver
shuts down writes. Polling for input on the receiver and on a separate pipe
must stay quiet until data arrives. Check the pipe hangup independently,
and check that an attempt to send on the receiver still fails with EPIPE.
Test sequenced packets, streams and datagrams. For sequenced packets and
streams also check that a peer closing with unread data raises POLLERR
until SO_ERROR consumes ECONNRESET. Require `UNIX-HALF-CLOSE-PASS`.

## UNIX notifications with unrelated epoll watches

Build with `cc -std=c11 -O2 -static -Wall -Wextra -Werror -o epoll-unix-notify epoll-unix-notify.c`.
Run on Linux and in the guest. Require `EPOLL-UNIX-NOTIFY-PASS`.
The test creates 32 epoll sets and 24 stream socket pairs, then measures
2,048 one-byte write/read pairs on a separate stream. The first series
leaves the sets empty. The second registers the same 24 endpoints with
each set and waits once so the supervisor can cache their interests.
Each series prints seven samples after two warmups. Divide elapsed
nanoseconds by the pair count and compare medians on the same machine.

Unrelated data must leave every set quiet. A write to a watched stream
must deliver one edge per set, alternating between IN and RDNORM.
The test changes the registration to one-shot OUT, rearms with no
requested I/O direction and verifies HUP after the peer closes.

## TCP epoll registrations across connect and FD reuse

Build with `cc -std=c11 -O2 -static -Wall -Wextra -Werror -o epoll-tcp epoll-tcp.c`.
Run `./epoll-tcp 10.0.2.2 18086` from a QEMU user-network guest with a TCP
listener on the host loopback port 18086. A host run uses `127.0.0.1`.
The listener must accept two connections and leave each open until the
client closes it. The probe sends no payload.

Register for writable events before a nonblocking connect. Check the peer,
the original cookie, duplicate registration, modification and removal.
Reuse the registered FD number for an unrelated socket while a duplicate
keeps the old registration alive. Closing the last duplicate must remove
the watch. Run with duplication before and after connect, preserving the
individual close-on-exec flags. Require exit status zero and `EPOLL-TCP-PASS`.

## TCP resets on a nonblocking socket

Build `epoll-tcp-reset.c` with the same flags and run the following from
the repository root on the host. The listener accepts two connections
on loopback and resets each after receiving the test byte.

```sh
python3 tests/network/tcp-reset.py 18087
```

Run `./epoll-tcp-reset 10.0.2.2 18087` in the QEMU user-network guest,
or use `127.0.0.1` in a separate Linux host run. Require exit status zero
and `EPOLL-TCP-RESET-PASS`. A reset wakes epoll with error and read
shutdown. Either a read or `SO_ERROR` on the duplicate consumes the
error for both descriptors. Further reads see EOF and the hangup remains
observable. Returning `EAGAIN` after a terminal error can leave an
event loop repeatedly removing and rearming the same watch.

## Growing a shared file mapping

Build with `cc -std=c11 -O2 -static -Wall -Wextra -Werror -o shared-file-growth shared-file-growth.c`.
Run in a guest with 4 KiB pages and a writable /tmp. The probe maps the
second page read-only, extends the file with pwrite before touching the
mapping and closes the descriptor. After mremap it checks the last byte of
the file and the zero padding in the same page. Exit status 77 identifies
an unexpected SIGBUS. Require status zero and `SHARED-GROW-PASS`.

Build `shared-file-resize.c` with the same flags. Run on Alter/Linux with
ext2 and require `SHARED-RESIZE-PASS`. The probe holds an 8 KiB writable
header across a second descriptor's extension to 264 KiB, then checks a
deferred fault, alias coherence, fallocate, pwrite, unlink and writeback.
It explicitly checks Alter's EBUSY limits on shrinking leased files and
exposing a leased page's EOF padding. After final release the test grows
the file and verifies that padding written by the former alias stays hidden.

## Anonymous mapping, first access and release

Build the x86-64 Linux guest probe in this directory with
`cc -std=c11 -O2 -static -Wall -Wextra -Werror -o anonymous-policy anonymous-policy.c`.
Run it in each guest on the same pinned CPU. Require exit status zero, 672
`POLICY` rows, one `POLICY-CAL` row and the final `POLICY-PASS` marker.

Each row reports the round, size in KiB, operation, MAP_NORESERVE flag (0 or
1), starting page number modulo 512 and three tick counts for mmap, access
and munmap. All mappings are anonymous private RW. The access field covers
no touch (`none`), a one-byte read (`read`), a one-byte write (`first`) or one
write per page (`dense`). Read-back checks run outside the three intervals.
The probe rotates the order of sizes, operations and flags over 12 rounds.

Multiply each tick count by elapsed nanoseconds divided by elapsed ticks
(the second and first numbers on the calibration row). Sum the three times
within each row before taking a median. Compare per-boot medians across
independent boots. Keep the raw mmap and full lifetime measurements separate.

Build `anonymous-read-ahead.c` with the same flags. Run it separately after
timing and require `READ-AHEAD-PASS`. It uses mincore after each of four
reads at one-page and 64-page intervals, then checks zero isolation after
writes and a partial mprotect. Record the offset of the starting page within
its 2 MiB interval. The resident count includes shared aliases with deferred
PTEs on Alter and does not measure the number of distinct physical frames.

Build `anonymous-first-access.c` with the same flags and run it after the
timed tests. Require `FIRST-ACCESS-PASS`. Before forking or reserving 2 MiB,
the probe makes twelve pages writable between two guards and writes in
both directions. A byte read from a pipe and the surrounding zeros must
survive disabling and restoring access.

For the larger mappings, the probe fills a page through a pipe read
before the first pair of adjacent loads, then checks data after another
pipe read and a child's private writes. The starting offsets include a pair
that crosses a 64-page window and the last two pages of the mapping.
Run all offsets in each of three modes. The first maps 2 MiB read/write
directly. The second reserves it with `PROT_NONE` and enables it with
`mprotect`. The third revokes and restores access after a pipe read
and again in the forked child. The pipe byte must survive each change,
and the parent must retain its private bytes.

Build `anonymous-parallel.c` with
`cc -O2 -Wall -Wextra -Werror -pthread -static -no-pie anonymous-parallel.c -o anonymous-parallel`.
Run it on a 4 KiB page system. Each worker has a separate 2 MiB slice
of the same fresh private anonymous mapping. A timed interval includes
two barriers and one byte written per selected page. It excludes mapping,
unmapping and verification. The main thread checks all markers, the zeros
on skipped pages and the last byte of every page. Require
`ANONYMOUS-PARALLEL-PASS`.

Each row discards a warm-up, then reports the median and range of nine
intervals in nanoseconds. The first two rows use increasing addresses.
In the third, two of the four writers walk backwards. The last row
touches one page in sixteen. The program measures the cost of the first
writes, including synchronization. It does not measure streaming memory
bandwidth.

Run `./anonymous-parallel --sparse` on a fresh boot to time the last
row without running the sequential cases first. For the same stride
with workers 1 and 3 starting at the high end of their slices and
moving downwards, run `./anonymous-parallel --sparse-alternate`.
For a separate read
test, compile the same source with `-DREAD_FIRST`. Require
`first-access=read` and the same pass marker. The timed workers check
that their first reads return zero. After the timed interval the main
thread checks the data, writes to two pages per slice and checks the
new values. A write into one slice must leave later slices untouched.

## Private memory after child exit

Build [private-reuse.c](private-reuse.c) for a guest with 4 KiB pages.

```sh
cc -std=gnu11 -O2 -Wall -Wextra -Werror -static -no-pie private-reuse.c -o private-reuse
./private-reuse
```

The parent waits for each child before starting the next. Batch -1
maps one page in each of 64 children. Batches 0 through 3 use 6 MiB
per child to cover at least two complete 2 MiB intervals regardless
of the starting address. Each child uses `MAP_POPULATE`, checks every
byte for zero, fills the mapping and verifies the first and last byte
of each page. Every eighth child in the large batches also changes an
interior page to read-only, restores write access and checks a store.
Each child exits with its dirty mapping still present.

Use `./private-reuse --wide` on a fresh boot to exercise a larger working
set. Batches 0 through 3 then map 20 MiB per child. Each mapping contains
at least nine complete 2 MiB intervals, even with an unaligned start.
The one-page control and all data and protection checks stay the same.

Require five `PRIVATE-REUSE` rows and `PRIVATE-REUSE-PASS`. The
[measurement guide](../native-performance/alter-isolated-smp.md#private-memory-after-child-exit)
describes the memory and elapsed time comparisons.

## Debian desktop memory and socket timings

Build `desktop-ipc.c` with `cc -O2 -Wall -Wextra -Werror -o desktop-ipc desktop-ipc.c`.
Run it inside the x86-64 Linux guest after the desktop has settled. It opens
`/usr/lib/x86_64-linux-gnu/libc.so.6` read-only by default. You can pass another
regular DSO of at least two pages as the first argument. Keep the same DSO,
guest image, execution mode and CPU placement across comparisons.

The probe warms the file, checks fault handling across a revoked page and
prints five samples after all timed loops. Each sample measures 16 private
map/fixed-write-remap/unmap cycles and 512 calls per socket operation. Empty
nonblocking recvmsg, zero-timeout poll, two-vector writev and successful
recvmsg have separate totals in nanoseconds. The sender and receiver alternate
in groups of 64. The probe checks the byte stream, poll results and private
write isolation. Require exit status zero and `DESKTOP-IPC-PASS` before using
any timings. Measure application latency separately with the real desktop
workloads.

## Process creation and ELF snapshot cache

The file-mapping fixture also keeps a readonly mapping with a partial EOF page
and a separate zero suffix alive across 50 cache versions, followed by 50
distinct linked inodes to force retirement under generation-aware eviction.
The links remain live until cleanup to prevent inode reuse. It verifies bytes
after retirement, fork/mprotect write isolation in both regions, and unchanged
file contents. Run `qemu-smoke.py --tinycore-file-mapping` with the rebuilt
fixture and matching Alpha/Alter; the same checks cover the immutable optout.
It also appends128 eight-byte chunks across a single-indirect data-block
boundary, fsyncs, reopens and verifies the final size and every payload byte.
Another case enumerates64 files through a small getdents buffer while extending
an unrelated regular file, checking that no directory entry is lost or repeated.

`process-performance.c` measures complete fork/wait and fork/exec/wait loops;
it also checks fixed-work getresuid/copyout loops with zero, 128 and 256 extra
PROT_NONE VMAs. getpid and getuid controls distinguish basic syscall and POSIX
credential-query work from checked copyout. These loops run before fork/exec;
VMA creation and removal are outside each timed loop, and the scaling tests do
not change the configured mapping limit.
Additional eight-fork/wait loops keep 128 or 256 fragmented PROT_NONE VMAs
live during fork. Each child verifies that copyout into an inherited unbacked
reservation fails with EFAULT before exiting. These cases include the same
validation work in both timing variants; they do not replace the ordinary
fork/exec or copyout controls.
`exec-cache.c` executes small integer-only Linux ELFs, then changes their bytes,
hardlinks, replaces their pathname and truncates them to check cache freshness.
It also revokes and restores execution through different names for the same
inode. A warm image must fail with EACCES while no execute bit is set.
Both are included by the Tiny Core builder's `--with-tests` option. Run them
together with `qemu-smoke.py --tinycore-process-perf` (also reports Alpha-only
construction and Negoto create timings). See
the measurement notes.
`qemu-smoke.py --tinycore-startup-perf` separately measures OCI create/start
through a real X11 terminal's fresh readiness marker, including three complete
startup/forced-stop/delete cycles with the same container ID.

## First exec input from a shared file

Build with `cc -O2 -Wall -Wextra -Werror tests/alter-linux/shared-exec-input.c -o shared-exec-input`.
Invoke the binary by its absolute path with no arguments on a disposable
desktop with writable ext2 storage at `/tmp`. Expect exit status 0 and
`SHARED-EXEC-INPUT-PASS`. The program passes two untouched file-backed
pointer arrays to execve, including an argument spanning a page boundary.
The new image checks the arguments, environment and NUL-separated
`/proc/self/cmdline`. Run in both UtD and isolated mode.
