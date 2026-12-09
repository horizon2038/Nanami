# Hardware CPU features in Linux procfs

The previous x86_64 `/proc/cpuinfo` was a fixed three-line placeholder with no
`flags` field. Debian's Chromium launcher checks that file for SSE3, which
Linux calls `pni`. Missing flags can reject a capable processor before the
Chromium executable starts. This is separate from Chromium's own CPUID checks.
See the [Debian launcher report](https://bugs.debian.org/cgi-bin/bugreport.cgi?bug=1018937),
[Linux feature names](https://raw.githubusercontent.com/torvalds/linux/master/arch/x86/include/asm/cpufeatures.h),
and [Chromium CPU detection](https://raw.githubusercontent.com/chromium/chromium/main/base/cpu.cc).

Alter now samples unprivileged CPUID to report the actual vendor, brand,
family/model/stepping, and selected x87/MMX/XMM or scalar instruction flags.
SSE3 (`pni`), SSSE3 and SSE4 are independent bits, not assumed from the machine
name. AVX/XSAVE are deliberately not claimed from hardware bits alone; OS
extended-register context support is a separate prerequisite. There is no
feature fabrication, Chromium patch, Kernel or ABI change.

The file enumerates Nanami's online CPU count and uses the existing procfs
window writer for short reads, offsets and EOF without a whole-file allocation
or fixed output-length ceiling. AArch64 keeps its previous baseline `fp asimd`
features while using the same CPU enumeration. CPUID is sampled once per read,
not once per emitted processor. Normal syscalls and rendering gain no new
probe, persistent cache or state.

## Verification

Serial `linux-procfs`, `linux-path-lookup`, `linux-directory` and `linux-random`
targets pass 114 tests on each of AArch64 and x86_64/Rosetta, none ignored.
Both hosts exercise injected x86 CPUID decoding, each feature independently,
absent leaf guards, vendor/brand/signature, and rejected AVX-state claims.
Procfs tests reconstruct all output with 1/7/63/512/4096-byte reads and check
four online CPUs, empty reads and offsets through `usize::MAX`.
Linux and FreeBSD cross-build on both architectures.

The optional four-CPU native fixture `tests/alter-linux/cpuinfo-x86_64.c`
reads with 37-byte Linux read calls, compares flags with CPUID and executes
`MOVDDUP` only when SSE3 is present. The old executable returns status 7 because
it has no flag records; the normal fix passes with status zero and real SSE3
execution. Link the fixture with `signals-x86_64.S` and compile for baseline
SSE2 (`-msse2 -mno-sse3`); no test binary is added to the default image.

Two negative-VM attempts did not reach this fixture: selectively removing
SSE3/SSSE3 from `max` made the Debian entry process fault with SIGILL, and an
`Opteron_G1` model stopped during native CPU initialization. Both owned VMs
were stopped and collected, with original image payloads restored. Neither
is a negative-feature test pass or an attributed procfs failure. Absent-feature
behavior is covered by the injected CPUID tests, not by a successful guest run.

Evidence is `cpuinfo-*` under `out/vm-peers-8t4X3i/`. Tests use one owned image
with QEMU snapshot writes, exact payload readback and original-session/Alter
restoration between collected producers. The physical USB and hardware
`build-desktop` image are unchanged. This verifies CPU reporting and the early
launcher prerequisite, not Chromium's full GUI, sandbox or browser performance.

Frozen normal Alter SHA-256:
`ad234f8d56b7084e74bee08abb80326e36a208fc1f60877827e38afcd793e517`.
Native fixture SHA-256:
`7018a12df10cc731e68081287a13d0db9a370b4febdc403cbb264435278b2acb`.
