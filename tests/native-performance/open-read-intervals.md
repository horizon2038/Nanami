# Open/read startup intervals

This follows the whole-loop and mmap-leaf measurements, not an assumption
that mmap explains all startup time. It measures another part of dispatch.
No production speedup or scheduling change is claimed.

## Observer boundaries

The opt-in `syscall-scope` controller has an independent fourth ledger. Its
13 rows do not enlarge the existing 8,272-byte dispatch packet. Open leaves
bracket pathname copyin, rooted resolution, descriptor installation, virtual
open and the legacy POSIX open request. Resolution includes its providers;
descriptor installation can include cleanup on failure, not just local work.
The helpers can also serve `open` and io_uring, not exclusively `openat`.

Read rows classify the valid-FD `sys_read_action` body by the actual Linux
descriptor. Early argument/FD failures, other read helpers and work resumed
after parking are outside these rows. Provider waits and copyout inside the
body are included. A zero Unix/pipe/network row does **not** mean that all
socket/pipe work or IPC is absent: `recvmsg`, for example, is a separate call.
The POSIX cursor row means the negotiated descriptor flag is present, not
proof that every direct request succeeded instead of falling back.

All ledgers share lifecycle/epoch validation, not additive elapsed totals.
Nested IO stages invalidate the joint report. Inactive/count-only scopes do
not read clocks. Stop-time serial rows require all 13 names exactly once;
the decoder rejects stale/unknown/duplicate/missing/malformed rows and
impossible totals. Captures without any IO extension remain readable.
An earlier 12-name prototype needs its saved decoder, not invented zero rows.

Normal builds expand only the original expressions/body. The diagnostic body
closure is used only as the complete function's final expression, preserving
early returns in both modes. Phase classification is not evaluated in the
normal build. There are no normal-path timers, fields or log messages.

## One 13-row capture

Four-vCPU, 4-GiB x86 TCG, disposable disk writes, fixed accepted Alpha and
archive. Scope starts before fork/exec and stops at the first verified window
ping. HTTP/JavaScript/rendered acknowledgement, HTTPS and EWMH checks also
pass, but those later endpoints are not all inside this scope. This is one
diagnostic observation, not a comparison against earlier builds.

| Exclusive whole-loop interval | Elapsed |
| --- | ---: |
| mmap dispatch | 2,456.277 ms |
| Other syscall dispatch | 1,659.049 ms |
| After fault continuation, before next received event | 2,158.424 ms |
| After service reply, before next received event | 614.002 ms |
| Receive without a preceding reply | 360.787 ms |
| Deferred mmap continuation | 549.515 ms |
| Memory-fault handler | 440.320 ms |
| Remaining event/boundary intervals | 578.495 ms |
| Total | 8,816.869 ms |

The three receive intervals sum to 3,133.213 ms. They include guest execution,
other tasks, transport and descheduling; they are neither scheduler-wait
measurements nor pure IPC latency. Previous receive-filter code evidence
identifies substantial guest-linker activity, not a time percentage.

`openat` is 1,192 calls / 327.413 ms; `read` is 1,990 / 288.069 ms.
The separate, nested IO rows are:

| IO leaf/body | Calls | Elapsed |
| --- | ---: | ---: |
| Open pathname copyin | 1,192 | 67.298 ms |
| Open resolution, including providers | 1,192 | 200.213 ms |
| Open FD installation/failed-install cleanup | 1,066 | 3.773 ms |
| Virtual open helper | 507 | 2.570 ms |
| Legacy open provider | 469 | 32.004 ms |
| POSIX read, cursor flag absent | 1,000 | 66.574 ms |
| POSIX read, cursor flag present | 892 | 178.129 ms |
| Virtual read | 28 | 20.817 ms |
| Other resource read | 55 | 2.826 ms |

Unix/pipe/network/terminal read bodies are zero in this scope. These results
do not justify optimizing FD installation as a major startup cause, or
assuming the read residual is X11 socket traffic. They also do not prove the
cursor route is slower: payload size, EOF, destination preparation and route
success are not controlled by this classification. Never add these nested
rows to the exclusive whole-loop table.

## Evidence and reproducibility

Evidence directory: `out/vm-peers-8t4X3i/`. `io-cursor-analysis.json`,
`io-cursor-{producer,vm}.log`, `run-io-cursor.py` and `run-io-stage.py` retain
the analysis and guarded runner. Raw input is `/private/tmp/nsp-fbobxqdl/`.
The earlier independent 12-name capture is `/private/tmp/nsp-6g_gkp6n/`,
with `io-stage-analysis.json` and `io-stage-first-decoder.py`. Do not compare
their different elapsed times as a gain or observer-overhead estimate.

13-row Alter SHA-256:
`2f93cc324eb9c8cfb4bf7260ff11fc3ecbc2f43133865797dd6b35083cdb85aa`.
12-row Alter SHA-256:
`489d52fe279458bde9502836e66d504557e861958fc36d0972579ccff9a4de68`.
Active Alpha is `4d1a8c84...`, comparison Booter `07a5938c...`, fixed archive
`971c4c75...`, unchanged Kernel `42b3e543...`. Both producers returned zero
and were collected before restoring original Alter/session/Booter with exact
readback. Hardware images and USB media were not changed.

Final 13-row verification: 28 scope/controller, four file-read and 61 path
tests pass in release mode on each AArch64 and x86_64/Rosetta; the feature
build's 27 scope/controller tests also pass on each. Python decoding passes
seven regressions. Default Linux/FreeBSD and diagnostic Linux cross-build on
both architectures. Both shared build caches are restored to default Linux.
The normal x86 `.text` is still 895,778 bytes, SHA-256
`708547d84557bc07eab46bde948736e6ef6c10b7c577c965fb3025abb861d876`,
identical to the preceding accepted mmap-hook normal build. This proves no
new normal-path observer code, not an application performance improvement.
