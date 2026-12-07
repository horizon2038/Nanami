# Debian file-mapping startup diagnosis

This is a diagnostic result after commits `47e5f9d` and `1dd44cd`, not a new
runtime speedup. Production instrumentation and the cache-size experiment were
withdrawn exactly; the normal Alter ELF is again
`c2e1bcbc111ede81201891e3afb18cbe804bc1478090764b484c7fb6e279c77a`.
The Kernel and its ABI were not changed or operated on with Git.

## Scope and identity

The existing opt-in `syscall-scope` feature brackets stock Surf launch through
its first EWMH reply. One ledger observes the single Alter event loop, including
other guests' handlers and RPC waits in that interval. These are inclusive
local elapsed-counter observations, **not CPU accounting or task CPU usage**.
The packet marks the counter's identity/rate unverified; values below are raw
ticks, not calibrated seconds. No diagnostic build supplies a normal latency
comparison.

Both owned QEMU snapshots use four CPUs, 4 GiB, TCG, AHCI, ordinary networking,
the same Debian rootfs, Alpha and Booter. No host build runs during either VM.
Both finish the stock browser's HTTP/JavaScript, HTTPS and ping checks. Only the
diagnostic Alter is replaced in the rootfs; user images and USB are untouched.

| Executable | SHA-256 |
| --- | --- |
| Normal Kernel | `42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887` |
| Normal Alpha | `32bc27a95e265cb131b8cd6269e3ab070cbd60ffb03fe3020e2698b94003a0c8` |
| Normal Booter | `d42ec4f510307fab536f716763716c1306a36b0bca25963f2f26a69c09e098f7` |
| Existing scope feature only | `692492a3b797f303b9899f5428b37ab218970683dae7691bb34d6de40b0f0f32` |
| Temporary file-mmap stage diagnostic | `e0f0ce28cef53229bb57312dbd3f74f81c716aed368059ccd009348feeb24755` |

Both scope packets have the expected magic/header shape, timed mode, 513
rows, valid flag, complete size and monotonic span. Sum of handler ticks does
not exceed the scope span. The first scope records 2,463 mmap calls with
5,085,931,000 ticks, 69.26% of all recorded handler time. The phase-instrumented
scope records 2,464 mmap calls with 5,179,098,000 ticks, 70.35% of handler time.
This prioritizes mmap over open/read/fork for the next iteration; it does not
attribute all remaining browser latency to Alter or to the Kernel.

## File-mmap checkpoints

The second diagnostic additionally brackets fstat, remap eligibility,
reservation, source preparation, prepared-source placement, streaming
initialization, hardware protection and logical metadata. Every sample's
checkpoint deltas plus its unmarked remainder equal its complete span. Errors,
MAP_SHARED and early remap reuse remain in the unmarked remainder rather than
being mislabeled as initialization. Nested reads/map requests are included in
their enclosing phase, not added again as exclusive cost.

| File-mmap observation | Raw local ticks |
| --- | ---: |
| Complete dispatch, 2,151 calls | 4,957,125,000 |
| fstat | 50,134,000 |
| Remap eligibility before a miss | 1,078,000 |
| Reservation / overlap handling | 187,032,000 |
| File source / snapshot preparation | 2,357,660,000 |
| Prepared-source mapping | 882,464,000 |
| Streaming initialization, including its reads | 975,927,000 |
| Separate hardware protection | 98,000 |
| Logical metadata | 9,044,000 |
| Unmarked remainder, including reuse / shared paths | 493,688,000 |

There are zero invalid samples. All 32 samples above the diagnostic slow-row
threshold fit within its 64-row reporting capacity. Printing these samples can
perturb subsequent execution; it is not benchmark instrumentation. Large
readonly mappings include roughly 32-MiB and 92-MiB files. The preparation and
initialization paths still fetch/initialize whole requested extents before the
application has demanded every page. The measurements do not establish how
many of those bytes are eventually accessed.

The next architectural target is private file demand loading with retained
open-description lifetime, sparse protection, checked-copy fault preparation,
fork/COW, partial unmap and EOF handling. This is user-level pager work, as in
[L4Re's dataspace/region-map design](https://l4re.org/doc/l4re_concepts_ds_rm.html),
not additional Kernel policy. Any implementation must retain the
[Linux mmap contract](https://man7.org/linux/man-pages/man2/mmap.2.html): closing
the original FD must not invalidate a mapping; private writes must not update
the file; partial EOF pages are zero-filled, and beyond-EOF accesses must not
become ordinary anonymous memory. This target is not implemented or validated
by the diagnostic alone.

## Rejected working-set expansion

A normal build separately changes the retained snapshot budget from 64 to
128 MiB, keeping single readonly image admission at 64 MiB. No instrumentation,
default packages or image-size changes are included. The candidate ELF is
`b02eee6e29302c4f6fbcdb5391b055bb358168b33991693d012b3b257b47eb3c`.
Three sequential Surf launches all pass HTTP/JS, HTTPS, ping and cleanup checks.

| Candidate observation | All three samples |
| --- | --- |
| Window map | 9.305204 / 11.363160 / 10.715949 s |
| Local document / JS title | 21.109888 / 22.152653 / 20.546208 s |
| Post-close free RAM | 2,813,020 / 2,796,636 / 2,772,060 KiB |

The immediately preceding normal 64-MiB candidate has six window observations
with median 10.349195 s and document observations with median 21.330588 s.
The 128-MiB pilot medians are 10.715949 / 21.109888 s: no clear overall latency
benefit, while the final free RAM is about 74 MiB lower than the earlier
three-launch candidate run. This pilot is not an interleaved statistical
regression proof; it is insufficient justification for spending the extra
memory. The change is rejected, not enabled by default.

Evidence lives under `out/alter-io-4xXlDN/`: exact original/diagnostic source
copies and ELFs, two validated scope packets, stage serial log, normal pilot,
injection scripts and restore logs. Raw producer logs also retain their private
temporary-directory paths. Normal restoration is byte-for-byte checked before
continuing. The actual performance objective remains unmet.
