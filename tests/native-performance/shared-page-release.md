# Ordered shared-RAM release RPCs

Anonymous shared files, memfd and System V attachments retain distinct native
one-page objects. Their unmap path used one synchronous Alter/Alpha RPC for
each page. The new Userland request releases up to 17 consecutive page objects
per RPC without joining their owners or changing the Kernel ABI.

The register-only request carries supervised PID, aligned base, page count and
a reserved zero. It adds no payload buffer, guest copy, per-page descriptor
array, persistent ownership index or memory capacity limit. Seventeen bounds
one service transaction, not the mapping or installed RAM. Longer ranges use
successive transactions. Singleton and unaligned internal spans keep the old
path. A read-only magic/version query is cached for the server lifetime;
only an old Alpha's unsupported-request response enables scalar fallback.
Failed negotiation, actual operation errors and malformed/lost replies do not
trigger an automatic scalar replay.

Alpha validates the whole request shape and supervisor relationship before
effects, then calls its unchanged scalar sparse-release handler in increasing
address order. Ordinary current ownership, PTE/translation acknowledgement,
reference counting and uncertain-release checks still run for every page.
The first failure stops the batch. Its reply acknowledges only the completed
prefix; the failing page may have partly unmapped and the suffix is untouched.
Multi-page native reservations cannot be split by this page-object protocol.

Alter keeps the original MemoryFile mapping records and source owners until
the entire intersecting span succeeds. The ordinary munmap path invalidates
cached views before release, including failed partial operations. A later
caller retry uses the existing confirmed-hole/uncertain-page rules, rather
than assuming an unacknowledged operation failed before effects. File-backed
resident/Pending tracking and private mappings keep their original paths.

## Checks

`runtime-release-pages` includes the production runtime client and checks exact
wire arguments, version negotiation, bounds, every failure prefix and malformed
or lost responses. No failed request is replayed.

`memory-release-pages-tests.rs` uses the actual Alpha handlers under the existing
page-table model. It covers admission failures without effects, distinct source
references, confirmed-hole retries, and UNMAP failure before/after PTE removal
at every position 1..17. No later page is attempted and retained references are
only retired after ordinary acknowledgement.

`shared-release-tests.rs` uses the production memfd unmap implementation. Counts
1/16/17/18/34/129, VM-group owners, middle-range splits, cached old-server support,
negotiation failure, private mappings, every failure position 1..35 across batch
boundaries, and lost/malformed ACKs preserve mapping/source lifetime. For 129
pages the default path uses 8 release RPCs rather than 129, plus one read-only
support query per server lifetime. The compile-time scalar control
`NANAMI_BATCH_SHARED_RELEASE=0` still uses 129 requests for the same trace.

The focused Release checks pass on AArch64 and x86_64/Rosetta: 407 core-process,
153 readiness and 4 wire tests, with 4 existing opt-in core tests ignored.
The final expanded Release checks, also including shared-request encoding,
private pages, physical ownership and VM indexes, pass 905 tests on AArch64
and 930 on x86_64, with 11 existing opt-in tests ignored per architecture.
Alpha and Alter/Linux/FreeBSD cross-build for both target architectures. The
paired normal x86 Alpha/Alter passes the actual guest file-mapping fixture.
These checks establish semantics and mechanism, not commercial-OS or hardware
performance parity. Normal application measurements are separate from opt-in
`NANAMI_MAPPING_RELEASE_PAGES_DIAG=1` service-count diagnostics.

## Ordinary guest observations

The unchanged System V constructor and two-mapper fixtures run in four isolated
4-CPU/4-GiB x86 TCG snapshot VMs, old/new/new/old, one run per VM. All zero-tail,
RW/readonly coherence, inherited shared bytes, IPC_RMID lifetime and final
detach checks pass. Only the paired Alpha/Alter changes; the source image is
not a physical USB or a user's desktop image. No build, test or second VM
overlaps these elapsed observations.

| Segment bytes | Old final detach, ms | New final detach, ms |
| --- | --- | --- |
| 17 | 1.421, 1.366 | 1.716, 1.478 |
| 69,649 | 4.365, 3.076 | 2.335, 2.128 |
| 4,194,321 | 85.109, 85.232 | 26.703, 25.871 |

The large-segment medians are 85.171/26.287 ms, approximately 3.24 times as fast
for this detach operation. Its first attachment remains roughly 106 ms in
both variants. Singleton release uses its unchanged scalar path and does not
improve here. Two observations per variant do not establish a distribution,
tail bound or real-hardware throughput. Raw outputs and collected producer
statuses are `out/vm-peers-8t4X3i/release-pages-shm-*`.

Two independent normal Surf cohorts use four VMs each, first old/new/new/old,
then new/old/old/new. Each VM launches the unmodified browser three times with
HTTP/JavaScript/title/HTTPS and EWMH ping checks. All 24 launches pass. No build,
test, profiler or other VM overlaps either normal cohort. Within each cohort,
each variant has six launches from only two independent boots.

| Median, ms | First old | First new | Reverse old | Reverse new |
| --- | ---: | ---: | ---: | ---: |
| Window | 5484.295 | 5527.984 | 5379.497 | 5348.559 |
| First ping since launch | 6031.844 | 6092.656 | 5929.838 | 5874.691 |
| Document | 11942.111 | 10545.392 | 10670.355 | 10162.758 |
| HTTPS | 1480.271 | 1560.987 | 1467.382 | 1486.550 |
| Initial browser RTT | 454.549 | 406.839 | 487.189 | 450.119 |
| Loaded RTT | 3.489 | 4.034 | 4.018 | 3.851 |
| Post-HTTPS RTT | 36.195 | 26.798 | 43.812 | 25.516 |

Loaded maxima are 6.635/9.053 and 6.980/8.436 ms; post-HTTPS maxima are
126.229/71.059 and 123.528/74.804 ms. Every observation remains included,
including the 17731.251-ms old document in the first cohort and 21012.611-ms
new document in the reverse cohort. Document medians mix cold and subsequent
launches and are sensitive to those observations. The first loaded-median
regression does not repeat in reverse order, but neither window startup nor
HTTPS show a consistent improvement. These observations justify no general
browser/OS-wide speedup or tail bound. The accepted benefit is less IPC and
faster large shared detach, not a claim that Surf startup is solved.
Raw samples are in `release-pages-surf-*` and `release-pages-confirm-surf-*`,
not replaced by the separate native detach timing.

A separate opt-in diagnostic Alpha observes 2086 page entries in 126 release
requests, all from Alter PID 17 to the native constructor PID 23. Parsed counts
are 122 batches of 17, two of 1 and two of 5, matching the two 18-page and two
1025-page detach spans. The two singleton detach operations and read-only support query
are not counted as batches. Every diagnostic tag parses, and both constructor
and two-mapper guards pass. A separate old-Alpha/new-Alter run also passes;
serial contains exactly one unsupported 0x103e query and no batch tags, matching
the cached scalar fallback. These two runs overlap Userland rebuilds and are
not elapsed performance comparisons. Both producers are terminal and collected.
Normal Alpha/Booter rebuild byte-identically after the diagnostic build.

Normal artifacts: Alpha `9d778c95f367537b`, Booter `e7fbdce4810125c7`,
Alter `1345edea2f520a67`; the prior paired Booter/Alter remain available for
comparison. Kernel `42b3e543aad77336` and archive `971c4c75368066f9` stay
unchanged. The owned image has exact normal readback after every extra run;
no diagnostic default, enlarged image or default package is introduced.
