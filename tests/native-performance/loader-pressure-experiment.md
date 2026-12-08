# Cache-pressure experiment and inclusive event tracing

This experiment did not change the Kernel, Alpha, ABI or image-cache byte
budget. It used the same 4-CPU, 4-GiB x86_64 TCG snapshot image and existing
three-launch Surf fixture. No heavy build, host test or second VM overlapped
the normal A/B/B/A comparisons. Each variant completed six windows, HTTP/JS
callbacks, HTTPS navigations and 60 loaded-window event-loop replies. All
outliers are retained. These are not real-hardware or Linux comparisons.

## Rejected cache policy

The first trial sent cold readonly files larger than 8 MiB directly into the
existing bounded initializer when cache admission would evict other sources.
Warm hits and the 64-MiB budget stayed unchanged. It improved the median window
endpoint by 8.59%, but repeatedly mapping one large file kept copying bytes
instead of producing the baseline's approximately 5-ms warm source hit.

A refinement recorded only 16 bounded identity/size hints and promoted a
second use into the ordinary cache through the already negotiated streamed
source API. No hint authorized data access or owned payload RAM. Its median
window endpoint improved only 3.40%; document readiness was nearly flat and
the HTTPS endpoint regressed 2.48%. A loaded-window reply still reached
804.011 ms. The first trial's *baseline* had a 796.994-ms reply, so this tail
is not established as an effect of the admission policy.

| Endpoint, median | Original policy | Refined trial |
| --- | ---: | ---: |
| Window, ms | 9844.149 | 9509.4645 |
| Document, ms | 20592.9875 | 20535.859 |
| HTTPS, ms | 2094.621 | 2146.598 |
| Loaded-window reply, ms | 4.529 | 3.9355 |

With 16 prefilling 3-MiB sources, four consecutive 32-MiB mappings in the
refinement took 51.744, 63.367, 4.965 and 4.775 ms. The first map let the
independent sibling make progress (maximum interval 6.718 ms); promotion
still blocked it for 63.596 ms. Baseline first/repeated mappings were
98.739/5.497 ms. Thus the refinement restored warm hits but did not establish
an improvement for every sequence or eliminate synchronous large work.
Both variants passed the whole-file/EOF/hole/content, two-mapper and 24
cancellation/inherited-close checks. The extra admission/history machinery
was removed rather than enabled by default.

## Diagnostic-only stages

Compile `NANAMI_LOADER_STAGES=1` for inclusive `loader.stage` records around
eviction, readonly/zero source construction, population, copy, positioned
reads, sealing and guest snapshot aliases. The threshold is 256 KiB.
Nested stages overlap: do not sum `populate` with its reads and copies.

`NANAMI_ALTER_PROFILE=1` additionally records memory-fault repair,
post-dispatch processing and deferred continuation handlers. It reports
individual syscall or event handlers exceeding 50,000,000 local-counter ticks.
Exit-triggered totals are global since the preceding flush; the trigger PID
does not claim ownership of those totals. Counters are elapsed local ticks,
include descheduling/service waits and are **not exclusive CPU accounting**.
Do not convert them to wall nanoseconds without checking the counter frequency.
Both diagnostics are disabled in normal builds and must not be used to report
normal application speed. No guest state, mapping policy or scheduling changes
are enabled by these switches.

The diagnostic Surf run completed all three launches. Repeated long handlers
included `shmat` (1,182,204,000 to 1,276,184,000 local ticks in Surf and
769,049,000 to 775,531,000 in Xorg) and Xorg `shmdt` (636,911,000 to
660,904,000 ticks). This identifies a separate synchronous shared-RAM path;
it does not prove the cause of every long event-loop reply.

Baseline ELF: `6ef8d70f2b751eb405d0ff511f29adb02f8bfb76b9358fb8f49be1ecdb904cd2`.
Refined trial: `907df598c7da3686b1e582e6394f290c0bf30b68e8b04fc535874f50140606e6`.
Diagnostic run: `04c2096a62125e16364c882db0afc2f429e5f4ded92166c1c9c541eeb8fde5ed`.
Original logs, all sample arrays and the rejected policy patch were retained
under `out/vm-peers-8t4X3i/`; obsolete diagnostic/trial ELF copies were deleted.
