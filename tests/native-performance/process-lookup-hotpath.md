# Request-local process lookup work

Warm PID lookup validates the current slot identity before any growth work.
Only a successful linear fallback considers expanding the existing hint
table. Failed lookups neither allocate nor displace a valid hint. The hot
path has no mutable table borrow or growth arithmetic; the out-of-line miss
path preserves slot-reuse, movement, truncation and collision checks. Both
inline and expanded bucket counts remain powers of two, allowing masking.
There is no new cache, ownership, retained process reference or invalidation
protocol, and no Kernel/ABI or Alpha change.

Clock, readiness, terminal, device and network wake loops use the current
process row's signal-stop state instead of resolving its PID again. The last
three retain only the fields needed across the mutable I/O call, rather than
a whole process snapshot. No reduction in compiled copy instructions is
claimed without separate instruction evidence. Stop/continue and deadlines
retain their existing semantics.

## Checks

Eight PID-index tests include repeated hits while the managed array grows:
the inline table remains unallocated until a genuine miss, an existing
512-slot table remains unchanged across valid hits after further growth,
and failed queries do not trigger expansion. Existing mutation/property
tests still compare against linear identity lookup.

Release host checks pass on AArch64 and x86_64/Rosetta: process-index 8,
VM-members 4, clocks 23, input 3, PTY 15, readiness 149 and UNIX 68 (270 each).
The clock checks now observe zero PID stop-state queries for idle, future,
due and stopped sleepers, while independently checking completion/parking.
Shared test-only inspection counters require `--test-threads=1`; an initial
parallel run's counter interference is retained in the raw failed logs.
Linux and FreeBSD Alter cross-build on x86_64 and AArch64. The actual guest
file-mapping fixture also passes, including fork/COW, threads and signals.

## Ordinary Surf comparison

One owned image, snapshot writes, four CPUs, 4 GiB x86 TCG. Four terminal VMs
run old/new/new/old, three stock Surf launches each. No host build, profiler
or second VM overlaps the elapsed comparison. All twelve HTTP/JavaScript,
title, HTTPS, EWMH ping and browser-parent cleanup checks pass. The normal
guest script and Xorg configuration remain unchanged.

| Median | Baseline | Candidate |
| --- | ---: | ---: |
| Window | 5440.969 ms | 5445.004 ms |
| First ping | 6012.991 ms | 6005.575 ms |
| Document | 10821.155 ms | 10523.894 ms |
| HTTPS | 1503.952 ms | 1526.027 ms |
| Loaded event-loop RTT, 60 samples each | 3.345 ms | 3.310 ms |

Loaded RTT maximum is 7.410/8.221 ms. Six launch samples per variant do not
establish a large end-to-end gain: window latency is flat, document latency
is lower and HTTPS is higher. Phase-specific initial/HTTPS ping observations
are also retained in the JSON but are not treated as a general response-time
or paint improvement. Real-hardware practical performance remains unproven.

Baseline Alter SHA-256: `80c9067746ac546e314d6a38800f5bb81432253ae3162e553ab21ef0e5bad78a`.
Candidate: `be04f477381f3f103d220b8b5c814da78916e5c49a7166ef23191c6f4aa02798`.
The ELF grows from 1,158,616 to 1,193,576 bytes with hot-path inlining; no
per-process/index storage is added. Alpha, Booter, Kernel and archive hashes
remain those in the preceding typed-object comparison.

Owned scripts, exact ELFs, build/native logs, four ordinary logs and
`process-lookup-surf-analysis.json` are under `out/vm-peers-8t4X3i/` with
`process-lookup-` prefixes. The final normal candidate was installed with
exact readback. No user image, USB or Kernel repository was modified.
