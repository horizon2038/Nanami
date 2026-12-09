# Rejected logical-only protection journal trial

This trial is not enabled. Its focused operation improved, but normal Surf
startup and loaded-page responsiveness regressed. All four production/test
file edits were archived and reversed with apply_patch after every producer
finished. The optional native fixture and this report remain; no Kernel or
ABI was changed and no image was delivered with the rejected implementation.

## Proposed change

Alpha's userland protection handler journaled a complete 64-page word as one
logical-rights update when every page was initialized, backed, confirmed absent
and uniformly R, X or RX. Existing bitmaps supplied a request-local proof,
without a persistent index. Its PTEs and physical references did not change,
so reverse rollback needed the old logical rights, not 64 copied Frames.
A 1,024-page deferred range needed 79 records instead of 1,024. The existing
first-64-page eager boundary and per-page fallback were preserved.

The final source also guarded sparse reservations: holes retained one
resident-only walk rather than enumerating potentially TiB of virtual words.
This guarded refinement was host-tested and cross-built, but was not timed in
a VM. It is not substituted for the earlier measured executable below.

## Fixed work versus actual browser results

One owned disk image, four CPUs, 4 GiB, x86 TCG and QEMU snapshot writes were
used. Separate A/B/B/A cohorts ran the integer-only native fixture and normal
unmodified Surf. No host build or profiler overlapped either cohort. All
producer/fixture statuses, JavaScript acknowledgements, HTTPS navigations and
EWMH responses passed. Each median retains six samples; loaded-page responses
retain all 60 samples per variant, including cold launches and slow outliers.
Guest CLOCK_MONOTONIC elapsed time is not CPU accounting or real hardware.

| Endpoint | Existing | Trial |
| --- | ---: | ---: |
| 32 protection calls, 8 MiB + 17 bytes | 22.466 ms | 14.378 ms |
| 32 protection calls, 24 MiB + 17 bytes | 52.9165 ms | 16.7025 ms |
| Surf window visible | 6,093.267 ms | 6,433.3125 ms |
| Document/JavaScript complete | 11,754.514 ms | 12,065.9555 ms |
| HTTPS navigation | 1,730.0375 ms | 1,730.2645 ms |
| Initial event-loop response | 498.9505 ms | 555.025 ms |
| Loaded event-loop response | 3.8445 ms | 4.144 ms |
| Loaded response maximum | 8.699 ms | 15.940 ms |
| Post-HTTPS response | 58.078 ms | 53.3045 ms |

The focused reductions of about 36% and 68% do not justify the browser
regression. Window startup was about 5.6% worse and document completion 2.6%
worse. No commercial-OS parity or practical hardware improvement follows.

`tests/alter-linux/deferred-protection.c` creates sparse ELF-backed files,
then takes three samples of sixteen RX/R cycles for each size. Setup, file
I/O, faults, EOF padding checks, code execution, close/unlink and fork/write
isolation are outside that loop. Build with `signals-x86_64.S` using existing
freestanding integer-only fixture flags. Nothing is added to the default image.

## Verification and evidence

The measured implementation passed serial Alpha/copy/VM/process/memory suites:
808 tests on AArch64, 833 on x86_64/Rosetta, 13 ignored in each. Rollback tests
commit two logical-only words before injected MAP failures before/after PTE
installation, then check all old rights, deferred/uncertain bits, exact PTEs,
bytes and physical references. Both Alpha architectures and x86 Booter build.
The guarded refinement adds sparse-range and tagged-record tests: 814/839
passed, 13 ignored each. Those are host/build results, not native acceptance.

Raw logs, all samples, scripts and `deferred-journal-guarded-rejected.patch`
remain under `out/vm-peers-8t4X3i/`. `deferred-journal-{native,surf}-analysis.json`
contains per-VM samples and complete combined arrays. The sole owned test image
was restored with exact readback after both cohorts. Physical USB and the
hardware build-desktop image were untouched.

Measured baseline Alpha/Booter:
`2c572eba6b2bbd79da58fdc5f23d572a1e6a00f76becb39540a1555c3bdc5bdb` /
`c82be2a59b3158674c75666728427e340f283981af198b62438facf7f7764276`.
Measured trial Alpha/Booter:
`feca9575e0a0ef75bb061fc53ac7917703f515f5531a01105cdd904bbfc92193` /
`8a79fb289a89eb76e4cde1f33498ae458fdf9bc90106ae6f817f253ad7657e76`.
Both contain the same archive `971c4c75...` and use the same normal
CPU-info-fixed Alter `ad234f8d...` and unchanged Kernel `42b3e543...`.

Priority now returns to classifying the full startup interval. The preceding
9.88-second capture has 2.57 seconds in mmap, 1.98 in other syscall handlers
and 5.33 outside handler sampling. That last region is the largest unknown;
it cannot be labeled CPU execution or idle. Its memory-fault, event-loop and
service-wait contributions need measurement before further micro-optimization.
