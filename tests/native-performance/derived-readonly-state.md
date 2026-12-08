# Remove eagerly maintained duplicate readonly state

The preceding exact-Alpha TCG startup capture identifies
`VmSpace::update_readonly_backing` as the largest matched userland function.
Translation-table saturation makes those weights diagnostic samples, not
complete instruction counts or CPU accounting (`permission-word-after-tcg*`).

The bitmap duplicates a predicate already represented by Frame presence,
logical permissions and mapping uncertainty. Every Frame/permission mutation
maintained it, including another presence lookup for rights1 and a separate
BTree update/removal. Its sole production reader is the non-immutable-source
branch of snapshot admission; immutable source objects use a separate query.

Remove the bitmap and its mutation work. `readonly_backed_range` now derives
exact rights1, Frame coverage and confirmed state through the existing
`backed_range_with_permissions` query. Dense coverage traverses its existing
ordered words once instead of finding each word from the root. Sparse fallback
is restricted to missing dense words: unrelated unaligned scalar rows in a
dense word are not scanned. No new index, cached proof, payload copy or guest
memory limit is introduced. Production VM code is 63 lines shorter.

Whole-word logical permission assignment no longer needs a Frame/uncertainty
preflight solely to maintain derived bits. It still cleans aligned scalar
exceptions and synchronously clears deferred-pending bits for rights0.
Actual Frame ownership, device provenance, source admission, mapping ACKs,
COW and peer-retirement checks are unchanged. Uncertainty remains independent
and cannot grant access. Kernel and ABI code are untouched.

## Validation

Release host suites pass 783 tests on x86_64/Rosetta and 758 on AArch64,
with 11 opt-in tests ignored on each. Targets are `vm-index`, `core-process`,
`alpha-private-pages`, `alpha-copy-window`, `physical-memory` and
`alpha-shared-zero`. Both native Alpha architectures cross-build successfully.

The old internal-bitmap-equality test is replaced with independent Frame,
rights, uncertainty and table-readiness models over 12,000 mutations. The
20,000-mutation range test now uses scalar point-query expectations rather
than comparing two names for the same query. Existing sparse/dense, hole,
unaligned/maximum-key, descriptor0/MAX, rights-before-Frame, deferred-page,
no-allocation and retirement matrices remain. A new mechanism test proves
whole-word rights need zero Frame point queries even with no backing and an
uncertain page, without publishing presence or clearing uncertainty.

The previous committed VM source also passes the same 72 VM semantic tests,
with 5 opt-in tests ignored. Only the new zero-point-query mechanism assertion
is filtered out: the old implementation intentionally performs those queries.
The old source and its existing device/permission test modules are frozen
separately for this control; no production comparison flag is added.

## Host mechanism tradeoff

Frozen old/new/new/old binaries perform 131,072 permission updates and 1,000
readonly queries per case. No build, test or VM overlaps the measurement.
Checksums agree. These are metadata-only host measurements, not guest IPC,
capability, application startup or hardware latency results.

| Pages | Update median, old/new ms | Whole-range queries, old/new ms | Setup live bytes, old/new |
| ---: | ---: | ---: | ---: |
|64|1.600792 /1.0233335|0.009708 /0.068875|1912 /1720|
|4096|2.3389375 /1.1002500|0.115312 /0.569771|43600 /41584|
|16384|2.9357710 /1.0986455|0.434542 /2.1364165|175856 /167216|

Updates are about 36–63% shorter; eager derived-state allocations disappear.
Full-range queries regress about 5–7 times because they now inspect current
authoritative structures rather than a maintained answer. Single-page query
medians are 0.0102915 /0.0105420, 0.0370625 /0.0145830 and
0.0208960 /0.0173125 ms per 1,000 queries. Both positive and negative cases
are retained; read-heavy workloads must not be advertised as a universal win.

Raw evidence and owned runners use `out/vm-peers-8t4X3i/readonly-*`.

## Stock Surf result

Previous and candidate normal Alpha builds run old/new/new/old, three stock
Surf launches per four-CPU/4-GiB x86_64 TCG snapshot VM. Kernel, Alter, services,
guest packages and configuration are identical. Booter/Alter bytes are read
back and hashed between terminal producers. No host build/test, second VM
or profiler overlaps normal timing. All 12 launches pass window discovery,
HTTP/JavaScript callback/title, HTTPS, EWMH replies and cleanup. Six startup
samples per variant come from two VMs, not six independent boots; each variant
has 60 loaded replies. Cold samples and outliers are retained.

| Elapsed median, ms | Previous normal | No derived bitmap |
| --- | ---: | ---: |
| Window visible |5456.6465|5470.9215|
| First event-loop reply since launch |6006.2965|6024.7545|
| Document/JavaScript title |10695.2520|10652.8515|
| HTTPS title/navigation |1460.2275|1489.8080|
| Initial event-loop RTT |321.9360|474.3010|
| Loaded event-loop RTT |3.5930|4.1760|
| Post-HTTPS event-loop RTT |46.1620|27.7560|

There is **no demonstrated whole-browser startup gain**: window median is
about 0.26% worse and document/title about 0.40% shorter. Initial, loaded and
HTTPS-title medians are worse. Loaded maxima are 10.293 /10.027 ms;
post-HTTPS maxima are 110.108 /103.910 ms. A post-title response is not
steady-state rendering or input/paint latency. The benefit demonstrated here
is less eager metadata work and memory, not a universal responsiveness gain
or practical-hardware/commercial-OS parity.

Window samples in producer order, ms:

- Previous: 7652.392 /5446.746 /5144.387 /7502.892 /5466.547 /5129.762.
- Candidate: 7365.253 /5440.663 /5117.416 /7503.846 /5501.180 /5132.904.

Normal Alpha/Booter SHA256:
`f4ef37df11c58ad3d391ccdc3d8ca005531572e152293191418ee5ea3bf02e81` /
`88b46ff1b89041982fa3ff748454920376ed4b096f2221391c7850dd217999c3`.
Previous normal Alpha/Booter:
`9e9bdadf943d7b6b72eb57248fa46c993508bb672d1939d12682b90b32de5d0a` /
`a2a809e2ff9269cb0a924dbe2df6ec8d20fcb8ab802bca1e493d539242c7b7e5`.
Unchanged Alter/Kernel:
`421f346d56d9a1fb75228a94a3eadb187169f61fca595a6f1ec0f15e335ed33e` /
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.
Raw normal logs and analysis are `readonly-surf-{baseline,candidate}-{a,b}.log`,
`readonly-surf-comparison.log` and `readonly-surf-analysis.json`.

The candidate passes all six native source-cohort, live-source-peer,
small-wait, streamed-ELF, mmap-cohort and cancellation/reap fixtures in a
separate snapshot VM (`readonly-six-fixture.log`). Private-write isolation
and ownership recovery remain checked, not just successful startup.

## Separate full-system diagnostic

After normal timing, another snapshot VM uses the preceding TCG protocol.
HTTP/JS/title/HTTPS/EWMH guards pass; normal Alter and session bytes are
restored and hashed after the producer exits. Exact-Alpha full-TB fingerprints
match 249 rows and exclude 23 mismatches. The table saturates and drops
503,821 phase translations. The removed readonly updater is absent;
allocation/reference handling now leads the matched Alpha list. This is
diagnostic path evidence, not a complete instruction reduction percentage.
Raw profile, acknowledged boundaries, serial and attribution are
`readonly-after-tcg*`.

Do not restrict the next investigation to Alpha. Read-only extraction of the
actual guest libc and interpreter allows byte matching of other hot blocks.
At the interpreter's configured load bias 0x60000000, 24 full TBs match with
zero mismatches, including its GNU-hash bloom/search loop at ELF VA 0xa24f.
For libc, the previously observed hot TB has one aligned full-byte match at
ELF VA 0x163540, suggesting load bias 0x1004ad000. Against the new capture this
bias matches four TBs and excludes one mismatch. The hot block repeats four
YMM stores of one broadcast byte per iteration: bulk filling, not a claimed
distinct-byte or committed-memory total. Stripped symbols do not identify its
caller; the nearest exported symbol's name is not a reliable function name.

These profiles aggregate code and addresses, not process identity. Neither
loop is proven to be an Alter bug. Process/call-site attribution of this guest
work is now needed alongside Alpha optimization. The preserved ELF SHA256s
are `cc7377e8816cefadbb4ee083f5387f67a4a883d90bc273160842a6ac075af662`
(libc) and `8642358c60bdf4579911381070c69cc7b1a447809b73d483ce799c4421609d21`
(interpreter); raw matches and disassembly are `readonly-after-{libc,ld}-analysis.log`
and `readonly-{libc,ld}-hotblocks.txt`. No Kernel changes are involved.

After every associated build/test/VM producer exits and is collected,
313,636 allocated KiB of temporary host targets, comparison executables,
reproducible baseline-source copies and duplicate media readbacks are retired
(`readonly-retired.txt`). Current/previous normal artifacts, recovery,
raw diagnostic evidence, guest ELFs and the owned image are retained.
No user image, USB filesystem or guest data is removed.
