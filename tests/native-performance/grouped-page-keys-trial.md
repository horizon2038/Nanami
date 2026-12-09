# Rejected grouped physical-page lookup indexes

None of these three indexes is shipped. All ownership-prototype production
and test changes were restored to `12b0de9` after their producers terminated
and were collected. Kernel/ABI source and Git history were not changed. This
work does not demonstrate practical hardware or commercial-OS performance.

## Designs and correctness

The accepted profile identifies substantial exact ownership lookup/registration
work. These trials grouped lookup heads for 64 adjacent virtual pages while
retaining every existing 112-byte ownership Node, full-width allocation field,
physical count, chain order, COW identity and release acknowledgement. They
were not one ownership record per word, nor a reduction in mapping IPCs.
Arrays were admitted for at least 16 distinct pages in a word. Sparse,
unaligned and multi-page extent keys retained ordinary records. Optional
allocation failure discarded only the affected owner's acceleration, never
its ownership or RAM references. Duplicate keys retained the original
newest-chain selection. Recycled hints checked complete owner/word identity.

The first shape used a separate word-key directory. It passes 783 related
AArch64 and 808 x86_64/Rosetta tests, with 15 opt-in cases ignored per host.
The final shapes pass 787/812, with 15 ignored. Coverage includes full-width
VA/PID keys, duplicate/state migration, partial release failures, COW, ten
thousand churn operations, recycled nodes/words and actual allocator failures.
The final unified directory also catches fallible promotion during initial
publication and clears the whole partial optional prefix on failure.

The second shape put tagged scalar-node/word handles in the existing bucket
array. Tags encoded only private metadata ordinals, never VAs, PFNs or caps;
Node size and all ownership fields remained unchanged. However, normalizing
scalar hashes to word bases concentrated partially populated words. With
eight pages per word, 262,144 queries inspected 2,466,816 nodes instead of
653,872. This shape was rejected before a VM run. Its intermediate compile
and fixture failures remain separate from the final passing tests.

The third shape retained full-VA scalar hashes. Positive scalar queries could
finish in the original bucket; warm dense-word hints used the head array.
Word misses used the same unified buckets, not a second directory. Dense bulk
admission migrated all 64 exact keys, both states and every duplicate after
storage preflight. Single-page growth retained full hashes instead of creating
an artificially long word chain. The partial-word inspection cliff disappeared.

## Metadata savings are not whole-application performance

The final instrumented host test makes 262,144 positive queries over 32,768
pages. Same-source enabled/disabled executables run old-new-new-old. These
tests include test-only visit counters and exclude guest IPC and RAM payloads;
their timings are not production CPU or hardware measurements.

| VA stride in pages | Nodes disabled → enabled | Index capacity disabled → enabled |
| --- | ---: | ---: |
| 1 | 636,368 → 262,144 | 204,888 → 290,520 B |
| 4 | 667,968 → 262,144 | 188,504 → 1,162,328 B |
| 8 | 653,872 → 653,872 | 196,696 → 196,696 B |
| 64 | 681,744 → 681,744 | 180,312 → 180,312 B |

Capacity is reserved index storage, not RSS or total ownership memory. All
checksums agree. Dense-query improvements come with construction and memory
costs; quarter-full words are particularly expensive. Cold samples and timing
variation remain in `page-fullkey-host-abba.log`.

The design exploration consulted the dense integer-index/cache-locality
discussion in [Linux XArray](https://docs.kernel.org/core-api/xarray.html) and
the memory-object/range interface in [L4Re Dataspace](https://l4re.org/doc/classL4Re_1_1Dataspace.html).
Neither is a claim that this prototype implements XArray, has L4Re's kernel
mapping facilities, or can change Nanami's ownership/permission contract.

## Ordinary stock Surf comparisons

Each shape below has four four-CPU/4-GiB x86 TCG snapshot VMs, three launches
per VM, two VMs and six launches per variant. No build, profiler or second VM
overlaps timing. Exact Alpha/Booter/Kernel/Alter, session and Xorg bytes are
verified. Browser packages/features are unmodified. All 24 launches pass
HTTP/JavaScript/title, HTTPS and EWMH response gates. Neither shape needs an
additional pixel/input acceptance run because both are rejected.

| Shape / order | Window median old → trial | Document median old → trial | Loaded RTT median / max old → trial |
| --- | ---: | ---: | ---: |
| Separate directory / old-new-new-old | 5320.665 → 5426.161 ms | 10417.150 → 10543.398 ms | 4.748 / 12.117 → 4.897 / 14.123 ms |
| Unified full-key / new-old-old-new | 5617.674 → 6199.189 ms | 10720.596 → 12200.368 ms | 5.328 / 37.548 → 5.307 / 17.441 ms |

The final shape regresses window/document medians by about 10.4%/13.8%.
Post-HTTPS response median/max also worsens 20.324/79.703 → 56.078/128.046 ms.
Cold window samples are 7827.012/7172.513 ms old and 8636.801/7111.839 ms trial;
all warm samples and slow tails remain in JSON, not discarded. Six launches
from two VMs do not establish a precise population effect, but these results
do not justify shipping the extra structure. Smaller lookup counts were not
enough. Both first and third shapes also pass the six concurrent source/fork/
wait/ELF/mmap/cancellation fixtures and the file-mapping fixture.

## Restoration and evidence

Evidence is under `out/vm-peers-8t4X3i/`. Prefixes `page-lookup`, `page-unified`
and `page-fullkey` identify the shapes. Source patches are relative to
`12b0de9`; each requires its matching untracked module snapshot as well:

- First patch: `031ce9d5e039096896d3be77d2ed62fb352a3ba4bc2534d51dacf1c3602ea06c`;
  module: `f202b91ab3125d01cc0ed1286d8c2107c611c7024f05e1aecabc4ecdbbf5e1cd`.
- Normalized patch: `cd0b6aa829244330ccb181c8f40b023316ea50c60161a6ab659593535f82020d`;
  module: `5c93667506617dfb78dd5335599699890a4ae74ff17a24bde8207fbf1a4b8bcb`.
- Full-key patch: `0522d1db250dc3cd2c04da0546af1b6ccdeabcea2a9647683b49dde7fadffd19`;
  module: `5c93667506617dfb78dd5335599699890a4ae74ff17a24bde8207fbf1a4b8bcb`.

Frozen Alpha/Booter hashes are recorded in the retirement manifest and
`monotonic-scope-progress.json`. Restored x86 Alpha rebuilding reproduces
`2c572eba6b2bbd79da58fdc5f23d572a1e6a00f76becb39540a1555c3bdc5bdb`.
Restored related suites pass 776 AArch64 and 801 x86_64 tests, with 13 ignored
per architecture. Canonical/image Booter is restored to
`c82be2a59b3158674c75666728427e340f283981af198b62438facf7f7764276`;
normal image Alter remains `1345edea2f520a67fdfcfb119f67937dc377c1e50bed6db6591166ddf8bb374b`
and Kernel remains `42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.
User images and USB media were not opened.

`page-key-trials-retired.json` records the hash/lsof-checked retirement of
eight rejected/duplicate ELFs, six frozen host-benchmark executables, thirteen
duplicate firmware-variable files and three redundant extraction artifacts:
30 files, 61,791,484 logical bytes, not an APFS free-space claim. Both accepted
Alpha/Booter pairs, the sole image, normal/diagnostic Alter and all source/log
evidence remain. Retired executable runners require rebuilding their inputs.

The next measurement uses timer-service [monotonic syscall scope](monotonic-syscall-scope.md),
not an unverified local counter converted into seconds. Its measured dispatch
interval and unmeasured remainder must stay separate before choosing further
mapping/IPC work. The complete optimization goal remains active.
