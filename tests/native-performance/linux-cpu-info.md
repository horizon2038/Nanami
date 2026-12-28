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

Alpha fixes the number of online CPUs at boot. On x86-64 the runtime
already queries this count to decide whether to request CPU placement.
Alter reuses that result for both `/proc/cpuinfo` and `/proc/stat`.
If no valid count is available, a read requests it again. The active
CPU mask, thread affinity and runnable task count can change. Each
keeps its own update path.

On the first `/proc/cpuinfo` read the runtime formats the CPU records
once, sampling CPUID on x86-64. AArch64 reports the same baseline
`fp asimd` features as before. Subsequent reads, including seeks and
EOF, use the requested range of those bytes. The optional buffer has
512 bytes of space per online CPU, up to 32 KiB per runtime. If the
allocation fails or the text grows beyond that space, the window
writer streams the full result. The buffer size never limits the
length of the file.

## Reading CPU lists

Debian's `getconf _NPROCESSORS_ONLN` reads
`/sys/devices/system/cpu/online`. Its `_NPROCESSORS_CONF` query reads
`possible` in the same directory. Alter supplies both files, plus
`present` and `offline`, from the same CPU count as procfs. The lists
are independent of the caller's current affinity. Once the required
inputs are ready, the CPU files and `/proc/stat` can write the requested
bytes directly to the transfer buffer. The initial query and cache fill
still run before borrowing that buffer.

Build [the test](../alter-linux/proc-cpu-reads.c) on x86-64 Linux.

```sh
gcc -O2 -std=gnu11 -Wall -Wextra -Werror -static -no-pie \
    tests/alter-linux/proc-cpu-reads.c -o proc-cpu-reads
```

Run `./proc-cpu-reads --sysfs` inside a fresh Debian guest with all
vCPUs available to the process. Expect `PROC-CPU-PASS`. Each row
after the initial CPU and byte counts gives the operation, read size,
round, repetition count and total nanoseconds. Each repetition of
`sysconf` queries both the online and configured counts. A file
repetition includes opening, reading to EOF, closing and checking
the CPU records. Divide by the repetition count and take the median
of rounds 2–8 for each case.

After timing, the program restricts itself to the last CPU and repeats
the count and file checks. The `--sysfs` option also checks directory
enumeration, relative opens, `fstatfs`, short reads, positioned reads
and rejection of writes. Omit that option only to time revisions
without the CPU list files.

## Debian guest timings

Use the [pinned x86-64 setup](alter-isolated-smp.md#reproduction) with
the same Alpha and Debian disk in each boot. Vary only the Alter/Linux
executable. In Nanami Shell, start
`negoto run -b /alter/linux/debian-user d` in the default isolated mode.
As UID 1000, verify the initial CPU count with `nproc` and
`getconf _NPROCESSORS_ONLN` and run the test above.

* A (`26bf79a1`) formats CPU records on every read.
* B (`6f5944ec`) reuses the boot count and the formatted CPU records.
* C (`242523b3`) also serves CPU lists from sysfs and reads warm data
  directly into the transfer buffer. Pass `--sysfs` on C.

Each value is the median of three boot medians, in microseconds per
pair of queries or full file read. The byte count in the table is the
size requested from each `read`. The initial reference read warms the
file before timing. Alternate groups of three boots on four vCPUs and one
vCPU, in order ABC / CBA / BCA / ACB / CAB / BAC.

| vCPUs | Query | A | B | C |
| ---: | --- | ---: | ---: | ---: |
| 1 | Both sysconf calls | 29.498 | 25.030 | 16.394 |
| 1 | /proc/stat, 4,096 B | 16.156 | 11.609 | 11.392 |
| 1 | /proc/cpuinfo, 4,096 B | 38.612 | 10.766 | 10.706 |
| 1 | /proc/cpuinfo, 37 B | 139.611 | 27.434 | 26.679 |
| 1 | /proc/cpuinfo, 1 B | 3,692.140 | 623.600 | 602.720 |
| 4 | Both sysconf calls | 29.162 | 24.818 | 17.725 |
| 4 | /proc/stat, 4,096 B | 16.964 | 13.069 | 12.057 |
| 4 | /proc/cpuinfo, 4,096 B | 48.735 | 11.332 | 11.056 |
| 4 | /proc/cpuinfo, 37 B | 568.220 | 80.461 | 78.767 |
| 4 | /proc/cpuinfo, 1 B | 19,172.450 | 2,606.620 | 2,476.950 |

The CPU records occupied 223 bytes on one vCPU and 892 on four.
With a 37-byte buffer, a caller on four vCPUs needed 25 data reads
and one EOF read. Formatting the entire text for each of those reads
cost much more than serving the requested range. B accounts for most
of the reduction. For large reads on one vCPU the B and C boot ranges
overlap (10.686–10.804 and 10.452–11.107 µs for `/proc/cpuinfo`).
These measurements do not include the first allocation of the cache.

The two `sysconf` queries together took 29.162 µs on A and 17.725 µs
on C on four vCPUs. The three C boot medians were 19.708, 16.715 and
17.725 µs. In this case glibc could read the CPU lists directly on C.
All runs checked that restricting the calling thread to one CPU left
the machine counts unchanged. Single additional boots of B and C on
two vCPUs passed the same checks with 446 bytes of CPU records.
The one-byte read on those two boots took 1,214 and 1,260 µs
respectively. A single pair is insufficient to compare timing.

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
