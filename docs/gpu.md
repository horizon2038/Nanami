# GPU service and 2D acceleration

The GPU protocol is independent of Intel registers and the boot framebuffer.
`nanami-uapi::gpu` defines ABI version 1, `nanami-client::gpu` implements the
client, and `nanami-gpu` validates provider requests. `intel-graphics-server`,
`virtio-gpu-server` and the CPU-only `fb-server` implement it. A9N and its
IPC fastpath are unchanged.

## Connection and messages

Providers register `gpu-service` as an alias of their display endpoint. Honoka
uses the already selected `display_service` connection when its
`DISPLAY_CAP_GPU_INTERFACE` flag is set. This keeps presentation and drawing on
the same provider; Honoka does not resolve a second, potentially different GPU.
The existing display protocol remains available to older clients.

All requests use native service IPC: code followed by at most four words, with
an authenticated caller PID supplied by Alpha. Replies contain status and up to
two result words. Reserved inputs must be zero. The current native targets have
64-bit words. No pointers to client command lists, physical addresses, GPU
addresses or vendor-specific command packets cross this interface.

| Request | Arguments after code | Results after status |
| --- | --- | --- |
| GET_INFO (`0x6001`) | none | version in bits 15:0 and supported flags above bit 15; accelerated flags in bits 15:0 and pixel format above bit 15 |
| CREATE (`0x6002`) | width / height packed as two 32-bit values, byte stride, pixel format | buffer ID, caller's CPU mapping address |
| DESTROY (`0x6003`) | buffer ID | zero, zero |
| FILL (`0x6004`) | buffer ID, packed x/y, packed width/height, pixel value | zero, zero |
| COPY (`0x6005`) | source ID, destination ID, source x/y and destination x/y packed as four 16-bit values, packed width/height | zero, zero |
| PRESENT (`0x6006`) | buffer ID, packed x/y, packed width/height | zero, zero |

For two-value packing the first value occupies the low bits. Capability flags
are FILL=1, COPY=2 and PRESENT=4. `supported` means the operation is available;
`accelerated` is its hardware-backed subset. A CPU provider therefore reports
supported operations with **zero accelerated flags**, not a fabricated GPU.
The current format is linear XRGB8888 (format 1, little-endian B/G/R/X bytes).
Presentation additionally requires the screen's exact width, height and stride.
Non-XRGB boot screens keep the legacy display path.

## Ownership and synchronization

- IDs belong to one caller and provider. Cross-owner operations are rejected;
  destroyed IDs are never reused during the service's lifetime.
- Width/height must be 1..8192, stride must be a multiple of 64 bytes, at least
  width times four, and at most 32704. A zero CREATE stride selects the minimum.
  Allocations are page-rounded, at most 64 MiB each, 16 live buffers and 128 MiB
  total per provider. Bounds/overflow are validated before memory or hardware
  access. COPY rejects overlapping rectangles in the same buffer.
- Commands are synchronous: success means writes are complete and CPU-visible.
  Do not access participating buffers concurrently with a request. PRESENT also
  waits for the native display flip to latch. There is no asynchronous fence,
  shader, command-buffer or Linux DRM API in this protocol.
- CPU mappings are Normal/WB RAM, not MMIO. `Surface::destroy` first retires the
  provider handle, then releases the caller's mapping. A caller must stop using
  the mapping after destruction. Alpha references prevent either side's release
  from freeing pages still mapped by the other side.
- Transport/device failure can leave work in flight. Such buffers must not be
  accessed, freed or recycled as though a successful completion occurred.
  Honoka poisons both operands of a failed copy, stops CPU writes/presentation
  and retains their mappings. The native driver pins DMA and address mappings
  after an uncertain completion; it does not silently reuse them through a CPU
  fallback. DESTROY retires a handle even on cleanup failure and retains its
  quota in that case.
- Allocation pressure can reclaim buffers of confirmed-dead owners. Failed
  liveness checks retain them. Alpha is queried only under allocation pressure,
  not on FILL, COPY or PRESENT.

The additive Alpha request `OS_REQUEST_MAPPING_SHARE` (`0x1029`) takes peer PID,
owned base VA and byte count. It shares an exact, active RAM allocation after
checking the caller's frame capabilities and VM records; it cannot map an
arbitrary physical address or a foreign/partial allocation. It preserves RAM
contents, adds a reference, and rolls back partial capability/mapping installs.
GPU drivers use it to share their zeroed DMA allocation with a client without
creating CPU WB/WC aliases. This is a userspace OS-service operation, not a new
A9N kernel ABI.

## Honoka

Honoka's composition canvas is a GPU-service buffer with an ordinary WB CPU
mapping. Composition, including opaque fills and static-background restoration,
uses the CPU by default. The background cache inherits this policy and uses separate
service-allocated RAM, avoiding the small compositor heap. The provider's FILL
and COPY interfaces remain available to other clients, but Honoka does not
alternate synchronous BLTs with CPU text/blending inside each frame.

### Direct presentation

Gen9 can display a complete, mode-sized linear XRGB8888 allocation
through a primary plane. The transaction capability DIRECT_SCANOUT
is independent of the acceleration bits for FILL, COPY and PRESENT.
A client may test a normal import or request compatible backing with
CREATE_SCANOUT (0x501a) using the CREATE arguments. Display reads
use the object's GGTT mapping. The blitter, if present, has its own
PPGTT mapping. Only the current display owner may commit.

TEST_SCANOUT (0x5018) validates the image and lease without programming
the plane. SCANOUT (0x5019) takes the image ID followed by up to three
packed rectangles. These must cover all writes to **this allocation**
including repairs. Omitting the hints flushes the complete image.
The service flushes the affected WB lines before arming the plane.
On success the first return word identifies the new presentation.
The second releases the previous direct presentation and is zero if
there was none. Do not modify any alias of the displayed allocation
until that point is released. Buffer writes through the service and
legacy copy presents are rejected while they conflict with scanout.

When a verified local renderer shares the service and a measured period
is available, Intel also offers QUEUED_SCANOUT (bit 8). QUEUE_SCANOUT
(0x5021) accepts the same arguments as SCANOUT. It returns a reservation
and an advisory delay in milliseconds. With QUEUED_SCANOUT_US (bit 11),
QUEUE_SCANOUT_US (0x5024) returns the delay in microseconds. Keep both
allocations immutable.
After establishing the first display lease Honoka can return to its
event loop to process input, move the independent cursor, answer window
requests and collect damage while other GPU clients submit work. Its
panel and optional fbdev alarm also track the pending flip. A timer
failure makes Honoka finish the pending request synchronously.
WAIT_SCANOUT (0x5022) takes the image ID and reservation.
It returns the two regular SCANOUT points only after a confirmed latch.

With POLLABLE_SCANOUT (bit 12), Honoka sends POLL_SCANOUT (0x5025) with
the same image ID and reservation when the alarm fires or the initial
delay is zero. A confirmed latch returns the same two points. A pending
reply contains zero and a positive retry delay in microseconds. Honoka
keeps the reservation and both images, defers painting, and continues
servicing input. Intel charges each retry against the original 200 ms
budget. An alarm failure switches to WAIT_SCANOUT on that reservation
with the remaining budget. A lost reply leaves both buffers pinned.

The service permits one outstanding primary flip. Closing an image that
could be on screen first resolves the pending flip. A failed latch
preserves both pins. The legacy path and providers without this feature
use the synchronous request.

Honoka tests two imports at startup before enabling the path. It
rotates the drawing surface only after the live plane address and
previous release point are confirmed. Before composing a new frame
it subtracts the new repaint rectangles from each stale region on
the idle buffer. Each region has space for 16 pieces. If a split would
exceed that limit Honoka keeps the unsplit piece for repair. Repairs
use the opaque row copy path, including packed full-width spans.
Honoka includes repairs in the cache hints and retains only the current
frame's changes for the next repair. Releasing a displayed image first
returns the display to a private copy. On an uncertain flip
the driver keeps both GGTT ranges and DMA allocations pinned and
Honoka stops using both mappings. A successful direct presentation
of Honoka's canvas still includes composition of visible windows.

### Copy presentation

On Gen9, PRESENT copies damaged pixels into a native back buffer with the CPU, then
flips at vblank. PRESENT_BATCH keeps up to three damage rectangles separate;
the previous frame's sparse damage repairs the alternating back buffer. All
contained/repeated repair regions are skipped. All copies precede one confirmed
vblank flip, without a command-engine submission. Honoka preserves
sparse native batches within that limit. Larger sets are compacted by merging
the pair with the least extra area among at most four candidates, retaining up
to three separated regions rather than a single screen-spanning box.
CPU scanout flushes cache lines covering only the copied row spans. On the framebuffer
provider, the same PRESENT message uses the existing CPU shadow/damage copy;
Honoka performs fills and copies locally because accelerated flags are zero.
Unsupported protocol/format or unavailable acceleration at initialization keeps
the corresponding software path.

`nanami-info display` reports the active provider's screen geometry, native
scanout/vblank/sparse-present capabilities, and accelerated fill/copy/present
flags in the terminal. Native scanout does not imply BCS acceleration; all
accelerated flags are false when that provider uses its CPU fallback. Intel's
PRESENT acceleration flag refers to the copy operation. The command
reports direct scanout support separately. Use the Honoka first
direct latch log for confirmation of the active path. This query
does not change display state.

`nanami-info display --bench` additionally allocates one private 256-KiB
offscreen surface and reports CPU fill/copy and small/large FILL/COPY API wall times.
GET_INFO RPC and shared/private 1-ms timer-sleep averages expose non-drawing
overhead separately. The private measurement reserves its own Notification,
matching the Intel flip wait path rather than the mixed-badge default path.
Each result averages 16 completed operations after a warmup. It never presents
or changes Honoka's scanout. The output identifies local-counter versus timer
RPC measurement; API time includes IPC, scheduling, coherency and GPU/CPU work.
The surface is released on success and retained on uncertain failure. Compare
idle and Tiny Core sessions instead of inferring utilization from assigned CPUs.

For a real interactive session, run `nanami-info display --profile start`, move
the pointer/windows or operate Tiny Core, then run
`nanami-info display --profile stop`. The terminal reports average/maximum
composition, transfer-plus-vblank and fbdev capture wall times, with frame/scan
counts and input backlog batches. These are global, opt-in counters: START
resets them, STOP freezes them, and a new START permits another session without
rebooting. A validated local timer counter avoids clock RPC per frame where
available; the output identifies the RPC fallback. Invalid clock samples fail
the session explicitly. Profiling adds no clock reads while disabled.
The Intel driver additionally separates copy-plus-cache-flush time, flip-latch
wait time, and actual elapsed time per flip timer wait. Other display
providers can decline these optional counters without disabling Honoka profiling.
On Intel, the report also counts positive changes of the hardware frame
counter between successful plane latch observations. It shows how many
intervals lasted exactly one refresh, the total number of refreshes and
the longest gap. A queued flip only counts after its live surface is
verified. Modesetting starts a new sequence. Idle time and late checks
can lengthen a gap, and two buffers can contain the same video frame.
Use these figures alongside the browser's dropped-frame counter.
Intel estimates the first sleep from the measured refresh rate and age of
the last vblank, rounding down to whole milliseconds. If timing is missing
or inconsistent, or the surface is still pending, the driver checks again
at 1-ms intervals. Total requested sleep stays bounded at 200 ms. See the
[register model measurements](gpu-linux-kvm.md#intel-plane-flip-waits).
For queued flips, the delay rounds up to the next whole millisecond.
Honoka checks the deadline on each timer wake, including any early
panel or fbdev notification. It requests proof of the latch before
rendering again. The latch profile includes the time spent servicing
other events. Honoka's own present time ends when the request returns.
The driver sleep profile counts only waits inside the display service.
Intel driver waits use a Notification reserved exclusively for sequential sleeps.
Each successful sleep needs one timer reservation RPC and a Notification wait,
without the two clock RPCs required to distinguish mixed interval/IRQ badges on
the bound Notification. SURFLIVE still proves flip completion. A failed wait
closes scanout, retaining DMA and preventing reuse of an uncertain timer request.
Only flip wait requests target this private Notification; startup/GT/BLT delays
keep their existing timer path, and intervals and IRQs never use it.

On the measured UHD 630, CPU copy of 128 KiB took 4 us but COPY API took
17,427 us; composition averaged 81 us while transfer-plus-vblank averaged
57,293 us. These are wall-time observations, not proof that all delay was GPU
execution. They motivated removing BCS from presentation, selecting WB/LLC
instead of UC for private drawing surfaces, and splitting the remaining waits.

Honoka retains a consumed input wake hint if its bounded drain leaves events
queued. Coalesced notifications therefore cannot leave a nonempty input queue
waiting for another producer event or the periodic clock notification.

Window RPCs commit their state and reply before entering presentation waits.
A single coalesced, private render badge wakes the existing event loop after
queued requests have been replied to; read-only requests schedule no frame.
This needs no additional thread, event queue, periodic render timer or Kernel
interface. At most 16 requests that observe pending damage are processed before
Honoka completes the current reply, polls its bound Notification once, drains
input and renders. Continuous RPC traffic therefore cannot starve painting,
queued input or fbdev updates. The ordinary Reply-Receive path remains in use
between requests. Surface resize/detach still completes mapping changes before
returning, and the GPU provider's synchronous completion contract is unchanged.
`--profile stop` also reports window RPC counts and the maximum RPC batch before
a completed repaint, excluding profiler queries. These counters are disabled
outside a profiling session and require no additional clock reads. STOP freezes
the current measurements; it is not a flush or presentation-completion barrier.

## Virtio GPU 2D backend

`virtio-gpu-server` implements the same buffer, FILL, COPY and PRESENT protocol
on x86_64/pc99. Driver Manager recognizes modern PCI `1af4:1050` display devices,
prefers this virtual display when present, and retains the common framebuffer
fallback. Both VGA-compatible `virtio-vga` and non-VGA modern PCI device classes
are recognized; the tested primary-display configuration uses `virtio-vga`.
The backend is not built on AArch64 while that platform lacks PCI/timer services.

- PCI vendor capabilities supply common configuration, device configuration and
  notification locations. BAR ranges, alignment, capability loops, lengths and
  notification arithmetic are checked. MMIO uses UC mappings; buffer/queue RAM
  remains Normal/WB. PCI MSI/MSI-X and INTx are masked for polling.
- Feature negotiation accepts `VIRTIO_F_VERSION_1`, not virgl, blobs, packed
  queues or optional ring features. An `ACCESS_PLATFORM` requirement is declined
  because this driver has no IOMMU mapper. An incompatible firmware-owned
  device is declined before reset where its feature state is already readable.
- A split control queue runs one command at a time. Every request carries a
  unique fence. Used-ring index, descriptor ID, response length/type, fence and
  reserved header fields are validated before its storage is reused. Polling
  yields through the timer and has a bounded retry count. Timeout poisons the
  queue and pins backing instead of freeing memory still available to DMA.
- CREATE zeroes DMA RAM, creates a BGRX resource, attaches its contiguous backing
  and shares that same allocation with the client through Alpha. Resource width
  includes stride padding; scanout exposes only the visible width. DESTROY
  disables an active scanout, detaches backing and unreferences the resource,
  waiting for each fence before releasing local RAM. Client ownership and
  quotas are still enforced by `nanami-gpu`.
- The standard 2D device has no fill/copy command. Those operations use the
  validated CPU implementation and **accelerated flags are zero**. PRESENT sends
  TRANSFER_TO_HOST_2D and RESOURCE_FLUSH; SET_SCANOUT selects a new resource.
  A resource's entire visible area is transferred before its first scanout so
  uninitialized host pixels cannot become visible. Later updates transfer only
  declared damage, using its byte offset and padded pitch.
- Only one enabled scanout is selected at startup; its dimensions remain fixed.
  No hotplug/mode-change, hardware-cursor, virgl/OpenGL/Vulkan or DRM interface is
  advertised. The existing display protocol also works for older Honoka images.
  Native capability flags request one merged PRESENT per frame, without claiming
  hardware vblank completion.

Service publication follows queue negotiation and display-info validation.
Initialization cleanup acknowledges reset before releasing queue DMA; failed
reset retains the process even if the manager's reply fails. A published native
provider is never replaced by a competing framebuffer writer. On `virtio-vga`,
reset returns the device to VGA compatibility for pre-activation fallback.

After rebuilding, normal `cargo xtask run` selects `virtio-vga` by default.
`cargo xtask run --gpu std` keeps standard VGA/GOP. Existing guest disks and
staging rootfs images are not automatically migrated by this selection.

The `virtio-gpu` host target covers real wire packets, padded pitches, CPU copy,
resource switching/ownership, the legacy display path, u16 ring-index wrap,
delayed/bad completions, failed reset and peer-sharing rollback. In addition,
snapshot QEMU validates the actual virtual device, not just a host model:

```sh
python3 tests/alter-linux/qemu-smoke.py --image out/virtio-gpu.img --gpu virtio --expect-virtio-gpu --storage ahci --smp 4 --program events-test --ui-stress
python3 tests/alter-linux/qemu-smoke.py --image out/virtio-gpu.img --gpu std --expect-framebuffer --storage virtio --smp 1 --program events-test
python3 tests/alter-linux/qemu-smoke.py --image out/virtio-gpu.img --gpu virtio --virtio-gpu-iommu --expect-framebuffer --storage ahci --smp 1 --program events-test
```

All three paths reached Honoka/Shell and completed `events-test`. The native
SMP 4 run's scrolling/history/clear screenshots were inspected. The third path
intentionally declines an unsupported feature and verifies live framebuffer
fallback on the same virtio-vga device. The ordinary xtask launcher was also
booted with its default USB root/input and native virtio display in a snapshot.
These checks validate virtio 2D, not the separate physical Intel backend.

The complete serialized native host suite on 2026-10-26 passed 856 tests
(7 existing ignored). Release services built for x86_64 and AArch64; the latter
correctly omits this pc99 PCI driver. The final boot image repeated both the
native virtio path and the deliberately declined-feature fallback successfully.

Device references: [Virtio 1.2 specification, section 5.7](https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html),
[QEMU virtio-gpu](https://www.qemu.org/docs/master/system/devices/virtio/virtio-gpu.html).

## Intel Gen9 BCS backend

The existing Skylake/Kaby Lake/Coffee Lake whitelist and conservative inherited
display-mode checks still apply. The backend:

- Acquires independent user forcewake bits in the GT and render domains (the
  latter is needed to read the private PAT), preserving firmware/kernel bits.
  Initial known-CFL ownership transfer retires all command engines without
  resetting display. Subsequent BCS initialization resets only the BCS domain,
  with READY and reset-complete ACKs; an executing firmware ring is refused.
- Uses a complete Gen9 non-render logical context, including the per-context
  register groups and masked STOP_RING clear, with Execlists submission. Typed
  `XY_COLOR_BLT` / `XY_SRC_COPY_BLT` packets implement fills and copies. The
  non-render image leaves RCS-only indirect-context fields zero.
- Installs only owned DMA pages in a private four-level PPGTT, and only uses
  driver-owned GGTT entries for context/ring/status/surface storage. GPU page-table
  attributes select WB **and** an LLC target in the private PAT. WB memory type
  alone is not an explicit LLC policy. Without full GT ownership the private
  PAT is never changed. After complete firmware GT retirement (including the
  vacant-GGTT allocation path), an all-WB reset/default PAT is initialized with
  one WB/LLC slot (index 7, byte 0x07), preserving
  all other entries and checking readback before allocating engine DMA. This
  GPU-private table is distinct from CPU PAT; CPU device-map policy is unchanged.
- Explicitly flushes CPU cache lines at CPU/GPU ownership boundaries. A matching
  post-sync memory breadcrumb, context-complete CSB event and idle engine are
  all required before reusing the context/ring. Polling has a bounded timeout
  and yields through the existing timer service after a bounded fast path;
  no GPU IRQ path is added. A validated local clock permits up to 100 us
  of fast polling (also bounded by 512 reads); without one the 32-poll budget
  is retained. Loss of the local source disables clock polling, rather than
  issuing a timer RPC on every iteration. CSB read pointers are acknowledged only after
  consuming entries. Command publication flushes the rewritten context, used
  ring extent and breadcrumb, not unchanged DMA pages. Breadcrumb reads wait
  until a matching context-complete event has been observed.
  IDLE-to-ACTIVE CSB entries cannot prove completion: their other fields,
  including context ID and completion flags, are undefined.
- Fills and copies private scratch surfaces, including a CPU overwrite between
  the GPU fill and copy, and verifies their pixels before
  exposing hardware capability flags. Failure leaves native CPU scanout
  available; uncertain engine DMA stays pinned. A subsequent device hang fails
  closed instead of racing CPU rendering against unfinished DMA.

This is **2D BLT acceleration**, not 3D rendering, OpenGL/Vulkan, Mesa, DRM or
full Wayland graphics support. Native display applicability/fallback policy is
documented in [Device Drivers](device-drivers.md).

### Intel specification cross-check (2026-11-14)

The physical `8086:3e91` is checked against the Coffee Lake configuration
supplement and the common Gen9/Kaby Lake programming volumes below. This is not
an assumption that an arbitrary Intel GPU shares this interface. Public PRMs
and Intel-authored driver/test code are used together where the public manual
omits the complete non-render context image or contains ambiguous field labels.

| Area | Specification and implementation check |
| --- | --- |
| GT inventory | CFL configurations distinguish GT2 from GT3's extra media engines. Filled-GGTT takeover remains limited to known GT1/GT2 IDs. |
| GPU private PAT | KBL Vol 2c part 2, PAT_INDEX / PAT_INDEX_L/H (pp. 503–505): low/high at 0x40e0/0x40e4 default to 0x03030303; memory type and target cache are separate fields. Normal private surfaces select WB plus LLC (0x07), matching Intel's `bdw_setup_private_ppat` normal-object policy. Missing policy is initialized in slot 7 only after full GT ownership; all other slots are preserved. Display backing is not mapped in this cached PPGTT. |
| Address translation | Vol 5, standard 48-bit legacy PPGTT: four levels, Present/RW, physical address below 39 bits, PAT/PCD/PWT index in leaf bits 7/4/3. Context descriptor selects legacy 48-bit PPGTT; LRCA/ring remain GGTT addresses. |
| Logical context | Vol 6, Logical Ring Context; Vol 2d, Context Descriptor Format; Intel `gen9_xcs_offsets`: PPHWSP then full Gen9 register image, 14/9/1/44 LRI groups, STOP_RING clear at 0x54. Vol 2c part 1 INDIRECT_CTX_OFFSET (p. 1069) forbids the RCS indirect-context facility on BCS; its slots remain zero. |
| BLT packets | Vol 2a, XY_COLOR_BLT (pp. 1270–1271), XY_SRC_COPY_BLT (pp. 1325–1327): 7/10 DWORD packets, zero high address, RGBA mask, F0/CC ROP, signed coordinates/pitch, exclusive x2/y2, aligned linear surfaces. Literal packet-vector tests use distinct padded source/destination strides. |
| Linear pitch | Vol 11 describes byte pitch; some Vol 2a fields say “in DWords”. Intel IGT `intel_blt_copy` confirms byte pitch for linear surfaces and division by four only for tiled surfaces. No unsupported tiled mode is enabled. ABI pitch is already capped below signed 16-bit overflow; forged layouts are rejected. |
| Synchronization | Vol 2a MI_FLUSH_DW (BlitterCS, pp. 993–995), Vol 6 Context Status (pp. 20–22): post-sync DWORD, TLB invalidation with post-sync enabled, six-entry CSB, valid matching completion plus memory fence and idle. IDLE-to-ACTIVE invalidates all remaining status fields and must be ignored. |
| Ownership/reset | Vol 2c RESET_CTRL/GDRST: masked request, READY acknowledgement, BCS-only bit 3 reset and completion before submission; no force through a running ring. Both initial CFL GT1/GT2 allocation paths retire all known GT command engines before taking PAT ownership, without resetting display. The vacant path preserves existing PTEs; only the filled path reclaims an arena. Intel's reset code supplies the GuC domain definition absent from the public GDRST bit-5 table. |

The physical boot with free GGTT entries at `0x02000000` exposed a missing
ownership transition: scanout succeeded, but acceleration still saw the all-WB
PAT and refused it. GT retirement is now tracked separately from arena
allocation. The production scanout regression checks vacant-GGTT retirement,
WB/LLC setup, unchanged scanout PTEs, and refusal without PAT mutation when the
ownership handshake fails. GPU execution/self-test behavior is also covered
by the separate BCS command model; neither model substitutes for UHD 630 silicon.

Primary references:

- [Intel Coffee Lake configuration supplement](https://cdrdv2.intel.com/v1/dl/getContent/684417).
- [KBL Vol 2a: command instructions](https://cdrdv2.intel.com/v1/dl/getContent/723916),
  [Vol 2c part 1: registers A–L](https://cdrdv2.intel.com/v1/dl/getContent/723921),
  [Vol 2c part 2: registers M–Z](https://cdrdv2.intel.com/v1/dl/getContent/723924),
  [Vol 2d: structures](https://cdrdv2.intel.com/v1/dl/getContent/723936).
- [KBL Vol 5: memory views](https://cdrdv2.intel.com/v1/dl/getContent/723948),
  [Vol 6: command stream programming](https://cdrdv2.intel.com/v1/dl/getContent/723951),
  [Vol 11: blitter](https://cdrdv2.intel.com/v1/dl/getContent/723968).
- [Intel non-render context layouts](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_lrc.c),
  [private PAT setup](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_gtt.c),
  [reset sequencing](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_reset.c),
  [non-render flush commands](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/gen8_engine_cs.c).
- [Intel IGT linear/tiled pitch and BLT command construction](https://android.googlesource.com/platform/external/igt-gpu-tools/+/refs/tags/android-13.0.0_r40/lib/intel_batchbuffer.c).

These checks do not replace physical validation. Acceleration flags remain
conditional on the on-device padded scratch fill/copy and pixel verification;
native scanout alone is not evidence of BCS acceleration.

The specification-audit run passed 245 related native tests (one existing
ignored). The 14 BCS tests include literal command vectors, every PAT index,
all-WB reset initialization/readback failures, zero non-render indirect-context
fields, and undefined IDLE-to-ACTIVE status rejection. No physical Intel GPU
execution or performance improvement is claimed by the host model or QEMU.

## Validation

```sh
cargo test --manifest-path tests/native-performance/Cargo.toml --test gpu --test gpu-blt --test virtio-gpu --test honoka-motion --test core-process -- --test-threads=1
cargo test --manifest-path tests/native-performance/Cargo.toml --test honoka-events --test graphics-profile
cargo xtask servers
cargo xtask servers --arch aarch64
```

`gpu` runs the real client/provider protocol, including ownership, bounds,
padding, quotas and dead-client reclamation. `gpu-blt` interprets the production
packets through the production PPGTT/Execlists code in a checked host MMIO/DMA
model, including CSB wrap and incomplete-fence failures. `honoka-motion` compares
GPU-protocol and CPU composition pixel-for-pixel through cursor motion and
window dragging, and checks fail-closed behavior. `core-process` covers mapping
sharing, both release orders and rollback failures.

`honoka-events` executes the production event loop with deterministic IPC/display
effects. It checks reply-before-presentation ordering, coalesced frames, the
request budget, mixed/deferred wakeups, no-work blocking, unchanged replies and
error propagation. Its modeled vblank wait is not a throughput measurement.
`graphics-profile` checks opt-in counters, completed-frame RPC batches, stop/reset
behavior and clock failures without introducing extra clock reads while disabled.

The BCS model independently checks the Gen9 context register layout (rather
than accepting the driver's earlier Gen8-shaped image), forcewake-protected
PAT access, preservation of firmware wake bits, BCS-only reset/timeout handling,
and retention of DMA after a submitted self-test fails. These checks are not
a substitute for the engine's on-device scratch fill/copy verification.

Validation on 2026-10-25: the complete serialized native host suite passed
846 tests (7 existing ignored), and the root workspace tool/UAPI suites passed
39 tests. x86_64 and AArch64 Release services built successfully, including a
complete x86_64 boot image with the new Alpha sharing operation. Disposable
snapshot QEMU runs passed framebuffer-provider publication and the unmodified
Linux `events-test` at AHCI/SMP 4 and virtio-blk/SMP 1. The SMP 4 run also
exercised Shell scrollback/history/clear; its captured screens were inspected.

QEMU's virtio GPU and framebuffer providers exercise the common protocol in
the guest, not the Intel engine. Neither the model nor QEMU proves physical
Intel operation or a performance gain. Physical validation must observe
`Gen9 BCS accelerated fill/copy/present ready` after the driver self-test and
check repeated presentation on the supported GPU.

Primary register references:

- [Intel Skylake command-stream programming PRM](https://cdrdv2-public.intel.com/685887/intel-gfx-prm-osrc-skl-vol06-command-stream-programming.pdf)
- [Intel Skylake structures PRM](https://cdrdv2-public.intel.com/685883/intel-gfx-prm-osrc-skl-vol02d-commandreference-structures.pdf)
- [Linux v4.19 logical-ring/context definitions](https://github.com/torvalds/linux/blob/v4.19/drivers/gpu/drm/i915/intel_lrc.c)
- [Linux v4.19 command definitions](https://github.com/torvalds/linux/blob/v4.19/drivers/gpu/drm/i915/intel_gpu_commands.h)
- [Intel-authored Gen9 context layout](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_lrc.c)
- [Intel engine reset sequencing](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_reset.c)
