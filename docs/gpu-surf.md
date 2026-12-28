# Surf on Alter/Linux

## Direct Intel report

The v0.12.0 serial log from a Core i3-8100T (Coffee Lake, PCI
`8086:3e91`, four cores) records the following sequence.

* Nanami owns the Intel display and render engine. The display is
  1920×1080. RCS reports MSI enabled. Mesa ANV passes its draw and
  compute check with 65,536 pixels and 11,759,459 ns elapsed.
* Native Venus reports 146 local batches, 146 samples, 123,008,417 ns
  engine time, 64 frames, 4,177,920 checked pixels and four presents.
  The Alter/Linux session advertises sharing and timelines. Its Honoka
  image stream measures 1912×1046.
* WebKitWebProcess twice loses a device memory object (Vulkan object
  type 8, IDs 646 and 159 in different contexts). The first failing
  command is `vkBindImageMemory2`. The Venus command stream fails,
  `vkNotifyRingMESA` returns a command stream error and the submit
  fails with status 5. WebKit aborts and Surf subsequently faults
  at address 0x57c. The two capability messages precede only the
  second failure. The log does not identify the allocation result.
* A subsequent SuperTuxKart run loses object 265 of the same type on
  `vkBindBufferMemory2`. This implicates a path shared by images and
  buffers.

This establishes direct GPU execution on this particular board. It
does not establish correct browser operation, sustained load, recovery
or support on other devices. The raw serial trace is kept outside Git.

## Comparison on the development host

The baseline uses the ordinary Debian disk on KVM, AHCI, a temporary
overlay and the distribution packages for Surf 2.1+git20250419-1 and
WebKitGTK 2.54.5-1~deb13u1. A loopback HTTP server serves
[`surf-latency.html`](../tests/alter-linux/surf-latency.html). The
[`surf-interactive.c`](../tests/alter-linux/surf-interactive.c)
`--latency` check observes the title and X11 pixels on first paint and
after a click. The N150 uses Linux ANV via VirtIO Venus. Its driver
and memory management differ from Nanami's direct Intel service.

The unmodified host renderer passed at 1280×720 with four vCPUs.
With allocation tracing in virglrenderer 1.3.0 and a 1912×1046 stream,
one and four vCPUs also passed. The WebKit renderer's peak page-rounded
Vulkan allocations were 67,715,072 and 61,599,744 bytes respectively.
Both traces include two simultaneously live 18,939,996-byte requests.
These figures exclude private driver buffers and other contexts.
The four-vCPU run requested a smaller advertised heap. Its attempted
limit did not match the transport context name and did not fire.
The runs overlapped compilation and are functional checks only.

## Failure control

On that same 1912×1046 desktop, a diagnostic host renderer returned
`VK_ERROR_OUT_OF_DEVICE_MEMORY` before creating any new allocation
that would exceed 56 MiB of live, page-rounded memory per Alter client.
This artificially constrained host is a test of error propagation. It
cannot measure the free memory on the original machine.

* With the release ICD, the host rejected ID 135 (18,939,996 bytes
  with 42,655,744 bytes already live). The very next image bind
  referenced that exact missing ID. WebKit aborted at PC 0x10bcfa51c
  and Surf faulted at 0x57c, matching the physical report.
* With `VN_PERF=no_async_mem_alloc` applied only to the release browser
  for comparison, the host rejected attempts on all three memory
  types (IDs 145–147). Zink reported a failed transient resource.
  Both X11 pixel checks passed and the same ring remained usable.

In Mesa 26.0.3, `vn_device_memory_alloc_simple` normally treats a
queued request as successful. A failed renderer allocation creates
no Vulkan object. The supervised ICD must wait for the allocation
reply before publishing the handle. This covers imports and ordinary
allocations. Other Vulkan operations retain their existing ordering.

The rebuilt Debian ICD (SHA-256
`da22fa040d0746e507ec254a95deb4919c27b71800dad31a51c4de97b2015bff`)
passed first paint and navigation without a `VN_PERF` override on
both one and four vCPUs with the same 56 MiB injection. The renderer
rejected three allocations on each run and saw subsequent allocations
on the original context. There was no command stream error. This is
insufficient to resolve persistent memory pressure. The physical host
also reported a failed 1,920,000-byte Zink heap 5 allocation with
synchronous allocation enabled. The old direct driver assigned 128 MiB
to the entire resident pool. ANV exposed half as a 64 MiB Vulkan heap.
The new pool uses the smaller of one quarter of free RAM or half the
caller's remaining heap and frame capacity, rounded down to an even
number of pages. It allocates on demand and keeps free grants for reuse.
Render page tables can cover 1 GiB of densely mapped buffers. The old
512 MiB limit could have stopped a bind inside the new pool. Sparse
layouts still have a finite quota. The memory snapshot at startup
cannot guarantee that every later allocation will succeed.

## Regression checks with synchronous allocations

With the full 1920×1080 stream in fullscreen, four KVM vCPUs passed
both pixel checks at the ordinary host memory limit. A single vCPU
passed both checks with the 56 MiB cap and three rejected allocations.
The latter still produces Zink's allocation diagnostics. The important
result is that the same client recovers and continues drawing.

To isolate the reported size, run the same fullscreen test with a
diagnostic virglrenderer. In its Venus device memory allocation handler,
after validating the memory type and before creating the object, return
`VK_ERROR_OUT_OF_DEVICE_MEMORY` for the first `alter` request whose
`allocationSize` is 1,921,024 bytes. This is 1,920,000 rounded up to
4 KiB. Leave all other requests and the heap limit unchanged. Record
the context, object and size at rejection and on subsequent successes.

With four vCPUs this produced `heap=5 size=1920000` in Zink. The renderer
rejected ID 168, then accepted ID 208 and four more objects of that size
on the same context. Both X11 pixel checks passed and Surf exited with
status 0. This exercises recovery after a transient failure. It does
not establish that the physical failure was transient.

## Bounded retry for a private allocation

Using the synchronous ICD above, reject up to three consecutive requests
of 1,921,024 bytes. With one vCPU the host rejected IDs 121, 197 and 220.
With four vCPUs it rejected IDs 168 and 208 and received no third
request of that size. Both browsers obtained the expected title and
missed the 90-second first-paint deadline. The X11 sample was
`#f6f5f4` instead of the blue `#1256a1`. The ring stayed connected.

The supervised Mesa client now waits 1 ms outside the ring lock and
tries a private allocation once more after an explicit
`VK_ERROR_OUT_OF_DEVICE_MEMORY` reply. A different client may release
memory in that interval. Imports, exports and guest VRAM use their
original paths. The client never replays a lost reply or device loss.
A second failure reaches the caller. The change is independent of
the request size, application and memory type.

The Debian ICD with this change (SHA-256
`4f507316f73ae1866ca828311faaa3d4af2780f20055a0a503f14fe9c1d7995b`)
passed both pixel checks on one and four vCPUs with the same injection.
On one vCPU the host rejected ID 121 twice and ID 197 once, then
accepted ID 197. On four vCPUs it rejected ID 168 twice and ID 208
once, then accepted ID 208. In both runs Zink reported one allocation
failure and the observer returned 0.

With just one rejection on four vCPUs, the retry of ID 168 succeeded.
Both pages painted and Zink logged no allocation error.

## Persistent memory pressure

With the 56 MiB limit and four vCPUs, the same ICD received six
rejections in pairs for IDs 136, 137 and 138 on memory types 0, 1 and 2.
Each pair produced one allocation error in Zink. WebKit continued
on the same context, and the observer verified both pages. This test
distinguishes a recoverable failure from a successful allocation.

The Debian console [negative control](gpu-linux-kvm.md#private-intel-memory-sharing-on-debian)
caps the resident Intel pool at 128 MiB and runs
`vk-check venus-intel future --pressure`. Before applying pressure it
creates and binds three linear BGRA images at each of 17 sizes, from
1280×720 to 1920×1080 and back, releasing each set before the next.
Both ANV and HasVK previously ran out of space at 1840×1035 on four
KVM vCPUs. The 7,618,560-byte buffer failed twice even though ANV had
only 4,221 live pages and HasVK had 4,251. Almost all the budget was
reserved in smaller grants. The [allocation policy](gpu-linux-kvm.md#intel-render-allocation-pressure)
now lets both drivers finish the resize sequence.

The guest then requests a quarter
of the advertised heap at a time until it gets
`VK_ERROR_OUT_OF_DEVICE_MEMORY`. It then fills any remaining space
with 1,921,024-byte allocations on the same memory type until that
size also fails. Releasing one large allocation must allow another
1,921,024-byte allocation and a bind to a linear 800×600 BGRA image.
The guest checks the image size and memory type before attempting the
bind. The dimensions reproduce the requested byte count. The original
Zink log did not record the image geometry.

For each size the host requires exactly two rejections with the same
context, object ID and memory type. The guest then submits work on the
same device. The observer must still fail the pixel check because it
never executes GPU commands. Only the observer uses the 128 MiB cap.
Desktop probes and physical boots keep the full calculated budget.

After resizing, with both one and four KVM vCPUs, ANV rejected the fifth
16 MiB request and HasVK rejected the third 32 MiB request. All four runs
then rejected the page-rounded Zink size twice, accepted the new image
bind after the release and returned to zero live pages at teardown.
The peak number of live 4 KiB pages was 16,885 for ANV and 30,047 for
HasVK, against an observer budget of 32,768 pages. Without resizing first,
the earlier HasVK run reached the fourth 32 MiB request (32,142 peak
pages). The number of large allocations still depends on the distribution
of the idle extents.

### WebKit allocations after a desktop resize

The host test
[`webkit_buffers_fit_after_growing_the_desktop`](../tests/native-performance/gpu/exec.rs)
combines two workloads in one Intel buffer pool with a 128 MiB budget.
First it grows three 32-bit targets from 1280×720 to 1920×1080 in 80×45
increments, releasing each set before the next. Then it requests the
page-rounded sizes in the order recorded for WebKitWebProcess during a
four-vCPU, 1920×1080 Surf `--latency` run. That run rejected the first
1,921,024-byte request once. The test uses all 20 successful allocations
and the three explicit releases. The rejected request acquired no storage.

The two overlapping 18,939,996-byte requests bring the live total to
61,599,744 bytes. After the first is released, the five 1,921,024-byte
requests and one 4 MiB request must fit without another DMA grant. At
most three of those five buffers are live together. Check for 52,613,120
live bytes after the last allocation and zero after closing all handles.

```sh
cargo test --locked --release --manifest-path tests/native-performance/Cargo.toml \
    --test gpu-blt webkit_buffers_fit_after_growing_the_desktop
```

This uses the Intel driver's allocation and release code with simulated
DMA memory. The sizes come from the VirtIO renderer and omit private
Intel driver storage. The test covers fragmentation and reuse. It does
not execute GPU commands or establish the free memory on Coffee Lake.

## Repeated keys during successful allocations

On four KVM vCPUs at 1920×1080 with VirtIO Venus, Surf sometimes read
`nnanami` when XTest sent `nanami`. A WebKit event trace showed a second
`keydown` with the repeat flag set. The first press and release were
937 ms apart with the XKB repeat delay set to 500 ms.

In a separate instrumented run, a single successful
`VIRTGPU_RESOURCE_CREATE_BLOB` took 817 ms during input. The 1,921,024-byte
mapping needed 469 page grants. Alpha checked the receiving process's
RAM ownership for every destination. With multi-page allocations that
check could walk both the active and deferred lists for each page.

Since `8aec8a78`, a complete walk of a large list remembers the empty
range between the nearest allocations. Insertion or moving a pool run
for that owner invalidates the result. Each page still needs its own
device, mapping, permission and capability checks. The
[device view test](../tests/native-performance/alpha-device-views.rs)
checks that a new deferred RAM alias in the middle stops a subsequent
grant before that page.

A repeat run on the updated disk recorded 72 ordered press and release
pairs with no repeats. The median interval within a pair was 1 ms and
the longest was 24 ms. The [X11 observer](../tests/native-performance/surf-interactive.md)
can reproduce the twelve rounds with `--repeat-input`. These are
guest event timestamps from a local test page. The physical Intel
allocation failure above still needs a separate check on that board.

### Time spent lending and releasing pages

Two instrumented 1920×1080 Venus boots used the same Surf input fixture
with each of the four KVM vCPUs pinned to a separate CPU. The second
build included the RAM ownership change in `8aec8a78`. The probes sampled
the VirtIO GPU server's local counter on either side of `loan.lend` and
`unmap`. Each cell gives the median in counter ticks and the sample count
for the same rendering context.

| Operation | Before | With RAM gap reuse |
| --- | ---: | ---: |
| Lend 1,921,024 bytes | 653,756,047 (18) | 6,321,453 (25) |
| Wait for `UNMAP_BLOB` on release | 82,080,724 (17) | 82,232,044 (23) |

Only creations taking over 3.5 million ticks and releases taking over
3 million ticks produced records. Release samples cover all blob sizes.
These counters include preemption. The counts depend on redraws and the
trace thresholds. The change removes repeated ownership checks during
grants. The driver still waits for device acknowledgement before reusing
the mapping. See the [twelve uninstrumented boots](../tests/native-performance/surf-interactive.md#pinned-venus-runs-before-and-after-the-ram-ownership-change)
for the effect on page latency.
