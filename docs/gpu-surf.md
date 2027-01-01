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

Check the page on one and four vCPUs. Trace both the context and size of
each Vulkan allocation to distinguish overlapping WebKit buffers from
private driver allocations. Keep timing runs separate from instrumented
builds.

## Failure control

With the original 1912×1046 stream, a diagnostic host renderer returned
`VK_ERROR_OUT_OF_DEVICE_MEMORY` before creating any new allocation
that would exceed 56 MiB of live, page-rounded memory per Alter client.
This artificially constrained host is a test of error propagation. It
cannot measure the free memory on the original machine.

* With the original ICD, the host rejected ID 135 (18,939,996 bytes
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

Synchronous replies make renderer failures visible. They cannot by
themselves guarantee space for a Zink request. The physical host
also reported a failed 1,920,000-byte Zink heap 5 allocation with
synchronous allocation enabled. The old direct driver assigned 128 MiB
to the entire resident pool. ANV exposed half as a 64 MiB Vulkan heap.
The x86_64 boot policy gives the Intel server a 2048 MiB virtual heap
span. At startup the renderer queries the smaller of its remaining
virtual range and the space backed by unused frame slots. The image,
stack and existing mappings have already consumed some of those slots.
It leaves 384 MiB for the server, including up to 128 MiB for display
buffers. Below 768 MiB of remaining capacity it keeps the equal split.
The pool is also capped at one quarter of free RAM and rounded down
to an even number of pages. The driver allocates on demand and keeps
free grants for reuse. The 1024 render page-table leaves can cover
2 GiB of dense mappings, including room for split binds above the
1664 MiB upper bound on the pool. Sparse layouts may
still exhaust the leaf quota. The memory snapshot at startup cannot
guarantee that every later allocation will succeed.

### Heap accounting on UHD 630

In the v0.13.0 Coffee Lake trace the server assigned 784,883,712 bytes
to the pool. The private ANV inventory supplied that limit as system
memory. Mesa applied its small-system policy again, leaving a
392,441,856-byte Vulkan heap. WebKitWebProcess received device OOM
for 42,840,132 bytes and the page-rounded 42,844,160 bytes, with no
corresponding BO allocation error. That trace did not include heap
usage at the point of failure.

The private ANV adapter exposes three quarters of the capped pool,
rounded down to a page. The previous equal split gave 588,660,736
bytes. Applying the current budget calculation to the old snapshot
of 1,569,775,616 bytes of remaining capacity and 7,761,780,736 bytes
of free RAM gives a pool of 1,167,122,432 bytes and an ANV heap of
875,339,776 bytes. With the larger virtual range, a server with
1920 MiB of remaining capacity and the same free RAM can instead
assign 1536 MiB to the pool and expose a 1152 MiB ANV heap.
The rest provides room for internal buffers. All contexts and driver
allocations still draw from the same pool. The HasVK heap policy is
unchanged. On both drivers, `Vulkan heap full` reports the aligned
request, usage and limit when a request exceeds the remaining heap.
Compare that line with `BO allocation failed` to distinguish this check
from exhaustion or fragmentation in the shared allocator.

On a BO failure, the Intel service reports the pool after the failed
attempt. `idle_pages` counts reusable 4 KiB pages and
`largest_idle_pages` gives the size of the largest single idle extent.
Round the requested bytes up to pages and compare with both
`largest_idle_pages` and the remaining budget (`budget - reserved`).
A fresh allocation also depends on Alpha finding contiguous physical
memory. Pages still mapped by a client stay in `live`. An extent whose
ownership Alpha could not confirm stays charged in `reserved` and is
excluded from `idle_pages`.

When the budget or Alpha's physical allocator cannot supply a fresh
grant, the driver searches for neighboring idle grants. They must cover
one consecutive range of service addresses so the ICD can use one
pointer. If the physical pages are also consecutive, Alpha checks the
combined frame slots, mappings and exclusive ownership before merging
them into one grant.

For a render BO, the private PPGTT can also map physically separate
grants at consecutive GPU addresses. Each grant keeps its own Alpha
authorization. Even adjacent physical pages can have a gap in Alpha's
frame slots. If Alpha reports `IllegalOperation` for the combined
range, the driver asks Alpha to revalidate every piece. The same
response can indicate a live alias. A failed recheck quarantines the
range before any bytes are cleared. A lost reply to the combined
request also quarantines the range without a retry.

Venus sends the borrower a list of page addresses in buffer
order. The driver tracks each loan until it receives a revoke reply
or confirms exclusive ownership. A lost DMA allocation reply never
triggers this fallback. Command streams still require a single grant.

The [pool tests](../tests/native-performance/gpu/exec.rs) model six
1920×1080 buffers of 2,025 pages each. With and without a physical gap,
a 42,840,132-byte request after their release uses 10,460 pages and
leaves 1,690 idle without growing the pool. A live buffer or a gap in
the service address range can still prevent reuse. The
[loan tests](../tests/native-performance/gpu/dma-loan.rs) cover lost
replies and partial revocation.

The [resident ICD check](../tests/native-performance/gpu/resident-icd.rs)
also runs ANV and HasVK after filling a 128 MiB pool with 512 separate
256 KiB grants and closing their handles. The fake engine inspects
the mapped batches and reports retirement without writing any pixels.
The draw check must reject the untouched image and release all live
BOs. These tests cannot identify the cause of the Coffee Lake heap
rejection without another hardware trace.

### Cost of clearing a reused buffer

The driver zeroes every extent before handing it to a new owner.
On a render VM with a shared last-level cache, these writes can stay
cached. The first bind orders them with the page-table updates. If
the first bind uses a non-snooping VM, it must write back the whole
extent, including the zeroes outside any smaller CPU update.

Compare the two policies on the same x86-64 host with

```sh
cargo test --release --manifest-path tests/native-performance/Cargo.toml \
    --test gpu-blt -- exec_tests::measure_render_allocation --exact --ignored --nocapture
```

Each row times 32 allocations after four warmups, using the same
recycled extent. The model uses host cache instructions and checks a
byte from the previous allocation. The timings exclude command submission
and GPU execution. Measure application frame times separately.

## Regression checks with synchronous allocations

At 1920×1080 in F11 fullscreen, check both pages on one and four vCPUs
using the ordinary memory budget, then repeat under pressure. Inspect
both X11 pixel checks and the exit status. A Zink allocation diagnostic
alone cannot tell whether the client recovered.

To isolate the reported size, run the same fullscreen test with a
diagnostic virglrenderer. In its Venus device memory allocation handler,
after validating the memory type and before creating the object, return
`VK_ERROR_OUT_OF_DEVICE_MEMORY` for the first `alter` request whose
`allocationSize` is 1,921,024 bytes. This is 1,920,000 rounded up to
4 KiB. Leave all other requests and the heap limit unchanged. Record
the context, object and size at rejection and on subsequent successes.

Require the original context to survive the failure and accept the
next allocation. Record the first paint, destination pixels and exit
status. This exercises a transient failure. The original serial log
does not establish how long its memory pressure lasted.

## Bounded retry for a private allocation

The supervised Mesa client now waits 1 ms outside the ring lock and
tries a private allocation once more after an explicit
`VK_ERROR_OUT_OF_DEVICE_MEMORY` reply. A different client may release
memory in that interval. Imports, exports and guest VRAM use their
original paths. The client never replays a lost reply or device loss.
A second failure reaches the caller. The change is independent of
the request size, application and memory type.

Repeat the size-specific test with one rejection, then three. With
one rejection the same object can be retried successfully. With three,
the first object exhausts the retry and the allocator must handle the
failure. Verify both paint stages on the same connection.

## Persistent memory pressure

The Debian console [negative control](gpu-linux-kvm.md#private-intel-memory-sharing-on-debian)
caps the resident Intel pool at 128 MiB and runs
`vk-check venus-intel future --pressure`. Before applying pressure it
creates and binds three linear BGRA images at each of 17 sizes, from
1280×720 to 1920×1080 and back, releasing each set before the next.
At 1920×1080 it also requests 42,840,132 bytes while all three images
are bound. Together they exceed 64 MiB, the previous ANV heap limit
on this observer. It frees the extra allocation before shrinking.
This combines a recorded request size with a controlled workload.
The original trace did not identify the other live allocations.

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

After releasing the image and closing the client, verify that the live
page count returns to zero. The exact number of large requests that fit
depends on the distribution of free extents after the resize sequence.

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

## Shared memory during video uploads

The [OpenGL video upload check](../tests/alter-linux/README.md#isolating-the-opengl-video-upload)
can reproduce allocation failure before window presentation. On four
KVM vCPUs with VirtIO Venus and an Intel N150, the VP9 pipeline retained
60 shared resources totalling 127 MiB. The next 4 MiB request exceeded
the [per-context limit](../nanami/servers/libs/nanami-gpu/src/render.rs).
Zink's estimate of available Vulkan memory was several GiB. The private
Intel heap on the UHD 630 has a separate budget.

The browser's [Zink build](../thirdparty/debian/mesa-26.0.3-zink-upload.patch)
requests an early submission when the batch references 24 MiB. Checking
only the next pending batch after each submission let a burst of already
completed uploads hold on to their buffers. On Venus, Zink now checks
the timeline semaphore when several batches are outstanding and retires
work through the value reported by the driver.

On the same KVM setup, two runs of five H.264 and three VP9 clocked
1080p clips each reached end of stream with `glimagesink` and no allocation
failure. The sink still reported late and dropped frames. Use the
browser's playback counters and the displayed frame numbers to check
cadence separately from memory use.

## Render stalls after closing WebKit processes

On a 1920×1080 Coffee Lake desktop a 42,840,132-byte allocation
returned `VK_ERROR_OUT_OF_DEVICE_MEMORY`. Later an RCS post stopped at
head 0x40, tail 0x78. No matching fence or context save arrived.
The valid Gen9 fault register 0xd1 identifies engine 0, source 26,
type 0. This register alone does not identify the translation or when
the fault occurred. A missing user interrupt is expected if the batch
cannot reach the ring's final interrupt packet.

RCS used to leave every unbound translation non-present, including
the first page beyond a BO. Follow the
[i915 Gen8+ scratch hierarchy](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/gen8_ppgtt.c#L771-L831).
Each private render address space spends four extra pages on a zero
page and three levels of fallback tables. An unbound read can only
resolve to that VM's read-only zero page. Real bindings remain writable.
Unmap, rollback, leaf detachment and table recycling all restore this
fallback. BCS and the GGTT keep their previous policies.

The DMA model walks the actual entries for holes, adjacent bindings,
upper addresses and retired contexts. On hardware, capture the
`GT fault` line on a stall. It classifies the recorded translation as
global, bound or unbound using CPU metadata before any reset. A sticky
fault is not proof that the current batch caused it. An uncertain
completion still quarantines the engine and its DMA. The model cannot
confirm whether this change prevents the Coffee Lake stall.

### Recovery after a private render fault

The native Coffee Lake service arms recovery after verifying its
initial stores, triangle and compute readback. A timeout is eligible
only if the GT fault was clear before submission and now records an RCS
page fault in a private address space. The [active context ID](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_execlists_submission.c#L2177-L2180)
must match the submitted descriptor. Any sign of completion, a foreign
interrupt or unreadable status prevents recovery.

The driver latches STOP_RING and samples the ring, batch address,
active head, context status, fault and INSTDONE for 50 one-millisecond
intervals. It checks again after READY_TO_RESET, before writing the
render reset domain. The [i915 stop sequence](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_execlists_submission.c#L2797-L2812)
explains the risk of resetting a progressing batch. No BLT or full GT
reset is issued. Any failed check leaves DMA quarantined.

After a confirmed reset and queue setup, the failed producer gets an
error. Its signal points stay unsignaled and outstanding rings report
failure. The driver restores its own context and reruns the seven MI
store jobs and Mesa readback before accepting another request.
`RCS after fault verified=true` records that both checks passed.
A failed readback stops further submissions. The model tests inject
the timeout, check both MSI and polling, and exercise refusal paths.
Actual reset behavior still needs validation on the affected GPU.

### Retirement after a render interrupt

An RCS batch can issue `MI_USER_INTERRUPT` before the hardware publishes
its context save. Nanami counts time waiting for the MSI in the reported
batch latency. It starts the short retirement poll on the first
incomplete check after successful delivery. The limit is 100 µs or 512
iterations with a local clock, and 32 iterations without one. A late
save still uses the existing one-millisecond sleeps and timeout. Polled
submissions and failed interrupt waits keep their original deadline.
Retirement still requires the matching context save, breadcrumb and idle
engine.

The [message receiver](../nanami/servers/libs/nanami-client/src/device/message.rs)
can return as soon as it acknowledges the expected MSI and the caller's
condition holds. This skips one clock sample before checking RCS retirement.
VirtIO shares the receiver and checks its used index at that point. An
early interrupt with an unchanged index still takes the clock sample
and checks the timeout. The [queue tests](../tests/native-performance/virtio-gpu.rs)
count clock reads on both paths, including unrelated wakes and a missing
interrupt.

The [RCS model](../tests/native-performance/gpu/rcs.rs) advances the
local clock by 350 µs in the interrupt handler. With a further 12 polls
before the save appears, the first job previously entered the sleep
path. All seven retire without sleeping after the change. Delaying
the first save by 160 polls still triggers the sleep path. On hardware
compare the delayed count against the total over the same workload.
The model does not predict how often this happens on a UHD 630.

### Device loss during presentation

The [Venus presentation patch](../nanami/servers/apps/alter/shared/mesa/mesa-26.0.3-x11-shm.patch)
waits for the transfer into the CPU-readable image before Xorg or a
fallback copy can read it. On supervised X11 swapchains with exportable
blit buffers, the X11 presentation thread can wait on each image's
transfer fence. Even when the device supports external sync, an X11
CPU blit can use the image fence alone. Swapchains with explicit sync
or a DMA-BUF semaphore and drivers using implicit fencing keep the
original wait path. For a single eligible swapchain, Venus submits the
work in queue order without starting another worker. The application
can prepare the next frame while X11 waits. The image stays out of the acquisition
queue until the upload finishes.

On a four-vCPU Intel N150 KVM desktop with QEMU 11.1.4, virglrenderer
1.3.0 and VirtIO context fences enabled, the exported CPU blit had
neither explicit sync nor a DMA-BUF semaphore. The old device-level
check kept the wait on the Venus worker. In three consecutive runs
of an eight-second 1080p60 VP9 clip in Chromium, counting distinct
frame numbers on the display gave 44.7, 32.6 and 48.0 frames/s with
the new, old and new check respectively. This test keeps Vulkan
enabled and does not change [VirtIO context fence defaults](gpu-linux-kvm.md#optional-context-fences).
The physical Intel service needs a separate measurement.

A failed wait leaves the image contents undefined. Mesa skips the
window update and reports the failure through the swapchain. An
asynchronous error can surface on a subsequent acquire or present.
Set `VN_PERF=no_async_present` to observe it on the submitting call.

To reproduce the error path in a disposable test build, substitute
`VK_ERROR_DEVICE_LOST` for a successful CPU blit wait in
`x11_manage_present_queue` when `cpu_wait` is true, or in
`wsi_common_queue_present` for inline presentation. Leave the real
wait in place. Count calls to `x11_upload_image` while running
`vk-check venus-intel x11`.
The original build uploaded 65 frames and returned success under this
injection. With the check, `vkAcquireNextImageKHR` returned `-4` for
queued presentation and `vkQueuePresentKHR` returned `-4` for inline
presentation. Both uploaded zero frames. With context fences enabled,
the queued case also reported `-4` on a present call and uploaded zero
frames. The GPU keeps running during
this check. Hardware reset needs separate validation.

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

Use the [X11 observer](../tests/native-performance/surf-interactive.md)
with `--repeat-input` to check twelve rounds, each with six ordered
press and release pairs. Inspect the WebKit repeat flag and key events
alongside the title and pixel checks.

### Time spent lending and releasing pages

Time `loan.lend` separately from the GPU server's `unmap` call. Reusing
the ownership result removes repeated checks during grants. The driver
still waits for device acknowledgement before reusing the mapping.
Compare [uninstrumented runs](../tests/native-performance/surf-interactive.md#pinned-venus-runs-before-and-after-the-ram-ownership-change)
separately. Local counter samples include preemption.

### Keeping Linux responsive during a Venus unmap

VirtIO `UNMAP_BLOB` can take long enough to delay unrelated Linux
processes. Returning from `GEM_CLOSE` early only moves the delay to
the next `VIRTGPU_EXECBUFFER` unless the supervisor defers work on the
busy port as well. The release protocol covers both calls.

1. A supervisor can opt into `UNREF_EVENTS` for a mappable resource.
   The provider checks ownership and outstanding imports. It must
   revoke every page grant before it may reply with an event bit.
   With no listener it finishes the request synchronously.
2. The service retains its resource, aperture reservation and memory
   charge while it waits for the device. It finishes the unmap, detach
   and unref before reusing the window or accepting the next request.
   A late error seals the context and leaves cleanup on the provider's
   ledger. Ordinary `UNREF` and `CLOSE` still wait for teardown.
3. Alter can serve unrelated tasks. It queues work for the busy port,
   including allocations, and retains the pins for outstanding fences.
   A notification lets it dispatch again. Only a validated device
   response can retire a fence. If a notification goes missing, a
   128 ms watchdog on blocked work permits a synchronous retry of the
   pending dispatch. An idle adapter needs no polling.
4. When another `GEM_CLOSE` releases the last reference to a mapped
   buffer during this interval, a queue entry retains the lease.
   Dropping that entry issues the next release in submission order.
   Existing mappings, exports and in-flight jobs keep their usual
   references. Closing the render fd cancels blocked submissions and
   leaves queued releases intact.
5. If the queue fills while waiting for the device, libdrm may retry
   `VIRTGPU_EXECBUFFER` immediately on `EAGAIN`. For blocking fds Alter
   delays that reply until the current unmap finishes or its watchdog
   fires. It publishes no output fence and never replays the command.
   A nonblocking fd gets `EAGAIN` immediately.

A new supervisor checks the advertised feature before requesting any
events. Older clients, native Vulkan sessions and the direct Intel
renderer continue to use synchronous release. Teardown can still
block if there is no room for a lease or the last context closes.
Every mapping remains charged until the provider retires it.

The [render queue tests](../tests/native-performance/linux-virtgpu.rs)
exercise lost notifications, timer failure, close during release,
ordering across contexts and full queues. In a four-vCPU KVM test,
six consecutive VP9 and H.264 runs used GStreamer GL upload and
color conversion into a sink without display. With deferred releases
alone, the busiest 1.49 s sample contained 27,426 execbuffer calls
and 310 service submissions. With the bounded wait, the busiest sample
contained 509 calls and 447 service submissions. These counts include
queued work crossing sample boundaries. Use the browser tests to
measure display and keyboard latency separately.

For this diagnostic, run the [worker page](../tests/alter-linux/parallel-workers.html)
with four phases in one worker pool. Allow 1.2 seconds between phases.
Each phase runs two warmup pairs and seven measured pairs. Append
a result row and read the document height after each measured pair
in phases one and three. Leave the table alone in phases two and four.
The page time covers all 72 measurements, warmups and pauses included.

In a separate process, read the WebKitWebProcess main thread's
`/proc/<pid>/task/<pid>/stat` record and its process CPU clock, then
sleep for 3 ms per iteration. Use the guest realtime clock to align the
samples with the page and compute consecutive intervals on the monotonic
clock. Keep intervals ending during the run and compute p99 with the
exclusive percentile. Count gaps between `requestAnimationFrame`
callbacks after the first warmup pair. Callbacks measure main-thread
activity. They cannot establish physical scanout timing.

## Coalescing Venus ring notifications

On an idle Venus ring Mesa publishes the new tail before asking the
renderer to read it. This can happen repeatedly while the GPU service
is waiting for the current display transfer. Each synchronous round trip
then blocks the Alter supervisor, including unrelated keyboard requests.

When the GPU service advertises `RING_NOTIFICATIONS` and Alter can
obtain its wake capability, `OPEN_QUEUED` adds one private control page
per context. It is shared between the supervisor and the service. Guest
mappings never include this page. Only an unfenced, dependency-free
`vkNotifyRingMESA` without buffer references is eligible. A later hint
for the same ring may update the last unclaimed entry. The consumer
claims the hint before reading the ring, so a racing producer must
publish another hint if that claim succeeds first. The renderer still
reads and validates the actual command stream.

The Intel renderer also accepts commands appended during a dispatch.
It clears the ring's `IDLE` bit while executing the first batch, sets
it again, then samples the tail once more. A producer that observed
the cleared bit has already published its commands. Those arriving
after the last sample see `IDLE` and issue another notification. Both
batches use the private cursor and are individually bounded by the
ring capacity. See the [producer race test](../tests/graphics/venus-ring.c).

A coalesced badge prompts a bounded scan. Each authenticated control
request for that context also drains its earlier hints, including on
close. A full queue uses the synchronous path. If a wake fails after
publication, `FLUSH_QUEUED` synchronizes without replay. A provider
error seals the queue. Pending GPU fences still need independent proof of
completion. See the [queue tests](../tests/native-performance/gpu/render.rs)
and [Alter tests](../tests/native-performance/linux-virtgpu.rs).

On a four-vCPU KVM desktop with QEMU 11.1.4, virglrenderer 1.3.0,
Mesa 26.0.3 and an Intel N150, a 240-frame EGL test uploaded NV12
textures and drew a 1920×1080 image. An experimental FIFO with one
wake per notification produced 43.29–46.19 swaps/s. Coalescing
consecutive hints produced 80.88 and 86.83 swaps/s at the same 1 ms
ring idle timeout. In one sample the virtual display still completed
only about 45 updates/s. These rates describe different stages.
Check the video dimensions, playback time, dropped frames and display
updates separately when measuring a browser.

The Debian [Intel negative control](gpu-linux-kvm.md#private-intel-memory-sharing-on-debian)
opens queued contexts and dispatches the same ring notifications as
the hardware service. Check for nonzero `queued contexts` and `wakes`
alongside the existing fence, pixel rejection and teardown checks.
A single wake can cover several submissions. Its count does not prove
that a batch executed or a frame reached the display.

## Measuring copies at the KMS boundary

A packed 1920×1080 32-bit primary plane contains 2,025 pages of
4 KiB. Full-width damage with matching pitch and stride can cross
scanline boundaries in a single page walk. For spans of at least
1 MiB that start and end on source page boundaries and have a
64-byte aligned destination, the x86-64 supervisor uses integer
[MOVNTI stores](https://intel.github.io/SDM/instruction/MOVNTI.html).
It resolves groups of up to 16 pages at a time. A renderer-backed
GEM buffer supplies a slice of its checked page directory. A short
directory aborts the update before damage is published. For sparse
GEM buffers, a single tree walk finds the resident pages and the
ordinary pager handles holes. The copy prefetches the first four
cache lines of each page and streams 128 bytes at a time from each
page in turn. It fences the writes before composing a cursor,
publishing the buffer or returning a page lookup failure.
The [DRM tests](../tests/native-performance/linux-drm.rs)
cover a missing page midway through a copy, a retry, partial updates,
padded pitch and a misaligned destination.

In one four-vCPU Intel N150 KVM run with a QEMU 11.1.4 D-Bus display,
rotating the copy method across successive updates during Chromium
video playback gave means of 1.85 ms for the previous loop, 1.83 ms
with a different page lookup alone and 1.36 ms with streaming stores
(327–329 samples per method). These runs used a separate lookup for
every page. With EGL headless capture this took 1.54 and 1.49 ms per
update on two 1080p clips.

In a later four-vCPU run on the same host, a diagnostic build rotated
eight variants during three full-screen VP9 playbacks. Across the
three runs the median for the page-at-a-time streaming loop was
1.43–1.54 ms. Grouping reads from 16 pages with a range lookup
reduced it to 1.27–1.37 ms. The 95th percentile went from
2.29–2.82 ms to 1.73–2.27 ms (56–58 updates per variant per run).
These measurements cover the copy inside Alter. They exclude
decode, texture upload, the X server, Honoka composition and the time to
scan out the result.

### Copying opaque content in Honoka

When a window covers the complete width of the destination, Honoka
can copy opaque pixels in a single span. It first checks both extents
and requires matching packed strides. A pair of extents that overlap
can still have disjoint rows, so those copies keep their sequential
row order. On x86-64 the large aligned case uses the
[same streaming stores](../nanami/servers/libs/nanami-runtime/src/streaming.rs)
as Alter. Honoka reads contiguous input in groups of eight pages.
DRM still resolves up to sixteen scattered pages per lookup.
Both paths require a whole number of pages, a page-aligned start
in the source, a 64-byte aligned destination and at least 1 MiB.
The [pixel tests](../tests/native-performance/honoka-motion/tests.rs)
check guard rows, short final groups and unaligned starts.

On a four-vCPU Intel N150 KVM guest running three full-screen Chromium
VP9 clips, a diagnostic build rotated eight methods across 1,120
opaque 1920 × 1080 updates. Mean copy time was 2.33 ms with the standard
copy, 1.52 ms with eight pages and 1.63 ms with sixteen pages
(140 updates per method). A second build alternated the original copy
and the shared implementation on the same workload. Across ten complete
log records (600 updates per method) their means were 2.23 and 1.60 ms.
An interleaved serial record was excluded. These timings cover just
the copy into Honoka's canvas, before presentation.
