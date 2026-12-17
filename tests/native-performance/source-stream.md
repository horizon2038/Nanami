# Chunked immutable-source construction

On x86-64, Alter streams a synchronous readonly mapping into Alpha when its
source is immutable, needs no native mapping and is larger than one positioned
read window. Set `NANAMI_STREAMED_SOURCES=0` when building Alter to compare
with the previous multi-window constructor. On other targets, enabling this
path requires `NANAMI_STREAMED_SOURCES=1`, `NANAMI_IMMUTABLE_SNAPSHOTS=1` and
`NANAMI_UNMAPPED_IMAGE_SOURCES=1`.

The switch leaves single-window reads, cache admission and the synchronous
fill limit unchanged. A synchronous fill still waits for each read. The
[bounded large-file continuation](completed-file-sources.md) uses the same
builder independently of this switch.

Large readonly cache fills previously allocated and zeroed a native RW object,
copied successive positioned-read windows in Alter, then changed every leaf to
readonly. The new path copies each window once into an opaque source owned by
native Alpha, without installing native PTEs or zeroing the entire file first.
Only the final partial page needs zero padding. This changes the Nanami loader
and preserves the A9N ABI, default guest packages and cache budget.

## Ownership and compatibility

The existing native `MEMORY_SOURCE_CREATE` service retains its original form.
Alter queries streaming support before the first read and caches the answer
for the lifetime of the process. An older Alpha's invalid-header response
selects the previous constructor. Other errors stop the fill.

A builder owns its complete reservation from the first acknowledged prefix.
Append offsets must exactly match the confirmed progress. Nonfinal prefixes
end on a page boundary. Short service reads use at most one partial-page
scratch buffer. Full pages go directly from the read window to Alpha's backing
initializer. No whole-file staging buffer is introduced.

Pending and failed sources cannot supply private snapshots or shared aliases.
An append becomes uncertain before backing is touched and is never replayed
after a failed response. Its exact owner remains releasable. A complete append
seals the source, but Alter still checks the file version before publishing a
cache identity. An initial read failure needs no allocation. A later failure
retains an invalid owner until acknowledged retirement. EOF padding is zero and
initialized bytes remain immutable and readonly after publication.

## Historical measurements with opt-in streaming

The measurements below describe the original integration and the specific
binaries listed here. They predate the current x86-64 default.

Final source validation passes 3,152 host tests across 170 targets (24 opt-in
tests ignored), plus all 64 image-cache tests with immutable unmapped streaming
explicitly enabled, including the three opt-in streamed-loader cases. Alpha
and Alter/Linux build for x86_64 and AArch64; Alter/FreeBSD's shared loader also
builds. Failure injection checks uncertain appends, failed initializers,
unacknowledged retirement, malformed headers and final file-version changes.

| Measured executable | SHA-256 |
| --- | --- |
| Unchanged Kernel | `42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887` |
| Source-stream-capable Alpha | `d9306323ce63271eac3947e34ff117fe163680accdd3cfdbc93cb1f582e03195` |
| Booter embedding that Alpha | `b2dbf6c22e841df40fa006302b41ad8a76d10372c5561486e5bb3aea29ab7fe6` |
| Alter, streaming off | `6f4567830398492717164ed87373e0e9ac7b9acac5e00f38a1aba3d2a220aa84` |
| Alter, streaming enabled | `ca2aa68fa427167942fd1b45303b8d61ab290ba2fb0775b3072516525a0a22f4` |

After retaining streaming as an explicit opt-in, normal and opt-in rebuilds are
`3912e837450220aeb166b82aab41891e101bc1c93c0da05443860e04a510ffdb`
and `0b7dfe1edee178a696cbfe85c4d1afc42fe830160cd00079d235850d1723e23e`.
These are not substituted for the frozen timing identities above. Both policy
configurations pass their image-cache suite: normal x86_64 policy 61 tests
with three opt-in cases ignored, explicit streaming all 64 tests.
Both final rebuilds also pass the fixed-read/fork/COW QEMU fixture with the new
Alpha. These final correctness-only VMs are not extra timing samples.

The canonical embedded Alpha was restored after building the test Booter;
benchmark copies alone receive the new Booter. A fresh normal build must
rebuild the user-level Alpha and its embedding, as for other Alpha changes.

The integer-only `tests/alter-linux/deferred-read-remap.c` fixture also passes
in QEMU with both the final Alpha and the unchanged older Alpha (negotiation
fallback). It maps a sparse ELF-shaped 32-MiB-plus-17-byte file, replaces the
readonly mapping at the same address, closes and unlinks its descriptor, then
checks distant data, untouched holes, partial-page EOF padding, previously
untouched fork-child reads and a private write upgrade before unmapping.

The opt-in runtime example `source-stream-probe` is not included in the normal
boot archive or Debian packages. In one four-CPU, 4-GiB x86_64 TCG VM it first
checks every byte of an 8-MiB-plus-17-byte source, zero padding, readonly rights,
sealed append rejection and incomplete-source retirement. It then compares
32-MiB construction, three rounds of legacy/stream/stream/legacy, six samples
per policy. Both consume the same 4-MiB input window and release every source.
No host build runs during a measurement VM.

These are raw local elapsed-counter ticks, including RPC waits. The counter
rate is unverified: they are **not CPU accounting, calibrated seconds, or an
application-wide speedup**.

| 32-MiB operation | Legacy median ticks | Stream median ticks |
| --- | ---: | ---: |
| Construction | 168,295,000 | 67,590,500 |
| Release | 12,282,000 | 5,531,500 |
| Construction plus release | 180,480,500 | 73,122,000 |

All construction samples, in order:

- Legacy: 60,117,000 / 201,803,000 / 122,902,000 / 184,689,000 / 151,901,000 / 212,423,000.
- Stream: 34,375,000 / 67,668,000 / 68,214,000 / 67,574,000 / 66,646,000 / 67,607,000.

The final primitive's median construction is 2.49 times faster in this run.
An earlier prototype run measured 2.82 times; neither is a whole-app multiplier.
The final native fixture also negotiates the service and rejects using an
uninitialized pending-source tail as another constructor's input. An early
three-launch stock Surf pilot passed HTTP/JavaScript, HTTPS, EWMH pings and
cleanup, but its whole-application difference was small. This primitive result
does not establish practical real-hardware or commercial-OS-class latency.

## Final stock Surf comparison

Four uninstrumented VMs ran control/stream/stream/control, three launches each.
The table above identifies the exact binaries; both policies use the same new
Alpha/Booter and rootfs. There are no overlapping VMs or host builds/tests.
Every launch passes HTTP, JavaScript callback/title, HTTPS, EWMH replies and
child cleanup. Measurements use the existing guest monotonic-clock fixture,
not the uncalibrated constructor counter.

| Median, six launches per policy | Control | Stream |
| --- | ---: | ---: |
| Window | 10.7636585 s | 11.4523625 s |
| Local document / JavaScript title | 22.7460615 s | 24.0705985 s |
| HTTPS navigation | 2.327065 s | 2.345072 s |
| Loaded EWMH reply, 60 samples per policy | 5.870 ms | 6.8695 ms |

Window samples in run order:

- Control: 9.742580 / 10.944108 / 10.115213 / 10.583209 / 11.608922 / 11.114693 s.
- Stream: 9.536857 / 12.128872 / 11.513961 / 10.230586 / 11.390764 / 13.072180 s.

Document samples in run order:

- Control: 21.427900 / 23.545937 / 21.946186 / 20.907085 / 23.908670 / 24.236726 s.
- Stream: 21.151769 / 24.899811 / 23.893224 / 22.974564 / 24.247973 / 26.165029 s.

Median window and document times regress by 6.40% and 5.82%. Loaded-reply
maxima are 825.424 / 17.804 ms, but one control outlier does not establish a
general responsiveness win. Final post-close free RAM is 2,839,744 / 2,848,664
KiB in the control VMs and 2,848,524 / 2,848,332 KiB in stream VMs. The same
64-MiB snapshot budget is used throughout.

These results led to keeping streaming opt-in in that revision. They show
why a constructor benchmark alone cannot establish a desktop speedup.

## Rejected remap trial

An independent Alter-only trial skipped eager PTE population when a fixed
readonly segment retained the exact initialized deferred backing and unchanged
logical rights. Population/locked requests kept the previous behavior. Four
normal VMs ran control/trial/trial/control, three Surf launches each, with the
same old Alpha, Booter, Kernel and rootfs. All twelve launches passed functional
checks.

| Median, six launches per policy | Control | Trial |
| --- | ---: | ---: |
| Window | 10.2712605 s | 10.110274 s |
| Local document / JavaScript title | 21.880367 s | 21.776461 s |
| HTTPS navigation | 2.2407795 s | 2.2070185 s |

The small differences and response-time variation do not justify adopting the
trial. Both its production branch and configuration switch were removed.
It is not combined with the source-construction measurements.

Evidence is under `out/source-fill-VTXuOe/`: exact source copies, ELFs, injection
scripts and producer logs, which retain their private temporary log paths.
All disks are owned copies with snapshot-only guest writes; user images and USB
devices are not used for these tests.
