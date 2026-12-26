# GPU acceleration implementation log

Work starts at v0.11.2 (`dc9183df`) on `feature/gpu-acceleration`.
[Requirements and phase checklist](gpu-acceleration-draft.md) apply throughout.
[GPU v1](gpu.md) and [Alter Linux KMS](../tests/alter-linux/drm.md) describe
the compatibility surface. Track test results by execution environment.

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
