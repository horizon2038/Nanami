# Monotonic elapsed syscall-dispatch observations

The opt-in `syscall-scope` build now samples the existing timer-service
`MonotonicReader`, normalizing its advertised nonzero rate to checked u64
nanoseconds. It does not use an uncalibrated CPU counter or add Kernel execution
accounting. Timer ownership, alarms, scheduling and the ordinary build are
unchanged. Unarmed observers and count-mode handler samples do not read clocks.

The 8,272-byte report retains its existing magic and 513 rows. Header word 7
identifies the time domain: 1 is the legacy unverified local counter; 2 is
timer-service monotonic nanoseconds. Old packets are not silently relabeled.
The native Rust and desktop C decoders accept only these known values.
Zero frequency, conversion overflow, missing/reversed/overlapping samples and
stale epochs invalidate measurements rather than inventing a rate or clamping
time. The existing owner/report and stopped/retired-scope rules remain.

Only Linux syscall dispatch is sampled. Durations include synchronous RPC and
descheduling inside a handler; they are not CPU time. Hardware memory-fault
handlers, event-loop work and intervals between dispatches are not included.
Parked wait time after a handler returns is also not charged to that syscall.
The unmeasured remainder cannot be labeled guest execution, idle or CPU usage
without further evidence. Reads and observer overhead perturb this diagnostic;
its timings are excluded from ordinary A/B performance comparisons.

## Verification

`alter-syscall-scope` passes 12 tests on each of AArch64 and x86_64/Rosetta.
These cover checked rate conversion, full-width samples, overflow/zero rate,
both report time domains, unknown-domain rejection, inactive/count laziness,
ownership, epoch reuse and invalid intervals. The desktop C owner fixture
compiles with `-Wall -Wextra -Werror` and passes, accepting 1/2 and rejecting 3.
The diagnostic Linux build cross-compiles for both architectures. Default
Linux and FreeBSD builds are also checked separately.

Default x86 Alter's complete ELF hash changes to
`21d5899a86fd31543471f564c3fe3eed19cca2b39c20f6f1eb55c085e19446df`.
Its `.text` section is byte-identical to the preceding normal
`1345edea2f520a67fdfcfb119f67937dc377c1e50bed6db6591166ddf8bb374b` ELF:
both extracted code hashes are
`d584a837384c18f56caa86803e7de35ba47abe1038e12e8b52a1998633917c67`.
This checks executable code, not identity of the complete ELF. No default
clock-sampling calls or application speedup are claimed from this fix.

The initial objcopy extraction omitted an explicit output ELF and rewrote the
two generated input copies. Hash preflight detected this before any retirement.
The old normal copy was restored from read-only image extraction and the new
normal copy from the canonical build; both complete hashes match those above.
A subsequent read-only ELF parser independently verifies the identical .text
hash. This happened after every VM finished; measured inputs and the image
were not changed by the extraction. The verification JSON is retained.

## Current stock Surf startup capture

A separate four-CPU/4-GiB x86 TCG snapshot VM uses the restored accepted Alpha
`2c572eba6b2bbd79da58fdc5f23d572a1e6a00f76becb39540a1555c3bdc5bdb`,
Booter `c82be2a59b3158674c75666728427e340f283981af198b62438facf7f7764276`
and unchanged Kernel. Diagnostic Alter is
`417da5ff5628c716220b335df357a1a266bb1f8711ec099dd4c649a1ef029f8f`.
The probe starts the scope before fork/exec and stops after the first verified
EWMH ping. It observes all Linux clients of this Alter, not just Surf. Later
document/JavaScript/HTTPS gates pass but lie outside the captured interval.
No build, second VM or TCG profiler overlaps the observation.

The report is valid, clock kind 2, with all 513 rows decoded:

| Captured quantity | Value |
| --- | ---: |
| Scope span | 9.881763 s |
| Sum of dispatch elapsed intervals | 4.553446 s |
| Outside those dispatch intervals | 5.328317 s |
| Observed dispatches | 22,698 |
| mmap: 2,458 dispatches | 2.570814 s |
| openat: 1,192 dispatches | 0.370279 s |
| read: 1,990 dispatches | 0.330004 s |
| mprotect: 498 dispatches | 0.136397 s |

mmap is 56.46% of **measured dispatch elapsed**, not 56.46% of OS CPU time or
the whole startup interval. Eliminating that measured component alone would
not explain or eliminate the 5.33-second remainder. Further work should
separate mapping/RPC latency and memory-fault/other paths before adding another
ownership lookup cache. Practical real-hardware performance remains unproved.

Raw evidence is `/private/tmp/nsp-qykl7oqe/scope.bin`, SHA-256
`4806bd533b52a45acd276d37847dc2278ff9a4781f9e9fae8a5d71204889aca2`.
The complete JSON, decoder, source/build/test logs and runner are retained as
`monotonic-*` under `out/vm-peers-8t4X3i/`. The VM producer is terminal and
collected. Its runner restores the normal image Alter and original browser
session with exact readback. Source images and physical USBs are untouched.
