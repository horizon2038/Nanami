# Batch eager readonly-snapshot bookkeeping

## Range publication

For a complete aligned 64-page R or RX word, Alpha now uses one
`map_range` when the immutable backing is contiguous and its ready RAM
slots belong to one capability node. A node boundary, unavailable bulk
descriptors, or fragmented backing keeps the per-page MAP loop. Both
paths establish the table and record the pending backing before publication.
Longer mappings continue through subsequent words and partial tails.

Only an acknowledged prefix receives logical permissions. An ordinary
partial failure leaves the failing page uncertain. A fatal reply can
invalidate the acknowledgement for the entire attempted prefix. An
inconsistent length can leave all 64 leaves uncertain. Alias references
remain owned for cleanup in each case. No failed range is replayed.

The `core-process` tests count range calls separately from the individual
PTEs in the simulated kernel. They exercise both rights, a node boundary,
before- and after-install errors, and malformed completion counts.

## Original bookkeeping change and its measurements

Nanami's userland Alpha already records deferred immutable source backing in
64-page words. Eager private R/RX snapshots now use the same existing word
structures instead of repeating Frame insertion, sharing-bit updates and
permission-plane publication for every page. This changes no Kernel source,
Kernel ABI, cache budget, application packages or permanent VM fields.

Source admission still checks current immutable ownership, exact RAM references
and ready pool Frames before target publication. Contiguous sources resolve a
ready Frame range once per word; fragmented/unavailable ranges retain scalar
resolution. One aligned word fits inside a512-page leaf-table region. Ensure
its table, record initialized backing with logical rights0, publish sharing,
and retain the existing table-readiness hint. Record the first Frame through
the ordinary tracker once. No new readiness is inferred merely from backing.
Each original leaf MAP still occurs in the same VA order with the same rights;
after all64 acknowledgements, publish the uniform logical permission word.
There is no extra file-data copy. The bounded stack array contains Frame
descriptors, not staged file bytes;64 is a work group, not a mapping-size limit.

On a failed MAP, discard only metadata for that word's unattempted suffix,
restore the scalar logical-rights prefix and mark the failed page uncertain,
including a possible post-install error. Do not release RAM or references.
Every alias in the original complete request remains independently owned for
ordinary range/root cleanup. Small/unaligned tails and partial eager prefixes
keep the scalar path. Deferred construction/population is unchanged. Set
`NANAMI_EAGER_SNAPSHOT_WORDS=0` to retain the earlier eager bookkeeping.

The small-page recording helper preserves existing table hints; the original
huge-leaf preparation API still invalidates them. A test warms eight regions,
records all unused words in one region and checks that every hint survives,
while recording in a cold region creates no readiness. Conflicts and malformed
bounds remain rejected. This avoids needlessly cycling the existing hint ring.

## Validation

Final x86_64/Rosetta and AArch64 Release suites each pass696 tests, with11
existing opt-in tests ignored: core-process410, private pages209 and VM-index77.
The disabled x86_64 core suite passes410, with4 ignored. Alpha cross-builds on
both architectures and the x86_64 Booter builds. Only x86_64 executes in QEMU;
the existing file-mapping fixture passes actual fork/COW, thread, signal,
private/shared-source and demand-backed mapping cases. Initial fixture import
and unaligned-word-count expectation failures remain in separate raw logs.

Production-handler models cover sizes1/63/64/65/128/513, offsets0/1/31/63 pages,
both R and RX, original MAP order/count/attributes, current source bytes and
exact presence/sharing/deferred/uncertain flags. Physical allocation and
file-data copy counts do not increase. Before/after-install MAP failures at
0/1/31/32/63/64/65/127/128/129 retain the exact scalar Frame/rights/uncertainty
prefix and all130 RAM references. Eager prefixes16/64/65/128 and partial ready
range rejection retain existing behavior, including original fallback bytes.

For aligned eager extents, counted individual Frame records change64→1,
65→2,128→2 and513→9; MAPs remain64/65/128/513. These are metadata work counts,
not application speed ratios, CPU accounting or hardware/commercial-OS parity.

Raw builds, tests, guest logs, owned-image injection/readback helpers and
comparison runners are under `out/vm-peers-8t4X3i/eager-words-*`. The sole owned
test image is reused only between collected snapshot VM producers; no user
image or USB is a writable test target. Kernel/Alter/archive/session/Xorg inputs
remain unchanged. Normal comparisons exclude profilers, concurrent builds,
host tests and other VMs. Diagnostic event counts are separate from timings.

## Ordinary Surf comparisons

An initial12-launch pilot used the word constructor before preserving warm
table hints. Window median changed5464.088→5422.899ms, but document readiness
changed10522.184→10612.173ms. It does not establish a startup improvement.
Its separate whole-VM census observes196 requests/3714 eager words, comprising
237696 pages. Of those words,748 are R and2966 RX. The mechanism replaces63
individual Frame records per word, implying233982 fewer such records in that
census, not a measured CPU-time/Kernel-call percentage or unique-memory count.

The final hint-preserving build is compared against the preceding accepted
normal Alpha in four fresh4-CPU/4-GiB TCG snapshot VMs, old/new/new/old, with
three stock Surf launches each. All twelve HTTP/JavaScript/title/HTTPS/EWMH
and browser-parent termination/wait checks pass. Each variant's six launches
come from two boots, not six independent machines. All samples and outliers
are retained; loaded RTT has60 samples per variant.

| Median endpoint | Previous normal | Final word build |
| --- | ---: | ---: |
| Window |5472.931ms|5383.241ms|
| First reply since launch |5985.714ms|5953.759ms|
| Document title |10620.395ms|10417.401ms|
| HTTPS title |1505.765ms|1514.027ms|
| Initial event-loop RTT |460.657ms|496.785ms|
| Loaded event-loop RTT |3.496ms|3.951ms|
| Post-HTTPS event-loop RTT |43.868ms|24.672ms|

Window/document medians are about1.64%/1.91% lower in this cohort. HTTPS,
initial RTT and loaded RTT are worse. Loaded maxima change7.397→9.609ms,
initial509.005→577.390ms and post-HTTPS83.259→55.201ms. These small observations
do not establish a substantial whole-browser gain, universal responsiveness,
paint/input latency, real-hardware speed or commercial-OS parity. The accepted
mechanism removes repeated bookkeeping; practical performance remains open.

Previous normal Alpha/Booter:
`9d778c95f367537b12bff2a61af4426b0727710088d788eee60f44d30e5331ed` /
`e7fbdce4810125c712f971a943e215d500c086f7fcf7a574a58d93958a6fcbe8`.
Final normal Alpha/Booter:
`b1910891f7d10a2b9a820363bf44d0b7cd742dfd13233f91ad5c222a82488c1d` /
`83f7195362209685d1b6c9f9950d7c995a42e59ee0e58c09f6a1b07c2d906922`.
Both use Alter `1345edea2f520a67fdfcfb119f67937dc377c1e50bed6db6591166ddf8bb374b`
and Kernel `42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.

A separate final diagnostic VM passes all three sessions and observes196
requests/3773 words/241472 word pages:808 R words and2965 RX words. The resulting
mechanism-based estimate is237699 fewer individual Frame records in those
words. The same whole-VM/non-CPU/non-unique-memory limitations apply. This
diagnostic overlaps host verification builds; its elapsed values are excluded.
The normal Alpha and Booter are rebuilt afterward and match the measured
normal hashes exactly. Image injection/readback restores that pair; Alter,
Kernel and initramfs archive bytes remain unchanged.

After all producers terminate and are collected,865 disposable native build
cache files (278.7MiB reported by Cargo), superseded trial ELF copies and
duplicate firmware copies are retired. `eager-words-retired.json` records the
last49,767,144 logical bytes and hashes; earlier rejected COW cleanup records
another41,790,696 bytes in `cow-trials-retired.json`. APFS sharing means these
figures do not guarantee an identical increase in physical free space.
Current/previous accepted pairs, one firmware representative, source, raw
evidence and the sole owned image remain. Historical runners referencing
retired ELFs need their binaries rebuilt. User images and USB are untouched.
