# Whole Alter event-loop elapsed intervals

The old startup capture left 5.33 of 9.88 seconds outside syscall-dispatch
sampling. mmap used 2.57 seconds, about 26% of the whole interval, not most of
startup. Ranking only the measured syscall rows concealed the larger unknown.
This diagnostic extends the existing opt-in `syscall-scope` feature; ordinary
builds gain no instrumentation, Kernel accounting or scheduling changes.

## Boundaries and validation

Two independent ledgers share the same owner, epoch, mode and start/stop
timestamps. One measures syscall dispatch. The other measures disjoint outer
event-loop intervals: reply/receive calls, fault events, notifications, service
requests and post-dispatch readiness/signal/deferred-health work. The outer
syscall-fault interval includes inner syscall dispatch. These values must never
be added together as exclusive work.

Receive gaps are split by the pending action: fault continuation, service
reply, or receive without reply. A gap can include resumed application code,
other processes, transport, blocking and descheduling. It is neither a Kernel
CPU measurement nor idle time. Memory-fault events and deferred mmap WORK
requests have separate outer categories. Their elapsed time can also include
RPC waits, not just Alter instructions.

Per-event timestamps use the existing timer-service monotonic reader and its
advertised rate, normalized to checked nanoseconds. Inactive/count observers
do not read event clocks. Missing, reversed, overlapping or overflowing event
samples invalidate the stopped report. Retiring the owner cancels both ledgers;
PID reuse cannot revive an old sample. Event summaries are printed only after
the scope stops, with its exact epoch and endpoints. The existing 8,272-byte
dispatch report remains unchanged. Events are opt-in serial diagnostics, not a
new Kernel or public Linux ABI.

`scope_events.py` joins the serial summary to that exact binary packet. It
rejects invalid domains/modes, mismatched epochs/endpoints, missing/duplicate
rows and negative remainders. It subtracts dispatch from its enclosing fault
interval once and retains residual boundaries as explicitly unclassified.
Its output is elapsed intervals, never CPU usage.

```sh
python3 tests/native-performance/scope_events.py scope.bin serial.log > joined.json
python3 -m unittest discover -s tests/native-performance -p test_scope_events.py
```

## Observed stock Surf startup

Two separate diagnostic four-CPU/4-GiB x86 TCG snapshot VMs run the same
unmodified Debian Surf HTTP/JavaScript/HTTPS fixture, with scope from launch
through its first verified EWMH ping. No host build, second VM or TCG profiler
overlaps either capture. Both complete all fixture/document/navigation gates,
stop and restore original image payloads with exact readback. These are single
diagnostic observations, not A/B speedups, hardware timings or paint latency.
Instrumentation perturbs timing. The two scopes are not pooled or mixed.

The first capture spans 9.864926 seconds: dispatch 4.876964, reply/receive gaps
3.092427, non-syscall faults 0.553156, service requests 0.602764, notifications
0.072145, post-dispatch 0.292669, fault work outside inner dispatch 0.202125,
and unclassified boundaries 0.172676. mmap itself is 2.706927 seconds.

The refined capture spans 10.891161 seconds and separates those broader rows:

| Exclusive observed interval | Seconds | Whole scope |
| --- | ---: | ---: |
| Fault-continuation/re-receive gap | 2.788639 | 25.60% |
| mmap dispatch | 2.758340 | 25.33% |
| Other syscall dispatches | 2.014601 | 18.50% |
| Service-reply/re-receive gap | 1.046780 | 9.61% |
| Memory-fault events | 0.634137 | 5.82% |
| Deferred mmap WORK requests | 0.578102 | 5.31% |
| Receive without reply | 0.372269 | 3.42% |
| Readiness/signals/health after dispatch | 0.247632 | 2.27% |
| Fault handling outside inner dispatch | 0.181368 | 1.67% |
| Unclassified/observer boundaries | 0.159793 | 1.47% |
| Notification handling | 0.085143 | 0.78% |
| Other service requests | 0.024357 | 0.22% |

The three receive-gap classes total 4.207688 seconds (38.63%) and still need
causal attribution. A smaller bookkeeping remainder does not mean their
application/service/scheduling components have been identified. mmap plus its
deferred WORK handlers is another 3.336442 seconds (30.63%). These are the
largest observed paths to split further. The 0.157717 seconds in mprotect or
0.247632 in post-dispatch maintenance do not justify treating those as the
primary performance target. High translated-instruction weights alone must
not override this distinction.

## Verification and retained evidence

`alter-syscall-scope` passes 15 serial tests on each AArch64 and
x86_64/Rosetta, including nested dispatch versus independent event intervals,
lazy clocks/count mode, retirement/reuse and joint invalidation. Four Python
decoder regressions cover reconstruction, malformed clocks/headers, stale or
missing rows and impossible remainders. Default Linux/FreeBSD and diagnostic
Linux cross-build on both architectures. Normal x86 Linux `.text` remains
895,778 bytes, byte-identical to the preceding CPU-info fix, SHA-256
`2a1402c25c6a28ec938cf37fb77c14219d86ce0850de645e2b452f0410e233a4`.
The complete normal ELF changes metadata and hashes to `db15e96b...`; this
is not a measured speedup. Final build/test/code-check logs are retained under
`out/vm-peers-8t4X3i/`.

Raw first capture: `/private/tmp/nsp-fwyogwlz/`; diagnostic Alter SHA-256
`2850816aebdd423278c060aba0882b7f37c467b3a999d055cdedb2025548b3ea`.
Refined capture: `/private/tmp/nsp-dmw6c597/`; diagnostic Alter SHA-256
`bfddfbe6871ab24a8554a3a9d23235084158630d93175277b3f2387f018d55ed`.
Both use Alpha `2c572eba...`, Booter `c82be2a5...` and unchanged Kernel
`42b3e543...`. Source, runners, raw producer logs, decoded dispatch rows and
complete joined JSON remain as `event-scope-*` in the evidence directory.
The physical USB and build-desktop hardware image are unchanged.
