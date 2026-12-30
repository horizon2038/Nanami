# Batched inheritance of shared RAM in an unpublished fork child

The fork constructor replaces the child's private copies of shared RAM with
aliases to the parent's backing pages. For each run of up to 17 valid pages
it releases the child's pages, resolves the backing pages and issues one
SHARE request. A protection run can continue across several batches.
There is no payload copy in this path. Alpha retains a separate owner for
each page.

For N > 1 valid, already backed pages with uniform rights and no EOF holes,
the original constructor used 3N mapping requests. Batching SHARE and
protection reduced this to N + ceil(N/17) + 1. Batching releases brings the
count to 2 × ceil(N/17) + 1 when both vector operations are supported.
These counts exclude the cached support queries. The implementation reuses
the existing Alpha protocol and requires no kernel changes.

## Publication, rights and ownership

`fork::sys_fork` calls `memfd::inherit` on a suspended child. It resumes
the child only after files, mappings, inherited signals, SysV bookkeeping
and TID handling succeed. CLONE_VM threads take a separate path.

A failed request can leave a different prefix of mappings in the child.
Fork cleanup forgets that child's memory-file records and discards its root.
Neither a partial completion nor a lost or malformed reply causes a retry.
A failed release prevents the corresponding SHARE. Missing release support
keeps scalar releases, and missing SHARE support keeps one-page batches.
The parent retains the original ownership, bytes and protections.

Page protections are sampled at exactly the original child page starts,
including first-match fallback for overlapping/legacy VMAs. Jumping straight to
one selected VMA's end would incorrectly skip a higher-precedence interior
entry. Equal rights coalesce, but readonly, PROT_NONE and RX transitions remain
distinct. One-page and empty valid ranges keep the original path and need no
new negotiation. For larger shared mappings the constructor releases any
EOF tail in separate batches only after protecting the valid portion.

### Sparse shared mappings

For a demand-paged file or a fixed-size shared memfd, fork walks the
parent VM group's resident addresses within the valid part of the mapping.
The final partial page counts as one page. The walk stops at each gap and
leaves it for the first access. A singleton uses the one-page operation.
Longer runs share the same batching code as ordinary shared RAM, with the
file offset adjusted to the beginning of the run.

An incomplete parent alias stops the fork. In the unpublished child a run
stays pending until every SHARE and protection request has succeeded.
An error discards the child, including any partially installed prefix.
Private mappings continue to use their existing path.

The `shared-ram-inherit` guest test also maps a 32 MiB sealed memfd at
a nonzero file offset. It touches 63 pages, limits read-ahead with guard
pages, and marks three pages read-only across a SHARE boundary. The child
checks the data and modifies both existing pages and a previously untouched
page. A second child must receive SIGSEGV on a protected write.

A four-vCPU Nanami KVM run alternated the two paths after one warm-up
on the same boot. For the first fork in this test, eight samples per path
gave a median of 1.93 ms for one-page inheritance and 1.36 ms for batched
inheritance. The elapsed time includes creating the child. This measurement
covers the freestanding test, independent of browser frame timing.

## Release batching during fork

The host tests inject a failed support query, unsupported service, malformed
completion and a lost response after every possible prefix of each release.
They verify the number of SHARE calls and the parent's frame identities,
contents and protections. They also cover inherited renderer grants that end
before the last requested page. Missing grant pages must fail with `EFAULT`.

A diagnostic Alter/Linux binary switched between the previous scalar release
loop and the new release and backing-page batches in the same four-vCPU
x86_64 KVM guest with 4 GiB of RAM. Both paths retained vector SHARE and
coalesced protection. One warmup was followed by four blocks in ABBA, BAAB,
BAAB and ABBA order. Each run of `tests/alter-linux/shared-ram-inherit.c`
checks both aliases, the partial EOF page and the child's access restrictions.
All 17 runs passed. The table covers the parent's fork syscall, excluding
the subsequent wait.

| Segment bytes | Samples per path | Previous median / max (ms) | Batched median / max (ms) |
| ---: | ---: | ---: | ---: |
| 17 | 8 | 0.259 / 0.468 | 0.238 / 4.358 |
| 69,649 | 8 | 0.537 / 1.309 | 0.414 / 0.474 |
| 4,194,321 | 24 | 22.892 / 34.943 | 18.501 / 34.987 |

For each large alias the constructor now issues 61 release requests for
1,025 pages. The large-case median fell by 19%, while the maximum barely
changed. The one-page path is unchanged. The fixture measures one part of
process creation and cannot predict browser startup or video throughput.

## Earlier SHARE and protection experiment

The following measurements predate batched releases during fork.

### Regression coverage

The original integration assertion is red on the old per-page implementation
and green on the new implementation. The full `linux-readiness` suite passes
140 tests in default, `NANAMI_BATCH_SHARED_INHERIT=0` control, and
`NANAMI_BATCH_SHARED_RAM=0` scalar-service modes. Vector-only fault assertions
run in the default matrix, not inferred from the disabled controls.

The production constructor is tested for mixed rights, first-match overlap,
nonzero file offsets, complete EOF holes and partially valid last-page bytes.
Every release, SHARE and protection failure is injected across batch boundaries;
failed SHARE is checked both before and after an apparent remote commit. Lost
responses after every 0..17-entry prefix and malformed responses stop without
replay. Parent frame identity, permissions and bytes remain intact. Old-service
fallback and failed negotiation are checked separately. Per-page rights
sampling remains; this change does not claim to remove those VMA lookups.

The native `tests/alter-linux/shared-ram-inherit.c` fixture creates RW and
readonly aliases, splits the RW view into R/PROT_NONE/RX regions, forks and
verifies child/parent coherence and EOF tail zeroing. Deliberate child readonly
writes and PROT_NONE reads must terminate with SIGSEGV. Native teardown checks
IPC_RMID and final detach. The unchanged SysV constructor and concurrent-mapper
fixtures run alongside it.

Both normal variants pass native checks. The first functional pair overlapped
the tail of the host test suite and is retained as functional evidence only;
its printed elapsed times are excluded from performance comparisons. Separate
native A/B/B/A timing producers start only after all heavy host/build producers
are confirmed terminal. No native failure or slow timing is rerun until passing.

Control uses identical source with only `NANAMI_BATCH_SHARED_INHERIT=0` changed.
Both variants keep fresh shared-RAM request batching enabled. Only one owned
image is injected and read back between terminal snapshot producers, with no
writes to the original guest image or USB. Normal timing uses no profiler,
diagnostic logging, concurrent build/test or other VM.

Candidate ELF:
`faa578968a11981d45ddc2b93bac9f0ec0185e4430eff61d7ed1382dd9886248`.
Scalar-inheritance control:
`9b4466064d9acdb8d47c4d1d3f299510cb290daae8c67b2566b10d184b8bd85a`.
Native fixture:
`6301361e5941d0e6ba911727514913eb79458c08ab59ca100bf7126d4df1dda5`.
Unchanged Booter:
`ed4c86399ee3ec9398937714387cf60542e9cb4914b1907637fab1dacef47f60`.
Unchanged Kernel:
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.
Raw logs/scripts are retained under `out/vm-peers-8t4X3i/shared-inherit-*`.

### Uncontended native A/B/B/A fork timing

Each of the four producers completed all native guards. There are six large
fork observations per variant, three in each VM, with no discarded outliers.
Each large case maps the same 4-MiB-plus-17-byte segment twice (RW and R); the
RW alias has the protection splits described above. Elapsed fork time ends
when the parent's fork syscall returns, with its child still separately checked
for coherence and eventual successful wait. These are not CPU times or a
general process-creation latency distribution.

| Large shared-RAM fork | Per-page control | Batched inheritance |
| --- | ---: | ---: |
| Median, ms | 457.889 | 190.598 |
| Maximum, ms | 468.146 | 199.929 |

The measured median is 58.37% shorter (about 2.40x the operation rate) for this
fixture. Guest PTE work, initial Alpha fork construction and independent guest
releases still have their existing costs. This alone is not evidence of faster
Surf startup, real-hardware speed or commercial-OS parity.

All large fork samples, ms, in variant execution order:

- Scalar: 465.371, 458.560, 457.218, 468.146, 438.598, 454.654.
- Batched: 199.929, 188.987, 190.129, 197.098, 181.027, 191.067.

The complete final host suite passes 3,213 tests with 25 opt-in/timing cases
ignored, across 173 reported suites. x86_64 and AArch64 Alter/Linux and
x86_64 Alter/FreeBSD release builds succeed. The native fixture passes both
the per-page control and default constructor, including its expected guest
SIGSEGV checks; these are not Kernel faults.

### Normal Surf A/B/B/A comparison

All four normal producers terminated successfully. Both variants passed six
window/HTTP/JavaScript/HTTPS checks and 60 loaded-window replies. This uses
the same x86_64 QEMU TCG four-CPU, 4-GiB, AHCI/NAT setup, with no heavy build,
host test, diagnostic profile or other VM overlapping the comparison. Every
sample and outlier is retained.

| Endpoint | Per-page control, ms | Batched inheritance, ms |
| --- | ---: | ---: |
| Window median | 10174.033 | 10272.1035 |
| First reply endpoint median | 11621.8615 | 11746.1545 |
| Document median | 19184.852 | 19700.3115 |
| HTTPS median | 2160.983 | 2219.0205 |
| Initial browser reply median | 1414.800 | 1299.7185 |
| Initial browser reply maximum | 1656.038 | 2505.724 |
| Loaded reply median | 4.3275 | 4.674 |
| Loaded reply maximum | 23.904 | 109.772 |
| HTTPS reply median | 46.0505 | 46.8425 |
| HTTPS reply maximum | 236.771 | 210.467 |

Window readiness regressed 0.96% and document readiness regressed 2.69% in
this sample. Initial browser reply median improved, but its worst observation
and both loaded reply metrics worsened. The overall browser result is mixed
and **does not establish a startup or responsiveness improvement**. The native
shared-RAM fork result must not be substituted for this application result.

Window samples, ms, in execution order within each variant:

- Control: 10260.469, 10448.217, 10039.167, 9410.720, 11384.708, 10087.597.
- Batched: 9513.500, 10447.485, 10221.722, 9165.745, 11440.215, 10322.485.

Document samples, ms:

- Control: 18552.599, 18751.401, 19618.303, 17926.328, 20485.118, 19754.221.
- Batched: 17340.668, 19527.146, 19873.477, 17153.404, 20139.799, 19971.195.

HTTPS samples, ms:

- Control: 2158.181, 2513.714, 2122.173, 2144.905, 2164.494, 2163.785.
- Batched: 1984.313, 3003.288, 2154.033, 2237.830, 2371.945, 2200.211.

The small native cases have only two observations per variant. One-page fork
times were 2.496/2.237 ms for control and 2.930/1.613 ms for default despite
using the unchanged one-page inheritance path; no small-case speedup is
claimed. The 18-page case was 8.951/9.507 versus 5.646/5.608 ms. The full
native raw outputs retain every other operation's printed timing as well.

The final default release rebuild matches the measured candidate exactly. After
all VM producers terminated, the owned image was restored to that default and
read back; EFI Booter and Kernel readback still match the unchanged hashes
above. Completed host/AArch64 build caches and the previous shared-page-request
comparison ELFs are retired (about 895 MiB of generated files). Current
comparison ELFs, the single image and all raw evidence remain. No source or user
image is deleted; generated caches can be rebuilt.
