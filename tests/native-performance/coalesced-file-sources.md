# Coalesce concurrent readonly source construction

The preceding [completed-source path](completed-file-sources.md) reuses fully
constructed large files. It still populated a separate source for each client
arriving before the first fill completed. This change shares that in-flight
work, not just the eventual cache entry. Kernel, Alpha, Booter, ABI crates,
cache budgets, standard packages and image sizes are unchanged.

## Representation and lifetime

Accepted jobs now hold a stable source-arena index instead of an inline
builder containing cold ELF tables. Arena rows are keyed by the same versioned
file identity and size used for completed-source reuse. They use fallible
metadata reservation; no new fixed active-file limit or refcount allocation is
introduced. Live indices survive vector growth, and empty rows are reused.
An internal compile-time bound keeps queued jobs proportional to their real
architecture context, file description and small control fields.

Each row moves through Filling, Ready or Failed. Every participating caller
can advance the same builder by at most 2 MiB on its FIFO turn, using its own
pinned file description at the builder's confirmed offset. There is no leader
whose death strands followers, and no waiting-job polling loop. Four callers
need one 49-piece fill plus three ready completions, not four separate fills.
The work handler moves only the arena's Vec header around synchronous IPC;
it does not copy the source's cold ELF metadata on every piece. The table is
restored before any job completion can detach a user.

Each caller still checks PID, PCB, VM identity and its own pinned FD's version,
size and type before receiving an alias. Address selection uses its current VM
layout; no guest VMA or saved view generation is carried across fill dispatches.
Different versions/sizes cannot join. Mapping length and R/RX protection remain
per-caller attributes, not shared source attributes. Private writes retain COW.

Pending consumers retain the sealed source **outside** the evictable cache.
Only the final successful consumer may transfer ownership to that cache. A
cancelled consumer drops one reference, not another caller's progress. The
last reference releases the known owner exactly once, including after all
consumers die. A failed append poisons the shared fill and is never replayed;
a new request can make an independent attempt. Worker failure drains all jobs.
Timer/notification admission rollback also detaches its provisional user.
Uncertain source release retains the existing no-replay quarantine policy.

`NANAMI_COALESCE_FILE_SOURCES=0` disables joining while keeping the same arena
and constructor. Existing admission/fallback behavior and the 512-MiB optional
retention / 64-MiB synchronous fill bounds are unchanged.

## Native construction evidence

An integer-only sparse-file fixture starts four independent mappers together.
It checks R/RX aliases, holes, EOF padding, private writes without contaminating
other readers, unchanged warm aliases, inherited-FD closure/reuse and cleanup.
Its three cases keep all callers alive, kill the first, then kill the second.
It uses progress IPC, not fixed sleeps. All cases pass before and after sharing.

Separate diagnostic VMs record native source-begin acknowledgements through
the existing optional cache diagnostic flag. The unshared implementation
constructs 12 sources across the three cases; the shared prototype constructs
three. All four admissions in each shared case refer to one in-flight source.
For the all-live case, construction of the same 100,663,313-byte payload drops
from four copies to one (75% less), without changing the four required guest
alias installations. This is RAM construction, **not physical disk traffic,
network throughput, total process RSS or an OS-wide multiplier**.

The diagnostic control is the preceding commit plus source-begin logging;
the diagnostic shared prototype precedes the final Vec-header-only movement.
Their identities are:

- Control: `c417164b53dd3e50248ff4d6e625a5507e9045de133a4916285be1d4e0e0bd90`.
- Shared diagnostic: `1b72d74238ea01a8ab341482808f82ba3f6bde51aec495f4b58eb9d9598d046a`.

## Normal concurrent-load comparison

Four terminal 4-CPU, 4-GiB x86_64 TCG VMs run unshared/shared/shared/unshared,
three cases each. Both executables use the final arena and Vec-header movement;
only the joining option differs. All twelve cases pass. Readback hashes are
checked before each owned snapshot VM; no VM, build, host test or diagnostic
overlaps a normal measurement. No samples are discarded or retried.

The guest monotonic clock measures the complete trial, including sparse-file
preparation, fork, mmap, checks, unmapping and reaping. It is not CPU accounting.

| Case median, two observations per policy | Unshared | Shared |
| --- | ---: | ---: |
| All four callers survive | 2,676.5095 ms | 694.5745 ms |
| First caller cancelled | 1,065.0720 ms | 574.0355 ms |
| Second caller cancelled | 1,075.9740 ms | 549.3990 ms |

The all-live trial is 3.85 times faster in this fixture. This does not establish
that Surf, real hardware or the entire OS is 3.85 times faster.
All samples in producer order, milliseconds:

- Unshared A: 2684.275 / 1065.600 / 1076.340.
- Shared A: 684.779 / 567.595 / 544.240.
- Shared B: 704.370 / 580.476 / 554.558.
- Unshared B: 2668.744 / 1064.544 / 1075.608.

Frozen normal unshared executable:
`f9127b05f3df7002c279efb61d1de250140bcbe15aeae1aa510c5cde4a8fad7b`.
Frozen normal shared executable:
`4bc1bc7b31fd75cf8f9215322ecae139cb39fb5d18e6797749a73d9fbf7ab723`.
The measured fixture is preserved separately as `source-cohort-timing` and
`source-cohort-measured.c`; its executable hash is
`1daba874ee872bc42a958378d3d0bf440b9a85e01c7afcbfab3399d305d76d5f`.

## Stock Surf check against the preceding commit

A separate normal control/shared/shared/control run launches stock Surf three
times per VM. The control is the preceding committed normal build
`3ee5a041a6f51c1c989ef6343e1963baeada04d574737e7eefa3d1d4eac87e06`,
not the isolated joining-option control above. All twelve launches pass HTTP,
JavaScript callback/title, HTTPS navigation, EWMH replies and child cleanup.

| Median, six launches per policy | Preceding commit | Shared sources |
| --- | ---: | ---: |
| Window | 6,153.2705 ms | 6,216.1575 ms |
| Local document / JavaScript title | 12,824.9050 ms | 12,638.1135 ms |
| HTTPS navigation | 2,065.4800 ms | 2,037.4985 ms |
| Loaded EWMH reply, 60 observations per policy | 4.3665 ms | 4.5340 ms |

Window time is 1.02% longer. Single-app startup and steady responses are not
shown to improve. Loaded-reply maxima are 17.726 / 107.296 ms; the larger
candidate outlier is retained, not hidden by the median. This is not a claim
of regression-free tail latency or practical/commercial-OS-class responsiveness.
The concurrent construction result and ordinary browser result are different
workloads and must not be pooled into one speedup.

## Final correctness and retained state

Actual x86_64/Rosetta tests cover 42 continuation cases and all 82 loader/cache
cases with streamed construction explicitly enabled. The default ARM host
continuation suite passes 25 cases. New cases cover creator/follower/all-user
cancellation, ready-source cleanup, failed append without replay, independent
retry, per-FD final checks, different versions/sizes/protections, joining
rollback, worker failure, arena reuse and growth with 20 distinct live sources.
Linux builds for x86_64 and AArch64; the shared FreeBSD loader builds too.

The committed `source-cohort.c` strengthens byte checking beyond the frozen
timing fixture: every 2-MiB piece has a different marker, and each file version
uses a different pattern. Its final executable hash is
`819cc71f2c37513bbebe12a7170638287c8b7340e179b8c7e6c59406dc794caa`.
A separate final snapshot VM passes this strengthened fixture plus shared-VM
FD reuse/fork, small waits, fixed sparse ELF remap/fork/COW, concurrent mappers
and all 24 cancellation trials. Its timing is not pooled with the old fixture.
These optional fixtures do not enlarge the default Debian package set.

An additional `-DSOURCE_COHORT_EVICTION` build holds all four aliases while
the parent constructs six distinct additional 96-MiB sources against the
unchanged 512-MiB retention budget. Readers then recheck every marker and
perform the private write. Both normal and separate diagnostic runs pass.
The diagnostic shows the original source at `0x10ac5000`, acknowledged
completed retention of all pressure sources within the budget, and a later
source beginning at that same recycled owner address before readers proceed.
This checks readable/COW backing after source-owner retirement and native VA
reuse, not only cleanup when no guest mappings remain. Its fixture hash is
`6a1cc589c460e689411a3e48357c9e997b3631e2264aad30e529c1d01e4e2cce`;
the separate diagnostic executable is
`34614771fb8276a60634a54deb8e517ae1d74df6e0c79621d9c85cbce635b69c`.
Neither run is included in a performance table.

All raw scripts, hashes, normal producer logs and separate serial diagnostics
are under `out/vm-peers-8t4X3i/source-cohort-*`. Producers are collected before
image reuse. The canonical build and the single owned image contain the final
normal shared executable, with no diagnostic option left enabled. Kernel and
Booter are read back and remain respectively
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`
and `ed4c86399ee3ec9398937714387cf60542e9cb4914b1907637fab1dacef47f60`.
User images, USB captures and recovery data remain untouched.
