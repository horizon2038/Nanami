# Retain the expensive readonly working set

These are historical 256-MiB measurements. The later completed-source path and
its separately measured 512-MiB retention policy are recorded in
[completed-file-sources.md](completed-file-sources.md).

The measurements below belong to the exact recorded binaries. A follow-up
found that continuation admission still referred to the retention budget:
64–256-MiB uncached files could take the synchronous path after this change.
That separate regression and its fix are recorded in
[deferred-file-mmap.md](deferred-file-mmap.md#retention-independent-admission).
Do not treat the table below as proof of continuation fairness in those builds.

The preceding hot/cold metadata change improved a lookup but did not materially
shorten Surf startup. A diagnostic run of one desktop boot, three stock Surf
launches and cleanup therefore recorded every mmap-cache hit/fill/admission.
It uses the unchanged Kernel/Alpha and an owned snapshot image, not a user disk.
The diagnostic build is not used for normal elapsed-time comparisons.

## Evidence and policy

The trace contains 2,050 successful snapshot fills, 2,959 hits and
2,181,436,289 bytes of filled file payload. These are snapshot construction
bytes, not disk-read counts: VFS can satisfy reads from RAM. There are 306
distinct admitted inodes. Their maximum observed sizes total about 269.25 MiB;
this excludes files too large for admission. Repeated unchanged identities
account for 1,653 fills. Changed identity tokens account for only 91 repeat
fills / 37,023,245 bytes, about 1.7% of the filled payload.

The repeatedly reconstructed files include JavaScriptCore (32,417,936 bytes,
nine fills), ICU data (31,864,368 bytes, nine fills), Gallium (42,565,904 bytes,
six fills) and Z3 (27,751,664 bytes, six fills). Their identities stay unchanged
through these reconstructions. The ext2 version-table hypothesis is therefore
not the main explanation; no filesystem identity implementation is changed.

A mmap-only LRU replay, excluding unlogged exec/interpreter operations, predicts
2,045 fills / 2,078.11 MiB at 128 slots / 64 MiB and still 1,941 fills /
2,039.45 MiB at 128 slots / 256 MiB. Increasing bytes alone does not resolve
slot pressure. This replay guides the trial; it is not a measured app speedup.

The new Linux policy keeps 128 owner slots and the existing indexes. When 16
small-capacity owners are already retained, a cold readonly mmap below 256 KiB
bypasses optional snapshot construction and uses the ordinary positioned-read
mapping path. Existing hits, exec/interpreter admission and writable cold fills
are unchanged. The bounded scan reads only the small hot records, allocates
nothing and stops after finding 16 qualifying owners. Retiring/quarantined
small owners still count because they have not acknowledged freeing a slot.

Immutable snapshot retention rises from 64 to 256 MiB. A single mapping fill
still cannot exceed 64 MiB; larger requests keep their existing asynchronous /
uncached path. This is a cache-retention budget, not an application mmap limit.
The 2-MiB exec/writable admission limit and exact ownership accounting remain.
No cache refill, mutation of immutable payload, extra owner slots or enlarged
standard image is introduced. The source-stream constructor remains opt-in.

`large-readonly-cache` is a default feature of Alter/Linux and the host test
package, not Alter/FreeBSD. The old policy remains available through
`NANAMI_CACHE_LARGE_READONLY=0` or disabling that feature. Explicit immutable
storage opt-out retains the old 64-MiB legacy policy on either architecture.
Declaring the optional feature in FreeBSD keeps shared-source configuration
checks valid without changing its defaults. Kernel, Alpha and ABI crates are
unchanged.

## Correctness and resource checks

The full host suite passes 3,226 tests across 173 targets (25 opt-in tests
ignored). The image-cache suite passes 71 tests each with immutable mapped and
unmapped sources and with the feature disabled. Explicit streaming passes all
74 tests. The original failure/ownership matrices continue to cover changed
versions, short reads, sealing errors, uncertain release, protected main ELF,
multi-victim retirement and retry. The streamed retirement fixture now exceeds
the small-file admission threshold, so it tests retirement rather than an
intentional admission bypass. No failure assertion is replaced with success.

New tests cover quota bypass without construction or payload I/O, warm small
hits, writable admission, larger readonly admission, retiring/quarantined slot
accounting and the unchanged per-fill size bound. Pressure fixtures fill the
configured byte budget without exceeding 128 slots or the 64-MiB per-owner
limit; their four coldest 1-MiB owners remain identical in both policies.

Alter/Linux builds for x86_64 and AArch64; Alter/FreeBSD's shared loader builds.
The final native candidate passes SysV construction, mixed-protection shared
inheritance, concurrent mmap and 32-MiB fixed-remap/fork/COW/EOF checks. The new
`tests/alter-linux/cache-small-files.c` additionally checks 48 distinct small
disk files through close/unlink, fork, private writes and EOF zero
padding. It is a manually injected test fixture, not a default image package.

Raw logs, runner scripts and frozen binaries are under
`out/vm-peers-8t4X3i/large-readonly-*`; the preceding diagnostic run is
`version-churn-profile-*`. All native runs use the same single owned image
with snapshot-only guest writes. There is no additional full image copy.

## Final normal Surf comparison

The baseline and candidate are built from the same final source; only
`NANAMI_CACHE_LARGE_READONLY=0` selects the baseline. Four terminal 4-CPU,
4-GiB x86_64 TCG VMs run baseline/candidate/candidate/baseline, three launches
each. The bytes injected into the owned image are read back and hashed before
each VM. No profiler, diagnostic build, concurrent VM, build or host test runs
during normal timing. All twelve launches pass HTTP, JavaScript callback/title,
HTTPS, EWMH responses and child cleanup; no outlier or failed producer is rerun.

| Median, six launches per policy | Baseline | Candidate |
| --- | ---: | ---: |
| Window | 9,924.720 ms | 7,072.373 ms |
| Local document / JavaScript title | 18,788.377 ms | 15,914.918 ms |
| First ping observed since launch | 11,894.488 ms | 8,028.872 ms |
| Initial browser EWMH roundtrip | 1,200.353 ms | 912.210 ms |
| HTTPS navigation | 2,275.098 ms | 2,076.554 ms |
| Loaded EWMH roundtrip, 60 samples per policy | 4.631 ms | 4.5435 ms |

Window time is 28.74% shorter; document/title time is 15.29% shorter. The first
ping since launch and initial browser roundtrip are different observations and
must not be added. Loaded-response medians are close: there is no broad claim
of faster steady-state rendering or input from that row. Loaded maxima are
122.713 / 18.199 ms; both are retained, not discarded or treated as universal
tail-latency guarantees.

All window samples in producer order:

- Baseline: 9444.718 / 11161.601 / 10118.696 / 9435.802 / 11473.451 / 9730.744 ms.
- Candidate: 7911.625 / 7088.166 / 6974.531 / 7871.728 / 7056.580 / 6795.772 ms.

All document/title samples in producer order:

- Baseline: 17815.819 / 19201.734 / 19548.568 / 17669.709 / 29525.684 / 18375.020 ms.
- Candidate: 16235.931 / 14801.340 / 15593.904 / 16382.112 / 13815.907 / 21535.177 ms.

Final post-close free RAM is 2,849,444 / 2,840,884 KiB in baseline VMs and
2,613,792 / 2,623,652 KiB in candidates. The candidate intentionally retains
more reusable snapshot RAM; the lower free count is a measured cost, not an
RSS or leak-freedom claim. Both candidates still have over 2.49 GiB free in
this 4-GiB fixture. This is not proof of behavior under arbitrary RAM pressure.

Baseline ELF: `91d9bd50123beb1467490ebd5ca06e55bfcfffd0e909401b10bbc0b60dc3457d`.
Candidate ELF: `6f08699e28328e51270350f4888562eb4677c5f07a882589268a2ec90e1ffef2`.
Unchanged Kernel: `42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.
Unchanged Booter: `ed4c86399ee3ec9398937714387cf60542e9cb4914b1907637fab1dacef47f60`.
New small-file fixture: `c91e6ed03f624cc0ba182d09225c2ef79a6ead9fe8f7f30f334c6237764e9230`.
Raw final producers and runner are `large-readonly-final-surf-*` and
`run-large-readonly-final-surf.py` in the owned evidence directory. The earlier
two-VM pilot also passes, but its timing samples are not pooled into this table.

The result is a verified TCG startup improvement, not proof of practical
real-hardware latency or commercial-OS parity. Startup remains expensive.

## Post-change diagnostic check

After all normal timing producers terminate, a separate diagnostic candidate
runs the same desktop boot, three Surf launches and cleanup with all mmap-cache
messages enabled. All three launches pass the same functional guards.

| Successful snapshot construction | Baseline | Candidate |
| --- | ---: | ---: |
| Fills | 2,050 | 145 |
| Filled file payload, bytes | 2,181,436,289 | 300,645,588 |
| Repeat fills of the same inode/token | 1,653 | 0 |
| Repeat fills with a changed token | 91 | 29 |
| Maximum retained capacity, bytes | 67,108,864 | 268,419,072 |

Snapshot payload construction drops 86.22%. JavaScriptCore, ICU, Gallium and
Z3 each fill once in the candidate instead of nine/nine/six/six times. Cold
small mappings that bypass the cache still perform ordinary reads/guest
initialization; these, unlogged exec fills, and files above the synchronous
admission limit are **not counted** by this diagnostic. The table therefore
does not claim an 86% reduction of all copies, all disk I/O or app CPU time.

The original serial trace is retained as `version-churn-profile.serial.log`;
the candidate is `large-readonly-profile.serial.log`. Diagnostic ELF hashes are
`34db6490b949f7f737b05eaffb1bb2503813d5d951d8620ce755fb4082791e53` and
`d04830784cab8ea21897adaf5d43b6b2eafa6e5acaee99e5ecba645139927685`.
Their timing is not pooled into the normal comparison above. The normal
default build and the owned image are restored to the measured candidate.
