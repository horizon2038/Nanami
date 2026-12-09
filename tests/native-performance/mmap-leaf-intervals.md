# Mapping leaf intervals within whole-loop startup measurements

The original 9.88-second observation attributed only 2.57 seconds to mmap and
1.98 to other syscall dispatches. Its remaining 5.33 seconds were unclassified,
not evidence of mmap, IPC, idle time or Kernel cost. The subsequent
[whole-loop observation](alter-event-scope.md) and
[receive-gap provenance](receive-gap-provenance.md) distinguish those domains.
In particular, the receive-only instruction diagnostic finds substantial
guest dynamic-linker symbol lookup/relocation work. Translated-slot weights
cannot allocate an elapsed-time percentage to that work.

## Independent leaf ledger

The existing opt-in `syscall-scope` observer gains a third ledger with the same
owner, epoch and monotonic timer-service endpoints. It measures mutually
exclusive mapping leaf stages, separately from enclosing dispatch/event
intervals. Nested, overlapping, stale, reversed or overflowing samples reject
the joint report; retiring the owner cancels all three ledgers. Inactive/count
sampling remains clock-lazy. No per-stage log or allocation is added: the
fourteen rows are printed only after stopping the observer. The existing
8,272-byte dispatch packet and all Kernel interfaces remain unchanged.

Hooks cover file-stat, remap, reserve, source preparation, snapshot alias,
copy, stream, hardware protection, bookkeeping, anonymous construction/reserve,
deferred source fill/finish and view maintenance. Shared/device outer mappings
are deliberately not hooked: they can recursively call anonymous mmap and
would double-count its stages. The decoder requires an exact, complete phase
set and keeps its totals independent of enclosing intervals. VM helpers can
also be called by other syscalls; these are not an exhaustive mmap-only
partition. Never subtract their sum from syscall 9 or add it to event totals.

An ordinary build expands each hook directly to the original expression, with
no wrapper closure, clock call or copied Runtime/view. The disabled-macro
regression checks single evaluation, error preservation and borrowed returns.
Normal `.text` stays 895,778 bytes but changes layout/hash; byte identity is
not claimed. The current hash is
`708547d84557bc07eab46bde948736e6ef6c10b7c577c965fb3025abb861d876`.
Neither scope symbols nor event/phase report strings occur in that normal ELF.
These checks are not a normal-path performance measurement.

## One stock-Surf diagnostic observation

One four-CPU/4-GiB x86 TCG snapshot VM completes unmodified Surf's local HTTP,
JavaScript/rendered acknowledgement, HTTPS navigation and EWMH gates. Scope
runs from launch through the first verified ping. No host build, profiler or
other VM overlaps it. Total scope is 8.077250 seconds:

| Exclusive outer interval | Seconds | Whole scope |
| --- | ---: | ---: |
| Reply/receive gaps, all three classes | 3.131153 | 38.76% |
| mmap dispatch | 2.185359 | 27.06% |
| Other syscall dispatches | 1.382939 | 17.12% |
| Deferred mmap WORK | 0.463785 | 5.74% |
| Memory-fault events | 0.430905 | 5.33% |
| Post-dispatch readiness/signals/health | 0.182680 | 2.26% |
| Syscall-fault handling outside dispatch | 0.130854 | 1.62% |
| Unclassified/observer boundaries | 0.124480 | 1.54% |
| Notifications and other service requests | 0.045095 | 0.56% |

The gaps comprise 2.161025 seconds after fault continuation, 0.670760 after
service replies and 0.299368 without a reply. They include guest execution,
other tasks, transport and descheduling, not exclusively Alter/Kernel work.
Other dispatches include openat 0.260663 seconds, read 0.240200, mprotect
0.102233, futex 0.065783 and recvmsg 0.065471; the complete report retains every
syscall row. None of these smaller rows individually explains all startup.

The independent mapping-stage ledger reports:

| Leaf stage | Calls | Seconds |
| --- | ---: | ---: |
| File snapshot alias | 332 | 0.698172 |
| File source preparation | 886 | 0.639979 |
| Deferred source fill | 108 | 0.356442 |
| File remap | 2,142 | 0.297947 |
| File stream initialization | 556 | 0.247607 |
| File copy initialization | 113 | 0.088972 |
| Anonymous construction | 264 | 0.081658 |
| File reservation | 1,223 | 0.077457 |
| File stat | 2,152 | 0.051951 |
| File bookkeeping | 2,666 | 0.020276 |
| Anonymous reservation | 150 | 0.019348 |
| View maintenance | 4,906 | 0.012350 |
| Source finish | 4 | 0.000471 |
| Separate hardware protection | 0 | 0 |

Their measured sum is 2.592630 seconds, a nested breakdown, not additional
elapsed work. Snapshot/source construction are the largest measured mapping
paths. The zero separate-protection row does not mean mapping never changes
PTE permissions: those operations also occur inside constructors/remap. This
observation does not justify targeting protection journals as a primary fix.

These are diagnostic elapsed intervals, not CPU accounting, bare-metal times,
paint/input latency or commercial-OS comparisons. The 8.08 seconds must not be
presented as a speedup over previous 9.88/10.89/8.93-second captures; observers,
scheduling and individual observations differ. No performance optimization is
claimed by this measurement change.

## Verification and evidence

Serial selected Release suites pass 108 tests on AArch64 and 130 on
x86_64/Rosetta: scope-controller/macro 24 each, deferred-mmap 25/42, file-remap
19 each and private-memory 40/45. No selected test is ignored. Six Python
decoder regressions pass, including missing/stale/duplicate/impossible leaf
rows and independent enclosing totals. Default Linux/FreeBSD cross-build on
both architectures; diagnostic Linux also cross-builds on both.

Evidence is under `out/vm-peers-8t4X3i/`. Current complete raw data is named
`mmap-leaf.scope.bin`, `mmap-leaf.serial.log` and `mmap-leaf.guest.log`; the
joined report is `mmap-stages-analysis.json`. `mmap-stages-vm.log` and
`mmap-stages-producer.log` record successful producer collection and exact
restoration of the original owned-image Alter/session. The older
`mmap-stages.serial.log` belongs to a different raw-counter experiment and is
not this capture. Original raw directory: `/private/tmp/nsp-_6kgv2x1/`.

Diagnostic Alter SHA-256:
`05d700532544ce6fc0d85f82ed719871483cf5148759f5acbc5bfef7a2f3f316`.
Alpha `2c572eba...`, Booter `c82be2a5...` and Kernel `42b3e543...` are fixed.
All guest writes use QEMU snapshots. No Kernel/Kernel-ABI source or Git
operation, physical USB write or hardware build-desktop replacement occurs.
