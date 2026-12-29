# Direct guest clock reads

Alter/Linux supplies a versioned x86_64 vDSO. The hot path has no PID,
VMA or frame lookup, guest copyout, heap allocation or IPC. Each call
takes a fresh counter sample and stores the result directly. Clock
selection and alarm delivery stay in Nanami user space.

## Source and epoch

The native `MonotonicReader` accessor requires a separate
`TIMER_COUNTER_SOURCE_HPET64_CONTINUOUS` query (kind2), whose physical address
and period must exactly match the previously validated native mapping. Query
results are reader/provider-local; a transport failure is retryable. Merely
supporting the older kind1 query does **not** enable guest acceleration.

The HPET driver preserves a wide main counter when starting/replacing timer
ownership. It does not zero that counter or stop an already enabled wide
counter while resetting comparator/IRQ configuration. Owner drop/failure still
stops comparator interrupts, not the shared completion clock. Narrow-counter
reset/wrap maintenance is unchanged and never advertises a guest source.
Raw HPET time has an arbitrary hardware origin, not a new boot-zero promise.
This does not promise continuity across physical counter power loss/reset or
unrelated privileged native MMIO writers. Provider-cap replacement still
requires replacing the native reader as documented by that API.

An old/unsupported timer, unavailable counter or old Alpha leaves the normal
syscall ABI in use. Capability discovery precedes guest effects; transient
Alpha-query errors do not permanently cache unsupported status. Once device
alias construction starts, any failure aborts spawn/new exec installation,
using existing cleanup/reap ownership. It is not silently replayed or treated
as proof that nothing was mapped.

## Inspecting the active reader

`cat /sys/devices/system/clocksource/clocksource0/current_clocksource`
reports the Alter/Linux monotonic reader. `tsc` is the checked CPU
counter, `hpet` reads the local HPET mapping, and `timer-server`
queries the native timer service. A guest with a syscall-only vDSO can
still use the local HPET reader in its supervisor. The read does not
sample a clock or initiate calibration. The guest cannot switch sources,
so `available_clocksource` lists only the active one.

## Checked TSC on Intel x86_64

An Alter runtime chooses its clock once, before publishing an image. Both
the supervisor and all its Linux tasks keep that choice through fork and
exec. HPET is the default when any check below fails.

1. Alpha requires the TSC and invariant-TSC bits. On Intel hardware it
   uses the crystal and ratio from CPUID leaf 0x15. When the ratio is
   valid but the crystal field is zero, family 6 models 4E, 5E, 8E and
   9E use a 24 MHz crystal candidate. See [Intel SDM Vol. 3B, Table
   22-95](https://cdrdv2-public.intel.com/874250/253669-090-sdm-vol-3b.pdf#page=377),
   the [Linux model IDs](https://github.com/torvalds/linux/blob/master/arch/x86/include/asm/intel-family.h)
   and the [turbostat platform table](https://github.com/torvalds/linux/blob/master/tools/power/x86/turbostat/turbostat.c).
   The test ratio 258/2 gives 3,096 MHz. A rounded 3,100 MHz base
   frequency can fail the HPET cross-check. Other models with a missing
   crystal keep the base frequency from leaf 0x16 as a candidate.
   A KVM guest requires the hypervisor's explicit virtual
   rate in leaf 0x40000010. The host processor's model gives no guest
   rate. See [Linux TSC calibration](https://github.com/torvalds/linux/blob/master/arch/x86/kernel/tsc.c)
   and [QEMU KVM CPUID configuration](https://github.com/qemu/qemu/blob/v11.0.0/target/i386/kvm/kvm.c).
2. All online processors must agree on that rate. During VM worker
   startup the primary checks 128 ordered TSC round trips per worker.
   Each worker sample must be strictly between two primary samples.
   At least 32 must have a bracket no wider than 2 µs. A finite spin
   budget bounds both sides. Missing workers disable this optimization.
   These checks detect observed skew at boot. They cannot compensate
   for later clock changes, suspend, hardware resets or VM migration.
3. Alter still requires a validated continuous HPET. It compares two
   groups of 16 readings, about 25 ms apart. Each reference uses the
   narrowest pair of fenced TSC reads around one HPET query, up to 50 µs
   wide. The elapsed times must agree within 500 ppm plus the bracket
   uncertainty and two HPET ticks. The check never derives a rate
   from the short measurement.
4. The final midpoint, its HPET nanoseconds and the rate go into the
   immutable vDSO parameters. The glibc and syscall paths both compute
   `origin_ns + floor((cycles - reference) * 1_000_000_000 / hz)` with
   a full-width intermediate. Underflow or overflow transfers control
   to the syscall path. The supervisor rejects invalid conversions.

Linux deadlines use this same timebase. The alarm service keeps its own
hardware epoch. With a TSC clock, Alter sends the remaining interval to
the provider using [a relative one-shot](timers.md). Older servers that
reject the operation use a freshly sampled HPET deadline. Alter checks
guest time again on every notification and rearms any unexpired deadline.
An early or stale wake cannot complete a sleep early.

On Linux x86-64, `cargo xtask run` requests `host,+invtsc` for a local KVM
boot when Linux uses the TSC clocksource and every reported Intel processor
has `tsc`, `constant_tsc` and `nonstop_tsc`. This assumes no VM migration.
Missing or incomplete host information keeps the normal `host` CPU. An
explicit `--cpu` always wins. For the smoke runner, pass `--cpu host,+invtsc`
explicitly on a stable host. Use `--cpu host` for QEMU's usual feature mask,
or rebuild with `NANAMI_GUEST_TSC=0` for an HPET-only comparison with
vDSO support enabled.

## Guest image and lifetime

Both initial-launch and exec stacks publish `AT_SYSINFO_EHDR` only after a
successful installation. FreeBSD and AArch64 retain their previous paths.
The image is one initialized RX RAM page, containing ELF64 ET_DYN headers,
PT_LOAD/PT_DYNAMIC, section headers, dynamic strings/symbols, SysV hash,
version definition/symbol version and `linux-vdso.so.1` soname. All four
entries use `LINUX_2.6`. The three time readers `__vdso_clock_gettime`,
`__vdso_time` and `__vdso_gettimeofday` share one counter reader.
The image needs neither relocations nor TLS.

`__vdso_clock_getres` uses the timebase checked at installation. IDs
0 through 9 accept a null result or store {0, 1} without
reading HPET or consulting the RTC. This preserves the resolution reported
by syscall 229 for a nanosecond backend. The physical HPET increment can
be larger. Other IDs take syscall 229. Reading either the process or the
thread CPU clock always enters Alter through syscall 228.
An unverified or non-nanosecond clock keeps the normal syscall interface.

The source page is separately mapped with the typed **readonly UC device**
API from `a93d971`, never as RAM/COW or an ordinary RW temporary mapping.
Normal VMA tracking includes the image and source. Shared-object retirement
splits at the known source-page boundary before issuing effects.

The machine code uses caller-saved integer registers only. The HPET
path takes two aligned 64-bit counter samples. A coherent advancing pair
establishes that the continuous counter ran during the call. This path
uses the width and period validated at installation and needs just the
two MMIO loads. Equal samples also require a live check of the width,
period and enable bit. The device can split a counter load into two
32-bit reads in either order.

The two high words must match and the second low word must be at least
the first. If the first low was read after the first high, both highs
bracket it. If it was read before a rollover into the observed high,
the counter must have reached that low again by the second low read.
In both cases the first assembled value occurred during the call. The
code makes up to eight attempts and computes nanoseconds with a full-width
integer multiply/divide. The monotonic family uses clock IDs 1/4/6/7/9.

Direct monotonic-family syscall queries can use the same two-load test
after continuity negotiation. The native reader shares its last observed
time with the regular alarm and scheduler path. An incoherent pair after
eight attempts, a failed liveness check or a backward sample retires
the mapping and its resolution hint before querying the timer service.
A frequency hint is valid only for the same provider. Alarm processing
and sleep deadlines continue to use the regular sampling path.

For wall time the supervisor publishes the same fixed RTC epoch and
nanosecond origin it uses in `realtime.rs`. The pair is available at exec
only after the first successful RTC read. Clock IDs 0/5/8, `time` and
`gettimeofday` subtract the origin before splitting elapsed seconds and
adding the epoch. The timeval result truncates nanoseconds to microseconds.
A missing epoch, a sample earlier than the origin, a timezone request,
a disabled or inconsistent source, overflow and unsupported clock IDs take
the original syscall with both arguments preserved. This also covers
processes launched before the supervisor first obtained a wall time.

The fallback runs inside the vDSO because libc may propagate the error.
Versioned, prelinked dynamic
metadata also matters to its loader. See the primary
[glibc clock implementation](https://raw.githubusercontent.com/bminor/glibc/glibc-2.41/sysdeps/unix/sysv/linux/clock_gettime.c)
and [vDSO setup](https://raw.githubusercontent.com/bminor/glibc/glibc-2.41/elf/setup-vdso.h).

Fork aliases the device's canonical cap while inheriting normal image/VMA
metadata; the device is never copied into RAM. Exec installs fresh mappings
after retiring the old address space. User modifications/unmaps of their own
vDSO/code/source can of course invalidate their cached function pointer, just
as modifying an ordinary DSO can. The device's maximum readonly permissions
remain enforced by Alpha even if a guest requests WRITE or EXEC on that page.
`NANAMI_GUEST_VDSO=0` is a build-time opt-out.

## Correctness evidence

Release host tests exercise the real image builder and installation path,
real initial/exec stack serializers against independent zeroed serializers,
continuity negotiation and the HPET driver. Stack cases cover vDSO present/
absent, both personalities, interpreters, dirty buffer reuse, alignment and
argument/environment limits. The x86_64/Rosetta test executes the generated
machine code against owned mock registers and checks exact wide-integer
results and absence of writes. ELF tests inspect load, dynamic, symbol, version,
section bounds and alignment. Installation tests cover no-effect fallback,
negotiation caching, distinct target PIDs, unknown post-effect failures and
release-boundary splitting. AArch64 exercises the disabled/compatibility path,
not an ARM fast path.

The final extended suites pass149 cases on x86_64/Rosetta and146 on AArch64,
with six intentionally ignored VMA benchmarks per architecture. Linux builds
pass on both architectures and the shared FreeBSD build passes on x86_64.

`tests/alter-linux/vdso-clock.c` is an optional dynamically linked glibc probe,
not a replacement libc or a standard package. It verifies `getauxval(33)`,
`dlopen`/`dlvsym` with the exact version, fresh syscall bracketing, real-time
clock comparisons and invalid-ID fallback, fork, parent alias removal/cap retirement, child
survival and new exec. A copied private code image and mock register RAM test
disabled/narrow/period-mismatch/overflow/null-source fallback without ever
changing real HPET registers. The probe also exercises TSC underflow
and overflow in the copy, then reports the live TSC rate (zero for HPET).
The `wall` argument runs just the three wall
time checks.

On x86_64, pass `bench` to the same dynamically linked executable on
Linux or Alter. It resolves the versioned symbol before looking for any
Alter-specific data. Each iteration reads CLOCK_MONOTONIC via the vDSO
symbol, glibc and `syscall(228, ...)`, in that order, checking that time
never moves backwards. It warms each path 48 times, then collects 2,048
samples per path using LFENCE and RDTSC. Median, p95 and p99 are in TSC
ticks, including the timestamp overhead and scheduling delays. Pin the
guest and host CPUs separately. The initial and final APIC ID check alone
cannot detect a migration followed by a return to the original CPU.

Use `compare` to measure `clock_getres` via syscall 229, glibc and the
versioned symbol when available. Use `resolution` to require that symbol.
Both modes first compare clock IDs -1 through 11 with null and non-null
destinations, including return codes and untouched outputs on failure.
Each path runs 48 warmups and 2,048 measured calls with rotating order.
`RES-CAL` records the TSC and nanosecond interval around the loop.
Convert a `RES-TSC` value to ns by multiplying by that interval's ns/ticks.
No measurement overhead is subtracted.

The following historical measurements cover the original
monotonic implementation on four-CPU/4-GiB x86_64
QEMU TCG. The first normal run's 4,096 glibc calls take roughly7.5ms versus
95–224ms for explicit syscalls, with parent/exec-child phases retained
separately in the raw log; this is not a whole-browser or hardware ratio.

A separate `syscall-scope` **diagnostic** run counts exactly zero syscall228
entries for4,096 glibc calls and4,096 for the explicit-syscall control. The
diagnostic timing values are not used for normal comparisons. It reports
`VDSO-SCOPE-CLOCK-TRAPS raw=0 count=0`,
`VDSO-SCOPE-CLOCK-TRAPS raw=1 count=4096` and status0.

The final normal image also passes the six existing source-cohort, live-peer,
small-wait, streamed-ELF, mmap-cohort and cancellation/reap fixtures. A separate
run of the new Alter ELF with the **old** userland Booter/timer prints
`VDSO-AUX=0`, `VDSO-LEGACY-PASS no-aux/source-query-unsupported` and status0:
glibc correctly keeps its ordinary syscall path. No guest effects are inferred
from a missing feature, and there is no change to the Kernel for this fallback.

## Normal Surf comparison

The opt-out and enabled builds use identical sources, Kernel, Alpha and
continuous-epoch HPET server. Only the vDSO build-time switch differs. An
old/new/new/old comparison uses the one owned snapshot-testing image; every
injected Alter ELF is read back and hashed. No host build/test, profiler or
second VM overlaps the timed comparison. All12 stock Surf launches pass
HTTP, JavaScript callbacks, HTTPS, EWMH/event-loop probes and cleanup. Cold
observations and outliers are retained. Each variant has six startup
observations from two VMs, not six independent boots, plus60 loaded replies.

| Elapsed median, ms | Syscall opt-out | vDSO |
| --- | ---: | ---: |
| Window visible | 5977.8525 | 5950.8660 |
| First event-loop reply | 6860.5145 | 6550.4490 |
| Document ready | 12375.3065 | 11245.3640 |
| HTTPS navigation | 1981.8710 | 1562.6085 |
| Initial event-loop RTT | 867.0885 | 454.3115 |
| Loaded event-loop RTT | 4.3120 | 3.9485 |
| Post-HTTPS event-loop RTT | 45.1810 | 28.3545 |

Window startup is essentially unchanged. Post-HTTPS worst RTT is worse in
this trial (58.540→69.540ms), despite its better median; no universal tail
latency claim is made. The clock boundary reduction is proven by the separate
counter probe. These small QEMU trials do not establish commercial-OS parity,
hardware performance or completion of the broader optimization goal.

Raw evidence resides in `out/vm-peers-8t4X3i/`:
`vdso-{first,parent-unmap,scope}-qemu.log`, `vdso-scope-serial.log`,
`vdso-surf-{baseline,candidate}-{a,b}.log`, `vdso-surf-analysis.json` and
`vdso-*-host-*.log`. Normal Alter SHA256 is
`421f346d56d9a1fb75228a94a3eadb187169f61fca595a6f1ec0f15e335ed33e`;
opt-out is `1bfb0855b89be3b9636cd4a661ae142d0b4a450353d4f00dde64e600c8721796`;
the shared userland Booter is
`ef33a5c08141b5f3b9830bd5566db5c2929ca7ba5106ba43ec7a0b6c4274a194`.
