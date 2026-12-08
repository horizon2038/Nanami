# Readonly device aliases for a guest clock fast path

This change supplies a Nanami **userland** primitive, not a guest vDSO or a
measured browser speedup. Native `MonotonicReader` already reads HPET locally.
The intended consumer is a guest clock implementation that avoids a syscall,
guest copyout and IPC for each supported clock read. Ordinary RAM sharing is
not a valid way to map MMIO: it loses cache attributes and RAM/device ownership.

## Contract and ownership

`OS_REQUEST_READONLY_DEVICE_VIEW` (`0x103d`) takes a target PID (zero means
self), an existing native MMIO page VA, an optional target VA and zero flags.
An all-zero query returns the magic/version without constructing a mapping.
The source must be a confirmed, readable **native** device mapping, not RAM
or a borrowed view. The caller must be native/unsealed. A foreign target must
be sealed and supervised by that caller. A successful reply reports VA/4096.
The SDK rejects malformed replies without replaying a possibly completed copy.
This is not a change to the A9N Kernel or its ABI crates.

Each device page records its local Frame, Alpha-owned canonical Frame, exact
cache bits, maximum R/W/X rights and native/view kind. Separate VA and Frame
indexes support protection and temporary-copy lookups. Empty/out-of-envelope
device checks do not traverse the index. Active **and deferred** RAM ownership
are checked at admission; a missing Frame record alone does not prove a free
destination. That cold admission check does not snapshot ownership or copy any
device bytes. Device aliases own a cap slot, not a RAM allocation/reference.

Readonly views keep hardware READ and the original cache class. Userland
protection rejects an entire range's forbidden upgrade before changing earlier
pages; PROT_NONE retains backing and restoration retains cache attributes.
Temporary Alpha copy mappings also use the exact cache class and omit WRITE
for readonly views. Access validation rejects writes before copying. The
enforcement boundary is Alpha plus the guest's sealed capability table, not a
new Kernel capability-rights model for privileged native tasks.

Eager and COW fork copy a cap from the global canonical source, not device
bytes or a parent's local cap. Each child has independent alias metadata and
caps. Ordinary RAM words, pool sharing and COW cannot reclassify a tagged page.
Release invalidates temporary aliases, acknowledges UNMAP, then acknowledges
local cap removal before recycling the reservation. Unknown copy/MAP/UNMAP/
remove outcomes retain ownership. Global physical/canonical device ownership
is not retired as RAM. Exec clears metadata only with retirement of the old
address space, using the existing exec lifecycle.

## Validation

Serial release host suites on x86_64/Rosetta and AArch64 each pass 739 tests,
with six intentionally ignored benchmarks: `alpha-private-pages`
(200), `alpha-copy-window` (24), `vm-index` (69), `core-process` (393),
`physical-allocation-index` (19), `mmio-requests` (8), `mmio-runtime` (5),
`native-clock` (17), and `runtime-device-views` (4).

Tests exercise the production userland ledger, request admission, protection,
clone and release paths. Kernel calls are modeled in the host lifecycle tests:
copy/MAP/UNMAP/remove failures before and after effects retain the exact
conservative metadata. Both eager/COW and PROT_NONE fork cases preserve device
attributes without adding RAM references. Protocol tests use the production
encoder. Existing normal-RAM cache tests still pass. The MMIO stage-diagnostic
harness models device metadata; it does not substitute for the production
ledger tests or real mapping validation.

Alpha release builds pass for x86_64 and AArch64; Alter/Linux builds pass for
both, and Alter/FreeBSD for x86_64. Booter is rebuilt only to embed the new
**userland** Alpha, using the existing boot archive. Kernel bytes are reused.

The opt-in `NANAMI_DEVICE_VIEW_SELFTEST=1` client build tests a real HPET alias
under four-CPU/4-GiB x86_64 QEMU TCG: fresh reads bracketed by the original
source, rejected WRITE/EXEC upgrades, PROT_NONE/restoration, an Alpha-mediated
checked read and rejected checked write, then acknowledged release. The only
register targeted by the negative write test is HPET's readonly capabilities
register, never timer configuration. It prints
`[clock.device-view] PASS read/protect/copy/release` after every check passes.
Normal builds compile out this diagnostic path.

That same diagnostic build passes the six existing guest fixtures: source
cohorts, live source peers, small waits, streamed ELF, mmap cohorts, and
cancellation/reap. The first probe accidentally selected the interactive
Debian console bundle; it passed the native selftest but was explicitly
terminated, not counted as a completed guest regression. The subsequent
`perf-probe` run passed all six with status zero. The single owned image uses
snapshot writes during VM runs; no user image or USB is changed.

The normal old/new/new/old comparison completes all 12 stock Surf launches,
including HTTP, JavaScript callbacks, HTTPS, EWMH/event-loop probes and child
cleanup. No host compilation, test, profiler or second VM overlaps the timed
comparison. Both the Alpha-containing Booter and Alter ELF are read back and
hashed before each producer. The Kernel is not replaced. Six observations per
variant come from two VMs, not six independent boots, and no outliers are
removed. Window-start median is 6065.6015/5952.8875 ms (old/new); loaded
event-loop RTT median is 4.361/3.9955 ms. Document-ready is **worse**:
12609.963/13933.2325 ms, as are HTTPS navigation (2001.788/2060.809 ms) and
post-HTTPS RTT (47.12/48.8455 ms). This small mixed trial establishes neither
an overall gain nor commercial-OS/hardware parity; the clock syscall boundary
has not yet been removed.

Raw logs and hashed normal/diagnostic Alpha/Booter/Alter identities are kept
under `out/vm-peers-8t4X3i/device-views-*`. Final normal Alter is
`29ac0b4c751d49f31c22b7862ee47e9f4f6e83f606fe4ad704afb3722a378db4`,
and Booter is `1228d8a5ea3354ca96e4ef7bac921355d30821e2d9a16266a50b9b64f96e169c`.
The owned image is left with those normal artifacts and the original combined
regression script. Kernel readback remains
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.
Redundant readback/diagnostic ELFs and the owned temporary host target are
retired after all their producers finish; raw evidence, normal/control/recovery
artifacts and the single owned full image are retained. Guest vDSO ABI,
clock-provider epoch handling and real performance claims are separate work,
not implied by this device-mapping validation.
