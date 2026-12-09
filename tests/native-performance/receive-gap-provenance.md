# Receive-gap provenance, not IPC or CPU attribution

The preceding whole-loop observation placed about 39% of startup between
Alter's reply/continue and its next received event. That interval includes
application execution and other tasks; it was not evidence of a slow Kernel
or a fixed wait. This follow-up measures its distribution and observes code
activity inside those intervals. No production optimization is claimed.

## Bounded distribution and message provenance

The existing opt-in `syscall-scope` feature now keeps nine inclusive-upper-bound
bins per receive class: 10/50/100/250 microseconds, 1/10/100 milliseconds,
1 second and the remaining u64 range. Counts and elapsed sums reconstruct the
event ledger. Per-class maxima and the longest 16 intervals retain their
adjacent incoming-event observations. No per-event allocation or log output
is added; summaries are printed after sampling stops. Ordinary builds do not
include the observer.

Endpoints contain full-width wire identifiers and request/syscall numbers,
not capabilities or authority. An identifier can be zero for a legacy fault
or a notification badge; it is not always a PID. Endpoint kinds are 0 unknown,
1 syscall fault, 2 other fault, 3 service and 4 notification. The preceding
event is not a guarantee about which task executed during the gap.

A separate four-CPU/4-GiB TCG snapshot capture spans 8.934671 seconds. This is
one diagnostic observation, not a speedup over earlier captures:

| Receive class | Count | Total | Over 1 ms: count / time | Maximum |
| --- | ---: | ---: | ---: | ---: |
| Fault continuation | 22,593 | 2.263062 s | 259 / 1.141215 s | 38.125 ms |
| Service reply | 270 | 0.739548 s | 41 / 0.725487 s | 52.021 ms |
| Receive without reply | 1,572 | 0.248664 s | 15 / 0.220399 s | 51.054 ms |

20,485 fault-continuation gaps, about 91% of their count, are at most 100
microseconds; they sum to 0.602678 seconds. A much smaller long tail therefore
matters. The top five intervals, around 51–52 ms, are between STATUS requests
from wire sender 19, the native negoto service. STATUS is `0xb103` (45315),
not deferred mmap WORK `0xb1f1`. The CLI polls completion after sleeping 50 ms
in `negoto/src/cli.rs`. These gaps do not mean STATUS spent 50 ms processing:
other Linux faults/notifications can arrive between polls. Reducing that
sleep or inventing a Kernel wait fix is not justified by this correlation.

## Code activity specifically inside receive intervals

A dedicated x86 diagnostic build additionally enables
`NANAMI_RECEIVE_PROFILE_MARKERS=1`. With a scope armed, declared-clobber R11
MOVABS cookies bracket the receive call. They add no Kernel operation, memory
write, port, busy wait or scheduling policy. Normal builds and ordinary scope
builds do not emit them; AArch64 emits no x86 cookies.

Build `tcg-profile.c` with `-DNANAMI_TCG_RECEIVE` to use the host-only filter in
`tcg-receive.h`. It counts TB entries on **all vCPUs** only while the receive
marker is active. Exact instruction bytes reject cookie lookalikes. Missing,
nested or unbalanced markers, open intervals at stopped snapshots, and
exhausted metadata refuse acceptance. Callsite and receive modes cannot be
combined. The ordinary inline-counter profiler is unchanged.

The controller confirms every vCPU paused at both capture boundaries. The
filtered capture completes all stock-Surf HTTP/JavaScript/HTTPS/EWMH gates.
All 23,921 marker pairs match the number of measured receive gaps. Its table
has `complete=1 invalid=0`, zero dropped translations, 767,299 metadata entries
and all 198,667 populated rows exported. It records 194,707,872 TB entries
and 935,856,152 translated-slot weights. Marker-containing TBs have entry-edge
bias and exceptions can interrupt a TB. These are neither retired instruction
counts nor CPU-time percentages. Instrumented elapsed times are not compared
with normal runs.

Exact whole-TB byte fingerprints match 507,241,186 weights (about 54.2% of
captured weights) to the image's dynamic linker at bias `0x60000000`. Its
Build ID `f8cba873b4b012040a77161991425f66a8b2e700` matches separately obtained
[Debian debuginfod](https://debuginfod.debian.net/) symbols. The hot named code
includes `do_lookup_x` (411,458,536 weights), `_dl_relocate_object_no_relro`
(36,032,789) and `_dl_lookup_symbol_x` (32,896,261). These are real symbol lookup
and relocation loops, not nearest-symbol guesses from a stripped binary.
The code may execute in multiple Linux tasks; no per-PID CPU claim follows.
High-half addresses account for 35,669,892 weights, about 3.8%, again not a
time fraction or proof about Kernel latency.

This supports investigating application/linker work inside the broad gap;
it does not establish a cause for every nanosecond. mmap dispatch plus its
separate deferred source-construction work remains a large measured,
Alter-controlled path to subdivide next. The result does not justify patching
glibc, disabling bindings, changing the application or shortening status polls.

## Verification and retained inputs

Serial ledger/controller tests pass 20 cases on each AArch64 and
x86_64/Rosetta. They check full-width provenance, exact bin boundaries, stable
bounded longest samples, count/inactive clock laziness, stale epochs, reset,
invalid times and overflow without partial publication. Python decoding passes
five regressions, including reconstructing all histogram counts/time, maxima
and ranked endpoints. Default and receive C models pass with ASan/UBSan; the
existing callsite model and Python QMP-controller regressions pass separately.
Linux/FreeBSD normal builds and diagnostic Linux cross-build on both arches.

The normal x86 Linux `.text` remains 895,778 bytes, SHA-256
`2a1402c25c6a28ec938cf37fb77c14219d86ce0850de645e2b452f0410e233a4`,
byte-identical to the CPU-info fix. No normal-path speedup follows. No Kernel
or Kernel ABI source or Git operation is involved.

Evidence under `out/vm-peers-8t4X3i/` is `gap-distribution-*`, `gap-code-*`
and `gap-final-*`. Distribution VM raw files are from
`/private/tmp/nsp-8lsjo1oc/`; the separate filtered VM is
`/private/tmp/nsp-q8oq69ls/`. Raw scope/serial data and the complete compressed
profile are retained. Both producers stopped and restored the original
Alter/session with exact readback; all guest writes used QEMU snapshots.
Physical USB and hardware build-desktop images are unchanged.

Distribution Alter: `81f4ea67e3a73f2432466eb6e28e58b52f41af24c92b0c10b8be7935688529c2`.
Marker Alter: `6f456cfe9a563ab9537aec45475a46d24563e598891a14f07ff6ef11d8763f52`.
Host filter: `e67f21a08804851ce91dfce19a7b5478845b4f17ae32c773c7b54a435d7be583`.
Guest linker: `8642358c60bdf4579911381070c69cc7b1a447809b73d483ce799c4421609d21`.
Debug data: `444c08e20f740966daa9040bae9ef0fd394e1642b3853a227d87f354daf4c558`.
Alpha `2c572eba...`, Booter `c82be2a5...` and Kernel `42b3e543...` are fixed.
