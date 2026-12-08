# Reuse large readonly sources after bounded population

The following [coalesced-source change](coalesced-file-sources.md) shares
in-flight construction as well as the completed cache entry. Its concurrent
load and ordinary browser comparisons are recorded separately.

This change is confined to Alter. Kernel, Alpha, Booter, ABI crates, guest
packages and standard image sizes are unchanged. It improves measured Surf
startup, not steady-state rendering or commercial-OS parity.

## Evidence before the change

A separate diagnostic boot and three stock Surf launches recorded 3,677
ordinary private-file reads / 1,856,619,536 returned bytes. This is positioned
read payload, **not disk traffic or CPU time**. The VFS may serve it from RAM.
The diagnostic patch and serial output are retained as
`out/vm-peers-8t4X3i/fault-work-instrumentation.patch` and
`fault-work.serial.log`. No diagnostic build enters the normal timing table.

Read-only `debugfs ncheck` resolves the large unchanged identities:

| Library | File bytes | Whole-file populations |
| --- | ---: | ---: |
| WebKit `libwebkit2gtk-4.1.so.0.21.10` | 96,302,176 | 9 |
| LLVM `libLLVM.so.19.1` | 129,673,080 | 6 |

The 130-MB mapping is LLVM, not WebKit. The failed 1,310,728-byte shared
writable mapping is Mesa's shader-cache index, not a readonly-library source.
That unrelated unsupported mapping is not described as fixed by this change.

## Construction and ownership

Large, nonfixed, offset-zero private readonly/RX maps can build an immutable
source through the existing negotiated native service. Each FIFO continuation
consumes at most 2 MiB, with no whole-file staging allocation or retained
borrowed read window. Short reads use one local partial-page scratch buffer;
full pages pass straight from the positioned-read window to source construction.
Only EOF padding is zeroed. No new native request or Kernel service is added.

The job pins its own file description. Closing/reusing the guest FD cannot
retarget the accepted request. The job owns no guest VMA or saved mapping-view
generation while reading, so CLONE_VM peers can continue to map memory and
fork. It chooses the address and captures the current generation only when
committing a completed source. PID, PCB and VM identity are checked at every
piece; file version, size and type are checked again before publication.

Incomplete sources never supply cache hits or guest aliases. Only a sealed
builder can produce the typed completion proof used by the alias constructor.
Guest aliases are readonly/RX from publication; private write upgrades keep
the existing COW handling. Source release follows exact ownership accounting.
Cancellation releases its pinned FD and known source without resuming reused
tasks. An uncertain release is retained without replay; new source fills are
disabled while accepted jobs drain and ordinary mapping remains available.
Failure-owner metadata is reserved before accepting the syscall.

Completed sources use optional cache admission. Failed retention cannot undo
an otherwise completed mapping: its aliases independently retain the backing.
Warm requests take the ordinary immutable-cache path with no new fill.
The 64-MiB **synchronous** fill limit stays unchanged. Older native services,
unsupported policies and optional allocation failures preserve ordinary paths.
`NANAMI_ASYNC_FILE_SOURCES=0` explicitly disables this new construction path.
Existing under-limit streamed fills remain separately opt-in.

## Cache capacity, not an application allocation limit

An initial 256-MiB trial passed functional checks but repeatedly evicted
WebKit/LLVM while populating other dependencies. All 15 large constructions
recurred, and its pilot startup was worse. That policy is not adopted.

The prior measured readonly dependency set is about 269 MiB before these
additional 215.5 MiB of large sources. Immutable large-working-set retention
therefore becomes 512 MiB, still 128 owner slots with the existing indexes,
small-file admission quota, optional bypass and exact retirement checks.
Legacy/feature-disabled retention remains 64 MiB. This is optional reusable
RAM, not a process allocation cap or a larger disk image.

A separate final cache diagnostic passes all three Surf launches. It shows
one completed WebKit source and one completed LLVM source, with nine/five
logged whole-file-sized cache hits respectively. Their construction payload is
225,975,256 rather than 1,644,758,064 bytes (86.26% less for **these two files**).
Maximum reported retained capacity is 494,059,520 bytes, below 512 MiB. This does not assert the
same reduction for all reads, RPCs, memory copies or physical disk I/O.

This follows the working-set lesson described by
[Linux's workingset implementation](https://github.com/torvalds/linux/blob/master/mm/workingset.c):
repeated eviction of still-used data is distinct from changing workloads.
Linux's implementation is not transplanted into A9N. Immutable sharing and
short control requests stay at user level, consistent with the communication
options in the [seL4 FAQ](https://docs.sel4.systems/projects/sel4/frequently-asked-questions.html)
and [IPC tutorial](https://docs.sel4.systems/Tutorials/ipc).

## Normal comparison

Four terminal 4-CPU, 4-GiB x86_64 TCG VMs run control/candidate/candidate/control,
three launches each. Only the owned `functional.img` is injected, between
collected producers, with readback hashes. Guest writes are snapshot-only.
There are no concurrent VMs, builds, host tests or diagnostics during timing.
Every launch passes window discovery, HTTP/JavaScript callback/title, actual
HTTPS navigation, EWMH replies and child cleanup. No outlier is discarded.

| Median, six launches per policy | Control | Candidate |
| --- | ---: | ---: |
| Window | 7,140.7655 ms | 6,275.7515 ms |
| Local document / JavaScript title | 15,430.9200 ms | 12,969.1035 ms |
| HTTPS navigation | 2,079.3685 ms | 2,075.4435 ms |
| Loaded EWMH reply, 60 samples per policy | 4.4080 ms | 4.5935 ms |

Window and document medians shorten 12.11% and 15.95%. Loaded responses do
not improve; neither HTTPS nor this ping establishes faster rendering/input.
The two final post-close free-RAM values are 2,613,588 / 2,613,524 KiB for
control and 2,448,620 / 2,450,400 KiB for candidate: about 160 MiB less free
RAM on average. This measured retention cost is not an RSS or leak claim.

All window samples in producer order, milliseconds:

- Control: 8133.142 / 6884.001 / 7122.919 / 8034.561 / 7158.612 / 6827.880.
- Candidate: 8321.775 / 6308.235 / 6243.268 / 7710.398 / 6222.135 / 5815.474.

All document samples in producer order, milliseconds:

- Control: 15759.609 / 13812.285 / 15839.006 / 15595.204 / 14906.897 / 15266.636.
- Candidate: 15939.063 / 12509.181 / 13174.293 / 15328.173 / 11582.647 / 12763.914.

Frozen comparison control SHA-256:
`a88c177a826fe4c94e7054cb307ae30e2f92dd5dfa84e4ac3d360de048fb67ea`.
Frozen comparison candidate:
`8df92b6a530d28e6c99df994413c2dcb1048b7981fae7c0ebc62f032930bb5ee`.
The final build additionally closes admission after uncertain source retirement
and supports the existing optional cache diagnostic flag; normal timing is not
silently relabeled with that different executable.
The final normal build is
`3ee5a041a6f51c1c989ef6343e1963baeada04d574737e7eefa3d1d4eac87e06`.
Its separate three-launch browser guard also passes every endpoint and is not
pooled into the frozen comparison. The normal build and owned image are
restored to these bytes after diagnostics; Kernel and Booter readback hashes
are verified as well.

Kernel is unchanged:
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.
Booter is unchanged:
`ed4c86399ee3ec9398937714387cf60542e9cb4914b1907637fab1dacef47f60`.

## Validation and artifacts

The broad serial host run passes 3,252 tests across 173 targets, with 25
explicit opt-ins ignored. After the final cache-pressure fixtures and new
completion test, focused default-host tests pass 79/25/14 (three streamed cases
ignored). Actual x86_64/Rosetta tests pass all 82 loader/cache cases with
streaming enabled, all 30 continuation cases and all 22 split-publisher cases.
Pressure tests exhaust both byte capacity and the real 128-slot owner table;
they do not fabricate 256 owner indices when the byte budget grows.

Alter/Linux builds for x86_64 and AArch64; Alter/FreeBSD's shared loader builds.
The final native fixture VM passes the existing small waits, fixed sparse ELF
read/remap/fork/COW/EOF, concurrent mappers and 24 cancellation/FD-close trials.
The new integer-only `large-source-peers.c` also passes: while a cold 96-MiB
map is parked, a CLONE_VM/CLONE_FILES peer closes and reuses its FD, maps and
protects another page, forks/reaps, then checks completion, private writes,
unchanged warm aliases and EOF padding. These are optional test fixtures,
not additional standard Debian packages.

Raw producers, scripts, hashes and serial evidence are under
`out/vm-peers-8t4X3i/`: `fault-work-*`, `async-source-first-*`,
`async-source-diag-*`, `async-working-set-surf-*`, `async-working-set-diag-*`
and `async-native-*`. Old diagnostic/pilot executables and temporary host / ARM
build caches are disposable after their producers complete; raw evidence and
the single owned comparison image are retained. User images, USB captures and
recovery metadata are not deleted.
