# Bounded requests for independent shared RAM pages

Alter sends up to 17 source addresses at a time when it maps multiple
pages of anonymous, memfd or System V shared RAM. Alpha keeps a separate
owner for each page. These Nanami service requests use the existing A9N
kernel ABI. The client sends addresses from a fixed stack array.

For N pages, each batched path needs ceil(N/17) SHARE requests. Alter
checks support once per request type. Single pages keep their scalar
path. Empty ranges and ranges entirely beyond EOF need no SHARE.

| Mapping | Request | Publication |
| --- | --- | --- |
| Fresh read/write RAM with negotiated support | `OS_REQUEST_MAPPING_SHARE_RW_PAGES` | Alpha installs read/write permissions on each page. |
| Other rights, inherited aliases or older Alpha with batch support | `OS_REQUEST_MAPPING_SHARE_PAGES` | Alter sets final permissions after mapping. |
| No batch support | Scalar SHARE | Alter sets final permissions after mapping. |

Both batch requests have the same limits and reply format. Each returns
its own magic value on a read-only query. Only an explicit unsupported
response permits fallback. A failed or ambiguous mapping request always
enters rollback. The read/write request rejects device pages and leaves
the original source permissions and DMA ownership checks in place.

## Authority, publication and failure

- Alpha copies the complete bounded descriptor before effects and validates all
  address shapes. It then runs the common RAM mapping checks in
  order, preserving source ownership, exact source extent, supervision and
  immutable-source restrictions. A subrange of a larger source allocation is
  still rejected. Repeated sources are valid independent aliases, not owners
  which may be freed repeatedly.
- Each target retains its own one-page reservation. Partial unmap, truncate,
  fork and final release therefore retain their original ownership semantics.
  No new compound allocation or independently invented alias cache is involved.
- Alter keeps VM peers quiescent and invalidates cached guest views before
  installation. It acknowledges final permissions before peers resume. It
  publishes no temporary SHARE permissions after a failed constructor.
- An OK reply carries a completed prefix and the first failure status. The
  failed entry has ordinary SHARE's uncertain rollback semantics; subsequent
  entries were not attempted. Transport/malformed replies may follow an
  arbitrary installed prefix. Neither failure class permits scalar replay.
- The existing sparse rollback includes every target submitted in the failed
  batch, plus earlier batches. Unacknowledged rollback requests termination of
  live VM peers using the existing constructor failure policy. A source
  prefetch failure retires previous target batches, retaining already-created
  source owners for the memory object. Prefetch advances at most 17 pages.
- Each all-zero feature query caches support for the service lifetime.
  Malformed, transport and permission errors from the query fail
  the constructor before alias installation.

## Fresh read/write mappings in Chromium

A four-vCPU KVM guest with 4 GiB of RAM played the same local 1920 × 1080
VP9 clip twice per boot. The table covers shared, read/write `mmap` calls
on 3,040 KiB memfds during startup and playback. Each row groups calls
by the amount of resident backing at entry. Times are median elapsed
milliseconds in Alter, including any preemption.

| Resident at entry | Separate protection, 20 calls | Final rights at install, 19 calls |
| --- | ---: | ---: |
| Empty | 5.821 | 5.617 |
| All 760 pages | 2.942 | 2.711 |

Both paths used 45 batches for 760 pages. The negotiated path saved one
range protection request and a second pass over the mappings. These are
small samples from separate boots with different Alpha builds. The host
observed 55.3 and 54.0 distinct frames per second respectively, so this
comparison establishes no playback speedup. A new client on an older
Alpha also completed both clips using the original batch request.

## Checks and measurement setup

`runtime-share-pages` compiles the production SDK encoding and reply checks.
`core-process` compiles the production Alpha handler with real ProcessManager
bookkeeping and checked mapping/capability mocks. `linux-readiness` compiles the
production constructor, including scalar compatibility, permission and EOF
cases, all batch-boundary failures, lost and malformed replies, source
prefetch failures, and original owner retention. These are host tests, not
hardware TLB tests.

A diagnostic native build was tested first against the old Alpha and then the
new Alpha. The serial support marker was respectively `false` and `true`.
Both completed the unchanged native SysV constructor and concurrent-mapper
fixtures, including zero RAM, RW/readonly coherence, EOF page zeroing, fork,
IPC_RMID lifetime and detach. The old Alpha's unknown-opcode response causes
one read-only compatibility query, not a failed mapping attempt.

Normal timing compares identical production source, default versus
`NANAMI_BATCH_SHARED_RAM=0`, under the same upgraded Alpha and unchanged Kernel.
The support diagnostic is disabled in both timing ELFs. Only one owned image
is used, injected and read back only between completed snapshot VM producers.
No original guest disk, USB or user build image is opened for writing.

Normal candidate SHA-256:
`f6672ea292875ce88314d9eb74da2439532dbaa8f6f474d6a626bb23ad9c56a2`.
Scalar control:
`807294c29ddb20721fd1c3421b84e35f7a1c6d1a9f16f38164b947c847797562`.
Booter embedding the upgraded userland Alpha:
`ed4c86399ee3ec9398937714387cf60542e9cb4914b1907637fab1dacef47f60`.
Kernel read back from the image, unchanged:
`42b3e543aad77336fc49a4a17a86786682a913d73fce49523f884c26abfc2887`.
Raw test/build logs and normal measurement scripts are retained under
`out/vm-peers-8t4X3i/share-pages-*`.

## Native operation and normal browser results

The unchanged native constructor passed with both normal timing ELFs. With
4 MiB plus 17 bytes (1,025 independent pages), first attachment changed from
171.074 ms to 105.990 ms: 38.04% less elapsed time. Final detach, whose code is
unchanged in this comparison, was 84.777 ms versus 83.726 ms. These are single
operation observations, not distributions or CPU time. The one-page case was
2.480 versus 1.648 ms despite keeping the same scalar code path, illustrating
why a single small timing difference is not sufficient evidence of a speedup.

All four normal Surf VM producers completed in A/B/B/A order. Each variant
passed six window/HTTP/JavaScript/HTTPS checks and 60 loaded-window replies.
All samples and outliers are retained. Neither a failed run nor a slow sample
was rerun until passing. Tests ran on x86_64 QEMU TCG with four CPUs, 4 GiB,
AHCI and NAT on the same macOS host, without overlapping heavy builds, host
tests, another VM or a profiler.

| Endpoint | Scalar control, ms | Batched SHARE, ms |
| --- | ---: | ---: |
| Window median | 9875.2055 | 9859.8305 |
| First reply endpoint median | 11291.024 | 11301.9435 |
| Document median | 19958.3655 | 19215.642 |
| HTTPS median | 2180.609 | 2157.559 |
| Initial browser reply median | 1241.671 | 1380.7265 |
| Initial browser reply maximum | 2548.876 | 2492.903 |
| Loaded reply median | 3.9705 | 4.4485 |
| Loaded reply maximum | 529.838 | 70.825 |
| HTTPS reply median | 70.543 | 59.6755 |
| HTTPS reply maximum | 158.103 | 143.417 |

Document readiness improved 3.72% in this sample. Window readiness changed
only 0.16%, effectively flat. Initial and loaded reply medians regressed;
the worst observed loaded reply was shorter. This is evidence of reduced
SHARE work and faster isolated attachment, not an established startup gain,
statistical tail guarantee, hardware result or commercial-OS parity claim.

Window samples, ms, in execution order within each variant:

- Scalar: 9883.463, 11155.432, 9866.948, 9088.935, 11062.880, 9765.427.
- Batched: 8996.009, 11633.758, 9839.708, 9215.533, 10960.540, 9879.953.

Document samples, ms:

- Scalar: 18281.360, 21038.347, 20090.960, 17576.413, 20139.454, 19825.771.
- Batched: 17516.325, 21198.817, 19130.483, 17349.083, 19300.801, 19303.450.

HTTPS samples, ms:

- Scalar: 1928.442, 2786.069, 2217.261, 1980.887, 2300.168, 2143.957.
- Batched: 2075.200, 2547.964, 2116.057, 2136.549, 2316.948, 2178.569.

The SDK suite passes four cases, the complete `core-process` suite passes
393 cases (two opt-in cases ignored), and the constructor integration passes
135 cases. The scalar-control integration also passes 135 cases; vector-only
fault tests are exercised in the enabled matrix, not inferred from scalar
success. x86_64 and AArch64 Alpha and Alter/Linux release builds, and the
x86_64 Alter/FreeBSD release build, succeed.

The final complete host suite passes 3,208 tests with 25 opt-in/timing cases
ignored, across 173 reported suites. A rebuilt default Alter ELF exactly
matches the measured candidate hash; the owned image was restored to this
default after all VM producers terminated. EFI readback still matches the
upgraded Booter and the unchanged Kernel hashes above. Superseded diagnostic
and previous-experiment ELFs, completed Alpha/AArch64 build caches and the host
test cache are retired after validation; raw evidence, the current comparison
pair, Booter, and the single owned image are retained.
