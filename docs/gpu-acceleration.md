# GPU acceleration implementation log

Work starts at v0.11.2 (`dc9183df`) on `feature/gpu-acceleration`.
[Requirements and phase checklist](gpu-acceleration-draft.md) apply throughout.
[GPU v1](gpu.md) and [Alter Linux KMS](../tests/alter-linux/drm.md) describe
the compatibility surface. Track test results by execution environment.

The [Linux KVM follow-up](gpu-linux-kvm.md) covers the Linux host
comparison, Intel hardware via VirtIO, the resident Intel drivers, Debian
and FreeBSD clients. See [the i3-8100 trial guide](gpu-bare-metal.md)
for the boot image and checks on a physical machine. The
[i3-8100T serial trace and Surf regression](gpu-surf.md) cover a
successful native GPU check and a subsequent browser failure.

## Where to resume

Start with the [unified Debian disk](../thirdparty/debian/README.md#build-a-disk)
and the [Alter render device contract](../nanami/servers/apps/alter/README.md#render-devices).
The [release checks](gpu-linux-kvm.md#interactive-disk-at-3b779ba5)
cover one disk under VGA, VirtIO 2D and VirtIO Venus. See also
[software GLX on display-only systems](gpu-linux-kvm.md#glx-on-display-only-debian-systems) and the
[Linux and Apple Silicon builds](gpu-linux-kvm.md#host-builds-and-automated-debian-checks).
See the [measured CPU and Intel paths](gpu-linux-kvm.md#performance-on-the-release-fixtures)
and the [remaining stock Xfce validation errors](gpu-linux-kvm.md#stock-xfce-applications)
when comparing results.
The primary physical target is a Core i3-8100 with integrated UHD 630.
The direct driver selects a platform from PCI identity, GT topology and
stepping. No A9N change is needed to build the image.

| Path | Evidence | Outstanding checks |
|---|---|---|
| Intel Gen8 and Gen9 Core | [Direct 3e91 readback and MSI](gpu-surf.md), [initial state comparison](gpu-linux-kvm.md#initial-3d-state-on-gen8-and-gen9), [Debian memory sharing and no-execution controls](gpu-linux-kvm.md#private-intel-memory-sharing-on-debian) | Direct browser retest, shared GPU writes, recovery, other models and generations |
| Intel display | [Boot handoff](gpu-linux-kvm.md#splitting-render-and-scanout-ownership), [single-pipe refresh selection](gpu-linux-kvm.md#opt-in-refresh-selection-on-a-single-gen9-core-display), [pointer plane](gpu-linux-kvm.md#independent-pointer-plane) and model tests | Physical link, flip, vblank, cursor and restore, broader modesetting |
| VirtIO to Linux Intel | Independent i915 engine counters, draw and compute readback, [Debian and Xfce](gpu-linux-kvm.md#full-desktop-regression-before-sharing), [FreeBSD](gpu-linux-kvm.md#freebsd-opengl-launch), [WebGPU](gpu-linux-kvm.md#webgpu-through-the-gpu-service), [Honoka](gpu-linux-kvm.md#interactive-debian-with-gpu-composition) | Recheck transport-specific features against the host versions in the [fence results](gpu-linux-kvm.md#context-timeline-qualification) |
| CPU | Separate Lavapipe, Zink on Lavapipe and framebuffer tests | Exclude these runs from hardware results |

Run `./thirdparty/debian/build.py disk` for the interactive USB image.
Cargo builds the [private Intel archives](../nanami/servers/core-services/intel-graphics-server/mesa/README.md)
and native Venus client with their respective components. Use the
ordinary Debian bundles on a real machine. The observer is an isolated
CI program that must fail every pixel check. Record the image digest,
the device status and the before/after batch counters with the Debian
report. A GPU name alone does not qualify a hardware path. The latest
[client termination test](gpu-linux-kvm.md#client-exit-behind-a-cpu-dependency)
also checks lifetime across a process boundary.

## Requirements and verification map

Use [the draft roadmap](gpu-acceleration-draft.md#18-implementation-roadmap)
as the requirements list. This index distinguishes implementation and
execution. A simulated command stream, a CPU device and a host GPU are
three different outcomes.

| Phase | Implementation and evidence | Boundary |
| --- | --- | --- |
| 0 | [Architecture survey](#initial-inspection-and-evidence-2026-12-26), [Mesa and renderer build](../nanami/servers/core-services/intel-graphics-server/mesa/README.md), [FreeBSD discovery](gpu-linux-kvm.md#alterfreebsd) | Pinned sources, x86-64 |
| 1 | [Display transactions](#display-transaction-bring-up), negotiated modes and damage, framebuffer adapter and Honoka, [compatibility boots](gpu-linux-kvm.md#queued-display-and-intel-handoff-regression-results) | Plane and vblank support depends on the display endpoint |
| 2 | [Session rights, handles, buffers, images and sync](#native-resource-protocol-v1), [channels](#native-cross-process-channel), [Linux sharing](gpu-linux-kvm.md#render-context-sharing-through-prime) | Cross-session grants and independent mappings retain an object until its last reference |
| 3 | [Venus command transport and CPU Vulkan](#alterlinux-venus-investigation), [compositor](#honoka-vulkan-integration-trials) | Lavapipe remains a CPU control |
| 4 | [DRM discovery, GEM, contexts, blobs and execution](../tests/alter-linux/drm.md), [syncobj](#linux-drm-syncobj-eventfd), Vulkan enumeration and checked compute | Virtual DRM on Alter/Linux |
| 5 | [DRI3](#linux-dri3-streaming-from-vulkan), [stock X11](#stock-venus-x11-swapchain-on-linux), [Wayland](#linux-nested-wayland-test), [Xfce](gpu-linux-kvm.md#checking-xfce-scanout-independently), Zink via EGL and GLX, GBM | Desktop input and visible pixels tested. CPU display copies can coexist with accelerated applications |
| 6 | [GT ownership](gpu-linux-kvm.md#gen9-reset-audit), [private queues and ANV](gpu-linux-kvm.md#gen9-queue-initialization-and-pci-coverage), [DMA and retirement](gpu-linux-kvm.md#debian-and-queue-setup-checks) | Physical MI writes, interrupts, context saves, reset and Vulkan readback on Nanami remain open |
| 7 | [WSI, swapchains and image lifetime](#linux-kms-and-native-wsi-unified-image-ownership), [Honoka composition](gpu-linux-kvm.md#interactive-debian-with-gpu-composition), [WebGPU](gpu-linux-kvm.md#webgpu-through-the-gpu-service) | Separate CPU and forwarded Intel runs. The unified disk checks renderer readiness at startup |
| 8 | [PCI coverage](gpu-linux-kvm.md#gen9-queue-initialization-and-pci-coverage), [Gen8/9 state](gpu-linux-kvm.md#initial-3d-state-on-gen8-and-gen9), [HasVK power requests](gpu-linux-kvm.md#broadwell-context-power-request) | PCI family, revision and fuse policy. Offline compiler coverage does not qualify a physical device |
| 9 | [FreeBSD DRM/KMS](gpu-linux-kvm.md#alterfreebsd), [Mesa Venus, Vulkan and Zink](gpu-linux-kvm.md#freebsd-opengl-launch) | Tested amd64 clients and KMS fixture. The forwarded hardware measurement covers the host renderer |
| 10 | [Scanout handoff](gpu-linux-kvm.md#splitting-render-and-scanout-ownership), [monitor timings](gpu-linux-kvm.md#cta-monitor-modes-on-the-inherited-intel-display), [queued flip](gpu-linux-kvm.md#queuing-a-direct-primary-plane-update), [cursor](gpu-linux-kvm.md#independent-pointer-plane) | Inherited Gen9 link and compatible primary plane. Refresh changes limited to the [validated same-clock subset](gpu-linux-kvm.md#opt-in-refresh-selection-on-a-single-gen9-core-display). Physical verification pending |

For measurements start with [IPC](gpu-linux-kvm.md#same-sender-reproduction),
[resource and rendering tests](../tests/graphics/README.md),
[client accounting](gpu-linux-kvm.md#per-client-gpu-engine-accounting),
[checked transfers](gpu-linux-kvm.md#checked-transfers-and-per-client-accounting)
and [private VM cost](gpu-linux-kvm.md#avoid-repeated-directory-walks).
The i3-8100 run still needs the device identity, startup diagnostics,
readback, positive engine deltas, and measurements on the physical
machine as described in the [Japanese guide](gpu-bare-metal.md).
No A9N kernel changes are part of this series.

## Integration plan

1. Preserve Alpha's named `display_service` selection and existing 2D protocol.
   Add versioned display discovery, image retention, transaction validation and
   presentation to fb-server, virtio-gpu-server and intel-graphics-server.
   Move Honoka's screen canvas to that path when advertised. Compare sparse
   damage against legacy presentation at SMP 1 and 4.
2. Use owner-authenticated sessions for graphics resources. Check generations,
   transfer rights, ranges, quotas and reference lifetimes for mappings,
   submissions and scanout. Track render, present and release separately.
   Keep packet validation in userland and isolate per-session queues.
3. Validate Venus and Lavapipe against a native Linux reference. Reuse Mesa
   encoding and virglrenderer decoding. Verify shared rings, notifications,
   host-visible memory and offscreen draw/compute before presenting to Honoka.
4. Connect the common resource layer to Alter's DRM file descriptions.
   Add GEM/PRIME, syncobj, VirtGPU, discovery, virtual atomic KMS and test
   unmodified Linux Venus, Zink, EGL, GBM, DRI3, Present and Xfce.
5. Extend Intel hardware support from BCS to RCS with protected address spaces,
   engine lifecycle, interrupts and Mesa integration. Gate hardware claims on
   live execution, rendered pixels and driver identity.
6. Implement native Vulkan WSI and compositor ownership, WebGPU, additional
   Intel generations, FreeBSD adapters and native display features. Repeat
   functional, fault, scalability and regression checks against section 19.

## Initial inspection and evidence, 2026-12-26

* `nanami-gpu::Service` already validates owner PID, layout, damage and quotas.
  CREATE allocates shared pages through Alpha. FILL/COPY/PRESENT are synchronous.
  Honoka's primary and scratch canvases can use them. The compositor also has
  a CPU-only shared framebuffer path. Intel uses GGTT, PPGTT and Execlists for
  Gen9 **blitter** work. The VirtIO queue supplies fenced 2D transfers. Neither
  proves a Vulkan render device. Alter/Linux exposes a virtual card, sparse
  RAM files and software page flip events. Its presentation copies to Honoka.
* Baseline host suites passed 128 tests in gpu, gpu-blt, virtio-gpu, linux-drm,
  drm-damage-queue, honoka-motion, honoka-events and graphics-profile.
* On the Linux host, Mesa 26.0.8 Lavapipe with LLVM 21.1.8 enumerated as a CPU
  device with Vulkan 1.4.335. With `virgl_test_server --venus --no-virgl`
  using this ICD, `VN_DEBUG=vtest` and the virtio ICD, vulkaninfo enumerated
  Venus over llvmpipe, CPU, Vulkan 1.2.0. This tests Linux vtest discovery only.
  KVM is available outside the sandbox. No /dev/dri node is exposed.
* [Mesa Venus](https://docs.mesa3d.org/drivers/venus.html) requires Vulkan
  1.1 and external memory FD support on Linux. The documented mapping assumptions
  also require an actual export and mapping test per driver. Verify HasVK
  separately. The [Zink requirements](https://docs.mesa3d.org/drivers/zink.html)
  depend on the GL feature level. Guest and native library porting, FreeBSD,
  Intel hardware and all end-to-end rendering gates remain open.

Keep disposable runs in out/graphics, retaining only the current and previous
attempt. Preserve findings here before rotation. No A9N kernel changes.

## Display transaction bring-up

The initial x86-64 build in nested checkout out/corevm/snmain built the
userspace services but Cargo associated the UEFI loader with the outer workspace.
Running the same xtask build from a separate source tree containing the pinned
Spencer, A9N, Nun and loader sources produced a bootable image. No kernel or
loader edits were needed. The first KVM run at SMP 1 with standard VGA reached
Honoka through the new transaction API and passed Alter/Linux events-test.
On SMP 4, individual serial bytes from unrelated services can interleave inside
the framebuffer registration messages. On VirtIO SMP 1 the GPU log prefix was
split, despite successful native scanout and Honoka startup. One KVM SMP 4
VirtIO boot timed out in firmware before the Nanami loader. Use independent
evidence from the negotiated adapter and completed frame, and retain existing
provider-specific publication tests.

The first native Linux reference draw on Lavapipe passed 64 checked frames.
Vtest Vulkan enumeration alone was insufficient. With virglrenderer 1.2.0,
blob export returned -22 on allocation. The vtest server accepts DMA-BUF and
SHM for host blobs, while Venus can also export opaque Vulkan memory. This
host lacks both /dev/udmabuf and a render node. Further mapping tests required.

### Fixed-mode display ABI v1

The display endpoint advertises `DISPLAY_CAP_TRANSACTIONS`. Honoka imports
only its primary canvas at startup and tests the full-screen placement. The
legacy shared framebuffer and GPU v1 operations remain available. Each commit
uses a single request, including up to three sparse rectangles. No per-frame
discovery, heap allocation, new lock or additional buffer copy is required.
The protocol lives in `nanami-uapi::gfx::display::transaction` and uses the
existing native 64-bit IPC registers.

| Operation | Input after request code | Reply after success |
| --- | --- | --- |
| GET_DISPLAY_INFO | Version 1 | Version, provider kind, maximum damage count packed in word 0, feature bits in word 1 |
| ENUMERATE_MODES | Zero-based ordinal | Width and height, stride and refresh in mHz (zero if unknown) |
| GET_SUPPORTED_FORMATS | Zero-based ordinal | DRM FourCC and modifier |
| IMPORT_IMAGE | Local 2D handle, FourCC, modifier, offset | Fresh image ID, zero |
| TEST_COMMIT | Image ID and 1–3 packed damage rectangles | Zero, zero |
| COMMIT | Same fields as TEST_COMMIT | Presented and released sequence values |
| RELEASE_IMAGE | Image ID | Zero, zero |

Queries end with two zero words. Only the current mode and a linear XRGB8888
primary plane at offset zero are supported. Revalidate owner, layout and all
damage before any side effect. One import per surface may outlive the buffer
handle. Failed releases keep the quota charged. The framebuffer adapter copies
damage, Intel copies to its own scanout and flips, and VirtIO transfers to a
host resource and flushes. The source is reusable at synchronous completion.
These sequence values do not imply a hardware vblank event. No direct scanout,
arbitrary modeset, hardware vblank wait or asynchronous fence is advertised.

### QEMU and host checks, 2026-12-26

Build the freestanding events-test as in [the Alter tests](../tests/alter-linux/README.md).
For a disposable image, use a fresh rootfs and output path.

```sh
NANAMI_FB_PROFILE=1 cargo xtask build --offline --no-linux-bins --no-freebsd-bins \
  --linux-bin out/events-test --rootfs out/graphics-root.img --output-image out/graphics.img
for smp in 1 4; do
  for gpu in std virtio; do
    python3 tests/alter-linux/qemu-smoke.py --image out/graphics.img --accel kvm \
      --smp "$smp" --gpu "$gpu" --expect-display-transactions --program events-test
  done
done
```

All four runs passed, including a fresh SMP 4 VirtIO boot. They checked the
negotiated provider kind, initial render, events-test exit and absence of logged
commit errors. No physical Intel device was exercised. The single-run profile
below excludes the first interval and divides the sums of the next six
`honoka.perf` intervals by completed frames. The activity was shell input and
cursor updates at 1920×1080. Times include timer RPC, preemption and host
scheduling. These are diagnostic observations, not saturation throughput.

| Display | vCPUs | Frames | Mean composition µs | Mean presentation µs |
| --- | ---: | ---: | ---: | ---: |
| Framebuffer | 1 | 49 | 56.98 | 59.98 |
| Framebuffer | 4 | 49 | 285.45 | 815.29 |
| VirtIO 2D | 1 | 49 | 65.71 | 1778.27 |
| VirtIO 2D | 4 | 50 | 274.08 | 3036.14 |

The four-vCPU framebuffer sample includes a 17.152 ms maximum presentation.
Investigate VirtIO queue completion sleeps separately from compositor CPU
time. There is no demonstrated SMP speedup here.

The targeted native host run passed 202 tests with two existing timing tests
ignored. It covered gpu, gpu-blt, virtio-gpu, linux-drm, drm-damage-queue,
honoka-motion, honoka-events, graphics-profile, hotpaths, honoka-info-panel and
intel-graphics. The motion test compares pixels and request counts with the
legacy protocol. The queue test checks that a test-only transaction touches
no descriptors and that the peer can unmap before final image release.

## Linux Vulkan reference, 2026-12-26

[Offscreen test and reproduction](../tests/graphics/README.md). Compared direct
Lavapipe and the Mesa Venus client over virglrenderer vtest and Lavapipe in
Linux KVM VMs with CONFIG_UDMABUF=y. Both identified a CPU renderer, with
driver IDs 13 and 22 respectively. The same host libraries on the outer Linux
environment without /dev/udmabuf failed the vtest blob path. Mesa's llvmpipe
checks for that device when advertising DMA-BUF export. The vtest host blob
path in virglrenderer 1.2.0 rejects opaque Vulkan FDs. A Nanami adapter must
handle memory import and coherence explicitly, including the distinction
between opaque, shared memory and DMA-BUF resources.

Each row gives the median of three processes, each with one warmup and 64
serial submissions. VMs used 2 GiB RAM. LP_NUM_THREADS matched the vCPU count.
Submit-plus-wait is computed per process before taking the median.

| Linux backend | vCPUs | Init ms | Submit µs | Wait µs | Submit + wait µs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Lavapipe | 1 | 29.18 | 95.43 | 417.50 | 513.18 |
| Venus + Lavapipe | 1 | 37.79 | 1.39 | 538.70 | 540.03 |
| Lavapipe | 4 | 51.08 | 19.85 | 621.62 | 641.26 |
| Venus + Lavapipe | 4 | 41.31 | 1.73 | 960.44 | 962.23 |

All 768 measured frames passed draw, compute and readback validation. The
negative Intel selector rejected the host CPU ICD. The four-vCPU cases took
longer on this small serial workload. This experiment measures Linux software
rendering only. Nanami protocol transport, concurrent workloads and physical
hardware need separate measurements.

## Nanami Alter/Linux Vulkan bring-up

On 2026-12-26 the Linux x86-64 fixture and unmodified Ubuntu Mesa 26.0.8
Lavapipe ICD ran on Nanami through Alter/Linux in KVM. Both 1 and 4 vCPUs
reported driver 13, device type CPU and passed 64 measured frames of the
offscreen draw, compute and readback. The single-vCPU run with serial traces
had mean submit and wait times of 48.2 µs and 2807.2 µs. The four-vCPU run
with terminal traces measured 513.0 µs and 1416.2 µs. Do not infer scaling
from these different trace modes. One earlier four-vCPU attempt stopped in
OVMF before the loader. This direct in-process software test bypasses the
planned GPU Server, Venus transport and native Vulkan WSI.

The extended fixture passed on both standard VGA (1 vCPU) and VirtIO 2D
(4 vCPUs). It modesets a virtual 640×480 desktop, converts coherent readback
to XRGB8888 on the CPU and checks a software KMS page flip event. Independent
QEMU captures of the Honoka output matched the 256×256 red and green triangle
apart from the rasterization edge. Both processes exited successfully after
removing the framebuffer. This path includes two CPU copies and does not
exercise a Vulkan swapchain, direct sharing, Venus or hardware rendering.

The reduced rootfs built by stage-linux.sh with the optional vulkaninfo
binary passed `vulkaninfo --summary` under Nanami (KVM, 4 vCPUs). Output
identified Vulkan 1.4.335, vendor 0x10005, device 0, CPU and
DRIVER_ID_MESA_LLVMPIPE with LLVM 21.1.8. The Ubuntu loader enumerated this
driver directly. The VirtGPU render-node test remains separate.

## Native resource protocol v1

The selected display provider exposes a control-plane resource namespace at
the existing GPU service endpoint. Legacy surfaces and display transactions
keep their existing IDs. Use `gpu::session::features` and `Session::open`.
The feature mask includes system RAM, linear image descriptors and timelines.
It makes no Vulkan, DMA or hardware execution claim. Alpha authenticates IPC
senders. Only the provider resolves backing indices or peer mappings.

* Every session and grant name pairs a 32-bit table index with a non-repeated
  32-bit generation. On counter exhaustion new names fail closed. Each
  operation validates both the session and the caller. A transfer token pins
  the storage in the sender's table, can narrow rights and can be imported
  once by the designated session. Failed import keeps escrow intact. Release
  cancels a token. Closing either endpoint withdraws pending transfers.
  Completed imports outlive the source session.
* The provider admits 16 sessions, four per PID, 64 entries per session and
  256 backing objects. The system RAM pool limits original allocations to
  64 MiB and 64 objects per creator PID and 128 MiB across all sessions.
  Aliases add references without allocating a second buffer. CPU mappings
  require READ, WRITE and MAP because Alpha exports full writable allocations.
  The mapped length must match the page-rounded allocation. Alpha controls
  the actual physical reference lifetime. The client releases its mapping
  before acknowledging UNMAP. An acknowledgment is not remote revocation.
  Live sessions must unmap before close. On allocation pressure the provider
  checks owner liveness. A failed final release stays charged.
* Linear single-plane XRGB8888, ARGB8888 and XBGR8888 views validate stride,
  offset, row extent and format, retain backing and cannot map as raw buffers.
  These descriptors do not yet grant display control or scanout.
* Each session can arm one outstanding notification. Registering a wait and
  testing its threshold are a single control operation. A signal advances a
  64-bit timeline strictly and visits only the subscribing sessions in its
  bitmap. The caller parks on a dedicated notification. A timed wait uses
  the timer service's one-shot deadline and rechecks the timeline on wake.
  Slots 64 through 79 on each provider are reserved for the notification
  aliases. Dedicated slots are required on the client. No graphics lock
  spans the wait. Control dispatch still shares the provider service loop.

The 11 targeted host suites passed 208 tests, with two timing tests ignored.
The GPU cases exercise sender isolation, stale generation and ticket reuse,
quota pressure, rights narrowing, lifetime, invalid layouts, failed import,
targeted notifications and cancellation. Mock IPC does not measure runtime.

### Native measurements, 2026-12-26

Build with the events-test image as above. Run the shell command
`nanami-info display --resources` or automate with the same QEMU test
using `--gpu-resources --expect-display-transactions` and no `--program`.
The diagnostic uses two sessions in one process, two distinct mappings,
a shared timeline, a 1 ms timeout during warmup, notification receipt and
readback after the source closes. It checks the first and last words of
each 256 KiB allocation, including zero initialization. The initial SMP 1
host matcher missed the padded serial label and timed out despite the PASS
line. The revised matcher accepts the logger's leading spaces.

The first two runs on standard VGA with KVM and a local counter measured
these wall times in µs, 16 operations per column after warmup.

| vCPU | Open | Allocate | Map | Export + import | Signal | Receive + query |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 39.82 | 83.24 | 57.11 | 40.96 | 39.82 | 39.62 |
| 4 | 223.88 | 410.93 | 382.24 | 297.27 | 196.79 | 159.74 |

The signal is already pending at receive time. This measures the API round
trips in a serial workload, with different service placement. It does not
measure thread wake latency or throughput under parallel submission. SMP 4
latency increased across all six operations. Avoid these control RPCs per
Vulkan draw. Evaluate per-session shared data paths separately.

## VirtIO 2D completion cost

The control queue used 1 ms timer sleeps after an incomplete status check.
Enabled opt-in counters with NANAMI_FB_PROFILE=1. On 2026-12-26 a KVM
`--gpu virtio --gpu-resources --expect-display-transactions` run at each
CPU count passed the resource suite. Counted the first 64 TRANSFER and
FLUSH requests and the five complete Honoka intervals after the first.
Before MSI-X the results were as follows.

| vCPUs | Transfers delayed | Flushes delayed | Sleeps | Frames | Compose µs/frame | Present µs/frame |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 16/32 | 3/32 | 19 | 41 | 57.83 | 974.15 |
| 4 | 12/32 | 5/32 | 17 | 42 | 283.86 | 2315.33 |

Investigate control queue interrupt delivery, retaining the used ring checks
and a bounded timeout. [VirtIO 1.2, sections 2.7 and 4.1](https://docs.oasis-open.org/virtio/virtio/v1.2/virtio-v1.2.html)
describe split ring suppression and the PCI vector selection interface.

### MSI-X trial

On a supported PC99 device the PCI transport bounds-checks the MSI-X table
against BAR size and the other mapped PCI regions. It masks unused entries,
programs the first entry with the receiver granted by Alpha, and verifies
the control queue vector selection. On incomplete commands the driver clears
interrupt suppression, issues a full barrier, rechecks the used index and
only then waits on a private notification. A single replaceable watchdog
bounds a stalled wait to 250 ms plus scheduling. The driver still validates
the status bits, used-ring advancement, descriptor, response and fence.
The normal service port and A9N kernel are unchanged.

| vCPUs | Transfers delayed | Flushes delayed | Sleeps | IRQ observed | Frames | Compose µs/frame | Present µs/frame |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 11/32 | 5/32 | 0 | 2 | 41 | 50.29 | 412.29 |
| 4 | 19/32 | 2/32 | 0 | 5 | 42 | 267.07 | 861.90 |

The IRQ column counts delayed requests that consumed a receiver badge.
The recheck often sees the completion before sleeping. Both resource
benchmarks passed. The observed mean presentation times fell by 58% and
63% in these single-run samples. This is a virtual 2D control queue result.
It does not measure the Vulkan path. All 14 host virtio-gpu tests passed
including early notifications, watchdog timeout, DMA retention, MSI-X table
placement and masking. With QEMU vectors=0, the 1-vCPU test passed through
the timer path with 20 sleeps and zero IRQs. Use `--virtio-gpu-no-msix` or
`--expect-virtio-msix` with `--gpu virtio` to exercise the two modes.

The 4-vCPU MSI-X KMS triangle and teardown passed. The first IOMMU fallback
attempt timed out with only 43 bytes of OVMF escape sequences before boot.
A fresh boot with the same 4-vCPU image and `--virtio-gpu-iommu` declined
ACCESS_PLATFORM before scanout, selected the framebuffer transaction path
and passed events-test.

## Alter/Linux Venus investigation

The first 1-vCPU run launched Mesa Venus, virgl_test_server with Venus and
virgl_render_server as distinct guest processes. It reached context creation.
The terminal showed virgl_renderer_resource_export_blob returning -22 and
the server closed the connection. Strace recorded repeated zero-byte reads
by the client until the host harness timed out. Mesa 26.0.8's vtest read loop
checks a negative return but does not progress on EOF. This matches the
outer Linux host failure without udmabuf. Mesa's llvmpipe opens /dev/udmabuf,
creates a shrink-sealed memfd and exports a page-aligned region. Verify this
path using real descriptor transfer, shared mapping and pixel readback.

### Venus across Alter processes

Implemented single-region UDMABUF_CREATE for the graphics personality.
The [Linux exporter](https://github.com/torvalds/linux/blob/master/drivers/dma-buf/udmabuf.c)
requires a shrink seal. The descriptor retains the backing memory, supports
SCM_RIGHTS, shared mmap and the restricted size query. DMA_BUF_IOCTL_SYNC
orders CPU accesses on coherent RAM. The [DMA-BUF interface](https://docs.kernel.org/driver-api/dma-buf.html)
also covers device attachments and implicit synchronization. Neither is
provided here. There is no physical DMA mapping or CREATE_LIST.

Tracing on 1 vCPU showed four successful exports and an onscreen triangle.
With syscall tracing disabled, QEMU KVM VirtIO VGA with MSI-X and a 640×480
Alter window produced the following single samples. Both ran the same
256×256 Vulkan draw, compute and mapped readback for 64 measured iterations,
then a software KMS flip verified by the host screenshot. The client, server
and shell reported zero status. Two earlier 4-vCPU launches stopped in OVMF
before any OS output and are excluded.

| vCPUs | Init ms | Mean submit µs | Mean wait µs |
| ---: | ---: | ---: | ---: |
| 1 | 911.21 | 25.25 | 845.61 |
| 4 | 3484.70 | 57.35 | 1189.97 |

The unmodified Mesa client reported Venus, driver ID 22, CPU device type 4,
vendor 0x10005. The renderer used Lavapipe with LLVM 21.1.8. The additional
vCPUs did not improve this serialized workload. This test uses vtest in
Alter/Linux. It does not exercise a Nanami render node, a native GPU server,
a Vulkan swapchain or hardware acceleration.

### OpenGL over Venus

The same root with Mesa's Zink DRI module and GLVND passed surfaceless EGL,
GLSL and 64 OpenGL draws with RGBA readback. The check requires the Zink,
Venus and llvmpipe names in GL_RENDERER and verifies both colors per frame.
On 1 vCPU with standard VGA, vulkaninfo --summary independently reported
Vulkan 1.2.0 with DRIVER_ID_MESA_VENUS, CPU. The GL context reported OpenGL
4.6 core. Initialization took 1674.91 ms and mean draw plus readback was
1407.53 µs. A separate host Linux sample using direct Zink on Lavapipe
reported 151.06 ms and 3034.81 µs. These environments differ in CPU count
and Vulkan transport. They do not isolate overhead. The host regression
suites passed 432 tests across seven Alter/Linux targets.

At 4 vCPUs with VirtIO VGA and MSI-X the same Zink guest test passed
with 2872.71 ms initialization and 2124.15 µs mean draw plus readback.
The launcher checks the actual GL or Vulkan client exit as well as the
shell. The one-shot vtest server terminates its renderer workers on disconnect.

### PRIME and GEM sharing

Sharing now preserves the exported range and access rights separately from
the image layout. ADDFB2 validates the last visible pixel of the supplied
plane against the view. Host tests cover reimport, reference retention,
bad geometry, read-only aliases and mprotect. All 436 tests in seven Linux
suites passed. The [guest fixture](../tests/alter-linux/drm.md) tests export,
sender close, import through another open, mmap aliases, early handle close
and presentation. Two early SMP runs failed before starting Alter when ext2
and virtio-gpu boot messages interleaved byte by byte. The test now also
accepts a positive interrupt counter from the running driver as evidence
of MSI-X operation.

KVM, VirtIO VGA, MSI-X, no per-syscall tracing, same 64-frame serialized
Vulkan draw, compute and verification workload. PRIME sharing, the KMS flip
and external display check follow the timed loop.

| Backend | vCPUs | Init ms | Mean submit µs | Mean wait µs |
| --- | ---: | ---: | ---: | ---: |
| Lavapipe | 1 | 427.86 | 41.27 | 669.19 |
| Venus vtest to Lavapipe | 1 | 776.12 | 26.78 | 850.77 |
| Lavapipe | 4 | 552.79 | 331.80 | 1238.30 |
| Venus vtest to Lavapipe | 4 | 2801.20 | 36.92 | 1038.79 |

All four variants passed including the display and cleanup checks. A further
4-vCPU launch produced only OVMF escape codes and lost its monitor connection
during diagnostics. The successful Venus rerun recorded control queue IRQs.
The high variance between the direct and vtest samples needs repeated trials
and scheduler measurements. These single samples do not establish a speedup.

### DRM syncobj bring-up

Shared state for opaque syncobj fds and binary and timeline waits builds
with both Alter personalities. The Linux host suites passed 439 tests.
New checks cover immutable snapshots across a blocked wait, shared object
lifetime, ready-any and ready-all, invalid signal arrays, deadline rounding,
alarm failure and cancellation. Guest verification follows separately.

The [syncobj guest test](../tests/graphics/syncobj.c) passed on KVM with
1 vCPU (standard VGA) and 4 vCPUs (VirtIO MSI-X). A requested 10 ms timeout
returned ETIME after 10.42 ms and 10.73 ms respectively. The child used an
independent DRM open to import the inherited fd and signal point 19. The
parent woke from a wait for 18 and observed 19. Both processes exited cleanly.
One earlier 4-vCPU instance again stopped before the loader and its monitor
closed before the register dump. No CPU work was counted as a device fence.

### VirtGPU transport design

The Mesa 26.0.3 source used to inspect the ABI selects the simulated syncobj
and submit paths inside vn_renderer_virtgpu.c. It needs a pollable fence fd
from EXECBUFFER, including an empty submission on ring 0. The client library
itself manages the Vulkan command ring and reply data in exported HOST3D
blobs. The Linux DRM syncobj tests therefore do not prove Venus compatibility.

Use libvirglrenderer as a graphics-session worker in the Linux personality
to reuse its process isolation, Mesa loader and LLVM dependencies. Have the
worker publish the real Venus capset. Keep the broker local to its graphics
session, authenticate its registration and retain resource identities in
Alter. Register only for an opted-in launch. An independent render node
should offer no KMS ownership. libdrm can discover a platform device through
the character-device subsystem link and MODALIAS. No physical PCI identity
is required. Keep this path separate from the Linux vtest reference.
Verify context creation, actual shared blobs, asynchronous fence retirement,
renderer loss and teardown before enabling an application profile. This
is an intermediate Linux adapter. Native IPC access and hardware execution
remain separate requirements.

First worker build succeeded. Host regressions remain at 439 passes. Two
manual launches exceeded the shell's 96-byte input limit. The second
trace confirmed truncation after the first ICD argument. Use the staged
alter-virtgpu.sh to configure both manifests and exec the worker as the
session leader. The test rejects a shell-only exit.

### Mesa Venus on the DRM render node

The session worker links virglrenderer 1.2.0 with the render server and
asynchronous context fence callbacks. The unmodified Mesa 26.0.8 guest
loads its virtio ICD with VN_DEBUG unset. In the 1-vCPU vulkaninfo trace
the client issued six GETPARAM calls, one GET_CAPS, two MAPs and 170
EXECBUFFERs. The result was Vulkan 1.2.0, MESA_VENUS, CPU (llvmpipe).
The [reproduction steps](gpu-venus.md) keep the application,
renderer and virgl_render_server in separate guest processes. The two memory
types observed in the rendering runs are SHM for command and reply traffic
and coherent DMA-BUF for CPU-accessible device memory.

KVM guest runs with exit diagnostics and no per-syscall tracing, 64 measured
frames per workload. The Vulkan fixture also checked the virtual KMS output
on the Honoka display. The OpenGL test checked EGL and OpenGL 4.6 core with
Zink and Venus by GL_RENDERER and validated pixels from a pbuffer.

| vCPUs | Display | Vulkan init ms | Submit µs | Wait µs | Zink init ms | GL draw + read µs |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 1 | Standard VGA | 1058.60 | 29.67 | 921.47 | 1702.78 | 1419.14 |
| 4 | VirtIO MSI-X | 2126.79 | 50.79 | 896.07 | 4004.54 | 5656.72 |

These are single samples with different scanout devices. The Zink result
motivates matched runs with per-stage profiling. No hardware rendering,
native transport, swapchain presentation or desktop integration is inferred.
Host regression totals reached 442, including the loss of an active worker,
wrong completion token, rejected blobs and ownership of the copied command.

### Matched scanout reruns

With VirtIO VGA and MSI-X for both CPU configurations, the rebuilt worker
and exclusive CONTEXT_INIT reservation passed the 64-frame Vulkan and KMS
checks again. CPU rendering, wall times with exit diagnostics only.

| vCPUs | Init ms | Mean submit µs | Mean wait µs | Sum µs |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 1198.84 | 36.24 | 985.80 | 1022.04 |
| 4 | 2666.29 | 48.14 | 963.93 | 1012.07 |

Two Zink runs per configuration (same display, shader cache disabled, 64
measured frames with a blocking readback) reproduced the slowdown.

| vCPUs | Init ms | Mean draw + read µs |
| ---: | ---: | ---: |
| 1 | 1436.21 | 1407.05 |
| 4 | 3049.74 | 4607.57 |
| 1 | 1680.20 | 1390.16 |
| 4 | 2709.93 | 4378.59 |

### Venus control traffic and blocking readback

Worker v1, same KVM guests, `--venus-drm zink --venus-profile`. CPU
renderer. One run per setting, all framebuffer checks passed. Control counts
include setup and teardown. Per-frame measurements exclude warmup. Read
time includes waiting for Vulkan work. Profiling adds clock reads.

| vCPUs | LP_NUM_THREADS | Draw µs | Read µs | p50 µs | p95 µs | Max µs | Submits | Receive µs | Dispatch µs |
| ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | default | 26.92 | 1301.48 | 1286.99 | 1433.30 | 2089.27 | 16 | 70.03 | 196.96 |
| 4 | default | 50.65 | 5936.97 | 6319.86 | 7687.18 | 8843.85 | 97 | 279.92 | 659.21 |
| 4 | 1 | 32.94 | 11642.30 | 11568.19 | 16669.61 | 17338.65 | 80 | 204.21 | 522.56 |
| 4 | 2 | 43.05 | 17191.85 | 17532.24 | 22243.33 | 24938.26 | 121 | 296.95 | 751.04 |

The first two runs sent 592 and 2536 bytes of control data respectively.
Each run created six blobs and requested three fences. Most submissions
have no waiter. Per-command completion IPC and unrelated readiness scans
are avoidable. Control traffic alone does not explain the whole difference.
Mesa's vn_ring uses an idle timeout and may need additional notifications
as delays increase. Keep the default thread policy.

The v1 Vulkan KMS profile on four vCPUs passed with 12 submissions,
2 fences, 5 blobs and 372 bytes of controls. Mean receive and dispatch
were 217.70 µs and 1780.92 µs. The application measured 49.24 µs submission
and 1041.55 µs fence wait. The initial new out-of-order test expected
POLLIN alone. The readiness helper returns both normal-read and input
bits (65) before poll masks them, so check both bits.

### Worker v2 results

The worker acknowledges successful unfenced controls on the next receive.
Header and command share a vector copyout. Only the first queued item wakes
the worker and only real fence changes wake fd pollers. Explicit v1 replies
still work. Host regression 444/444 across seven Alter suites, including
both protocol versions, late callbacks, error tokens and renderer loss.

| Profile | vCPUs | Submits | Fences | Mean receive µs | Mean dispatch µs | Application timings µs |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| Zink | 1 | 15 | 3 | 169.26 | 190.68 | draw 27.10, read 1372.60, p50 1290.30, p95 1451.61 |
| Zink | 4 | 86 | 3 | 264.31 | 255.30 | draw 39.68, read 5339.55, p50 5664.68, p95 6242.75 |
| Vulkan KMS | 1 | 8 | 2 | 152.27 | 398.10 | submit 40.27, wait 1036.88 |
| Vulkan KMS | 4 | 13 | 2 | 165.68 | 275.61 | submit 45.34, wait 1063.42 |

64 verified frames each. Both Vulkan runs passed the independent screen
check. A terminated QEMU invocation before running the workload was retried
and excluded. In the four-core Zink run the worker avoided 83 COMPLETE
calls. The v2 four-core mean is inside the range of earlier Zink samples.
There is no demonstrated end-to-end speedup. Blocking readback remains
slow on SMP and this requires further analysis.

## Native cross-process channel

Initial transport check on KVM VirtIO VGA MSI-X, two native processes
(PIDs 20 and 21), 64 samples after warmup. The parent sent a variable
pattern and checked the sequence and checksum returned by the child.
One dword took 2430 ns per round trip and 64 dwords took 2935 ns at one
vCPU. At four vCPUs (CPU 0 to CPU 2) this took 68607 and 82224 ns.
This is a channel microbenchmark without Vulkan work. 218 host checks
passed. The initial handshake registered a transient service. Alpha's
64-entry registry is append-only, so repeated launches would exhaust it.
The revised handshake uses single-use offers within an existing session.

The provider advertises SHARED_CHANNEL. CREATE_CHANNEL allocates fresh
zeroed storage for a single peer PID. Session generation, peer PID, owner
PID and both ring sizes must match on ACCEPT_CHANNEL. A single outstanding
offer per pair of source session and peer avoids ambiguity. Releasing the
buffer before accept cancels the offer. On success each endpoint owns a
CPU-mappable handle without re-export rights. Release handles and mappings
through the normal resource interface. Session teardown cleans up offers.
An application exchanges the public session id at startup. It can transfer
the notification capabilities using Alpha's regular notification aliases.
The channel has no registry entry.

Each direction uses Mesa vn_ring_get_layout byte offsets for head (0), tail
(64), status (128) and payload (192). Cursors are wrapping u32 byte counts.
Use one producer and one consumer per direction. A sender publishes one
batch of opaque dwords and notifies if idle. A consumer sets idle before
rechecking the tail. SeqCst order closes that race. Stale notifications
are harmless. Endpoints check alignment and capacity before copying any
records. Full means retry after progress. A fatal bit aborts the channel.
The transport alone does not interpret Vulkan commands or implement Mesa
reply management. Actual Linux ICD traffic still uses the separately
tested HOST3D rings.

Run `nanami-info display --resources` or use `--gpu-resources` in
tests/alter-linux/qemu-smoke.py. The child closes the imported handle
after mapping, rejects a second accept, checks every dword and returns
two dwords through the reply stream. The harness verifies distinct PIDs
and requires the child to exit successfully. A 5-second alarm bounds
notification waits. The measurements include data generation, checks,
waiting and scheduling, excluding process and channel startup.

| Revised handshake | vCPUs | 1 dword ns | 64 dwords ns | ns per dword in batch |
| --- | ---: | ---: | ---: | ---: |
| Standard VGA | 1 | 1877 | 2812 | 43.9 |
| Standard VGA | 4 | 101785 | 99639 | 1556.9 |
| VirtIO MSI-X | 1 | 1916 | 2888 | 45.1 |
| VirtIO MSI-X | 4 | 72577 | 68937 | 1077.1 |

All four guests passed. These are mean round trips per batch, not
independent command throughput. SMP wakeup costs dominate small transfers.
Avoid synchronous waits per draw. All 26 GPU host tests passed, including
a concurrent 16384-batch producer and consumer, malformed descriptors and
positions, wrong recipient and creator, cancelled offers and loss.

## Linux Vulkan WSI and GBM investigation

The packaged direct Lavapipe driver passed 64 draws to a real four-image
VK_EXT_headless_surface swapchain on Linux and on Nanami (one vCPU). Mean
acquire/present in microseconds were 1.62/111.99 and 72.27/289.89. These
measure API calls. A headless surface has no scanout. Each submission
waits for acquisition, renders to that image, reads it back for the compute
test, transitions to PRESENT_SRC_KHR and signals a semaphore dedicated to
that image. The next acquisition reuses its semaphore after the submit fence.

The stock Mesa Venus client over this renderer returned
VK_ERROR_EXTENSION_NOT_PRESENT when requesting VK_KHR_swapchain. Mesa
vn_physical_device.c checks for renderer SYNC_FD semaphore import support.
The packaged CPU ICD does not advertise KHR_external_semaphore_fd.
GBM device creation separately failed because libgbm loads dri_gbm.so at
runtime, outside the ldd closure. Stage the backend explicitly. A four-core
run timed out waiting for MSI-X evidence before launching the application.
The enable line interleaved with an ext2 log and there were no observed
IRQs in that run. Exclude it from application measurements.

Staging Ubuntu's gbm/dri_gbm.so fixed discovery. On one vCPU the stock
Venus client with Lavapipe passed GBM allocation, write, PRIME export,
BO and device teardown, import, retained-content and independent screen
checks. The direct four-core GBM trial encountered an interleaved startup
message before launching the application. Direct headless WSI passed on
four vCPUs, with mean acquire/present of 59.39/920.49 µs.

Direct GBM passed on four vCPUs in the next run. First separate Venus
26.0.3 build with CPU acquisition support reached a null function call in
the application on both one and four vCPUs. Software wsi_device_init
leaves GetMemoryFdKHR unset, while the headless backend unconditionally
chose the DRM image type which calls it. Use WSI_IMAGE_TYPE_CPU in
software headless mode and avoid querying DRM modifiers there.

The CPU-image fix passed both KVM runs. Venus 26.0.3 on the client,
unmodified Lavapipe 26.0.8 as renderer, VirtIO VGA with MSI-X, 4 images,
one warmup plus 64 measured frames. Both verified the triangle and compute
outputs for every frame. One sample per boot, means in microseconds.

| vCPUs | Acquire | Submit | Fence wait | Present |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 933.34 | 235.45 | 1074.24 | 118.67 |
| 4 | 5911.09 | 1305.60 | 1829.21 | 372.83 |

This initial variant makes a synchronous signal-only submit to satisfy
the acquire wait. It keeps external semaphore extensions disabled. The
large acquire and submit costs motivate controlled tests of ordered
asynchronous submission and the additional software presentation thread.
This is headless Linux WSI. No real display handoff, native Nanami WSI or
hardware GPU has been demonstrated by this workload.

Keeping that signal-only submit synchronous and selecting Mesa's existing
`VN_PERF=no_async_present` moved most of the cost to present. Acquire,
submit, fence wait and present averaged 60.31/184.59/1006.03/598.64 µs
on one vCPU and 113.67/508.68/1118.22/4455.26 µs on four. Compare the
sum across all four phases, since an asynchronous present can still
hold the next image. These samples measure CPU rendering.

SMP boot messages can interleave at byte boundaries. The guest profile
now repeats the transaction capability after presentation and explicitly
reports MSI-X enablement separately from the count of serviced interrupts.
The smoke test can use those markers when startup messages are split.

### Ordered acquire signal

Rebuilt the patched client from the checked Mesa archive using
`nanami/servers/apps/alter/shared/mesa/build-mesa.sh`. Publish the acquire signal to the same
Venus ring as the waiting submission. Check ring acceptance and preserve
the synchronous diagnostic mode. With the same 64-frame verified workload,
all four combinations passed. An earlier 1-vCPU run stalled before boot
with 43 serial bytes and QEMU exited with signal 11 when queried. Exclude
that launch and measure a fresh boot.

| vCPUs | Present | Acquire µs | Submit µs | Fence µs | Present µs | Sum µs |
| ---: | --- | ---: | ---: | ---: | ---: | ---: |
| 1 | threaded | 799.93 | 64.78 | 1208.49 | 108.62 | 2181.82 |
| 4 | threaded | 5510.04 | 287.05 | 2586.83 | 307.00 | 8690.92 |
| 1 | inline | 58.52 | 29.95 | 1238.20 | 579.06 | 1905.73 |
| 4 | inline | 158.35 | 181.60 | 3055.93 | 5636.36 | 9032.25 |

Removing the blocking signal round trip reduced submission time, with
some cost moving into the fence wait. The sum of four measured phases
fell around 8% in both threaded runs compared with synchronous acquisition.
This excludes verification, setup and teardown. Single samples do not
establish throughput or a consistent advantage of inline presentation.
Keep Mesa's presentation thread default. The four-vCPU CPU rendering path
still scales poorly. Host profile, GPU and VirtIO suites passed 48 tests.

### Xorg session bring-up

Xorg 21.1.22, xinit 1.4.2 and the existing Debian modesetting profile
on the test root completed vk-check using direct Lavapipe with an XCB
surface. The independent Honoka pixel check passed on one vCPU. Session
shutdown failed both normally and under syscall tracing. xinit called
kill(0xffffffe7, SIGHUP) and kill(0xffffffea, SIGTERM) after the client
exited. Both returned EINVAL. Alter interpreted a zero-extended negative
32-bit Linux pid_t as a large positive PID. Apply signed conversion at the
kill and wait4 Linux ABI boundaries. Preserve rootfs and group selection.

Linux signal, signal-delivery, task-control, task-watch, child-wait and
readiness suites passed 299 host tests. Updated freestanding signals-test
and events-test passed on one vCPU. The XCB client and xinit now both
exited 0, but the Xorg log revealed an abort on shutdown. The test must
also require the server leader to exit with status 0. The modesetting
driver freed a missing cursor BO. GET_CAP had successfully reported a
0×0 cursor despite no cursor plane. Its third CREATE_DUMB failed with
EINVAL. Return EINVAL for the unsupported cursor size queries themselves.
The first Venus run under xinit also correctly denied renderer registration
to a child process. Run the worker as graphics-session root and start
xinit after registration releases DRM master. No authority change.

The cursor capability fix passed linux-drm and linux-readiness (237 tests).
XCB swapchains produced the expected triangle in the QEMU scanout with
the standard modesetting DDX and software cursor. Xorg, xinit, vk-check
and, where applicable, venus-server all reported normal termination.
A direct single-CPU harness run mistook a partial serial record for a
missing xinit exit even though the complete record was present on disk.
Require a line terminator before checking process names.

| XCB driver | vCPUs | Acquire µs | Submit µs | Fence µs | Present µs |
| --- | ---: | ---: | ---: | ---: | ---: |
| Lavapipe | 1 | 1198.37 | 339.93 | 1108.58 | 650.05 |
| Lavapipe | 4 | 110.56 | 432.70 | 2370.68 | 2139.02 |
| Venus over Lavapipe | 1 | 1005.75 | 173.33 | 2652.34 | 1010.31 |
| Venus over Lavapipe | 4 | 2601.79 | 359.70 | 3358.94 | 668.80 |

One boot per configuration. Three swapchain images, 64 checked frames
plus warmup, no frame pipelining in the application. The timings exclude
the hold for external pixel capture. Xorg used the existing virtual KMS
and software XCB path. This does not exercise hardware scanout or DRI3.

After the line-completion fix, the one-vCPU direct Xorg smoke test
passed again. Both signal and event workloads also passed at four vCPUs.

### DRI3 and Present

First 1-vCPU integration boot passed. The DDX returned a fresh VirtGPU
render node over SCM_RIGHTS. The x86-64 client exported coherent PRIME
storage, closed its donor card, imported the buffer as an X pixmap, and
wrote the checked Venus draw through a descriptor returned by Xorg. The
original mapping saw identical bytes. With all client mappings and fds
closed, the X server copied the pixmap, sent Present CompleteNotify and
IdleNotify, and the independent Honoka pixel test passed. This initial
build replaced the test tree's modules, and Meson placed local sysroot
paths in RUNPATH. Use isolated modules and remove build paths in staging.

The checked upstream Xorg 21.1.22 archive, local DDX and separate module
path passed at both CPU counts. Four negative cases covered a read-only
import, pitch too small, allocation too short and a nonzero offset.
Mean Present copy completion plus idle notification was 1299.57 µs
on one vCPU and 747.00 µs on four. This is a single 64-request sample
after one warmup using the same pixmap. Each request includes a checked
XCB round trip. The test independently checks that the render node cannot
take master. The UNIX socket suite passed 86 tests including refusal of
both master and non-master display card transfer.

The distribution DDX and private CPU-WSI Venus client still passed the
four-vCPU XCB regression with the optional DRI3 files installed.

### Virtual KMS atomic requests

Negotiate per DRM open. A single primary XRGB8888 plane covers the
fixed session extent. Atomic users discover the connector, CRTC and
plane properties and create blobs for the advertised mode. Validate a
bounded snapshot of the object/property arrays. Check master ownership,
distinct objects and fields, mode changes, fixed geometry, framebuffer
range and cookie before publication. TEST_ONLY has no framebuffer,
damage, event or active-mode side effects. Removing the blob's owned
reference keeps its mode queryable until replaced or disabled. Legacy
modesets and atomic flips share the synchronous completion queue.

This is a constrained virtual device. No scaling, arbitrary mode blobs,
nonblocking commits, physical vblank, hardware page flips, overlays or
cursor planes. Disabling the logical CRTC detaches the framebuffer, with
the existing Honoka window keeping the last published pixels. No change
to physical display ownership.

The real libdrm test enumerated names and IDs, checked ALLOW_MODESET,
TEST_ONLY, the new plane binding, active blob lifetime and the requested
flip event. Venus over Lavapipe passed the 64-frame draw and compute
check and the independent Honoka scanout comparison at one and four
vCPUs. One initial OVMF timeout before the loader (43 serial bytes)
was excluded. Host regression run passed 223 tests in 11 suites, including
14 DRM tests covering invalid configurations and per-open ownership.

The four-vCPU legacy Vulkan KMS check passed. Standard VGA passed both
native session/channel workloads. The four-vCPU DRI3 repeat showed the
triangle, then failed the exit check. VirtIO profile output was interleaved
byte-by-byte into vk-check's exit record. Keep the strict check and repeat
on a build without framebuffer profiling.

With framebuffer profiling off, the same four-vCPU DRI3 run passed
the pixel check and every required process exit check.

### Desktop test bring-up

The first Xfce session launched the panel, Xfwm4, xfdesktop and the
Vulkan autostart client. libwnck aborted xfce4-session while loading
the default icon. This fixture lacked the external image decoding stack
of Ubuntu's Glycin build. No valid Vulkan frame was captured.

With Ubuntu's 2.44.5 GdkPixbuf built with its PNG and JPEG loaders,
Xfce launched the check from XDG autostart on a private D-Bus. The
client verified both EWMH pointers and Xfwm4's name. The driver was
Venus over llvmpipe on the Alter render node, using CPU XCB WSI.
The test captured the window on Honoka, checked every triangle row,
and observed successful client, window manager, panel, desktop, session
manager, logout utility, Xorg and xinit leader exits on 1 and 4 vCPUs.

| vCPUs | acquire mean | present call mean | submit mean | fence mean |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 6.902 ms | 0.580 ms | 0.766 ms | 5.930 ms |
| 4 | 6.957 ms | 0.654 ms | 0.538 ms | 4.469 ms |

One 64-frame run each, VirtIO display, exit logging, no display
profiling. Acquire can include FIFO throttling. These call durations
do not give scanout latency. This minimal root lacks accessibility
bus and power management helpers. The session issues warnings and
probes pm-is-supported in short-lived children that fail. Some panel
helpers and settings clients receive SIGHUP at logout. Hardware
acceleration and accelerated desktop compositing remain unverified.

The four-vCPU distribution Xorg XCB test also passed with the
desktop packages installed.

Both CPU counts passed again after stripping the build RUNPATH and
including C.UTF-8 locale data, with all required leader exits enforced.

### Gen9 topology

After GT and render forcewake are acknowledged, read slice enables,
the common subslice-disable mask and per-slice EU disable fields. Keep
the exact per-subslice masks, including holes, and reject missing or
contradictory fuses. A failed read leaves the existing BCS path usable.
Two new topology cases and the remaining Intel host checks passed (63
total). These test register decoding in memory. Physical fuses and
actual forcewake behavior remain unverified.

Register references are the [i915 GT definitions](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/gt/intel_gt_regs.h.html#601)
and [Gen9 SSEU discovery](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/gt/intel_sseu.c.html#377).
This decoder covers the GT layout on the current PCI list, excluding
Gen9 LP and Broadwell.

The topology-only OS image built successfully. After separating the
streamer queues, the existing BCS and Intel host tests still passed
(17 and 46). No RCS execution is inferred from the BCS test.

### Gen9 render streamer bring-up

Set `NANAMI_INTEL_RCS_PROBE=1` on the OS build for a one-shot boot
test. The default stays off. The service must already own the GT
through the existing Coffee Lake GT1/GT2 retirement handshake, hold
both forcewake acknowledgments, pass the BCS self-test, and observe
a single-slice GT and a disabled render ring. The probe has no IPC
interface for client commands, pointers or physical addresses.

BCS and RCS use separate private queues, context status cursors,
page tables and DMA. The Gen9 RCS context reserves 22 pages and uses
the render register image. Only the private batch and output pages
are mapped in its PPGTT. The ring calls a batch containing MI stores
at opposite ends of the output page. A stalled PIPE_CONTROL writes
the completion ID to a separate GGTT status page. Require that ID,
a matching context-complete record, an idle streamer and all 1024
expected output words. A timeout requests an acknowledged render-only
reset and retains the mappings. No retries on an uncertain context.
A successful boot must print `Gen9 RCS PPGTT batch write and completion verified`.
The probe does not advertise any new acceleration capability.

The test build completed. The two Intel host suites passed 67 tests,
including independent checks of packet fields, page walks, private
context isolation, writes, canaries, missing completion, invalid MMIO,
reset acknowledgments and refusal before takeover. VirtIO and standard
VGA passed the native display, resource and channel workload on 1 and
4 vCPUs. The 64-dword channel round trips were 3.19 and 101.18 µs
on VirtIO and 3.46 and 76.98 µs on VGA respectively, one run each.
These are software regressions. Neither the host register model nor
KVM exercised physical Intel execution. A successful MI boot test
would still leave ANV, shader execution and hardware rendering open.

The [Gen9 context layout](https://github.com/torvalds/linux/blob/v6.12/drivers/gpu/drm/i915/gt/intel_lrc.c#L316),
[context size](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/gt/intel_engine_cs.c.html#47),
[GT reset domains](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/gt/intel_gt_regs.h.html#665)
and Mesa 26.0.3 gen80/gen90 XML were used to check register and packet
fields. See also [Intel command reference links](gpu.md).

The first shared notification receiver passed the existing 14 VirtIO
tests. The 11 USB PCI cases also passed, including refusing an enabled,
duplicate or ambiguous MSI route without issuing configuration writes.

### Render interrupt validation

Build with `NANAMI_INTEL_RCS_PROBE=msi` to additionally require a physical
MSI from MI_USER_INTERRUPT. This mode needs an inactive conventional
MSI capability, a quiescent interrupt master, no pending GT0 event and
no existing GT0 enable. It never enables the polling probe as a substitute.
The pc99 receiver uses private notification and interrupt slots 27/28
(independent of scanout slot 26), with Alpha routing and a timer alarm.
Enable the source only after arming the receiver. Check delivery,
GT0 identity, the memory fence, context status, idle and canaries
independently. Mask the source, acknowledge only the owned bit, restore
the GT mask, disable MSI and restore the PCI command register. Lost
delivery alone fails the IRQ test without resetting a completed job.
This boot probe does not drive the BCS hot path or physical vblank.

See the [Gen9 master and GT interrupt registers](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/i915_reg.h.html#861),
[render user interrupt](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/i915_reg.h.html#515)
and [ring interrupt mask](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/gt/intel_engine_regs.h.html#80).

MSI build completed. Host runs passed 23 gpu-blt, 46 intel-graphics,
12 pci-server, 11 usb-pci and 15 virtio-gpu tests. These include
missing and unrelated interrupts, refusal of an active interrupt
source, a lost fence despite delivery, and expiry of a receiver alarm.
KVM passed VirtIO without vectors (1 vCPU, resources and channel),
VirtIO MSI-X (4 vCPUs, Venus CPU atomic KMS, independent pixel check)
and ACCESS_PLATFORM refusal (4 vCPUs, framebuffer and events).
Physical Intel MSI delivery is still unverified.

### Native Venus transport bring-up

The new worker ABI uses a private context in the existing Linux
renderer process. The launching native process is the only consumer.
A sealed blob contains the Venus command ring and reply page. Alter
checks launch ownership before granting either page. Separate control
messages carry setup and wait operations through the renderer. The
private notification and the matching sequence must agree. Existing
Linux readiness tests passed (225) and the new native protocol test
passed separately. That test covers wrong owners, unsealed or short
memory, duplicate attach, concurrent submission, snapshot lifetime,
invalid lengths, stale replies and closure.

OS image including the ABI 3 worker and supervisor built. A separate
freestanding codec built from the pinned Mesa generated headers with
only memory intrinsics and three native transport symbols unresolved.
Neither result alone verifies Vulkan.

The first native KVM attempt truncated a long shell command after the
ICD directory prefix. The worker exited 2 before registration. The smoke
now passes the native mode through the same staged script and environment
as the DRM test and checks the worker PID and exit image. All 27 GPU
host tests passed including invalid ring heads and fatal status.

The direct ring returned instance version 0x404155 and device API
0x40414f (CPU, vendor 0x10005, llvmpipe LLVM 21.1.8) on 1 vCPU.
The worker stayed parked in poll after the final callback, with the
launcher back in its ordinary child wait path. On 4 vCPUs the worker
exited 0 but serial writes interleaved during teardown. Move completion
reporting after an event-driven worker-exit wait, preserving the private
deadline and giving the low-priority worker CPU time.

After the exit notification change, KVM with VirtIO passed on both 1
and 4 vCPUs including worker identity and status 0. Initial measurements
for 64 vkGetPhysicalDeviceProperties calls, waiting after each command
then after every four, were 33.746 / 9.729 ms and 71.546 / 17.723 ms
respectively. Each reply was decoded and checked. This comparison
includes the cost of renderer waits and the private snapshot. Linux
readiness passed all 226 cases together. The codec currently probes
Vulkan discovery through a native process. The Linux worker continues
to supply virglrenderer and **software** rendering. A general-purpose
native Vulkan API, queue work and Nanami WSI remain open.

Three KVM boots per CPU count with profiling disabled gave the following
total latencies in milliseconds. The four-command batch is an amortized
comparison for independent reads. The results do not imply that a
single Vulkan query can be deferred across synchronization boundaries.

| vCPUs | 64 individual waits | 16 waits for 64 reads | median speedup |
| --- | --- | --- | --- |
| 1 | 33.746, 29.689, 30.433 | 9.729, 7.908, 7.905 | 3.85× |
| 4 | 71.546, 116.216, 64.035 | 17.723, 27.900, 15.096 | 4.04× |

Single-stream latency remains higher on four CPUs. Linux atomic KMS
passed with independent triangle capture and worker and client exit 0
on 1 and 4 vCPUs. The 1-vCPU log confirmed MSI-X. In three 4-vCPU
attempts, concurrent ext2 output split the MSI-X enable record, so the
separate MSI-X assertion timed out before invocation of the client.
No interrupt claim is based on those interleaved records.

### Native Vulkan queue and coherent transfer

The next build selects a graphics/compute queue family, a compatible
host-visible coherent memory type and a queue timeline. It exports
a bound VkDeviceMemory through a renderer blob into per-page aliases.
The queue records a distinct fill per page followed by a host-read
barrier. A Vulkan fence must signal, then all 65536 bytes must match.
A host protocol test checked invalid lengths and IDs, two actual page
indices in the fixture, and reuse of the ordered completion protocol.

KVM passed on both CPU counts with llvmpipe LLVM 21.1.8. The native
process read back all 65536 bytes after queue submission and fence
completion, then the worker exited successfully.

| vCPUs | Export and map | Submit through fence | Checked bytes |
| --- | --- | --- | --- |
| 1 | 420460 ns | 904640 ns | 65536 |
| 4 | 950360 ns | 2380640 ns | 65536 |

These are single samples, including IPC and renderer scheduling.
They measure neither GPU bandwidth nor Intel execution. The 227 Linux
readiness cases passed, including an injected failure during the second
initial mapping that checks revocation of the first grant.

### Native offscreen graphics and compute

The next fixture uses the Linux reference vertex, fragment and compute
shaders, compiled into the freestanding client. It renders a 256×256
BGRA image, copies to the coherent output allocation, XORs the words
with their indices in a compute dispatch and waits on a Vulkan fence.
The CPU clears the output before every submission and checks both
regions outside the diagonal. Timings cover reset, submit and fence
wait, excluding clearing and verification. Retain the initial 16-page
transfer check inside the larger output allocation.

The first 64-frame runs completed on 1 and 4 vCPUs. Both reported
4,177,920 independently verified pixels and the renderer exited 0.
Total Vulkan reset/submit/wait time was 207.841 and 505.806 ms
respectively. The path used Lavapipe. It remains a native test client
with a limited Venus codec, without a public general-purpose Vulkan
implementation. The Linux renderer owns the real Vulkan ICD.

Baseline runs with three context waits per frame (64 frames each)
gave 207.841, 209.228 and 202.957 ms on 1 vCPU, and 505.806, 491.094
and 542.172 ms on 4 vCPUs. Medians were 3.248 and 7.903 ms per frame.
A subsequent clean boot record from the first four-CPU native run
confirmed CPU 3, the VirtIO GPU queue IRQ grant and controlq MSI-X
enablement together. This resolves the earlier uncertainty about
enabling MSI-X in these images. It does not count delivered interrupts.

Next change: send the ordered reset, submit and bounded wait in one
ring publication, checking three separate result replies. Present
a fresh Vulkan transfer from the original BGRA attachment on a native
Honoka window after the timed section. A single copy into the Honoka
logical framebuffer is still required.

After batching, successful 64-frame runs measured 157.184, 165.181
and 151.144 ms with one CPU, and 336.727, 385.134 and 454.012 ms
with four. All six passed the QEMU triangle test and the per-frame
pixel checks. A separate 4-vCPU attempt stalled in OVMF before
Nanami started. Its retry overlapped the stalled VM and gave the
454.012 ms sample. The three-run medians dropped by about 24% at
both CPU counts. The four-CPU workload is still slower. These are
single-stream latency results on KVM, without hardware rendering.

A further 4-vCPU run without another VM gave 328.544 ms for 64 frames,
including successful display capture. Using the three non-overlapping
runs gives a 336.727 ms median. Both the measurement set and the
overlapping retry are retained here to make the difference explicit.

### Native window system integration

The next build uses private VK_NNM_nanami_surface and Vulkan KHR
swapchain entry points. The platform is per stream and has one
application window, one queue and one externally synchronized swapchain.
It creates two or three actual VkImages and binds independent memory.
The private present layout maps to GENERAL for the renderer. Acquire
queues a real semaphore or fence signal. Present waits on the supplied
semaphores at the transfer stage, copies the image to coherent memory,
waits on a Vulkan fence and updates Honoka. The software path completes
the copy synchronously. It has no physical VBlank feedback.

KVM passed with 1 and 4 vCPUs. Both images were acquired twice, queued
with an acquisition semaphore, copied to from the rendered attachment,
and presented with a second semaphore. The test rejects stale extents
and duplicate presentation and checks partial and full enumeration.
QEMU independently verified the final triangle. In these single runs,
four acquire/submit/present intervals took 9.191 and 20.834 ms total
respectively. The 64 offscreen intervals took 141.191 and 301.290 ms.
No timing here implies a display refresh rate. This implementation is
limited to the private client, BGRA8, exclusive queue ownership, one
fixed extent, no replacement swapchain and a synchronous staging copy.
It does not establish Vulkan loader or WSI conformance.

### Native client library boundary

Move notification, page alias lifetime, renderer exit and Honoka
ownership into a no_std nanami-venus library. The test launcher retains
its shader fixture, timing policy and report. Use an explicit deadline
guard to cancel the alarm on error paths as well as success.

A four-vCPU run after the Rust extraction passed 64 offscreen checks,
four swapchain presentations, screen capture and worker exit. Now split
the C application callback and shader tests into a separate archive.
The native core build no longer requires shader compilation when run
with --library-only. The application borrows the instance, device,
queue, memory properties, command pool and coherent staging buffer for
the duration of nn_venus_run.

Both KVM configurations passed after separating the archives and
running the test as an application callback (147.058 / 269.149 ms
for 64 frames, 9.604 / 17.289 ms for four presentations). A separate
--library-only build produced a byte-identical core archive. The core
exports nn_venus_run and the initial 12 surface, queue and swapchain
entry points. The tests still require internal encoders for command
recording and resource setup.

### Standard command recording entry points

Move the swapchain consumer into a separate C translation unit using
the public driver and Vulkan headers. Each command buffer has independent
encoder storage. Start recording two buffers, issue both barriers,
then a blue clear and an image copy, and end in reverse order.
Check the first and last words on each presentation, in addition to
the final screen capture. A separate compile first detected a test
extent declared only inside the private renderer test. Move this to
the common fixture header.

The separate consumer passed under KVM with one and four vCPUs.
Both runs validated four presentations, the final composited screen
and clean worker exit. The 64 offscreen intervals summed to 139.080
and 298.802 ms, and the four present intervals to 8.472 and 20.977 ms,
respectively. These are individual runs on llvmpipe. Pipeline and
resource setup for the offscreen workload still uses private encoders.

### WebGPU over Vulkan on Alter/Linux

Start with the Linux ABI to check wgpu 26.0.1, Naga WGSL compilation,
texture and buffer barriers, compute dispatch and asynchronous mapping.
Test both direct Lavapipe and the stock Mesa Venus ICD through renderD128.
Require the selected Vulkan backend and driver and a successful exit of
the actual webgpu-check process. Use different clears on alternate frames
to catch stale readbacks. Host Linux llvmpipe passed 64 frames in 213.527
ms. The first one-vCPU KVM runs with the VirtIO display took 134.873 ms
direct and 193.169 ms via Venus. All used LLVM 21.1.8 and matched
4,177,920 non-edge words. These are software runs. A Linux ABI client
alone does not establish support for native Nanami applications.

Four vCPUs took 252.451 ms direct and 463.234 ms via Venus. The latter
boot was a retry after QEMU exited with signal 11 during firmware startup
(43 serial bytes, no Nanami loader output). The retry passed without
changes to the image. Both clients and the Venus worker exited with
status zero. In these single samples the extra vCPUs increased latency.

### Native WebGPU client design

Nanami applications build without std. Keep the existing Vulkan client
and run the wgpu Vulkan backend in a dedicated userland worker. The
application supplies WGSL, dimensions, draw ranges, color and compute
workgroups. There is no shader in the worker. Reuse Alter's authenticated
launcher, sequence checks, sealed pages, deadline and exit notification.
Worker ABI 4 declares no Venus capset and cannot open a render node.
Require a distinct attach operation and deliver only the token and length
through the supervisor. An isolated worker snapshots the request page.
A single output allocation uses bounded page aliases like native Venus.
Nine focused native tests including registration, bounds, wrong caller,
mixed protocols and replay passed. Native API and boot verification follow.

The native WebGPU probe passed on 1 and 4 vCPUs. Both runs verified
the wgpu CPU driver and vendor, 64 frames with 4,177,920 non-edge pixels,
a final unmodified draw, Honoka screen capture and worker exit. The
64 native calls including waiting and the worker copy into shareable
memory took 135.173 and 244.106 ms respectively. This is a bounded
native WGSL client backed by wgpu's Vulkan backend in a Linux ABI
process. It does not exercise Vulkan through the freestanding C driver.
See the [worker contract](../nanami/servers/apps/alter/linux/workers/webgpu/README.md).

The two host worker tests passed, including a real Lavapipe render-only
pipeline with a different shader, 65×19 target, 512-byte stride and
three output pages. The seven Linux host suites passed 451 tests.

A further 11 host suites including display/GPU and hot paths passed
233 tests (includes the 14 Linux DRM cases above). The same image
passed native Vulkan, Linux WebGPU on direct Lavapipe and Linux WebGPU
through Venus on 1 and 4 vCPUs. The Vulkan app showed both images
twice on each run. Use these six runs as regression checks only.

### FreeBSD virtual display

Cross-compile against the amd64 FreeBSD 14.4-RELEASE base.txz headers,
crt objects and libc.a after checking the archive against MANIFEST.
Use upstream libdrm 2.4.131 headers. The [ioctl macros](https://github.com/freebsd/freebsd-src/blob/releng/14.4/sys/sys/ioccom.h)
encode a separate no-argument bit and reverse the two one-way directions.
Translate DRM and DMA-BUF requests only. Interpret PRIME CLOEXEC in the
caller's ABI. All KMS, GEM, mmap, flip and poll objects remain common.
The [FreeBSD ports snapshot](https://cgit.freebsd.org/ports/tree/graphics/mesa-dri/Makefile?id=522eba26e1351f1bb523809052211e403f3cf7f3)
lists Zink and software Vulkan but has no Venus option.

The first KVM launch reached FreeBSD libc, then mmap of 2 MiB with
MAP_ALIGNED(21) failed with EACCES. The shared COW allocator requires
a sealed, supervised process. Only Linux launches were sealed. Apply
the existing userland operation to both guests before starting execution.
Honor the FreeBSD alignment request in the shared VMA allocator and
supply FreeBSD exit diagnostics. Initial DRM host tests passed (15).

The next KVM pair passed on 1 and 4 vCPUs. FreeBSD 14.4 libc startup
now obtained aligned 2 and 6 MiB private mappings. KMS control, PRIME
transfer after closing the donor, offset/FD shared mappings, GEM close
while a framebuffer is live, page flip, poll/read of exactly 32 bytes,
the following timeout and the CPU triangle capture passed. The libc
affinity probe (syscall 487) reported ENOSYS. Linux Venus KMS (one)
and atomic KMS (four) also passed after the change. Host suites passed
8 address-gap, 15 DRM and 90 mapping tests (6 mapping cases ignored).
Next link upstream libdrm itself and exercise the common atomic program.
For Meson cross builds keep -fuse-ld=lld in c_link_args. Putting it in
the compiler command made compile-only feature checks fail under -Werror.

Cross-built libdrm.a passed drmGetVersion, DRM master handoff, resources,
connector discovery, PRIME, atomic property and mode-blob lifetime tests
on both vCPU counts. Both KVM guests displayed the expected CPU-generated
image and exited zero. The external screen check makes a malformed
status report insufficient. Modern FreeBSD fstat (551) and affinity
queries still reported ENOSYS. Bus discovery, modern file metadata,
descriptor passing and running Mesa on this personality need more work.

Added current amd64 fstat, fstatat and getdirentries layouts. Directory
packing selects the ABI record size before advancing the shared virtual
node cursor. The fixture now traverses /dev/dri with FreeBSD opendir and
readdir and requires consistent stat and fstat device and inode numbers.
cpuset_getaffinity uses the existing virtual scheduler mask, independent
of the physical placement of the supervisor. Both 1 and 4 vCPU tests
passed, including the real libc affinity probe, without unsupported
syscalls in the traces. Modern directory enumeration currently covers
virtual directories, excluding devpts and the guest-root overlay.
Linux Zink on four vCPUs and vulkaninfo on one also passed with the
shared virtual directory iterator.

### Unix descriptor transfer and Linux regression

FreeBSD amd64 socketpair, sendmsg and recvmsg now translate the 48-byte
msghdr, 32-bit cmsg length, SOL_SOCKET, flag bits and error values. The
existing Unix queues own all in-flight references. FreeBSD libc/libdrm
sent a PRIME FD, closed the original FD and sender, received it with
MSG_CMSG_CLOEXEC and imported it into another DRM open. CPU pixels and
process exit passed on one and four vCPUs. This uses an unnamed stream
pair within one process. FreeBSD Mesa rendering is unverified. Further
work prioritizes Linux.

The shared Unix host suite passed 87 cases including invalid length,
ABI padding and release after the last close. Two four-vCPU Linux DRI3
boots stalled in the MSI-X assertion before launching Xorg. An ext2
message split the queue vector readback record in both traces. Match
the full ordered message within a bounded serial burst when contiguous
evidence is missing. Replayed both traces and checked rejection of
failure messages. Linux DRI3 passed on the next run with the independent
pixel check and zero exits from vk-check, Xorg, xinit and venus-server.

### Private page table CPU measurements

Mesa 26.0.3 src/intel/vulkan/anv_va.c places surface and instruction
state above 4 GiB, outside the previous fixed directory. The release
ppgtt_bind_benchmark uses host memory and the driver's x86 CLFLUSH
and MFENCE routines. Median of 11 bind/unbind pairs after one warmup
on the same VM, in microseconds. For 1, 8 and 64 MiB the original
per-page flush took 107.148, 868.159 and 7427.189. With one flush
per touched table span the first run took 1.473, 10.550 and 58.468.
These timings exclude IPC, actual DMA allocation and Intel execution.

A second optimized run measured 1.523, 10.809 and 59.309 µs. Reproduce
with cargo test --release --manifest-path tests/native-performance/Cargo.toml
--test gpu-blt -- ppgtt_bind_benchmark --ignored --nocapture --test-threads=1
on an idle x86-64 host. The sparse four-level tree uses 48-bit unsigned
offsets with a separate 32-bit BLT guard. Empty branches remain owned
and reusable, bounded to 256 tables per level per VM. Failure to reserve
or bind a complete range publishes no partial object. Driver suites
passed 25 command-stream and 46 Intel cases, including independent page
walks across all levels, overlap, quota, rebind and overflow. The
x86-64 image built successfully. Real Intel execution remains unverified.

### Linux Zink X11 windows

Use EGL to select an X visual, create the window and swap the actual
back buffer. Require OpenGL 3.3 core and check the Zink renderer, Mesa
llvmpipe and the expected presence or absence of Venus. Keep glReadPixels
on every frame for verification. Check the final displayed image from
outside the guest plus the exit codes of the application, Xorg, xinit
and the parent. The pbuffer control passed on Linux. All four KVM
configurations passed, using Mesa 26.0.8, Xorg 21.1.22 with the
distribution DDX and VirtIO MSI-X. Venus uses the separate Mesa 26.0.3
CPU WSI build. This is software rendering.

| vCPUs | Zink Vulkan path | Draw and readback ms | eglSwapBuffers ms |
| ---: | --- | ---: | ---: |
| 1 | direct | 3.502 | 1.708 |
| 4 | direct | 5.812 | 6.940 |
| 1 | Venus | 8.171 | 0.660 |
| 4 | Venus | 18.163 | 1.048 |

One boot per case, mean of 64 frames after one warmup. The calls can
shift waiting between phases. The window hold, pixel comparison, context
setup and teardown are excluded. Four-vCPU synchronous readback remains
slower, especially through Venus. Measure pipelined transfers separately.

### Linux binary sync_file

Follow [Linux DRM synchronization objects](https://docs.kernel.org/gpu/drm-mm.html#drm-sync-objects)
and [the syncobj ioctl implementation](https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/drm_syncobj.c).
An opaque descriptor holds the mutable syncobj, while a sync_file holds
the fence at export time. A submitted fence is immediately available but
a completion wait pins it until retirement. VirtGPU callbacks wake parked
syncobj consumers when present. The same Rc backs re-exported descriptors
and pending waits. Closing, resetting or replacing the source cannot
redirect an existing wait. The Linux timeline extension below adds point-specific
sync_file transfers and fence chains.

The seven Linux host suites passed 455 tests, including reset during
a pending wait, invalid descriptor types, wait availability and FD
lifetime. KVM at one and four vCPUs passed a VirtGPU control fence on
/dev/dri/renderD128 with the actual Venus worker and virglrenderer.
Import, re-export, wait, close, reset, destroy and poll on the remaining
snapshot succeeded. The control submission carries no shader commands.
A four-vCPU launch stalled before boot with 43 serial bytes. A clean
repeat passed. No hardware rendering claim follows from these checks.

Separate guest checks on the device card passed the snapshot and forked
timeline workloads with standard VGA on one and VirtIO on four vCPUs.
The failed pre-boot launch above closed the QEMU monitor with return
code -11. It is excluded from all guest timing results.

The host Zink/Lavapipe control compared immediate readback (3.148 and
3.074 ms/frame) with four pixel pack buffers (2.151 and 2.143 ms/frame).
Each pass includes checked frame-specific colors and drains pending
reads. Next run the same comparison in Linux guests through Venus.

In the first Linux guest pair through Venus, immediate vs. four PBO
readback measured 2.140/1.765 vs. 6.146/4.621 ms at one vCPU and
4.695/4.281 vs. 5.578/4.444 ms at four. Keep immediate mode as the
default. Next compare persistently mapped storage and a single wait per
four frames. The six-pass Linux host control measured 3.107/3.097,
2.111/2.130 and 2.098/2.139 ms respectively.

The first 11 host VirtGPU tests, including explicit dependencies and
failed submission rollback, passed. Next exercise two chained fences
with the real Linux worker, binary syncobj reset and multiple outputs.

### Linux explicit submission dependencies

Follow the [VirtGPU submission UAPI](https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/virtio/virtgpu_submit.c).
Accept FENCE_FD_IN, snapshot binary syncobj inputs and collect RESET
and output objects before publishing work. Resolve dependencies in
the supervisor. A pending input makes a queued job ineligible. Keep
context order including destruction and allow a different context
to dispatch. Poll and RECEIVE share one eligibility check. The worker
never receives a guest FD number. One completion can satisfy multiple
binary syncobjs and a sync_file. The initial version supported only binary outputs.

Host regression passed 457 tests. The KVM worker test passed on one and
four vCPUs with chained control fences, input reset, exported output
FD and syncobj. The one-vCPU trace confirmed EINVAL when exporting the
reset input and successful polls for both output descriptors.

### Zink readback with persistent mapping

In a single context, run 64 frames per pass in forward, then reverse
order, including final drain and verification with frame-specific
backgrounds. All six passes succeeded in each KVM guest. Results in
ms per verified frame include CPU verification. One boot per row.

| vCPUs | Immediate | Four PBOs | Persistent, one wait per four |
| ---: | ---: | ---: | ---: |
| 1 | 2.655 / 2.007 | 7.073 / 5.298 | 5.602 / 5.579 |
| 4 | 5.567 / 5.369 | 6.348 / 5.427 | 5.527 / 5.469 |

On this CPU renderer, eliminating repeated GL maps did not yield a
consistent gain over immediate reads. Keep the direct readback path
and retain the comparative test as an opt-in workload.

### Two simultaneous Vulkan clients

The direct Linux host control passed two independent llvmpipe devices
and 128 frames per pass. The two serial passes took 315.839 and
317.771 ms. The intervening parallel passes took 158.592 and 170.827 ms.
Both devices are initialized and warmed up before timing. Each process
checks its own background, triangle, transfer and compute results.
Next run the same exercise through one shared Venus worker.

Both clients successfully shared a Linux Venus session with separate
render opens. Each verified 256 timed frames plus warmup. The launcher
and both children exited zero in four boots. Milliseconds per 128-frame
pass including two start/done handshakes, CPU verification and waits.
The profile adds clock reads around control requests in the worker.

| vCPUs | Profile | Serial ms | Concurrent ms | Worker submits |
| ---: | --- | ---: | ---: | ---: |
| 1 | off | 150.392 / 149.719 | 150.784 / 149.085 | |
| 4 | off | 444.137 / 443.791 | 115.962 / 128.903 | |
| 1 | on | 151.823 / 152.796 | 152.277 / 154.777 | 73 |
| 4 | on | 426.266 / 435.239 | 119.282 / 122.526 | 311 |

One-vCPU passes are similar. Four-vCPU serial runs are much slower
than one-vCPU serial runs, so the large within-guest ratio overstates
total scalability. Comparing concurrent passes across CPU counts gives
about 1.23x without profiling. Both profiled sessions allocated 10 blobs
and requested 4 control fences. The one- and four-vCPU traces each
reported syscall 203 as unsupported. Mesa's Zen detection attempts
per-CPU affinity. Check compatibility with Alter's virtual scheduler
and repeat before drawing conclusions about placement or performance.

### Scheduler ABI and Mesa

The Mesa 26.0.3 util/u_cpu_detect.c Zen path tries to bind the current
thread while enumerating CPUs. Follow the Linux
[affinity mask intersection rules](https://man7.org/linux/man-pages/man2/sched_setaffinity.2.html)
in the existing singleton virtual CPU namespace. A mask including the
one available CPU already describes the task's placement. Reject masks
excluding that CPU, unreadable masks and unknown target tasks. Changing
physical placement would require a different scheduler contract.

The 39 Linux clock and identity host checks passed. UTD memory and
the parallel Vulkan fixture passed on one and four vCPUs, without
unsupported syscalls in the launch logs. The unprofiled one-vCPU pass
times in ms were 137.683/138.925 serial and 142.386/138.545 parallel.
Four vCPUs measured 142.053/141.400 and 136.008/132.200 respectively.
Serial time varied substantially from the previous image. These results
alone cannot attribute a speed improvement to the affinity change.

With profiling, the four-vCPU repeat measured serial 167.137/157.962
and parallel 160.583/159.652 ms, 113 worker submits. One vCPU repeated
after a firmware timeout measured 128.579/129.660 and 131.396/134.126 ms,
64 worker submits. Both verified the pixels and child exits.

### Linux Venus idle wake experiment

Compare identical Mesa 26.0.3 and virglrenderer 1.2.0 builds with and
without a shared futex on the existing status word. Keep command layout,
release/acquire publication and the stock notification path. Suppress
vkNotifyRingMESA only on an actual wake. Both endpoints must tolerate a
stock peer. Verify mixed versions and teardown before enabling any path.

The first two four-vCPU boots truncated the shell commands at byte 96.
The shared-wake run received a partial argument and exited 2. Protocol
mode ran the default offscreen client, rejected by the required count
of three successful vk-check processes. Neither run is a timing sample.
Use the terminal's supported row width for the horizontally scrolling
editor and history. Require the entire command after history recall.

All 17 host shell checks passed. KVM with four vCPUs accepted the
full protocol and futex commands. Both ran two independent Vulkan
clients and validated 512 measured frames in addition to warmup.

Profiled KVM, VirtIO MSI-X, Venus on guest Lavapipe. Times in ms per
128 checked frames, two independently initialized clients. The worker
counts control submits over the whole process tree including startup.
A direct wake count measures successful futex wake syscalls. It does
not measure the number of avoided messages in a different run.

| vCPUs | Notification | Serial passes | Parallel passes | Submits | Direct wakes |
| --- | --- | --- | --- | ---: | ---: |
| 1 | protocol | 131.659 / 129.491 | 140.124 / 132.511 | 84 | 0 |
| 1 | futex | 135.762 / 132.961 | 137.354 / 134.002 | 10 | 29 |
| 1 | private client only | 151.228 / 155.773 | 159.843 / 148.674 | 75 | 0 |
| 1 | private server only | 147.652 / 147.839 | 157.431 / 150.429 | 83 | 0 |
| 4 | protocol | 469.066 / 492.509 | 135.024 / 128.327 | 323 | 0 |
| 4 | futex | 147.693 / 141.808 | 132.499 / 128.587 | 10 | 75 |
| 4 | futex repeat | 154.172 / 151.476 | 141.425 / 141.288 | 12 | 71 |
| 4 | private client only | 425.117 / 423.735 | 120.373 / 116.407 | 291 | 0 |
| 4 | private server only | 428.524 / 424.662 | 106.881 / 103.354 | 269 | 0 |

Both mixed combinations completed. With a stock renderer the client
took the protocol path for all 65 notifications on one vCPU. In the
four-vCPU repeat two racing notifications also used the protocol.
The worker received fewer control submissions. One-vCPU frame time
changed little. Both mixed four-vCPU runs also had slow serial passes but faster
parallel passes. The result depends on scheduling and workload. Keep the shared wake opt-in.

On teardown keep the original condition signal as well. The ring
thread can also sleep in vkr_ring_wait_virtqueue_seqno, which continues
to use the condition variable. Rebuilt the private server from the
pinned upstream source. The KVM protocol repeat exited in QEMU with
signal 11 during firmware startup, before the loader or guest. Exclude
this boot and the earlier firmware-only timeouts from rendering data.

### Linux client exit and unresponsive renderer

The recovery fixture starts two clients, exits one with status 73
immediately after the second queue submission without a wait or Vulkan
teardown, then verifies the survivor and a new process on the same
render node. This exercises process cleanup. It does not force a GPU
hang. The host Linux direct Lavapipe control passed with the survivor
and replacement verifying 512 measured frames.

Bound synchronous VirtGPU OPEN and BLOB waits with a 30 s monotonic
control deadline. These calls allocate a context or backing memory.
They have no application deadline. Leave asynchronous submit and
explicit sync waits alone. Use Alter's existing readiness timer and
lose only the affected context. Remove an undispatched request on
timeout. For dispatched requests retain the token to acknowledge a
late response, with no live client output pointer. Return CLOSE or
UNREF on late successful creation. An already published completion
wins over a simultaneous alarm. Do not publish an operation if arming
the alarm fails. Host linux-readiness passed 236 tests including these
cases. A timed out worker can retain dispatched entries until it
responds or exits, bounded by the existing queue limit.

With the original close order all three surviving leaders exited
successfully under the distribution stack on 1 and 4 vCPUs. A
one-vCPU guest console nevertheless showed a command stream error
in vkQueueSubmit in the terminated client. In virglrenderer 1.2.0,
vkr_context_destroy_resource marks an active ring or decoder using
the resource as fatal. Render::drop had queued UNREF for all remaining
blobs ahead of CLOSE. Close the context first so vkr_context_destroy
stops the rings before dropping those resources. Keep individual live
GEM_CLOSE detaches unchanged. The order test brings linux-readiness to
237 passes. The freshly rebuilt private server also passed the initial
one-vCPU recovery run with 30 direct wakes and 13 control submits.
Four vCPUs passed on the same server with 216 direct wakes and
13 control submits. Recheck both stacks after changing the release
order. No GPU device reset was involved.

After changing the release order, KVM on one and four vCPUs passed
with both the distribution stack and the private shared-wake stack.
Each boot had one status 73 after submit, three distinct successful
vk-check exits, a successful worker exit and 512 verified measured
frames. No command stream errors appeared in the captured consoles.
One four-vCPU retry followed a firmware-only timeout. The private
runs recorded 31 and 38 direct wakes respectively, plus one protocol
notification on four vCPUs. The forced exit can race natural completion,
so it does not establish that an in-flight hardware command was aborted.

### Linux timeline synchronization

Follow [DRM syncobj wait and queue semantics](https://docs.kernel.org/gpu/drm-mm.html#drm-sync-objects)
and the [VirtGPU submission interface](https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/virtio/virtgpu_submit.c).
An output with point zero replaces the binary fence. Positive outputs
append to the timeline and must increase. One worker callback can
complete several distinct output handles. Only a contiguous prefix of
signaled submissions advances the completed value. LAST_SUBMITTED and
WAIT_AVAILABLE can observe a later point before it completes.
A sparse target selects the first covering point and its predecessors.

Transfer, sync_file export and queued input dependencies capture
immutable sets of producer completion cells. Neither later submissions
nor handle resets can redirect those waits. Keep single cells inline
and flatten composite references to avoid recursive chains or reference
cycles. Cap outstanding cells on a timeline at the worker queue bound.
Validate and reserve before changing any client-visible state. Reject
ambiguous multiple timeline outputs for the same object in one call.
The immediate TRANSFER operation accepts zero flags. It does not park
for an as-yet-unsubmitted source.

Seven Linux host suites passed 463 tests. New cases cover reversed
callback order on separate rings, values above 32 bits, gaps, input
dependencies independent of later submissions, sync_file imports,
point transfers, pinned waits across reset and source destruction.

KVM at one and four vCPUs passed four VirtGPU control submissions,
LAST_SUBMITTED, TRANSFER, point-specific import and export, and a wait
on point 22 covered by point 23. The one-vCPU trace confirmed the
worker callbacks and client ioctls. The plain sync-check regressions
passed on legacy framebuffer (1 vCPU) and VirtIO (4 vCPUs) after the
first regression command terminated before entering the fixture.
These are control fences, distinct from Vulkan timeline semaphores.

### Vulkan timeline semaphore transfers

Measure 64 copies of 256 KiB per direction per pass. Change the source
and clear the destination before every group, verify every returned
byte, test a zero-timeout wait on a future value, signal on the host
and verify exact GPU queue counter values above 2^40. Groups have one
or four slots, in the order 1, 4, 4, 1. One submit per copy, one host
wait per group. Each submit waits for the preceding group. Disjoint
slots in a group have no data dependency on each other. Exclude one
warmup group per pass, CPU pattern generation and comparisons.

Elapsed ms per 16 MiB including queue submission and completion wait.
Each cell lists both repetitions. All four KVM boots used VirtIO MSI-X.

| Software path | vCPUs | Upload 1 | Download 1 | Upload 4 | Download 4 |
| --- | --- | --- | --- | --- | --- |
| Host Linux direct | host | 8.24 / 8.82 | 8.19 / 8.63 | 3.90 / 3.93 | 4.25 / 4.11 |
| Alter/Linux direct | 1 | 16.56 / 16.34 | 16.31 / 17.22 | 7.38 / 7.47 | 7.34 / 7.66 |
| Alter/Linux Venus | 1 | 28.07 / 27.89 | 27.45 / 28.14 | 10.12 / 10.15 | 10.80 / 10.29 |
| Alter/Linux direct | 4 | 62.67 / 60.06 | 56.31 / 57.25 | 35.25 / 38.34 | 33.89 / 32.32 |
| Alter/Linux Venus | 4 | 46.42 / 47.42 | 46.35 / 44.60 | 35.59 / 37.30 | 19.95 / 17.18 |

The last counter was 1099511628308 in all five runs. Four slots
reduced time in all configurations, while four vCPUs were slower
than one for the same workload. These are Vulkan operations between
separate allocations on CPU Lavapipe. They measure the combined queue,
scheduler and memory costs. They cannot establish PCIe or VRAM bandwidth.

### Distribution Vulkan-Tools on Xorg

Use Ubuntu's unmodified vulkan-tools 1.4.341.0+dfsg1-1 x86-64 vkcube
with an explicit XCB or Xlib WSI, 320 by 320, 180 frames. Keep the
normal modesetting Xorg and run either direct Lavapipe or Venus with
the CPU WSI Mesa build. The application reported a CPU device in the
initial direct XCB and Venus Xlib console checks. Both exited cleanly
before a fixed-delay capture could show a frame. Poll for the window
on Honoka instead, checking constant borders and a varied interior,
then compare two captures at the same origin. Require change in over
5 percent of RGB components and zero exit status from each process
leader including Xorg. Switching the clear-color search from a full
image regexp to coarse candidate sampling with full border validation
reduced a rejected desktop scan from 330 to 14 ms in a host replay.
The same replay located the running client at (84, 110) in 12 ms.

All eight combinations passed the motion and exit checks in KVM with
VirtIO MSI-X, using both WSIs and both software backends on 1 and 4
vCPUs. The first Venus XCB (1) and Xlib (4) runs used the original
full-resolution search. The six other runs captured 26.3 to 29.0
percent changed components with the faster search. One Venus Xlib (1)
boot stopped in firmware and was repeated. The result covers application
compatibility and motion. It does not measure a refresh rate or exercise
a hardware renderer.

### Linux sync_file merge

Implement [SYNC_IOC_MERGE](https://github.com/torvalds/linux/blob/master/drivers/dma-buf/sync_file.c)
used by Mesa's vk_drm_syncobj and wsi_common_drm. Combine completion
cells without retaining the input files. Omit already completed cells,
preserve error status, coalesce repeated references and enforce the
same bound as timeline snapshots. Install an independent close-on-exec
descriptor and roll it back on copyout failure. Producer completion
uses existing poll wakeups. No extra worker or background timer is
needed. Detailed SYNC_IOC_FILE_INFO and deadline hints remain absent.

All 464 Linux host checks passed, including independent delayed
producers, repeated self-merge, a failed producer and final release.
On KVM one and four vCPUs, merge two real control fences, close the
source descriptors and send the resulting descriptor over SCM_RIGHTS
to a child that first closes its inherited copy. Require MSG_CMSG_CLOEXEC,
successful poll, child exit and unchanged timeline checks. Both boots
passed. The one-vCPU trace showed a successful merge and one-byte
sendmsg/recvmsg carrying the descriptor.

### Intel PCI identity and Mesa topology compatibility

Before BAR mapping, reread PCI ID and class/revision and require the
same vendor, device and display class as enumeration. Keep the revision
with the platform identity. The display selector continues to accept
only its existing Gen9 list. Recognizing a Broadwell identity internally
does not opt it into the Gen9 forcewake, reset or display sequence.

Use [i915 SSEU discovery](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/gt/intel_sseu.c.html#480)
and the [GT register definitions](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/gt/intel_gt_regs.h.html#604).
Broadwell packs three subslices per slice across dword boundaries.
Gen9 GT has four slots per slice and one EU-disable register per slice.
Preserve sparse masks and zero all disabled slots. The Intel server now
uses the private drm_i915_query_topology_info representation for its
own fuse results. No raw i915 interface is published to Alter clients.

Host checks passed 25 command-stream and 48 Intel cases. The separate
Mesa interoperability test uses synthetic fuse inputs. It loads Mesa
26.0.3's real intel_device_info by PCI ID, runs its i915 topology parser
and returns the inventory through Mesa accessors. Every EU bit and
slice/subslice count matched for 1616, 1626, 1912, 193b, 5916, 5917 and
3e92. These cases check format compatibility. They do not describe the
actual fuses or guarantee that an arbitrary mask is a shipping SKU.
Neither real silicon, KMD command submission from ANV or HasVK, nor
hardware shader execution was exercised. Mesa's Vulkan driver build
requires CLC. Building the Intel tools subset sufficed for this parser
test with LLVM disabled.

On the same x86-64 build, KVM passed the display transaction, resource
and shared channel tests with both standard VGA and VirtIO MSI-X on
one and four vCPUs. These tests use the virtual display paths.

### Linux DRM syncobj eventfd

Follow the [Linux one-shot eventfd registration path](https://codebrowser.dev/linux/linux/drivers/gpu/drm/drm_syncobj.c.html#1485).
WAIT_AVAILABLE reports the first matching submission. A completion
registration pins the submitted prefix, so neither reset, handle
destruction nor later work can redirect it. Wait for future points via
weak references. Retain only the event counter description ID, cancel
on its last close, and use the existing eventfd readiness and epoll
paths. Bound outstanding events to 256 per supervisor. Only armed
events are inspected on publication, completion or teardown. No polling
thread or new periodic timer is needed.

Seven Linux host suites passed 467 tests. Coverage includes inverted
completion order, sparse 64-bit points, failed worker teardown,
one-shot delivery, recycling an fd number, saturation with POLLERR,
bad flags and padding, and quota recovery.

KVM passed both sync-check variants on one and four vCPUs. The basic
case observed the child's signal via edge-triggered epoll on the
parent's eventfd. The render-node case submitted real Venus control
fences and read both availability and completion counters exactly once.
The single-vCPU serial trace recorded both 0xc01864cf calls returning
zero. These are synchronization tests with the software renderer.

### Offline Intel pipeline compilation

Built Mesa 26.0.3 ANV and HasVK headless release ICDs with LLVM and
Clang 22.1.2, libclc and LLVM SPIR-V translator 22.1.0. The build
needed development headers, matching shared libraries for libudev
and libunwind, and the Clang resource headers for mesa_clc. All
additional dependencies were extracted under the disposable build
prefix. No changes to the system toolchain were needed.

With shader caching off, Mesa's host-only DRM shim supplied synthetic
devices. HasVK compiled the test triangle and compute pipelines for
1616 and 1626. ANV compiled them for 1912, 193b, 5916, 5917 and 3e92.
The real drivers returned Intel vertex, SIMD8 and SIMD16 fragment and
compute disassembly with EOT in each case. The assembly text lengths
in bytes were 1438/475/476/1709 for HasVK and 1599/565/566/1701 for ANV.
These are text lengths, not shader binary sizes or performance data.

The shim logged unsupported optional i915 queries. It provides no GPU
execution, physical memory export or Nanami KMD integration. The test
deliberately skips command submission. No hardware result follows from
the synthetic identities. A separate negative test with only the
Lavapipe ICD available failed the Intel selector, as required. Direct
host Lavapipe passed the original 64 checked frames.

The same updated fixture passed its standard 64-frame Venus and
Lavapipe pixel and compute check in Alter/Linux on KVM at one and
four vCPUs with VirtIO display transactions.

### Linux DMA-BUF reservations

Use [DMA-BUF sync_file imports and exports](https://codebrowser.dev/linux/linux/drivers/dma-buf/dma-buf.c.html#467)
and the [VirtGPU BO list](https://codebrowser.dev/linux/linux/drivers/gpu/drm/virtio/virtgpu_submit.c.html#389).
Read exports and POLLIN wait for writers. Write exports and POLLOUT
wait for all users. Keep snapshots after closing the exporter, and
share reservations between identical RAM windows regardless of the
descriptor's access ceiling. A different window is independent.
CPU cache synchronization is separate from these execution fences.

Only listed BOs acquire the submitted writer fence. A single renderer
completion serves every alias, explicit output syncobj and requested
output fd. With no BO list and no explicit outputs the existing async
fast path remains. Explicit waits use the input sync_file or syncobjs.
No implicit ordering is added to unrelated contexts. Updates publish
after validation and output fd copyout. Maximum 256 windows per backing
with collection of completed slots under pressure. The last RAM release
drops the table for that backing.

470 Linux host tests passed, covering read and write filtering,
independent adjacent views, aliases, fd lifetime, error propagation,
window reclamation, invalid handles, duplicate BOs and completion of
the original callback without an output fd.

The first 1-vCPU trial lost the first two characters of the launch
command. Its screen showed `ter/linux/bin/busybox` and stat failed
before the test. A retry with wider key spacing passed, with two
successful DMA_BUF_IOCTL_IMPORT_SYNC_FILE calls and two exports in the
trace. In a separate four-vCPU boot the harness timed out before typing.
The MSI-X enable record was interleaved with ext2 mount output across
153 bytes. The old matcher allowed 140, omitting the runtime's tag
padding. Both are test launch failures and excluded from timing data.
Use the shell's input-ready marker after queue setup and the first
present. Preserve the previous input delay for old shell images. Count
the full 20-byte padded tag when bounding interleaved serial records.
Replay of the failing log passed, while removing the X from MSI-X
or separating the shell record beyond the burst budget failed.

Rebuilt and passed all four KVM runs with the input handshake. At one
and four vCPUs the sync fixture exchanged fences between a real Venus
blob, two PRIME exports and a BO-list submission without an output fd.
The one-vCPU trace confirmed both imports and both exports. The Xorg
DRI3 regression also passed at both CPU counts with independently
verified Honoka pixels and successful client exit. The renderer was
Lavapipe. All 17 shell terminal host tests passed.

### Private Intel render address bindings

Follow [i915 pinned address checks](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/gem/i915_gem_execbuffer.c.html#520)
and Mesa 26.0.3 src/intel/vulkan/i915/anv_batch_chain.c. Accept the
render batch in the last object, including a nonzero qword offset or a
length of zero through the end of the BO. Validate canonical 48-bit
addresses before indexing the page tables. Reject unpinned objects,
unknown flags, truncated or wrapped ranges, repeated buffers and
overlaps. A late collision rolls back only the new binds. A different
PPGTT root cannot retire the list.

RCS now puts only the context, ring and status pages in the GGTT.
Allocate two separate driver-owned DMA buffers for the trusted probe
and bind them in the upper canonical PPGTT range, leaving a guard at
the top. The Gen9 MI_BATCH_BUFFER_START address retains sign extension.
MI_STORE_DATA_IMM uses bits 47 through 2 as in Mesa genxml. Retire only
after complete context save, idle and fence, or before ELSP on failure
to arm MSI. A timeout retains the mappings. The BCS self-test still has
its two GGTT surfaces. No raw command or DMA interface is exposed.

Ran 75 driver and command-stream host tests. The optional Linux test
uses INTEL_DEBUG=submit on the actual Mesa triangle and compute pipeline.
It requires pixel validation to fail on the inert DRM shim. It reads
the driver-reported buffer sizes, order, offsets and batch range,
assigns private test backing and walks each PTE independently. All
pages matched on the same seven devices. This exercises the placement
contract only. Contents, actual ioctl flags, sync objects and execution
have not crossed a Nanami Intel KMD adapter. These measurements are
CPU memory-management costs on the Linux host.

| Layout | Workers | Original p50 ns | Final p50 ns | Final p95 ns | Final pairs/s |
|---|---:|---:|---:|---:|---:|
| HasVK 11 BOs, 662 pages | 1 | 8310 | 5440 | 6076 | 174488 |
| HasVK 11 BOs, 662 pages | 4 | 9001 | 6181 | 7528 | 527926 |
| ANV 13 BOs, 1143 pages | 1 | 11651 | 6963 | 7373 | 139957 |
| ANV 13 BOs, 1143 pages | 4 | 12523 | 8576 | 9478 | 437438 |

One pair binds and retires the entire list. Each worker owns its VM
and DMA arena. After warmup, measure 2048 pairs per worker on logical
CPUs 0,2,4,6 with one hardware thread per reported core. Report median
per-run results across the two HasVK and five ANV PCI IDs, one baseline
sweep and three final sweeps. Throughput uses elapsed wall time from
first start to last finish. No DMA allocation occurred during sampling.
Host scheduling affects rates, particularly with four workers.

The initial implementation waited for each span's cache writeback.
CLFLUSHOPT alone changed one-worker p50 to 8060/11321 ns. Batching
the MFENCE once per exclusive VM edit, including rollback, yielded
5370/6913 ns with CLFLUSH versus 5370/6983 ns with CLFLUSHOPT in three
interleaved sweeps. Kept the simpler CLFLUSH path. Every dirty line
still receives writeback, and newly allocated branches retain their
child-before-parent ordering. The final code scaled 3.03x and 3.13x
in aggregate on independent address spaces.

With NANAMI_INTEL_RCS_PROBE=msi the x86-64 OS built and booted with
standard VGA and VirtIO MSI-X. Native display transaction, resource and
channel checks passed on both at one and four vCPUs. None of these
virtual devices exercises the physical RCS or its interrupt source.

### Linux Vulkan external memory

With the image at 804fad64 plus the new test, the Nanami guest's
Lavapipe supported both DMA-BUF feature bits (0x6) and completed
bidirectional 256 KiB transfers. Stock Mesa Venus reported the same
bits on one and four vCPUs but failed the receiving process's
vkGetMemoryFdPropertiesKHR. With syscall tracing on one vCPU,
PRIME_HANDLE_TO_FD succeeded and PRIME_FD_TO_HANDLE on the other
render node returned EACCES. The host Lavapipe without /dev/udmabuf
reported only import (0x4), so host export was skipped.

The new Linux worker ABI 5 hands a checked writable DMA-BUF window
to virglrenderer at RECEIVE. The pending request pins its memory across
close and fd reuse. A failed copyout closes the injected descriptor.
After cancellation the memory becomes collectible, and a successful
late worker reply releases exactly its own resource. Duplicates resolve
to the existing handle on the same render description. Read-only views
fail before dispatch. KMS keeps its own synchronous import. ABI 1/2
render nodes continue to advertise export only.

An early host test caught a collision with WebGPU operation 6 before
boot testing. IMPORT now uses operation 7 and checks the worker ABI.
All 473 Linux host tests passed, including close and reuse during import,
copyout rollback, duplicate import, bad flags, timeouts before and after
dispatch, legacy workers and the native WebGPU launch contract.

For each process pair query the
[Vulkan external fd memory type mask](https://docs.vulkan.org/refpages/latest/refpages/source/vkGetMemoryFdPropertiesKHR.html)
on the receiver. After import, measure 16 round trips in one boot
per cell. Each trip includes four queue submits and idle waits,
two ownership transfers via
[VK_QUEUE_FAMILY_EXTERNAL](https://docs.vulkan.org/spec/latest/chapters/synchronization.html),
two socket handoffs, two fills and two 65536-word comparisons.
The producer's elapsed time includes the final check by the producer.
Exclude device initialization, allocating, passing and importing the fd,
teardown and full syscall tracing.

| Guest CPU renderer | 1 vCPU ms/trip | 4 vCPU ms/trip |
|---|---:|---:|
| Lavapipe | 0.559 | 3.801 |
| Stock Mesa Venus with Lavapipe | 5.550 | 25.992 |

KVM x86-64 with VirtIO MSI-X. Both independent Vulkan instances
passed all data checks and exited successfully. An earlier Venus pass
overlapping host builds/tests took 5.462 and 32.312 ms respectively.
A 4-vCPU firmware stall before the loader had no timing result. These
are serialized dependencies across two processes. More CPUs increased
latency on this workload. These measurements cover software rendering
only, with coherent RAM and no Intel GPU or physical scanout.

With --venus-profile and --venus-notify compare the same private
Mesa 26.0.3 and virglrenderer 1.2.0 builds. The application and
two-process handoff are unchanged. One boot per configuration.

| vCPUs | Notification | Worker submits | Direct wakes | Producer ms/trip |
|---:|---|---:|---:|---:|
| 1 | protocol | 52 | 0 | 6.753 |
| 1 | futex | 12 | 36 | 6.082 |
| 4 | protocol | 94 | 0 | 40.290 |
| 4 | futex | 12 | 85 | 22.374 |

All four runs completed the pixel checks. Direct wakeups reduced
control submissions and the measured four-vCPU time by 44%. The
paired samples include worker profiling and differ from the stock
build. The option remains off by default.

The independent native WebGPU regression completed 64 frames on
Honoka in both boots. Each verified 4177920 words and passed the
external display check. Reported render times were 145.027 ms on a
single vCPU and 248.896 ms on four.

### Linux DRI3 streaming from Vulkan

Use the existing DRI3 DDX with the packaged Venus ICD. Open one linear
XRGB8888 pixmap and import the re-exported descriptor into the Vulkan
device. The two command buffers alternate blue and red backgrounds.
Validate the original donor's alias and the compute-adjusted reference
after the Vulkan fence. Reuse the pixmap only after Present completion
and idle. A KVM screen capture independently verifies the red frame on
Honoka. The CPU control writes the Vulkan readback through a CPU
mapping and performs the same alias and Present checks. Xorg continues
to use Present copy.

First pass, 64 checked frames after warmup, ns per frame, one boot
per case with KVM and VirtIO MSI-X. The Vulkan case copied the image
into two buffers, one for compute verification and one for display.

| vCPUs | Pixmap producer | Fence wait | Client CPU copy | Present |
|---:|---|---:|---:|---:|
| 1 | CPU | 1210662 | 178732 | 644587 |
| 1 | Vulkan | 1724218 | 0 | 665117 |
| 4 | CPU | 1982475 | 279627 | 702653 |
| 4 | Vulkan | 2891588 | 0 | 738803 |

The additional transfer cost exceeded the CPU time saved in both
samples. Keep the original last-fd-close test separate. It passed on
one vCPU. Two boots stopped in firmware before the loader, with
43 serial bytes, and are excluded. Both reruns reached Linux. The
stock Venus XCB swapchain required a DRI3-capable X server, while the
headless swapchain now reached acquire but returned
VK_ERROR_INVALID_EXTERNAL_HANDLE. Investigate sync_file validation.

The 1-vCPU stock headless trace showed two successful client
DMA_BUF_IOCTL_EXPORT_SYNC_FILE requests followed by
SYNC_IOC_FILE_INFO on fd 9 returning ENOTTY. Mesa rejected the
descriptor at vkAcquireNextImageKHR. The renderer itself had
already exported a sync_file successfully during llvmpipe setup.

### Linux sync_file metadata and distribution WSI

Implement the two passes of
[Linux SYNC_IOC_FILE_INFO](https://codebrowser.dev/linux/linux/drivers/dma-buf/sync_file.c.html#292).
Capacity zero returns the bounded snapshot width, file name and aggregate
status without touching the optional array. With sufficient capacity
return each retained point's status and monotonic signal time. Keep
the name of a merged file. Preserve signal time on reset and descriptor
transfer. The timestamp marks the supervisor's observation of completion.
It is zero when no clock sample exists, including a ready snapshot with
no producer and teardown on renderer loss. A failed clock read never
prevents completion. Unfenced submissions have no added clock read.

All 475 Linux host tests passed. The guest worker test queried a merged
sync_file across SCM_RIGHTS on one and four vCPUs, checking the name,
completion, nonzero timestamps and fence count. Unmodified Mesa 26.0.8
Venus now supports the headless swapchain with guest Lavapipe. Four
images, 64 measured frames and one warmup. KVM with VirtIO MSI-X.
One initial 1-vCPU boot timed out in firmware before the loader.

| vCPUs | Acquire µs | Present µs | Fence wait µs |
|---:|---:|---:|---:|
| 1 | 1070.69 | 95.38 | 986.81 |
| 4 | 1940.30 | 568.48 | 3509.03 |

With the DRI3 module the stock X11 client now created the swapchain
on one and four vCPUs but timed out on reacquire. A one-vCPU trace
confirmed successful sync_file validation and three mapped pixmaps.
Xorg never mapped the matching four-byte shared fences. The server
exports miSyncShmScreenInit but the non-glamor DDX did not register
it. Check this independently of the Linux sync_file protocol.

The revised DRI3 shader's default path also passed a host Lavapipe
draw and compute readback. Offline compilation still passed for seven
Intel device identities. No physical execution was tested.

### Linux Xorg shared fence bring-up

With only miSyncShmScreenInit added, Xorg faulted at a null address
before client startup on both CPU counts. The registrations can resize
screen privates. The DDX retained a pointer to its private allocation
while installing the DestroyPixmap wrapper. Resolve the key after
registration. Exercise explicit DRI3 FenceFromFD and FDFromFence,
and require a real idle fence transition for each streamed frame.

### Vulkan interprocess binary semaphores

After the DMA-BUF exchange, export a
[SYNC_FD semaphore](https://docs.vulkan.org/refpages/latest/refpages/source/vkGetSemaphoreFdKHR.html)
for every writer submit. Transfer the fd through SCM_RIGHTS, query
SYNC_IOC_FILE_INFO, perform a
[temporary import](https://docs.vulkan.org/refpages/latest/refpages/source/VkImportSemaphoreFdInfoKHR.html)
and wait in the next reader submit. Keep separate writer and reader
command buffers. Each reader waits for queue idle before checking
the 256 KiB mapping. Even though Vulkan permits -1 for a ready signal,
require an actual fd on every step for this test.

Each client imported 16 real descriptors. All were already signaled at
receipt, so these samples do not establish outstanding producer overlap.
Guest Lavapipe direct completed in 1.362 ms/trip with one vCPU.
Stock Mesa Venus with Lavapipe took 8.145 and 34.601 ms/trip at one
and four vCPUs. The four-vCPU sample overlapped a separate Xorg boot.
Two more launches terminated with status 143 before producing guest
logs. Rerun the unfinished cases independently.

The four-vCPU direct retry passed (5.345 ms/trip at the exporter).
All 16 imports at each end were already signaled. In Mesa 26.0.3,
vn_GetSemaphoreFdKHR calls vn_wsi_sync_wait before returning a
device-only semaphore payload. Without implicit fencing this can wait
for the exported fd. Test a delayed writer with a Vulkan fence
separately.

### Stock Venus X11 swapchain on Linux

After resolving the DDX private storage again, the packaged 26.0.8
Venus client and the session renderer (Lavapipe) passed the XCB
swapchain test at both CPU counts, with three images, 64 measured
frames and a separate Honoka capture. No private ICD or CPU WSI patch
was selected. The X server can still copy the pixmap for presentation.

| vCPUs | Acquire µs | Present µs | Submit µs | Fence wait µs |
|---:|---:|---:|---:|---:|
| 1 | 1600.83 | 239.22 | 64.67 | 2497.70 |
| 4 | 2443.92 | 598.48 | 106.94 | 3136.98 |

The packaged vkcube ran 180 frames and passed two-capture motion
checks with XCB on one vCPU and Xlib on four. These are software
rendering results, with a single sample per configuration. The
four-vCPU run did not improve any of these serial latencies.

The first shared-pixmap compute probe failed during Venus command
decoding. A specialization structure was created in the implicit
scope of an if statement and its address used after the statement.
Use a named structure in the enclosing function scope.

Stock Venus also passed the Zink OpenGL 4.6 readback, X11 display and
clean shutdown checks. Draw and readback averaged 6.16 and 15.82 ms at
one and four vCPUs. Swaps averaged 0.669 and 0.853 ms. The one-vCPU
Xfce run reached a visible triangle before the host runner terminated
with 143, so shutdown still needs a separate run.

### Sharing the compute destination with Xorg

The revised specialization lifetime resolved the decoder error. Both
streams now use the same XRGB compute variant. One transfer populates
the buffer, then compute writes the coordinate checksum into the high
byte. The Vulkan path binds the re-exported pixmap for both commands.
The control uses private memory and one client memcpy. The test checks
the original mapping and requires IdleNotify and an idle fence signal
on all 65 presentations including warmup. Single samples in µs follow.

| vCPUs | Producer | Submit | Fence | CPU copy incl. sync | Present round trip |
|---:|---|---:|---:|---:|---:|
| 1 | CPU copy | 37.00 | 1388.38 | 116.34 | 762.25 |
| 1 | Vulkan | 35.43 | 1682.07 | 0 | 652.55 |
| 4 | CPU copy | 112.09 | 1374.48 | 107.99 | 677.58 |
| 4 | Vulkan | 53.97 | 1476.69 | 0 | 652.03 |

The shared destination removes 256 KiB of application copying per
frame. The fence and presentation times vary by more than the copy
cost. There is no consistent end-to-end performance win in this sample.
These measurements exclude verification. Xorg still performs a copy.

### Pending Vulkan fence experiment

Both stock 1 and 4 vCPU runs observed a pending sync_file and a
zero-timeout Vulkan wait, then timed out waiting for completion (10 s).
In virglrenderer 1.2.0 vkr_dispatch_vkResetFenceResourceMESA exports
the host fence just to close the descriptor. Mesa's vk_common_GetFenceFdKHR
can wait for submission. The Lavapipe queue waits for a timeline value
before executing a write. The vkSignalSemaphore command to unlock that
write is on the same Venus command ring as the blocking reset. Compare
a private render server with asynchronous fence retirement while keeping
the same distribution client and ordinary protocol notifications.

The [private renderer](gpu-venus.md#exporting-pending-vulkan-fences)
passed both runs with stock clients and standard protocol wakeups.
At both ends 16 of 16 fence descriptors arrived pending, transitioned
to readable and status 1, and passed the Vulkan wait and 256 KiB check.
Exporter-side mean round trips were 5.245 ms at one vCPU and 22.477 ms
at four. This comparison includes the extra acknowledgment handshake.
It validates queue submit, SCM_RIGHTS, poll wakeup and a temporary
import. QueueSubmit2 and sparse bind tracking are build-tested only.
Use the private render server for workloads that export a fence before
a host-signaled wait. The distribution renderer remains a comparison
target with the failure described above.

### Xfce and native regression checks

The stock Venus DRI3 runs passed Xfwm4 window recognition, Honoka
capture and clean Xfce logout at one and four vCPUs. The small root
still logs absent system bus, thumbnail and accessibility services and
xfdesktop file-info assertions. This check covers the Vulkan window
and session lifecycle with compositing disabled.

| vCPUs | Acquire µs | Present µs | Submit µs | Fence wait µs |
|---:|---:|---:|---:|---:|
| 1 | 5963.38 | 923.49 | 2403.95 | 4806.03 |
| 4 | 4451.76 | 589.86 | 1098.49 | 3924.61 |

The close-before-Present test passed 65 presentations at one vCPU,
including fence re-export and alias verification. The native Vulkan
regression checked 4,177,920 pixels across 64 frames, four presentations
and a coherent 64 KiB transfer at each CPU count. Render times were
147.45 and 272.82 ms. The one-vCPU run overlapped a host unit test.

### Linux virtual CRTC sequence events

Implement [GET_SEQUENCE and QUEUE_SEQUENCE](https://codebrowser.dev/linux/linux/drivers/gpu/drm/drm_vblank.c.html#2073)
at the advertised 60 Hz phase. Compute ticks from absolute sequence
numbers to avoid accumulating rounding error. Pending events are sorted
within the open description, with stable order on equal deadlines.
Only descriptions with pending events join the timer index. Reserve the
readable FIFO at submission, including room for pending events. On alarm
failure or a bad output pointer withdraw the new event. The existing
clock alarm wakes object waiters when a scheduled event becomes ready.
This needs no polling task or kernel change. The virtual clock continues
through mode changes. Flip events still indicate a completed CPU copy.
For both legacy and atomic page flips, Alter samples the virtual clock
after publishing the image to Honoka. The event timestamp and sequence
use this same sample even when the copy crosses a refresh boundary.
If that read fails, the event uses the sample taken before copying.
The physical display can latch the image later.

The eight Linux host suites passed 503 tests including rollback, close,
slot moves, an intentionally indivisible clock frequency and a quota
shared by flips and sequence events. The KVM guest used libdrm and the
stock Venus software stack. Each sample includes 16 scheduled events.
Lag runs from the virtual boundary through the read and clock sample.

| Path | vCPUs | Mean lag µs | Max lag µs |
|---|---:|---:|---:|
| Atomic | 1 | 561.80 | 796.47 |
| Atomic | 4 | 1444.89 | 11577.44 |
| Legacy flip | 4 | 695.42 | 888.42 |

The four-vCPU atomic run contains a long tail. The legacy sample on
the same clock path did not reproduce it. Repeat before attributing
this to modesetting. No physical vblank was measured.

The GBM checks passed at both CPU counts. The 16-event mean and
maximum lag were 522.97 and 654.29 µs at one vCPU, 1037.85 and
4851.21 µs at four. A separate four-vCPU X11 launch logged successful
client and server exits but the host runner returned 143. Repeat the
screen and exit checks on the image with legacy vblank support.

### Legacy Linux vblank

Use the [Linux wait and event conventions](https://codebrowser.dev/linux/linux/drivers/gpu/drm/drm_vblank.c.html#1745)
for CRTC index zero. A relative zero query completes immediately.
A future blocking request parks a deadline-only wait. At wake the
supervisor reports the current sequence and timeval without consulting
a possibly reused fd. Scheduled events retain the requesting open and
share the same quota and timer index as 64-bit sequence events.
Absolute 32-bit values are interpreted relative to the nearest wrap.

All 505 Linux tests in the eight suites passed. In a real libdrm guest
both 1 and 4 vCPU atomic runs passed a query, blocking two-frame wait,
NEXTONMISS event, software rendering and capture. The four-vCPU stock
X11 test also passed. To separate the cost of concurrent QEMU screen
capture, run the same --vulkan-atomic guest a second time using
`--graphics --program 'busybox sh /bin/alter-virtgpu.sh atomic' --exit-diagnostics`
without --venus-drm. That command still starts the Venus renderer.
Use this run for timing only. Retain the independent capture runs for
correctness. As above, each lag sample covers 16 modern sequence events.

| vCPUs | Concurrent capture | Mean µs | Max µs |
|---:|:---|---:|---:|
| 1 | yes | 1265.78 | 12140.72 |
| 4 | yes | 1507.23 | 12282.39 |
| 1 | no | 630.23 | 1014.03 |
| 4 | no | 858.83 | 987.27 |

The roughly 12 ms tails did not recur in either control. These short
runs are consistent with measurement interference and do not prove a
cause. Compare timings with capture disabled for longer experiments.

### Private i915 request handling

RCS now uses the driver-private context in exec.rs. It resolves pinned
driver buffers and sync objects in context-local tables. Validate engine
selection, NO_RELOC, HANDLE_LUT, object metadata, binary fences and the
typed timeline subset. Reject duplicate signals and non-increasing
timeline signals. An unmet dependency returns Blocked without posting
or spinning. Only confirmed retirement publishes signals. Uncertain
completion leaves the VM mapped and unusable. Failure to arm or loss of
a message with confirmed engine retirement permits unbinding. There is
no new device request, client command channel or kernel modification.

All 78 Intel host tests passed. Two optional Linux tests also passed on
the seven PCI identities above. The new host observer takes the real
execbuffer structures produced by Mesa 26.0.3 immediately before its
inert test handler. It snapshots BO metadata under the shim handle lock.
Adding and dropping a lookup reference had changed a reused size in an
early observer. The corrected observer preserves handle sizes across
initialization and work. The test passes the typed metadata and private
copies of the final batch bytes through the adapter. It walks every
PTE, compares the batch data, refuses execution and checks that signals
remain unset. The application must report the pixel mismatch. Actual
requests used binary signal arrays and, for HasVK initialization, a
nonzero length with no array. Timeline behavior was unit tested.

For these CPU-only timings use the earlier four-core affinity, real
cache writeback, 2048 iterations per worker and three sweeps. Take
the median per column across all ID runs in each family. The baseline
includes bind and retire. The adapter includes handle resolution,
validation, binding, rejection and unwind. Neither time includes trace
parsing or inspection. No DMA allocation occurred after warmup.

| Producer | Workers | Baseline p50 ns | Adapter p50 ns | Adapter p95 ns | Pairs/s |
|---|---:|---:|---:|---:|---:|
| HasVK | 1 | 5360 | 5535 | 5746 | 176377 |
| HasVK | 4 | 6182 | 6266 | 6838 | 612393 |
| ANV | 1 | 6923 | 7103 | 7344 | 137630 |
| ANV | 4 | 8676 | 8726 | 9468 | 441537 |

One-worker median cost increased by 175–180 ns. Throughput scaled
3.47x and 3.21x respectively. The live Nanami producer remains the
trusted memory-write probe. A resident Mesa backend, full buffer and
external-memory lifetimes, physical interrupts and hardware rendering
still need integration or hardware validation.

The x86-64 MSI probe build passed the 1-vCPU Linux atomic display and
4-vCPU stock Venus X11 KVM runs, including Honoka frame captures and
process exits. Both use the software Vulkan backend and VirtIO display.

### Sparse Intel VM reuse

The earlier empty table cache only served the old virtual address.
Mapping one page across successively different root slots eventually
returned Unsupported despite explicit unbind. The new stress tests
reproduced the failure both on an almost idle VM and on a full VM
after one release. A live limit of 256 tables at each level remains.

Recycle empty pages inside the same idle VM. Work bottom-up on a
miss, clear old parent links and complete writeback before reusing
the pages. Retain all requested branches. Each CPU-owned table has
a 512-bit occupancy map so holes and repeated releases are harmless.
Only the exclusive VM editor updates entries. No extra DMA allocation
or lookup in another VM is required. An empty table at the same VA
keeps its parent link. Three passes over 511 changing root slots with
three fixed live neighbors used nine non-root table pages throughout.

All 81 host tests and both Mesa tests passed, including differential
validation of 1536 mixed edits against page walks. For the adversarial
test run sparse_rebind_benchmark with the same release flags and
CPU affinity as mesa_execbuffer_requests. Hold the last page under
each neighboring root live. Rotate one page across the other root
slots. Report one sweep, 2048 iterations per worker, with CLFLUSH.
The original code failed before completing the first sweep.

| Live neighbors | Workers | Scan p50 ns | Bitmap p50 ns | Bitmap p95 ns |
|---:|---:|---:|---:|---:|
| 0 | 1 | 2164 | 1804 | 2023 |
| 0 | 4 | 2204 | 1853 | 2084 |
| 32 | 1 | 15869 | 2304 | 2535 |
| 32 | 4 | 15949 | 2344 | 2565 |
| 255 | 1 | 148925 | 4067 | 4288 |
| 255 | 4 | 350426 | 4138 | 6562 |

Scanning flushed PTEs scales poorly. Counting live entries reduced the
255-neighbor medians to 3867/3857 ns but the necessary unmap reads
increased one-worker warm adapter latency to 6337/8756 ns for
HasVK/ANV. With bitmaps, three Mesa sweeps gave 5174/6662 ns at one
worker and 6181/8485 ns at four, with aggregate rates of 187078/145083
and 599722/440460 pairs per second. Physical cache and TLB behavior
after rebinding on an Intel GT remains unverified.

MSI probe image built. VirtIO MSI-X at one and four vCPUs and standard
VGA at one passed display, resource and channel checks. The first two
four-vCPU VGA launches stalled after the same 43 OVMF serial bytes,
before the boot loader, with 34 and 65 second timeouts.

A third VGA run with taskset -c 0,2,4,6,8,10 and the same 65 s timeout
passed all three checks at four vCPUs. This isolates the observed
stalls to firmware startup. The cause remains undetermined.

### Linux VirtGPU linear resources and waits

Added RESOURCE_CREATE, TRANSFER_TO_HOST, TRANSFER_FROM_HOST and WAIT
for the Linux render node. Follow the [Linux transfer checks](https://codebrowser.dev/linux/linux/drivers/gpu/drm/virtio/virtgpu_ioctl.c.html#225)
and [buffer wait semantics](https://codebrowser.dev/linux/linux/drivers/gpu/drm/virtio/virtgpu_ioctl.c.html#339).
Reuse the existing GEM mapping and DMA reservations, including imports.
WAIT takes a snapshot, so a later submit cannot extend an existing
wait. The supervisor sleeps on the existing readiness index. A blocked
context does not prevent independent work. See the
[worker protocol](gpu-venus.md) for the wire layout.

The v6 worker attaches a real linear DMA-BUF via virglrenderer. The
client maps different RAM. Worker CPU copies move only the requested
bytes. Supported formats are R8 and uncompressed four-byte BGRA, BGRX,
RGBA and RGBX in the initialized Venus context. No VirGL capset, tiled
images, multisample resolves or general HOST3D blob transfer layouts
are advertised. The Vulkan blob path continues to use direct sharing.

508 host tests passed. The guest passed a 31 x 43 pixel offset transfer
with independent guest and host coordinates. Erase the guest buffer,
read back the entire image, then check both contents and zero borders.
In an initial 64-pair test with two waits, a single 256 KiB guest
window and erasure after each upload, transfer and wait time totaled
23.812 ms at one vCPU and 91.841 ms at four. The initial four-vCPU
launch stopped after 43 firmware bytes. The retry and a four-vCPU
stock X11 regression passed with host affinity 0,2,4,6,8,10.

For the paired comparison use disjoint 256 KiB upload and download
windows, alternating the order of the two policies on every iteration.
Time only the ioctls. Each column covers 64 pairs, 32 MiB per policy,
with every word checked. Use the same host affinity for both boots.

| vCPUs | Wait after each transfer ms | Wait only after readback ms | Reduction |
|---:|---:|---:|---:|
| 1 | 23.508 | 16.711 | 28.9% |
| 4 | 111.628 | 85.866 | 23.1% |

The second policy relies on reservation dependencies to make the
readback see its upload. It saves one client wait per pair. The
single-stream workload remained slower on SMP. These numbers include
worker dispatch, CPU copies and completion. No physical DMA engine
participated. Reproduce with --venus-drm sync using the v6 worker.

### Window images and presentation ownership

GPU v1 feature PACKED_IMAGE adds CREATE_PACKED_IMAGE (0x6032) and
IMPORT_FROM (0x6033). Ordinary image views still strip MAP. The new
constructor requires READ, WRITE and MAP on the underlying buffer
because Alpha shares a whole writable allocation. Offset must be zero,
pitch must equal width times four and the allocation must be exactly
the page-rounded image size. This grants access to final page padding
as well. Never keep unrelated data there. IMPORT_FROM verifies the
expected source PID before consuming a destination-bound, single-use
offer. Mapping references outlive both exported image and buffer names.

| Honoka owner operation | Inputs after window id | Reply |
|---|---|---|
| IMAGE_SESSION (0x7013) | None | Receiving session and slot count (2) |
| ATTACH_IMAGE (0x7014) | Source session, image token, optional WAIT token on first attach | Slot numbered from 1 |
| COMMIT_IMAGE (0x7015) | Slot, acquire point, packed damage or zero for full | Sequence and released slot or zero |

Honoka authenticates the window owner and uses it as the source PID
for both imports. Only tightly packed XRGB8888 images matching the
content extent and a wait-only timeline are accepted. A pending point
returns two zero words without blocking the desktop. Accepted points
increase strictly. With no timeline, producers finish rendering before
committing with point zero. The first frame is complete. Later damage
limits repaint work, but every image must remain valid in full until
release, including when another window moves. Each slot needs distinct
storage. Release is a cooperative ownership rule, not write protection.

The desktop event loop switches sources before replying. A repaint may
be deferred or coalesced. No future repaint reads the released slot.
Window teardown removes the mappings and timeline even after restacking
or client death. Legacy attachments and image slots are mutually
exclusive. Native Vulkan and WebGPU reuse the pair, cross-check each
receipt and stop writing after a lost or inconsistent reply. The
renderer still uses Lavapipe, the native presenter copies completed
pixels once into the back slot and Honoka composites on the CPU.
This does not establish direct scanout or Vulkan composition.

All 28 resource and 61 Honoka host tests passed, including wrong-source
offers, pending timelines, restacking, exact damage, teardown and stale
slots. KVM on VirtIO MSI-X at one and four vCPUs passed the independent
triangle captures and release counts for both native APIs. One initial
one-vCPU attempt stalled after 43 bytes of firmware output. The retry
and the other three boots used identical CPU affinity (0,2,4,6,8,10).

| vCPUs | Vulkan 64 render intervals ms | Four WSI intervals ms | WebGPU 64 render intervals ms |
|---:|---:|---:|---:|
| 1 | 146.058 | 9.953 | 136.950 |
| 4 | 257.897 | 17.275 | 308.560 |

These single samples include the synchronous commit inside WSI. The
WebGPU render column excludes its final presentation. The preceding
8.472/20.977 ms WSI measurements were from different boots. The change
secures image ownership without establishing a throughput improvement.

Linux regressions also passed for Venus atomic KMS at one vCPU and
stock X11 WSI through Xorg at four, including independent pixel checks.

### Linux atomic damage and queue publication

The virtual primary plane now accepts
[FB_DAMAGE_CLIPS](https://docs.kernel.org/gpu/drm-kms.html#damage-tracking-properties)
and clears the hint on the [next update](https://codebrowser.dev/linux/linux/drivers/gpu/drm/drm_atomic_state_helper.c.html#360).
Snapshots contain 1 to 256 drm_mode_rect entries. Retain the active
blob after userspace drops its reference. Validate all rectangles
before any copy and process a full frame on the first update, mode
change, reacquisition of master or after a failed transfer. Different
framebuffer IDs can update the same persistent Honoka canvas.

Both DIRTYFB and atomic damage now publish a batch of rectangles with
one release store and one notification. If the batch cannot fit in
the available queue space, invalidate the union by RPC. Only pixels
in the specified rectangles are copied. On failure there is no new
flip event. Publication is grouped, but an unrelated repaint can still
read the legacy canvas while a copy is in progress. This is a CPU
transfer, without a hardware page flip or a guarantee against tearing.

510 Linux host tests passed. The separate scoped run passed 32 KMS
and four production damage queue tests. These cover exact pixels,
bad second rectangles, negative coordinates, two-page copy failure,
retention, master handoff, wrap and overflow. KVM with VirtIO MSI-X
passed Linux Venus atomic KMS at one and four vCPUs and Xorg at four.
The last triangle was visible only after a partial update of the
initially black framebuffer. The guest checked the active blob after
destroying the user ID.

Initial 640×480 comparison using --venus-drm --vulkan-atomic. Alternate
order each pair for 32 pairs. Only libdrm atomic commit calls timed.

| vCPUs | 32 full commits ms | 32 two-rectangle commits ms |
|---:|---:|---:|
| 1 | 31.069 | 31.293 |
| 4 | 5.947 | 1.816 |

Two 32×32 squares copy 8192 bytes instead of 1228800. Elapsed time
fell 69.5% at four vCPUs. The single-vCPU sample showed no latency
improvement. Interleaved commits share a desktop, so this comparison
does not isolate the cost of deferred composition.

Bound the summed work of overlapping damage hints to one full copy.
A regression test repeats nearly a whole surface 256 times and requires
three page lookups for the 12 KiB fixture. All 33 scoped KMS and four
queue tests passed. Rebuilt and repeated with the same affinity. For
the block test, run 16 commits per policy in forward then reverse
order with 50 ms pauses outside each block. TEST_ONLY uses the same
two properties as the clipped commit. Times are totals in ms for 32
calls per column. The first two columns repeat the original comparison.

| vCPUs | Paired full | Paired clips | Block full | Block clips | Block TEST_ONLY |
|---:|---:|---:|---:|---:|---:|
| 1 | 24.520 | 7.851 | 26.068 | 11.324 | 1.272 |
| 4 | 4.514 | 1.778 | 6.126 | 2.095 | 1.382 |

Partial updates reduced block totals by 56.6% and 65.8% respectively.
Validation alone was comparable across the two guests. The one-vCPU
paired result varied substantially across boots. The overlap bound
does not affect the disjoint fixture. These timings include scheduling
and notification, and cannot isolate a specific cause of that variation.

### Linux atomic synchronization

Follow the [DRM explicit fence properties](https://docs.kernel.org/gpu/drm-kms.html#explicit-fencing-properties)
and the [atomic property handling](https://codebrowser.dev/linux/linux/drivers/gpu/drm/drm_atomic_uapi.c.html).
The plane accepts IN_FENCE_FD, including -1 for no explicit fence. Use
the selected PRIME window's writer snapshot in that case. TEST_ONLY
validates without waiting or allocating an fd. A pending real commit
retains the fence, the resolved property values, damage, completion
cookie, output pointer and open description ID. Only that task parks
on READY_DRM_SYNC. Check ownership, framebuffer lifetime and display
epoch on wake. Intervening updates invalidate a pending commit.

The CRTC OUT_FENCE_PTR returns a close-on-exec sync_file. After a
successful virtual display update it carries the transfer completion
timestamp. Until then test requests and failed updates leave -1 at a
valid processed output pointer. This confirms transfer into the virtual
canvas only. It cannot report physical scanout. Nonblocking atomic
commits remain unsupported.

The first test build passed 35 KMS and four damage queue host checks.
A KVM 1-vCPU run passed libdrm input validation, TEST_ONLY, two chained
flips with output sync_file metadata and poll, and captured pixels.
The four-vCPU atomic boot stalled after 43 firmware bytes. The separate
four-vCPU VirtGPU sync regression passed.

The expanded host run passed 513 Linux tests. The KVM VirtGPU v6
transfer check imported a 640×480 linear resource as the primary
framebuffer. For each update it queued eight readbacks and issued
MODE_ATOMIC without a client wait. Each case checked the resulting
pixels and required the latest input timestamp to precede or equal
the returned output timestamp. For both one and four vCPUs the input
timestamp was later than the pre-ioctl sample on all eight implicit
and all eight explicit updates. This measures overlap with the client
call, not the number of supervisor sleeps. No physical DMA was used.

The second four-vCPU atomic launch again stopped after 43 firmware
bytes. The monitor closed during diagnostic collection. Retrying
on CPUs 1,3,5,7,9,11 passed both libdrm atomic output chaining and the
stock Venus X11 window test, with independent captures. Changing CPU
affinity does not establish the cause of the intermittent stalls.

### Linux nested Wayland test

Use the distribution Weston 14.0.2 X11 backend with its kiosk shell
and Pixman renderer. The target client is the unmodified Vulkan-Tools
vkcube on Wayland. The first four-vCPU direct and Venus launches
failed before Xorg started. xinit treated Weston's client separator
as the start of the server command, passing server options to vkcube.
Move the Weston invocation into its own xinit client script.

After separating launchers, direct Lavapipe passed on four vCPUs.
QEMU saw two distinct 320×320 frames and all four process leaders
exited successfully. The X11-only private Venus build lacked the
VK_KHR_wayland_surface instance extension. Include Wayland in the
platform list for that build. Weston 14 exposes linux-dmabuf only
with a renderer import callback. Keep Pixman for wl_shm clients and
test the GL renderer separately with the stock Venus ICD.

The GL renderer on the stock Venus path displayed two distinct frames
on four vCPUs. vkcube identified Virtio-GPU Venus over llvmpipe, CPU.
Direct Lavapipe passed on one vCPU. virgl_render_server reported live
objects at device teardown in the GL case. Investigate ownership before
interpreting this as clean teardown. Require the Weston renderer log
as well as the client screenshot and exit status in the next build.

After adding the explicit log gate the stock four- and one-vCPU
runs passed with OpenGL ES 3.2 through Zink on Venus. vkcube selected
Virtio-GPU Venus (llvmpipe) CPU. The private dual-platform ICD now
enumerated the Wayland extension but failed during swapchain setup
under Pixman. The Mesa 26.0.3 Wayland client binds either wl_shm or
linux-dmabuf depending on its software WSI flag. Select the former
explicitly in the optional CPU WSI case and check again. The GL path
does not set that override.

With explicit Mesa software WSI selection the CPU Venus Wayland
build passed at one and four vCPUs, with Pixman confirmed in Weston's
log. A temporary count at vkr_device_destroy in virglrenderer 1.2.0
on the stock path showed one VkDeviceMemory, one VkImage and one
VkImageView at an explicit device destroy by Weston, not vkcube.
The renderer iterates and destroys those objects during cleanup. Run
a second client to check whether this depends on the cube demo.

The second client (vk-check) passed all 64 draw, compute and readback
iterations on four vCPUs, with both Venus paths. Only Weston using GL
again had one object of each of the same three types at shutdown.
This is a stock compositor/driver lifecycle warning independent of
the client. No growth over the lifetime of a persistent session has
been measured. Removed the temporary counting server from staging
and rebuilt vk-check with and without Wayland support.

#### Wayland timing on the regular image

All six x86-64 KVM cases passed the 256×256 triangle screen check,
64 client-side compute/readback checks, the Weston renderer check
and process exit checks. Four swapchain images were returned in
every case. Times are mean milliseconds per client call within one
run. One private Venus single-vCPU boot stopped at 43 firmware bytes.
The retry on host CPUs 0,2,4,6,8,10 passed. Other launches used
1,3,5,7,9,11. The CPU affinity change does not identify the cause.

| Vulkan client / Weston renderer | vCPUs | Acquire ms | Present ms |
|---|---:|---:|---:|
| Lavapipe / Pixman | 1 | 0.075 | 16.212 |
| Lavapipe / Pixman | 4 | 0.091 | 16.216 |
| Venus CPU WSI / Pixman | 1 | 15.039 | 0.104 |
| Venus CPU WSI / Pixman | 4 | 15.644 | 0.341 |
| Packaged Venus / Zink on Venus | 1 | 2.453 | 28.889 |
| Packaged Venus / Zink on Venus | 4 | 3.470 | 12.585 |

The dominant wait moves from present to acquire with CPU WSI. The
packaged path spends less time in present with four vCPUs in this
sample. Swapchain pacing and work in other processes affect both
calls. This is neither a GPU execution time nor a frame rate. All
three paths used CPU devices. The packaged GL path still logged
`vkr: destroying device with valid objects` on both runs.

The unmodified Vulkan-Tools vkcube also passed on this image under
all six configurations. Each case produced two different 320×320
frames with the expected background and texture, then exited
successfully along with the compositor, X server and any worker.
Weston's DRM backend and physical display output remain untested.

### Private Intel BO and sync lifetimes

Alpha registers the contiguous DMA run with process-owned frame
capabilities. Its generic private mapping release can unmap it but
defers physical retirement. For repeated creation and close, charge
each grant against a per-VM byte budget including idle ranges. Reuse
only exact sizes after the last CPU reference and handle are gone.
Clear and flush the full allocation before reuse. There is no global
pool. Unequal sizes can exhaust the budget even with idle pages.
The synchronous submit owns the VM until it retires. Uncertain
completion disables the VM, including close, map and allocation.
Outstanding CPU mappings cannot return pages to a replacement VM.

The trusted RCS probe budgets two pages, drops its batch mapping before
submission and reads the result through a mapping retained across
handle close. Sync handles close separately. This does not implement
an exportable Intel DMA-BUF or a resident Mesa driver. The x86 host
passed 84 normal graphics tests including 1024 create/map/submit/close
cycles without new grants after warmup, lost-device late unmap and
scrubbing. Both optional Mesa request tests passed, including handle
recycling on the captured BO sizes. No hardware execution was involved.

Run the gpu-blt test `buffer_recycle_benchmark` in release mode with
`--ignored --nocapture --test-threads=1`. Each worker opens, maps,
closes and drops a buffer 2048 times after warmup. Host pages stand
in for the initial grant, with the production CLFLUSH and MFENCE.
Medians of three runs pinned to CPUs 0,2,4,6 follow.

| Bytes | Workers | p50 ns | p95 ns | Cycles/s |
|---:|---:|---:|---:|---:|
| 4096 | 1 | 1092 | 1182 | 863841 |
| 4096 | 4 | 1423 | 1813 | 2508777 |
| 65536 | 1 | 8325 | 9067 | 116023 |
| 65536 | 4 | 18364 | 25667 | 197824 |

Throughput scaled 2.90× for 4 KiB and 1.71× for 64 KiB. A separate
CPUID-gated CLFLUSHOPT trial during KVM testing had a 64 KiB median
of 8345 ns with one worker and 17963 ns with four versus 8525 ns
and 16420 ns on the original path. No consistent improvement across
worker counts, so the cache implementation is unchanged.

The x86-64 release image with NANAMI_INTEL_RCS_PROBE=msi built.
Linux X11 Vulkan on four vCPUs and the packaged XCB cube on one vCPU
passed with stock Venus over Lavapipe and VirtIO MSI-X display. There
was no Intel device in the VM to run the physical RCS probe.

### Linux nonblocking atomic KMS

The first build passed 516 Linux host tests and 42 scope-enabled
DRM and damage tests. Both KVM guests failed at the new sync_file
poll after the linear transfer checks. The generic CHECK macro's
perror message can report stale errno for a timeout. Record poll
counts, events and errno on actual syscall errors separately.
The host tests explicitly drained the device queue. In a live
worker completion path the READY_DRM_SYNC filter only considered
parked callers. Include pending nonblocking updates as well and
propagate fence signals to poll and imported syncobj eventfds.
Use a deque to traverse the active descriptions once per wake.

After the wakeup fix the full Linux suite passed 518 cases. KVM
guests on 1 and 4 vCPUs both passed all checks, including an eventfd
on the imported nonblocking output, matching flip cookies and full
buffer contents. Each of the four paths issued eight updates, all
with input completion after the pre-ioctl sample. The nonblocking
output timestamp was later than the return sample on all 32 such
updates across both guests. Blocking outputs always preceded return.
Mean ioctl times (implicit / explicit) were 1240 / 1159 µs blocking
and 37 / 40 µs nonblocking on one vCPU, 3521 / 3590 µs and 134 / 105
µs on four. This measures caller occupancy, not a faster transfer.
Next include a read reservation covering the copy itself so subsequent
implicit writers cannot overtake the queued transfer.

The final image passed both sync runs with an independently exported
DMA_BUF_SYNC_WRITE fence. Its timestamp matched the queued display
completion on every nonblocking update. The last-card-close, read
reservation without an output fd, capacity sharing, event ordering,
failure and worker notification cases are part of 519 passing host
tests. Four-vCPU atomic Vulkan and single-vCPU stock Venus X11 also
passed the independent Honoka capture. No hardware scanout was used.

| vCPUs | Sync selection | Blocking ioctl µs | Nonblocking ioctl µs | Deferred / submitted |
|---:|---|---:|---:|---:|
| 1 | implicit | 1503 | 41 | 8 / 8 |
| 1 | explicit | 1382 | 42 | 8 / 8 |
| 4 | implicit | 2697 | 84 | 8 / 8 |
| 4 | explicit | 2685 | 71 | 8 / 8 |

These runs do not show throughput scaling from additional vCPUs.
Transfers of one shared window run in order. The benefit here is
earlier return to the submitting application. Each virtual CRTC
accepts one outstanding nonblocking commit. The supervisor processes
only the active descriptions on sync changes and skips blocked inputs.

### Legacy KMS implicit synchronization

SETCRTC, PAGE_FLIP and active DIRTYFB now join the existing readiness
wait for a snapshot of the selected PRIME window's writers. Copy the
validated connector and clip state before parking. Keep inline clip
storage for immediate updates. Resume rechecks the open description,
master, scanout epoch, framebuffer and any intervening queued work.
The 522-test Linux run and the 47-test DRM and damage run with
syscall-scope passed. The latter includes mutation of the original
packet and clips while parked, failure without spurious event and
rejection of stale state following mode change or framebuffer removal.

KVM used eight queued readbacks per update, alternating legacy calls
after disabling atomic mode. All 48 legacy calls across the two guests
had a final writer timestamp between the guest's pre- and post-ioctl
samples. All bytes and PAGE_FLIP event cookies matched. Mean guest
call times in microseconds follow.

| vCPUs | SETCRTC | PAGE_FLIP | DIRTYFB |
|---:|---:|---:|---:|
| 1 | 1450 | 1399 | 1256 |
| 4 | 4278 | 4407 | 4306 |

The separate 64-pair 256 KiB transfer test also slowed on four vCPUs,
from 28.6 / 19.6 ms to 121.0 / 94.3 ms (two waits / one wait per
pair). Profile the copy and worker control path independently.

Further KVM passes verified stock Venus KMS with one vCPU and X11
with four. Three four-vCPU GBM attempts with AHCI stopped after 43
UEFI bytes. The monitor closed on diagnostic query. Rebooting the
same image with virtio-blk and no affinity override passed GBM,
including the independent Honoka screen check. This changes two
variables and does not isolate the firmware issue.

### VirtGPU transfer scheduling

With virtio-blk, VirtIO MSI-X and identical host affinity 1,3,5,7,9,11,
the v6 worker profiled 762 transfers of 686691540 bytes in each
`--venus-drm sync --venus-profile` run. Mean RECEIVE, CPU copy and
COMPLETE times were 45.9 / 64.9 / 161.8 µs on one vCPU and 207.0 /
86.1 / 415.9 µs on four. These wall times include clock sampling,
service of pending clients during completion and scheduling. Time
in poll is excluded. Most of the increase was outside the copy.

With profiling disabled the 64-pair two-wait / one-wait totals were
31.150 / 22.114 ms and 119.106 / 89.566 ms respectively. Legacy
SETCRTC, PAGE_FLIP and DIRTYFB means were 1.448, 1.487 and 1.605 ms
on one vCPU and 3.700, 3.659 and 3.776 ms on four. Test combining
the successful completion with a ready transfer in the same ioctl.
Retain the original paths for errors, incompatible workers, all
other command types and asynchronous renderer fence callbacks.

The first v7 profile combined 456 of 762 transfers on both CPU counts.
Receipt / copy / completion (including the combined ioctl) means were
26.1 / 60.6 / 163.7 µs on one vCPU and 93.3 / 79.1 / 353.9 µs on four.
Four-vCPU blocking modesets fell to 3.22 ms from 6.51 ms under profiling.
One unprofiled four-vCPU run terminated with status 143 before an exit
record. Alternating v6 and v7 on unprofiled images confirmed that the
single-vCPU nonblocking ioctl lost overlap. v6 returned before all 16
outputs with means 36 / 36 µs, v7 before none with 662 / 679 µs. At
four vCPUs both returned before all outputs. Blocking SETCRTC changed
from 1.129 to 0.611 ms and from 3.364 to 2.622 ms respectively.
Investigate breaking the burst at an outstanding display dependency.

Checking the nonblocking queue at exchange time was too late on a
single vCPU. Its profile still chained 455 transfers and only 1 of
16 asynchronous outputs was deferred. With four vCPUs 344 transfers
chained and all 16 were deferred. In the unprofiled pair, 2/16 and
16/16 outputs were deferred respectively. Restrict the fast path to
work already awaited by a parked client, using its exact fence cell.

Identifying transfers by the actual parked wait set restored overlap
on all 32 unprofiled asynchronous updates. Profiles chained 225 /
344 requests with one / four vCPUs. Unprofiled SETCRTC means were
1.227 / 2.452 ms. Avoid scanning every sleeping client and snapshot
per completion by counting interests on their shared fence cells.
Drop the interest along with the parked state on all exit paths.

The final ABI 7 worker keeps a count on each fence shared with the
sleeping readers. It returns to poll when the next transfer lacks a
parked reader. ABI 6 and older workers still use COMPLETE. 525 Linux
host tests passed, including two simultaneous readers and early drop.
In the same KVM configuration the unprofiled results were

| vCPUs | ABI | 64 pairs two waits / queued (ms) | async implicit / explicit (µs) | SETCRTC / PAGE_FLIP / DIRTYFB (ms) |
|---|---|---|---|---|
|1|6 repeat|22.855 / 16.549|35.7 / 36.2|1.129 / 1.109 / 1.101|
|1|7|26.271 / 18.241|40.6 / 43.3|1.225 / 1.335 / 1.307|
|4|6 repeat|102.458 / 74.875|109 / 117|3.364 / 3.185 / 3.307|
|4|7|85.166 / 51.058|84.6 / 85.8|1.640 / 1.702 / 1.748|

All 16 nonblocking display updates per configuration returned before
publication. Profiled v7 chained 225 and 344 of 762 transfers, with
receipt / copy / completion means 32.4 / 59.6 / 153.5 µs and 104.2 /
75.2 / 294.4 µs respectively. The four-vCPU test benefited most. Its
serial workload is still slower than one vCPU. On a single vCPU the
unprofiled times increased against the faster of two v6 samples.
These are CPU transfers and synthetic KMS updates, with appreciable
scheduling noise. The stock X11 Vulkan display test also passed on
four vCPUs.
The one-vCPU Linux Vulkan cross-process external memory test passed.

## Native Venus compute composition

Add a reusable Vulkan pipeline for packed RGB window opacity. A
host-written indirect dispatch record and two tightly packed planes
share the coherent allocation. The output replaces the background
after fence completion. The reference verifies 106912 pixels and row
padding in 32 submissions at 257×13, with unequal strides, clipped
offsets and opacities from 0 through 255. Invalid extents are rejected.
Under KVM using virtio-blk and affinity 1,3,5,7,9,11, the submissions
including staging copies took 57.654 ms total at one vCPU and 160.756 ms
at four, including first use. 64 draw/compute frames took 139.244 and
278.004 ms. All four swapchain releases and independent Honoka screen
checks passed per run. Both devices reported llvmpipe, type CPU.
These are client tests. The Honoka process still used its CPU compositor.

## Honoka Vulkan integration trials

First opt-in experiment launched the native compositor via exec and
bound a 512 KiB mailbox exclusively to the resulting PID. 92 host
tests passed, including the timeout path. One vCPU composited 72
shell tiles at opacity 224. During concurrent SPAWN_LINUX, between
creation of the Linux process and its stack initialization, Honoka
had to time out and finish on the CPU. A graphics session asks
Honoka to create a window while the compositor needs that same
supervisor to service Venus. The later four swapchain commits and
triangle capture passed via CPU composition. On four vCPUs, serial
interleaving hid shell readiness. An idle native renderer exited
after its original 30 s poll deadline, and the next command failed.
Change composition to resume through the ordinary service loop and
check native owner liveness on idle timeout. No A9N changes.

Resuming at the regular notification loop fixed concurrent launch on
one vCPU. The compositor passed 64 tiles before the application, with
no timeout through its four releases and independent display capture.
On four vCPUs the renderer stayed alive beyond 30 seconds but the
shell never ran the typed command. The screen capture shows an empty
Alter window above the shell. The default graphics setup allocated
fb0, input and focus for every renderer even when all WSI was owned by
the native launcher. Use a render-only graphics session for these
launches and reject framebuffer or input access in that session.

The render-only launch flag reserves a graphics session without a
window, keyboard, mouse, or virtual framebuffer. Native Venus and
WebGPU request it unless the user explicitly requested a framebuffer.
Ordinary Linux graphics sessions keep their existing display behavior.
The desktop build opts in by selecting a trusted renderer ICD as
described in the Honoka README. The compositor stages only the top
intersecting translucent client, an established packed RGB format, and
at most 65528 pixels per job. A new damage list accumulates while
the snapshot is processed. The child sees no display or client mappings.
The application can resize or detach during compute.

662 tests passed in 14 host suites. The worker liveness tests also
exercise an exited owner. The four-vCPU render-only test restored shell
input. A follow-up query initially timed out because closing the WSI
window clears focus. PS/2 relative events in small increments restored
focus reliably. Another one-vCPU run interleaved both process launch
records into the shell readiness tag. The bounded serial matcher now
accepts this recorded interleaving. In the repeated four-vCPU KVM run
the Vulkan triangle passed independent scanout verification with four
image commits. Honoka completed 167 additional tiles (2686312 pixels)
between successive counter samples. The renderer reported Vulkan
device type 4, vendor 0x10005 (Mesa software rendering).

With one vCPU and a 31 s pause in injected input, the native application
again completed all draws and presentations. Honoka counters increased
from 48 to 276 tiles and 589536 to 3745056 pixels, with no worker failure.
The shell may repaint while no keys are being sent. This checks the
long-lived desktop, independently of the native idle ownership tests.

With `--profile-composition` the shell accepts the same sequence at
100 ms per keystroke, with the same CPU affinity and VirtIO settings as
the transfer runs. On the first Vulkan desktop image both runs reported
104 frames and local clocks. Mean / maximum composition time in ms was
1.129 / 7.268 on one vCPU and 3.656 / 19.251 on four. Presentation means
were 0.313 / 0.535 ms. Composition includes time awaiting the worker and
any service requests handled in that interval. Repeated 662 host tests
after preserving explicitly requested native framebuffer sizes.

The WebGPU probe on four vCPUs and stock X11 Venus on one vCPU
both passed independent triangle capture while Vulkan composition
was enabled. Their Honoka counters advanced by 174 tiles / 2746120
pixels and 167 / 2794704 respectively. Using the same shell workload
with the default CPU compositor, 107 frames per run gave composition
mean / max of 0.087 / 0.675 ms and 0.086 / 0.688 ms on one and four
vCPUs. Transfer plus vblank means were 0.396 and 0.607 ms. Repeating
the Vulkan profile (104 frames) yielded 1.278 / 7.877 ms and 3.729 /
19.378 ms, presentation means 0.375 and 0.544 ms. Lavapipe through
the separate worker is much slower for small UI damage. Keep CPU
composition by default and sample the actual worker stages.

With per-stage timing enabled, the original 1 ms idle interval for
the native Venus ring gave mean composition times of 1.496 and
3.921 ms over 104 shell frames. The first 64 one-vCPU tiles averaged
52 µs staging upload, 1583 µs submit/wait and 45 µs readback. The
next 64 measured 47 / 867 / 43 µs. The four-vCPU serial records
interleaved, with the second batch showing about 2.65 ms submit/wait.
Move the two reports to opposite sides of the notification to avoid
simultaneous writes. The active virglrenderer ring yields and then
sleeps until idle. Every native publication sends WaitRingSeqnoMESA,
which also wakes an idle ring. Measure immediate parking.

With immediate ring parking, mean composition was 1.617 / 4.035 ms
for 104 frames each. No reliable wall-time gain. The Vulkan submit
and wait in the second 64-tile batch averaged 810 / 2605 µs, staging
upload 52 / 51 µs and readback 51 / 44 µs. Honoka preparation averaged
120 / 906 µs and response 1157 / 2963 µs. Keep immediate parking for
the idle renderer and test eliminating repeated clock queries, redundant
deadline cancellation and reprogramming of the idle owner check.

Keeping outstanding alarms across tiles and reading the local counter
gave 1.737 / 3.902 ms composition (103 / 104 samples), maxima 10.069 /
20.737 ms, presentation means 0.393 / 0.581 ms. In the second batch
Honoka averaged 134 / 297 µs preparation, 1275 / 3488 µs response
and 58 / 49 µs finish. Worker upload took 61 / 58 µs, submit and
wait 885 / 3063 µs, readback 57 / 48 µs. The smaller preparation
and finish costs on SMP do not establish an overall throughput gain.

The separate Vulkan probe passed on both vCPU counts with immediate
parking but its four-vCPU 64 property requests took 115.0 ms and
the 64 frames took 291.7 ms. Restore the original 1 ms idle interval
for comparison. In the one-vCPU guest Honoka reported a transport
failure on tile 147 during process launch. The old error combined
clock, notification and expiry failures. Separate expiry diagnostics,
redraw on CPU and drain a matching late completion before permitting
reuse. Never retain the destination during drain. Check for a failed
response and bound the drain by the worker execution watchdog interval.

With draining and the original ring idle policy, the 1 / 4 vCPU
native Vulkan tests both verified 4,177,920 pixels in 64 frames and
106,912 in 32 blends. Honoka progressed by 166 / 167 tiles. Single
property queries took 23.64 / 72.74 ms per 64, batched by four
6.20 / 17.00 ms. Total frame times were 115.85 / 257.02 ms, blends
52.33 / 154.13 ms. Keep the original policy given the SMP result and
similar one-vCPU throughput. These are guest CPU Lavapipe samples.
The late-success, drain timeout, source detach and error cases ran
in host tests (663 checks including the Linux regression suites).
The launch interruption was intermittent and did not recur here.
One vCPU also passed native WebGPU (64 frames in 121.91 ms,
4,177,920 verified pixels) with a 31 second idle period. The Honoka
composition counter advanced from 48 to 283. The independent display
test detected the WebGPU triangle.

### Scoped CPU access to Intel BOs

The RCS write test and the Mesa batch input test now request bounded
views through an exclusive borrow of their owning context. A CPU
mapping retains the original BO across handle close. A different VM
or an uncertain retirement cannot acquire a new view, even from an
existing mapping. GPU submission and CPU slices cannot overlap. No
runtime operation exports the CPU address.

Initial measurements flushed on entry to every view and again after
each update. The release buffer_view_benchmark writes the interval
and samples its midpoint, without device use between those operations.
One and four independent VMs each run 2048 pairs per worker after warmup,
pinned on logical CPUs 0,2,4,6. The host uses real CLFLUSH and MFENCE
on ordinary test memory. Median CPU times in ns for 64 B, 4 KiB and
64 KiB were 551 / 1533 / 12543 at one worker and 561 / 2164 / 25176
at four. Avoid re-invalidating CPU-owned data and postpone CPU writeback
to the actual handoff to the device.

Keep one valid span and one dirty span per BO, shared by all aliases.
Adjacent or overlapping updates coalesce. A disjoint update flushes the
previous span. On successful binding, write back the remaining span
before the PPGTT edit's publication barrier. Assume every device-visible
BO can be modified. Reacquiring any uncovered bytes invalidates those
lines even when the object did not specify EXEC_OBJECT_WRITE.

The same release benchmark also supports handoff=true. It inserts a
bind of the 16-page BO and a definite rejection at the execution
boundary before unbinding and reacquiring the CPU view. No GPU time
or actual cache coherence is measured. The table gives p50 / p95 ns
and aggregate pairs per second.

| Bytes | Workers | CPU views | With handoff |
| --- | --- | --- | --- |
| 64 | 1 | 40 / 41 / 13621821 | 851 / 972 / 1092317 |
| 64 | 4 | 40 / 41 / 49212728 | 1032 / 1212 / 3540762 |
| 4096 | 1 | 120 / 150 / 6459467 | 1743 / 1924 / 556898 |
| 4096 | 4 | 120 / 170 / 19441761 | 2254 / 2695 / 920582 |
| 65536 | 1 | 1312 / 1323 / 744146 | 11070 / 12222 / 79513 |
| 65536 | 4 | 1302 / 1313 / 2773636 | 21780 / 31277 / 156427 |

Run with cargo test --release --manifest-path tests/native-performance/Cargo.toml
--test gpu-blt -- buffer_view_benchmark --ignored --nocapture --test-threads=1.
All 87 regular Intel tests and both Mesa request tests passed. The
MSI-enabled image passed native resource and display regressions under
KVM VGA and VirtIO MSI-X, each at 1 and 4 vCPUs. The guest lacked Intel
graphics, so it could not exercise the RCS code on silicon.

### Linux Mesa submissions during the producer call

Use the 56-byte i915 exec object array directly from Mesa 26.0.3 on
x86-64. Relocation counts, relocation pointers and both reserved
fields must be zero. The driver uses only a typed borrow and does not
dereference ioctl pointers. The Linux-only observer in the host tests
receives the still-live array before the shim returns. Its own temporary
spans locate each BO in the test library's memory file. The test copies
the complete contents through scoped CPU views and reads the data back
through every page table entry against independent reads of that file.

All three optional request tests and the 87 regular Intel tests passed.
Each of 1616 and 1626 produced one startup page and then 11 objects with
662 pages, 13 containing nonzero bytes. Each of 1912, 193b, 5916, 5917
and 3e92 produced two startup objects with four pages and then 13 objects
with 1143 pages, 11 containing nonzero bytes. This is a host ABI and
memory validation result. The inspection engine must reject both
submissions, leave every signal unset and observe the real pixel mismatch.
It does not provide a running hardware ICD in Nanami. The opt-in MSI
image built successfully.

### Repeated RCS submissions

The opt-in Gen9 MI store test now runs seven submissions through one
logical queue and VM. Every submission uses a new cache line and distinct
boundary patterns, validates all untouched bytes and advances a private
timeline. Seven exceeds the six context status slots. Initial host runs
passed all 88 tests, including rejection of an old context save, old
breadcrumb or unchanged memory after wrap. The MSI image built. That
version reprogrammed the PCI route seven times. Keep one receiver and
one route for the entire queue and repeat the fault tests.

One PCI MSI enable and one disable now cover the whole sequence.
Check GT interrupt identity and acknowledge the owned source for each
job. All 88 Intel tests passed, including cleanup after the seventh
stale fence and bad readback. The MSI probe build booted on KVM VirtIO
with 1 and 4 vCPUs. The Linux DRI3 Vulkan stream and stock X11 client
both passed with independent Honoka triangle detection on each. This
regression run had no Intel hardware and cannot validate MSI delivery.

### Blocking native renderer receive

A Linux native Venus control worker has one consumer and no exit
pipe. Add NATIVE_RECEIVE to combine the previous POLLIN check and
RECEIVE. Park a weak reference to the original broker on the graphics
wait list when empty. A ready command takes priority at the deadline.
The old nonblocking ioctl and Linux application workers are unchanged.

Before reusing watchdog alarms, 665 host tests passed. The 1 / 4 vCPU
profiled Honoka configuration measured 24.73 / 57.44 ms for 64 single
property requests, 6.37 / 14.16 ms in groups of four, 54.13 / 144.14 ms
for 32 blends, and 121.33 / 230.65 ms for 64 frames. One sample per
configuration. The test readiness backend recorded 256 calls to
arm_clock_timer for 128 parked receives. Each successful receive can
leave an earlier alarm installed. The timer handler revisits the live
deadlines when it fires. With that change the same test counts one
arming call and correctly rearms after expiry.
The one-vCPU rerun after 31 seconds idle also passed. Honoka advanced
228 tiles. Single/batched queries took 24.08 / 6.34 ms, 32 blends
53.57 ms and 64 frames 122.87 ms.

After retaining earlier alarms the 1 / 4 vCPU measurements were
24.62 / 58.75 ms for 64 queries, 6.85 / 14.57 ms batched, 54.17 /
138.81 ms for 32 blends and 121.28 / 228.46 ms for 64 frames. The
second 64-tile sample averaged 889 / 2638 µs Vulkan submit and wait.
The alarm call count improved with little change in these end-to-end
timings. 666 host tests passed.
After a 31 second pause the four-vCPU run also passed, with 229 new
tiles. The 64 queries took 64.17 / 15.94 ms, 32 blends took 159.37 ms
and rendering took 255.46 ms. Check the synchronous virglrenderer
CPU timeline callback for an opportunity to return the previous
completion and block for the next command in one call.

The initial attempt to combine CPU fence acknowledgements with the next
receive saw 0 exchanges in 270 controls on both 1 and 4 vCPUs. Although
vkr_context_submit_fence retires ring zero inline, the proxy receives
that retirement via a separate eventfd thread. Keep the isolated server
and use the context eventfd from the native dispatch thread itself. A
single native stream allows exactly one outstanding request. Regular
Linux application workers keep concurrent asynchronous retirement.
The unused thread-local optimization measured 26.01 / 48.31 ms single
queries and 124.32 / 219.40 ms rendering, illustrating the variation
between runs even without changing the number of exchanges.

### Native eventfd and exchange

Use virgl_renderer_context_get_poll_fd for the private native context,
then virgl_renderer_context_poll after POLLIN. Require a matching
context, ring and token in the callback. The private CPU timeline is
serialized by the one outstanding native request, so this path does
not require a separate thread. Leave ordinary Linux clients on the
asynchronous renderer. NATIVE_EXCHANGE acknowledges one successful
SUBMIT and enters the receive path. A restarted wait may repeat the
previous token only until it consumes the next command. The launcher
must not get another notification for that token. Keep COMPLETE for
descriptor exports and failure.

All 667 host tests passed, including EINTR restart and stale tokens.
The first 1 / 4 vCPU Vulkan runs combined 269 of 270 controls each.
Both ran on the CPU device, validated pixels and presented the triangle.
The 64-frame totals were 132.16 / 220.05 ms and the blend totals
54.53 / 125.49 ms. This change removes one renderer thread but these
totals alone establish no consistent end-to-end speedup.

### Decision on the exchange experiment

Reversed-order KVM pairs on host CPUs 1,3,5,7,9,11 with virtio-blk,
4 GiB, a native Venus client and the opt-in Vulkan compositor.
Both clients used CPU Lavapipe. Each run checked 4,177,920 pixels
in 64 frames and included 32 blends and four presents. The reference
still had the inert TLS check. It counted no combined transactions
in 270 controls, compared with 269 for the experiment.

| vCPUs | Combined | Render ms | QEMU CPU ms | Guest ms | Wall ms | Peak KiB |
|---:|---:|---:|---:|---:|---:|---:|
| 1 | no  | 125.40 | 680 | 520 | 2353 | 898028 |
| 1 | yes | 144.04 | 730 | 530 | 2336 | 873620 |
| 4 | yes | 278.95 | 2250 | 1330 | 2738 | 873604 |
| 4 | no  | 245.75 | 2160 | 1230 | 2735 | 897920 |
| 4 | no  | 271.35 | 2350 | 1440 | 2737 | 898508 |
| 4 | yes | 304.10 | 2530 | 1630 | 2937 | 876204 |
| 1 | yes | 137.04 | 680 | 490 | 2137 | 872832 |
| 1 | no  | 122.00 | 660 | 470 | 2135 | 898428 |

Use `--host-resources` for Linux process counters at 100 ticks/s
here. Guest time is included in CPU. The wall interval from Enter to
guest exit detection includes a display hold, screen capture and
200 ms polling. Process peak includes boot. The separate idle check
also passed after 31 s (229 tiles). Despite lower process peaks, the
combined path lost all four matched render comparisons and consumed
more QEMU CPU. Discard the exchange ioctl and synchronous context
polling. Retain the blocking receive, asynchronous retirement and
timer reuse. Keep the process counters for subsequent runs.

The production worker without the exchange experiment was rebuilt.
With default CPU composition, both pinned KVM launches passed the
native Venus checks and the displayed triangle. The 1 / 4 vCPU
64-frame totals were 133.02 / 253.41 ms. QEMU consumed 2.40 / 4.66
CPU seconds over 3.84 / 4.54 s and reached 809880 / 817924 KiB peak.
These runs include first-use worker startup, unlike the Vulkan
compositor pairs above.

### Linux legacy cursor, initial verification

The virtual display accepts 64 × 64 premultiplied ARGB via CURSOR and
CURSOR2. BO upload waits on the selected DMA-BUF range using the existing
legacy KMS wait path. Each move restores the retained background and
updates the per-open image on the Honoka canvas. Vulkan KMS on 1 and
4 vCPUs and atomic KMS on 4 vCPUs passed the external pixel test using
Venus with CPU Lavapipe. It checks the full triangle including a blue
and half-red marker after GEM close and 128 moves. The unoptimized
cursor path took 39.97 ms and 2.58 ms respectively, or 2.55 ms on
the atomic fixture. These are synchronous ioctl totals, including
notification overhead. A 4-vCPU run with Xorg's forced software cursor
also passed. The next build limits copying and publication to nonzero
alpha bounds and lets Xorg try the virtual cursor.

Alpha bounds and combining short moves reduced a two-pixel step of
the 32 × 32 marker to one 34 × 32 rectangle. Previously it published
two 64 × 64 rectangles. The pinned KMS runs in reverse order took
1.24 ms (4 vCPUs) and 33.94 ms (1 vCPU) for 128 moves. The host
regression suite overlapped the first boot. GBM on 4 vCPUs measured
1.20 ms and atomic on one measured 37.67 ms. All external pixel
checks passed, as did 672 tests in 14 host suites. Restricting the
update size benefits the 4-vCPU runs more on this host. Single-vCPU
cost still includes scheduling the compositor.

The Xorg configuration without SWcursor passed 1 / 4 vCPU X11 and
4-vCPU DRI3 streaming. The traced Xorg only issued a legacy CURSOR
during setup. Force a real cursor on the test window before inferring
the server uses the new path.

The XCB fixture now installs its own magenta 16 × 16 cursor, changes
the pointer position twice and checks the final hotspot against the
triangle. In both KVM runs the window origin was (276, 222), with the
first magenta pixel at (292, 238). The 4-vCPU trace identified Xorg as
PID 24, with a successful CURSOR2 (0xc02464bb) and a subsequent CURSOR
(0xc01c64a3) on fd 11. Removing either call type failed trace validation.
The 1-vCPU untraced run also passed, including process exits. This is
the Linux virtual cursor, composited by Alter on the CPU. No hardware
cursor or additional atomic plane is advertised.

Xfce (4 vCPUs) passed with the modesetting cursor enabled, including
the visible Vulkan output and the required desktop and client exits.
Remove the forced SWcursor setting in the Debian profile.

### Direct presentation protocol and the Gen9 primary plane

The ordinary COMMIT result still releases its source immediately.
CREATE_SCANOUT explicitly requests a mode-sized, GGTT-backed allocation.
TEST_SCANOUT rechecks the image, lease and linear layout. SCANOUT returns
the new presentation point and the previous direct point, or zero on
the first latch. While a direct reader exists, reject writes to that
surface and presentation through the old API. On explicit release,
latch a full internal copy before removing the binding. A failed live
register check retains both possible readers. BCS is optional for the
new allocations. It still owns acceleration of fill and copy.

GPU, Intel graphics and BLT suites passed 121 regular host tests.
The model exercised allocation and the real driver through the
service, verified the GGTT target, private buffers, latch failure
and return to incremental presentation. It does not emulate panel
timing. The first test incorrectly required internal buffer zero on
return and inferred 32-bit elements for reference bytes. Check the
live PTE against both valid private ranges and compare byte slices.
The MSI-enabled release image with this provider passed traced Xorg
CURSOR2, movement, triangle and process checks on 4 vCPUs and atomic
KMS on 1 vCPU. Those guests use VirtIO display and software Venus.
No Intel PCI graphics function was available.

Honoka now rotates two images only on acknowledged release, repairing
previously changed regions in the idle image before rendering. The
initial 672 host regression tests passed. Two additional compositor
tests matched all 800 × 600 pixels through moves and dragging, tested
both initial allocation cases and checked loss of the display reader.
These host tests exercise the protocol with a test provider. They
cannot verify physical direct presentation.

### Cache maintenance on direct frames

The initial path flushed the full WB image for every scanout. In a
first optimized x86-64 host run changing one 64 × 64 area at 1920 × 1080,
the 1-worker medians were 268715 ns for a full flush and 6071 ns for
only the changed rows. The build overlapped that sample. Three separate
runs after the build and guests stopped gave the following medians by
column. Workers used independent allocations on CPUs 1,3,5,7. Each
sample includes the same CPU writes, CLFLUSH and MFENCE. Each thread
ran 32 full or 512 clipped samples after warmup.

| Size | Workers | Flush | p50 ns | p95 ns | Operations/s |
|---|---:|---|---:|---:|---:|
| 800 × 600 | 1 | full | 58638 | 67514 | 16317 |
| 800 × 600 | 1 | clipped | 3426 | 3697 | 286458 |
| 800 × 600 | 4 | full | 133426 | 436625 | 17185 |
| 800 × 600 | 4 | clipped | 5621 | 7464 | 619755 |
| 1920 × 1080 | 1 | full | 247175 | 291917 | 3961 |
| 1920 × 1080 | 1 | clipped | 3316 | 3757 | 291965 |
| 1920 × 1080 | 4 | full | 542710 | 1848685 | 4038 |
| 1920 × 1080 | 4 | clipped | 6181 | 8135 | 571522 |

Reproduce with `taskset -c 1,3,5,7 cargo test --offline --release --manifest-path tests/native-performance/Cargo.toml --test gpu-blt -- scanout_cache_benchmark --ignored --nocapture --test-threads=1`.
The driver now validates up to three CPU write regions before any
flush. Honoka includes current changes and previous repairs, retaining
just current changes for the next frame. The cache throughput is not
display frame rate or GPU performance. The new test confirms that a
sequence of distant writes never accumulates older repairs.

The first two-buffer Honoka build booted with the normal copy protocol
on KVM. VGA at 4 vCPUs and VirtIO at 1 passed resource and channel
checks. The other two boots stopped at 43 serial bytes before OS entry.
Both passed on the same image using virtio-blk, CPU affinity and a
longer boot timeout. These changes do not isolate the firmware cause.

The extended regression run exposed a Display formatting assumption in
the Honoka info-panel test harness. Use the common Debug formatting
for the setup diagnostic. All 827 regular checks in 21 host suites
passed, with nine opt-in tests skipped. The release build of the
two-plane code passed all four pinned virtio-blk boots (VGA and VirtIO
at 1 and 4 vCPUs) with resource and channel checks. The build preceded
the logging format edit. The next build covers that edit. The emulated
display providers correctly retained copy transactions.

### Honoka integration priorities

Bring the desktop compositor itself onto image-based surfaces. Start
with a common source description for existing fbdev, damage-queue
and registered images. Preserve real pitch and extent, separate stable
window identity from stacking and keep the lifetime of the attachment
distinct from the area being drawn. Move Linux DRM session presentation
onto that interface, extend Vulkan beyond the top translucent layer,
and test the software compositor and asynchronous worker separately.
A latched Honoka canvas is not an application bypass of composition.

### Honoka window surface ownership

The compositor now keeps an explicit detached, queued, fbdev or
registered surface with a per-image byte stride. Capture and polling
belong only to the fbdev variant. Queued mappings retain their own
header and resize lifetime. Registered images keep their slot's layout
and mapping until the owning window is destroyed. Drawing and pointer
clipping both use the visible image dimensions. The older packed API
remains strict. CREATE_MAPPED_IMAGE (0x6034) explicitly grants CPU
mapping of all rows including padding and the last page tail. The
view starts at offset zero and must occupy the entire allocation.
Ordinary image views still cannot be mapped.

The 21 host suites passed all 827 regular tests before two targeted
additions. The latter also passed. They switched 128 × 96 slots of
512 and 576 byte pitch four times after producer exit, checked every
pixel, and rejected offset, extra-page and reduced-rights cases.

The full rerun passed 829 tests (9 opt-in). The release with the
Honoka worker on KVM / VirtIO passed the native two-image Vulkan
triangle at 1 and 4 vCPUs, including 166 / 167 completed composition
tiles (2,625,792 / 2,694,856 pixels). Linux X11 at 4 vCPUs passed the
cursor image, hotspot and triangle screen checks and completed 168
tiles (2,863,768 pixels). Counts include shell interactions. All used
the CPU Vulkan device 0x10005 type 4.

### Ordered Honoka composition and large Venus records

The first ordered-layer release passed 833 host checks (9 opt-in).
KVM booted with the CPU device (type 4, vendor 0x10005) but shader
creation failed at codec stage 71 before either 1 or 4 vCPU desktops
could complete a tile. The generated module is 559 words (2,236
bytes, before Venus encoding). The reported tail 2,272 was the ring
sequence of the last successful publication. The direct encoder and
the shared ring both allowed 2,048 bytes.

Keep short calls inline. For larger calls put the encoded payload
in the unused tail of the 4 KiB reply page when the ring is retired.
Limit the reply description to its encoded length, publish an
ExecuteCommandStreamsMESA reference and retire that record before
reusing the page. Misaligned lengths, overlap and overflow are
rejected, including a command spanning the entire page when a reply
is required. A host boundary test passed. Native and compositor
smokes now report a codec failure as soon as it appears.

The next release passed 834 regular checks (9 opt-in) and the
1-vCPU KVM workload executed the indirect shader. The native
probe now verifies 35 dispatches and 116,935 pixels against per-step
integer RGB blending including the 2/3/4-layer cases, unequal origins
and padded rows. It also checked 4,177,920 draw pixels, four presents
and a display capture. Mesa identified llvmpipe type 4.

Honoka now owns layer selection and order. Window decorations, content
and overlays are separate steps. The framebuffer primitive no longer
decides whether to defer a blit. The planner bounds each band to a
512 KiB mailbox. It groups coincident clips up to four at a time,
otherwise resumes at the next intersecting layer after completion.
Each submission snapshots the validated sources before yielding.
If more layers remain, a change in generation, stacking, geometry,
visibility or opacity forces a fresh rendering of that band. Timeout
and shader errors repaint from the underlay. Tests also exercise
reordering, detached sources, partial coverage and final-row bounds.
Opaque copies and window chrome still run on the CPU.

The ordered release also passed native Vulkan and Linux X11 on
4 vCPUs, including the Xorg pointer hotspot and triangle captures.
With the post-client shell profile (same physical CPU mask, VirtIO
display and storage), mean composition / transfer+vblank in ms was
1.218 / 0.345 on 1 vCPU (104 frames), 4.054 / 0.614 on 4 (104)
and 3.052 / 0.533 after X11 on 4 (106). QEMU CPU time during
the shell phase was 0.29, 1.14 and 0.99 s over 6.23, 6.23 and
7.27 s respectively. The 35 blend dispatches took 63.79 and
182.08 ms on 1 and 4. This serialized CPU renderer workload showed
no positive SMP scaling. Shell input and guest scheduling contribute
to these measurements.

### Linux KMS and native WSI unified image ownership

Next trial uses the same packed image pair and confirmed old-slot
release for KMS and native presentation. A previous front can be
one update behind. Repair the stale rectangles that the next operation
will not overwrite, then copy validated guest spans to the back.
Cursor restore needs the old front's pixels too. Keep the queue adapter
for displays without the packed-image feature. One shared damage page
per window is allocated only on the first multi-rectangle commit.

Synchronous pair tests covered 837 checks plus one more end-to-end
in-process client/Honoka test for missing replies. The latter refuses
to expose either slot after losing the receipt. Sparse commit tests
include producer mutation after acknowledgment, an invalid suffix,
cleanup of an uncommitted pair and rejection after the first flip.
The KVM test with packed images on Linux confirmed the KMS triangle,
cursor alpha and movement and the successful commit log at 640×480.

| 32 atomic calls in blocks, ms | full | 2 clips | test only | 128 cursor moves |
|---|---:|---:|---:|---:|
| 1 vCPU queue | 19.076 | 11.622 | 0.954 | 30.850 |
| 1 vCPU synchronous images | 24.478 | 34.063 | 1.269 | 39.163 |
| 4 vCPU queue | 5.954 | 1.756 | 1.199 | 1.294 |
| 4 vCPU synchronous images | 28.979 | 18.510 | 1.086 | 56.094 |

Same Vulkan-enabled release settings, software Lavapipe, KVM with
the same CPU affinity. One single-vCPU run ended after the pixel check
with status 143, so its timings were discarded and the boot repeated.
The serialized image handoff regressed the streaming workloads,
especially cursor movement at four vCPUs. Retain the synchronous API
for applications needing receipts. Measure a separate latest-frame
mailbox for the Linux primary with three registered images, atomic
release and damage tracked against each possible former front.

The shared ImageSwapchain implementation passed native Vulkan on
4 vCPUs (two slots, four frames, 18.65 ms presentation total). Linux
X11 verified the registered pair, Xorg cursor and triangle on four.
Only the common client, Honoka protocol and tests for synchronous
clients are retained in this checkpoint. Linux streaming follows.

### Nested KVM scheduling observations

The test host reports 6.18.40.1-microsoft-standard-WSL2, Microsoft
hypervisor, AMD-V, 8 cores with SMT and no cgroup CPU quota. KVM has
nested virtualization and NPT enabled. There is a WSL /dev/dxg outside
the filesystem sandbox but no DRM render node. All GPU measurements
here identify the CPU ICD in the guest.

One native Vulkan run per row, order 4 shared, 4 fixed, 1 fixed, 1
shared. QEMU allowed CPUs 1,3,5,7,9,11 (one per reported core).
Fixed vCPUs individually use the first N IDs. KVM statistics are
cumulative deltas during the whole program, including the screen
hold. Wait is the sum of Linux schedstat runnable delays across vCPU
threads, distinct from halt time. It excludes any scheduling delays
not visible to the WSL kernel.

| vCPUs / affinity | migrations | wait ms | KVM exits | IRQ injections | halt wakes | 35 blends ms | 64 draws ms |
|---|---:|---:|---:|---:|---:|---:|---:|
| 4 shared | 64 | 3.945 | 74339 | 12890 | 4932 | 137.624 | 229.077 |
| 4 fixed | 0 | 21.270 | 75301 | 13166 | 5181 | 171.666 | 250.137 |
| 1 fixed | 0 | 0.243 | 17812 | 666 | 441 | 68.206 | 127.355 |
| 1 shared | 0 | 0.202 | 17731 | 666 | 458 | 68.872 | 126.291 |

All four passed. Removing migrations did not recover single-vCPU
latency. The aggregate exits include additional idle vCPUs. This
comparison cannot identify the cost of Hyper-V, IPC, interrupt
delivery or virtualization separately. A matched bare Linux KVM
host is still needed to measure the incremental WSL2 cost.

### Registered Linux image stream

When packed images are supported, Linux allocates three per session.
The consumer holds its front, the producer owns its writable back,
and a single acquire-release swap trades one slot with the mailbox.
The exchange tracks whether an unread image is pending. Overwriting
a pending entry reclaims that unconsumed image without a second
notification. Each slot carries two compact damage lists relative
to either possible previous front. Never overwrite the held front.
No new renderer, driver or kernel authority is granted.

The first streaming release passed 840 host tests (9 opt-in) including
100,000 concurrent exchanges, skipping 15 intermediate images, late
notifications, release order and stale-slot repair. KVM Linux atomic
on 4 and 1 vCPUs and Xorg on 4 verified registered publication,
triangle pixels, cursor and guest exit. Full / clipped / test-only
blocks of 32 plus 128 cursor moves took 6.852 / 2.416 / 1.451 /
1.641 ms on four and 44.785 / 33.807 / 1.377 / 35.968 ms on one.
The four-vCPU cursor time fell by 97% from synchronous handoff.
The one-vCPU full/partial blocks still regressed relative to the
shared canvas. Next measure the number of notifications and bytes
copied to repair old slots, and hold the stream front across bands
until a complete asynchronous frame has been presented.

The next build (NANAMI_KMS_PROFILE=1) holds a stream front until
the last band is complete. A deferred wake reads the newest slot once
after presentation even if the window moved or changed stacking index.
The asynchronous scheduler test and a 159-frame client/compositor
test with sparse slot repairs and a 70-update pause both passed.
KVM verified atomic, cursor and triangle output in all four runs.

| vCPUs | placement | notifications / 263 commits | repair bytes | 32 full ms | 32 sparse ms | 128 cursor ms | KVM exits |
|---:|---|---:|---:|---:|---:|---:|---:|
| 1 | shared | 261 | 45108512 | 24.055 | 12.727 | 32.483 | 64010 |
| 4 | shared | 36 | 30362912 | 6.571 | 2.466 | 1.678 | 229312 |
| 4 | fixed | 41 | 35278112 | 6.932 | 2.587 | 1.700 | 225842 |
| 1 | fixed | 263 | 45108512 | 27.550 | 13.486 | 58.077 | 63992 |

The cumulative per-vCPU runnable delays were 0.42 / 21.72 / 104.48 /
0.56 ms in the same order over the whole application lifetime. These
single observations show a large variation in scheduling, especially
on one vCPU. The four-vCPU test coalesced many more updates than the
one-vCPU test. Neither CPU pinning nor reducing migration was a
consistent improvement. Retain the normal scheduler defaults.

### Independent five-window capture

The first nanami-info display --layers launch returned status 0x4.
The resource provider limits each owner to four GPU sessions. The
original ImageSwapchain opened one per window, so a fifth could
not fit. Keep the quota and allow multiple swapchains to borrow a
session. A new test opened five on one session, verified ten distinct
writable addresses, kept flipping after closing a sibling, and
allocated again after dropping all five. Eight image tests passed.
The next build uses that API for an opaque base, four translucent
windows and a small change to the base only.

With a borrowed session the release image passed both 1- and
4-vCPU KVM runs. The host independently reconstructed the entire
192×112 region twice, rounding after each blend. Both 43,008-pixel
comparisons passed and Honoka reported a fused four-layer dispatch
for 8,192 pixels. The Vulkan worker identified type 4, vendor 0x10005
(CPU). The 21 host suites passed 843 tests with 9 opt-in skips.

The 4-vCPU stock Venus X11 and Weston-on-X11 Wayland triangles also
passed on this release with registered 640×480 KMS image streams,
Vulkan composition active, pixel checks and successful exits. QEMU
elapsed times were 10.491 and 12.668 s, including startup, the hold
for capture and teardown. Process peak RSS was 964,068 and 1,388,640
KiB. The Honoka probes observed 179 and 191 new Vulkan tiles during
the test intervals, including terminal and focus changes.

Control release without the Vulkan worker passed the same five-window
captured pixel checks on 1 and 4 vCPUs, including the updated border
and interior. Neither control uses a physical Intel GPU.

Additional CPU compositor checks with Linux Venus passed KMS and GBM
(including cursor restoration), DRI3 Vulkan streaming and X11 Zink
OpenGL on four vCPUs. X11 Vulkan passed on one. The Xfce run on four
vCPUs displayed the correct triangle and exited vk-check, xfdesktop,
xfwm4 and xfce4-session with status zero. dbus-run-session exited,
then xfce4-panel received SIGHUP before its normal exit. The process
check correctly failed. Investigate teardown order with syscall traces
and keep the successful leader exit requirement.

### Physical pipe observation

Expose the existing Intel frame count through WAIT_VBLANK. The
[Linux G4X+ counter reader](https://codebrowser.dev/linux/linux/drivers/gpu/drm/i915/display/intel_vblank.c.html#127)
also uses PIPE_FRMCOUNT_G4X for vblank sequencing. The Intel path
already verifies that the active pipe advances during startup. Read
the wrapping 32-bit register per sample while the provider is healthy.
Zero is a valid hardware value. Each transaction is nonblocking.
Bound waiting at the client, accept forward progress within half the
counter range, and return an error on backward jumps. A waiter needs
no presentation lease. This observes counter changes, without claiming
an interrupt timestamp or reporting virtual refreshes as physical.

The 21 host suites passed 846 checks with nine opt-in skips. The MMIO
model covered frame wrap and unchanged counters, and the client tests
covered parking with an intervening display request, a sleep error,
counter jumps, skipped frames and a stopped pipe. No physical proof
is possible with the two available display adapters. The release boot
reported physical vblank unsupported in all four QEMU runs. Resource
and interprocess channel tests also passed. These CPU-only ping-pong
means include scheduling and notifications, after one warm-up, over
64 exchanges in each direction pair.

| Display | vCPUs | 1 word ns | 64 words ns |
| --- | ---: | ---: | ---: |
| VGA framebuffer | 1 | 1715 | 2560 |
| VGA framebuffer | 4 | 101491 | 91307 |
| VirtIO | 1 | 1954 | 3301 |
| VirtIO | 4 | 67757 | 70814 |

This reproduces the SMP latency increase without an ICD, command
submission or display traffic in the measured operation. With four
vCPUs a larger payload had little impact compared with the scheduling
and notification overhead. This is a one-run observation per cell on
the WSL2 host above. It does not establish causality.

### Xfce startup and logout ordering

A full syscall trace changed the startup order. The Vulkan client
finished its X property queries, wrote 35 bytes to stderr (consistent
with the missing EWMH manager diagnostic), then exited 1. No triangle
appeared and the 210 s capture deadline expired. The stderr text was
obscured by Xorg. Discard this trace for timing. Subscribe to X11
PropertyNotify before requesting either owner pointer and the name.
If absent, wait on the connection with a common monotonic deadline.
Reject wrong types, owners and names as before.

The [xinit client lifetime](https://manpages.debian.org/trixie/xinit/xinit.1.en.html)
gates server shutdown. A new group signal diagnostic on verbose
Linux tasks showed xinit sending SIGHUP to its negative client PGID
before sending SIGTERM to Xorg. Keep the client group leader alive
through dbus-run-session and use pidfds to finish any remaining
panel, WM and desktop exits. The host checks both additional leaders.
On the new 4-vCPU release the panel exited after dbus-run-session.
On 1 vCPU it exited before. In both cases the panel was already
gone by the pidfd scan. All required leaders returned zero, including
the panel. xfsettingsd still received SIGHUP during xinit teardown.
The helper's live and already-exited PID cases passed on native Linux.
The two ordinary KVM runs passed the stock Venus triangle capture
through Honoka's image stream in 22.926 s (4) and 23.706 s (1)
including desktop launch, hold and teardown. No timing results with
full syscall tracing are used.

### Guest CPU placement control on the WSL2 host

Normal release, VirtIO GPU and storage with KVM, QEMU CPU mask
1,3,5,7,9,11, default guest scheduling. Each independent launch
creates a new pair. Report the median of three per-launch means of
64 round trips, with KVM counters sampled outside the command.
Spawn CPUs come from Alpha's own logs for the two reported PIDs.

| Guest vCPUs | peer placements | one word ns | 64 words ns |
| ---: | --- | ---: | ---: |
| 1 | 0→0 | 1954 | 2887 |
| 2 | 1→1 | 1911 | 3730 |
| 3 | 2→1 | 104722 | 103958 |
| 4 | 2→3, 1→2, 3→1 | 112187 | 113851 |

With two CPUs the normal policy reserves CPU 0 for Alpha and places
both peers on 1. With three CPUs the two peers move to different CPUs.
Next run the existing NANAMI_SAME_CORE_DIAGNOSTIC switch on four
online CPUs. Keep the control out of production builds.

The four-CPU diagnostic printed the SMP marker and all spawned
processes used CPU 0. The in-guest round-trip medians were **1945 ns**
(one word) and **2898 ns** (64 words). The difference from the
normal four-CPU run is about 58× for one word. The kernel and online
CPU count stayed the same. In addition to process placement the
diagnostic disables Alpha VM workers, so this is a whole-system
placement comparison.

Native Vulkan on the two 4-vCPU images, in order. Each run checked
4,177,920 pixels, 35 blends and four successful presents. Times in
ms, including Venus and CPU Lavapipe work.

| Guest placement | 64 property requests | groups of 4 | 35 blends | 64 frames | 4 presents |
| --- | ---: | ---: | ---: | ---: | ---: |
| normal | 92.83 | 19.87 | 166.18 | 241.14 | 21.19 |
| CPU 0 | 36.97 | 9.47 | 71.65 | 148.41 | 11.14 |
| CPU 0 | 33.30 | 8.48 | 72.58 | 141.03 | 9.89 |
| normal | 90.86 | 23.47 | 157.57 | 222.24 | 18.25 |

The guest's inter-CPU handoffs are expensive in this environment.
No specific Windows, Hyper-V or KVM contribution can be inferred
from these paired tests. Retain normal placement for independent
work. Larger groups per wake-up remain important, particularly
for Honoka where every completed tile can require a round trip.

### Clipping Honoka's Vulkan dispatch bounds

A 192×400 translucent window within 1920×480 damage took 13
dispatches in the host scheduler fixture. Three disjoint 640×100
windows took seven. The previous upper bound reserved the complete
damage width and all visible layers for every dispatch even though
only the actual image clip is transmitted. Limit each band by the
available rows of the clipped image, exclude empty rows before the
clip and reserve common capacity only for consecutive coincident
clips. Retain the final capacity and decoration checks at submit.

The two new host assertions failed before the change with the counts
above. They passed with two and three dispatches respectively and
identical per-pixel results. Four coincident layers remained fused
across a short final band. All 14 host Vulkan tests passed.

The baseline release with CPU Lavapipe and ordinary Alpha placement
passed the 43,008-pixel capture on one and four KVM CPUs. During
the shell workload (104 frames each), composition averaged 1.363
and 3.422 ms, transfer averaged 0.401 and 0.567 ms. The broader
interval between Vulkan counter samples covered 203 / 206 tiles and
3,409,056 / 3,606,992 pixels. QEMU CPU over the typed workload was
320 and 1000 ms.

After clipping, the first desktop tile grew from 19,936 to 65,504
pixels. At four vCPUs the initial counter dropped from 49 submissions
for 598,080 pixels to 43 for 606,624. Both vCPU counts still passed
the full five-window capture and fused update. All 849 active tests
in 21 host suites passed. Nine opt-in tests were skipped.

| vCPUs | bounds | frames | composition mean ms | transfer mean ms | QEMU CPU ms |
| ---: | --- | ---: | ---: | ---: | ---: |
| 1 | damage | 104 | 1.363 | 0.401 | 320 |
| 1 | clipped | 103 | 1.180 | 0.348 | 280 |
| 4 | damage | 104 | 3.422 | 0.567 | 1000 |
| 4 | clipped | 103 | 4.003 | 0.590 | 1110 |
| 4 | clipped repeat | 104 | 4.150 | 0.626 | 1140 |
| 4 | damage repeat | 104 | 4.248 | 0.633 | 1200 |

Order 1 old, 4 old, 4 new, 1 new, 4 new, 4 old. Four-vCPU ordering
reversed on the second comparison. Typing covered 206, 206, 206
and 204 tiles respectively on four vCPUs. No consistent typing
speedup was demonstrated. Keep the reduced dispatch count for wide
damage and isolated windows. Small clips already fit in one tile.

### Native device identity and feature negotiation

The first native capability exchange combined physical properties,
identity, driver, timeline features, external FD properties and
memory types in one ordered submission. At four vCPUs both the
Honoka worker and the application reported CPU type 4, vendor
0x10005, driver 13, revision 0x6800008 and API 0x40414f. Both UUID
pairs matched. Initial flags 0xd out of 0xf included bidirectional
opaque FD buffer support, timeline semaphores and host-visible memory.
The separate opaque FD semaphore check was negative. No image
modifier query was sent in this run. The 64-frame validation checked
4,177,920 pixels in 277.24 ms, 35 blends took 198.19 ms. This was
software rendering with the normal SMP scheduler.

Extending ATTACH with an optional 128-byte capset mask passed 850
tests across 21 suites, including legacy, partial, unversioned and
valid masks. Nine opt-in cases were excluded. The release host decoder
test exposed an aliasing dependency when built with Clang -O2 without
-fno-strict-aliasing. Copy the common Vulkan header into a local
VkBaseOutStructure. All truncated replies and malformed count-only
array headers were rejected and the intact reply decoded correctly.

After rebuilding, both KVM boots with virtio display and storage
reported queried 0x1f and features 0x1d independently for both
renderers. BGRA8 UNORM had a nonempty modifier list. This says
nothing about importing a particular image into a display engine.
Both boots checked the displayed triangle, four presentation receipts,
4,177,920 readback pixels and a 65,536-byte coherent transfer.
The following are single samples with normal guest scheduling.

| vCPUs | 64 queries ms | batches of four ms | 35 blends ms | 64 frames ms | Honoka composition mean ms | transfer mean ms |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 25.75 | 7.07 | 67.46 | 129.42 | 1.254 | 0.366 |
| 4 | 46.88 | 11.58 | 145.86 | 204.80 | 3.176 | 0.550 |

Composition samples cover 104 shell frames per boot. QEMU process
CPU time during the application was 720 and 1,830 ms. The stricter
test checks driver identity separately from presentation. No
physical GPU was in either run.

The native WebGPU worker continues to attach without requesting
a Venus mask. The two KVM regression runs with a concurrent Vulkan
compositor validated all 4,177,920 pixels, one image receipt and
the displayed triangle in each boot. The CPU worker took 122.50 ms
at one vCPU and 277.91 ms at four for 64 frames.

### Resident Mesa buffer preparation

Measured the previous host integration in release mode with the same
seven ANV and HasVK configurations. Timed preparation begins before
handle lookup and ends before fence setup. It includes allocations,
zeroing and pread of every buffer from the ICD's backing file. For
the second (draw and compute) submission, HasVK copied 2,711,552
bytes and took 1.919 / 2.139 ms. ANV copied 4,681,728 bytes and took
3.070 to 3.299 ms, median 3.123 ms. Only 13 of 662 and 11 of 1,143
pages contained any nonzero byte. These are host model results with
instrumented cache calls. The observer rejects execution.

Using the same memfd pages from creation through submission with a
distinct CPU alias removed staging from the observation path. Every
byte still matched via an independent read in the engine observer.
Setup for the second submission fell to 1.36 to 2.51 us with model
cache calls. Allocation, mapping and zeroing now occur at GEM create
and are excluded from this number. The test had to pin detached
storage on handle reuse during device probing.

With real host CLFLUSH and MFENCE, timing submit minus the observer's
comparison includes both binding and unbinding the PPGTT and
publishing and invalidating every persistently mapped range. Treating
all allocations as CPU mapped, three sweeps gave median 246.62 us
for six HasVK samples and 429.05 us for fifteen ANV samples. The
observer still deliberately rejects execution.

The integration now observes GEM_MMAP and GEM_MMAP_OFFSET before
creating a persistent CPU mapping. HasVK maps 2,441,216 of 2,711,552
submitted bytes, ANV 4,411,392 of 4,681,728. No pread occurs in
submit preparation. Independent observer readback is still required.
The corresponding medians were 254.06 and 392.97 us. The mapped byte
count drops by 270,336 in both cases. Timing distributions overlap.

The Intel VM allows one resident trusted driver alias per BO and
prevents ordinary safe slice accesses while that alias exists. Only
its own VM may resolve the CPU address. Closing the handle cannot
redirect a live mapping. The RCS write probe uses this mapping for
all seven readbacks. The pre-submit flush covers all possible CPU
writes. Invalidate on confirmed retirement before returning to the
ICD. Device loss blocks further address resolution. Acquired pointers
belong exclusively to the trusted producer and must be discarded on
loss. No mapping or Intel command address crosses an application IPC.

The release MSI probe image booted with one and four vCPUs. Both
Linux Vulkan X11 runs verified the cursor, triangle and registered
Honoka image stream on VirtIO. The host suite passed 852 tests with
nine opt-in cases omitted. Three additional Mesa tests passed with
the live observer requiring the original CPU allocation address for
each translated page. The memory file stands in for DMA only in the
host test. An Intel device, resident ICD in the OS and hardware
rendering remain unverified.

### Same-sender placement on a normal boot

One nanami-info process now starts peers sequentially, reaps each
one and closes its session before launching the next. Neither guest
scheduling nor the VM worker policy changes. The harness correlates
both PIDs with Alpha spawn records. Each cell below is a median of
64-round-trip means for one word, in microseconds. At four vCPUs each
sender reached three same-CPU and six different-CPU peers per launch.
All guests used the same release image, with virtio storage and
display, on the WSL2 host. Host CPU mask 1,3,5,7,9,11 throughout.

| backend | vCPUs | sender CPU | same CPU | different CPUs |
| --- | ---: | --- | ---: | ---: |
| KVM | 1 | 0 | 2.000 | unavailable |
| KVM | 4 | 2 | 1.947 | 87.212 |
| TCG | 4 | 2 | 32.459 | 184.187 |
| KVM second boot | 4 | 2,3,1 | 1.876 to 1.921 | 71.661 to 73.980 |
| KVM pinned 1,3,5,7 | 4 | 2,3,1 | 1.856 to 1.870 | 64.256 to 67.354 |

The first four-vCPU KVM sender measured 3.221 and 86.662 us for 64
words. Changing the payload size cannot explain the one-word penalty.
TCG with the same guest and QEMU's max CPU model shows a penalty even
without KVM. It is not a native Linux KVM control. KVM used the host
CPU model. Neither test isolates the contribution of Hyper-V or WSL2.
A paired Linux KVM measurement outside Hyper-V is still needed.

The upper bound of 64 peers completed on KVM at four vCPUs, with
21 local and 43 remote samples (2.006 / 100.191 us). The guest
prints a single mean to stay within the shell output buffer and
reports each sample on serial. The default single-peer interface
also passed on fresh one- and four-vCPU KVM boots.

### Direct coherent pages for Honoka composition

In mailbox version 3 the 4 KiB control page is separate from the
512 KiB Vulkan staging allocation. The trusted launcher shares 128
Alpha mappings with Honoka once. The Linux driver never gets the
control directory, a display address or a client window. Snapshot
the directory only at registration and split strided transfers at
nonadjacent page boundaries. For N pixels and L source layers this
removes (L + 2) × 4 × N bytes of per-tile copying from the worker.
The 24-byte dispatch header is still updated by the worker. This
is not direct scanout. Honoka still packs and restores clipped spans.

All 854 active host cases passed including reverse page order and a
late result after a CPU redraw. Both the 1 and 4 vCPU boots checked
43,008 pixels, with a four-layer update and CPU Vulkan driver ID 13.
The 104-frame shell samples took 1.186 / 3.469 ms mean composition
and 0.342 / 0.559 ms mean transfer. Registered Linux KMS presentation
passed the stock X11 Vulkan triangle and cursor at four vCPUs and
Vulkan DRI3 at one. The latter's renderer child received signal 9
during shutdown. The launcher's exit code was zero. Added a separate
exit check during page registration and verified reclamation with
the seventeenth Honoka Vulkan host test.

With NANAMI_HONOKA_VULKAN_PROFILE=1 both layer tests still passed.
The additional sampling raised the 1 / 4 vCPU composition means
to 1.896 / 3.730 ms. In group 128 the new header step measured
55 / 36 us and the final pair of clock reads enclosing no readback
measured 56 / 36 us. Compare complete submissions in one session
without inner timestamps. Inspection of virglrenderer 1.2.0 found
the explicit SIGKILL in proxy_server_destroy before waitid and
render_worker_destroy for a live process worker. The DRI3 and X11
child signal records at shutdown match that upstream behavior.

Four fresh boots of the same release without inner timestamps ran
16 copied and 16 mapped four-layer submissions in ABBA order per
boot. All 419,392 output pixels per boot and all input planes matched.
The elapsed times below include submission and completion and exclude
fixture setup and comparison. They measure the worker, not the desktop.

| KVM vCPUs in boot order | copied, ms | mapped, ms |
| ---: | ---: | ---: |
| 4 | 43.314 | 42.165 |
| 1 | 19.668 | 18.994 |
| 1 | 18.277 | 17.807 |
| 4 | 46.837 | 45.911 |

The savings were small compared with the difference between CPU
counts. All four boots also passed 64 native frames and 104 desktop
samples with CPU Lavapipe. The final host run passed 855 tests in
21 suites with nine opt-in cases skipped. The harness now checks
the page count against the byte count and catches service startup
failure while waiting for the first tile. Rechecked 128 pages and
524,288 bytes against all four serial logs.
