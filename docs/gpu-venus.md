# Mesa Venus builds for Nanami

The [Debian disk](../thirdparty/debian/README.md#build-a-disk) builds the
guest ICD and both native components automatically. Use the steps below
to develop individual components or set up the external QEMU renderer.

For normal Linux clients, Alter exposes the VirtGPU DRM render node when
the graphics session has access to a Venus-capable service. Mesa uses
the standard Linux DRM transport. The application opens renderD128
without taking DRM master. See [DRM discovery](../tests/alter-linux/drm.md#virtgpu-discovery).

## Distribution Mesa with VirtIO Venus

Use a Venus-capable QEMU build and a host Vulkan driver. On Linux the
following command builds the private **host** render server. It leaves
the guest's packaged Vulkan implementation and the host installation
unchanged. The script accepts the pinned 1.2.0 and 1.3.0 source archives.
It needs Meson, Ninja, libepoxy, libdrm, Vulkan and Linux development
headers. Use a fresh build directory.

```sh
bash tests/graphics/virglrenderer/build.sh virglrenderer_1.3.0.orig.tar.bz2 out/renderer --qemu
export RENDER_SERVER_EXEC_PATH="$PWD/out/renderer/build/server/virgl_render_server"
export LD_LIBRARY_PATH="$PWD/out/renderer/build/src${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
```

Keep this environment local to the QEMU tests. The `--qemu` option
needs EGL and GBM development files. Use a dynamically linked QEMU
and check which libvirglrenderer the process actually loads. QEMU
publishes the protocol mask through that library, whereas the render
server enumerates device extensions. The two must agree. A 1.1.0
library paired with a 1.2.0 server lost the feature structure for
`VK_EXT_attachment_feedback_loop_dynamic_state` on the wire.
Omit `--qemu` and the library path when building only the renderer
for an existing matching library.

The optional `--coherent-dmabuf` configuration targets software
scanout on a unified-memory host GPU. It restricts memory type
choices for explicit DMA-BUF resources to compatible device-local,
host-visible coherent types when present. This cannot turn device-only
allocations into a CPU mapping. This option preserves the host format
features. Preinitialized linear images that need export remain a
limitation. [Vulkan forbids that combination](https://docs.vulkan.org/refpages/latest/refpages/source/VkImageCreateInfo.html).

The server may export host-visible memory for a resource blob even
when the guest requests an
ordinary buffer. The [server patch](../tests/graphics/virglrenderer/virglrenderer-1.2.0-blob-buffers.patch)
uses the same handle selection as the allocator and checks the actual
buffer usage before declaring that type at creation and at the
maintenance4 requirements query. Explicit external handle requests
remain intact. This concerns the host Vulkan allocation only. No new
DRM ioctl or guest sharing permission is involved. Similarly, the
[image patch](../tests/graphics/virglrenderer/virglrenderer-1.2.0-blob-images.patch) checks the host
format and size bounds before adding a handle to a linear image with
an undefined initial layout. It skips sparse, protected, dedicated-only
and preinitialized images. Neither patch implements general external
memory interoperability for arbitrary resources.

Verify with [host synchronization validation](../tests/graphics/README.md#host-validation-with-a-venus-guest).
Collect the layer output even when the guest exits normally. A driver can
return correct pixels while violating the
[Vulkan buffer binding requirements](https://docs.vulkan.org/refpages/latest/refpages/source/VkBindBufferMemoryInfo.html).
The private Mesa build described below is still useful for supervised
storage, different external synchronization support and CPU presentation.

## Optional software worker

The [Linux worker](../nanami/servers/apps/alter/linux/workers/venus/venus-server.c)
is a separate test path. It links to libvirglrenderer,
initializes its Venus render server, reads the live Venus capset and binds
it to this session. No virtual PCI data or host render device is required.
The tested renderer is Lavapipe. No device is exposed to another graphics
session by this registration.

## Reproduce

Use the x86-64 [graphics fixture](../tests/graphics/README.md). Stage
Lavapipe, Venus and optionally Zink before the following commands. Build
with Linux UAPI headers and the matching virglrenderer development package.
The tested configuration uses Ubuntu Mesa 26.0.8 and virglrenderer 1.2.0.

```sh
sh nanami/servers/apps/alter/linux/workers/venus/build.sh out/graphics
bash tests/graphics/stage-virtgpu.sh out/lvp-root out/graphics/venus-server
```

Rebuild the image with the populated root. The following checks require the
Mesa Venus device and llvmpipe on the client side. Use the same commands
with --smp 1 or --smp 4.

```sh
for check in info zink vulkan; do
  set -- --venus-drm "$check"
  if [ "$check" = vulkan ]; then set -- "$@" --vulkan-kms; fi
  python3 tests/alter-linux/qemu-smoke.py --image out/lvp.img --accel kvm \
    --gpu virtio --expect-virtio-msix --expect-display-transactions \
    --smp 4 --timeout 150 "$@"
done
```

The launch form inside a graphics-enabled Linux root is
`venus-server RENDERER_ICD VENUS_ICD APPLICATION [ARGS...]`. The worker
forks before creating any renderer threads. A pipe gates the application
until registration succeeds. A pidfd allows the worker to sleep in poll
between control messages and detect application termination. The renderer
ICD path and the application ICD path stay separate. The worker removes
VN_DEBUG from the client environment to exclude vtest.

## Protocol and limits

The private v1 control ioctls use fixed-width little-endian values. Only
the initial DRM master that owns this graphics session may register. A
client cannot send worker replies on its render description. A request
has a 48-byte header and at most 64 KiB of command bytes. Client pointers
are consumed by Alter. Its queue owns the control command snapshot. The
large Mesa command and reply rings are shared through mapped HOST3D blobs.
The low-frequency context and blob requests park until completion. Commands
are queued independently of fence signaling. A callback retires each
requested fence by a unique 64-bit token. The returned fd supports poll
and duplication. EXECBUFFER can snapshot a sync_file input FD and
binary syncobj arrays. Each request can publish both an output FD and
multiple binary syncobjs sharing one completion. A RESET input is
consumed only after validation and successful copyout. The worker sees
the usual output-fence bit. Alter resolves dependencies before delivery,
retaining context order and permitting other contexts to progress.
Alter wakes parked callers on the relevant completion. It also supports
timeline fence chains, sync_file merging and reservations on listed
coherent RAM buffers. Hardware-backed implicit synchronization is open.

Limitations include 256 queued or active operations per worker, 256 resources
per context, 64 MiB per resource, the Venus capset only and a single
worker per application tree. Teardown retains ordering of resource detach
and context destruction. Closing the worker invalidates outstanding waits
and fences. Synchronous control requests have a 30 s deadline.
The Linux session worker is not a system-wide native GPU driver service.

### Direct render service

The supervised Intel service uses the same guest VirtGPU and Venus
interfaces. Alter/Linux keeps the descriptors. An exported queue
completion has a context-local ticket until the provider reports
success or failure. WATCH notifications may coalesce. POLL consumes
both masks. A watchdog covers lost notifications. Each renderer owns
its pending requests independently of other applications.

A provider with `RING_NOTIFICATIONS` and `BLOB_EVENTS` can lend a
mappable blob while Alter/Linux serves other tasks. Both the VirtIO
and Intel providers use the following protocol on `OPEN_QUEUED`
contexts.

1. Alter reserves space for the reply and sends `QUEUE_BLOB` for a
   mapping of at least 256 KiB. The provider drains earlier ring
   notifications, checks the request and registers a listener. A zero
   reply indicates no listener and allows a synchronous `BLOB`. A
   single event bit reserves the control directory for this request.
2. Alter signals `RING_EVENT`. The service creates the resource once
   and signals the listener. The request stays charged to the queue
   until collection. Other operations needing the port wait in order.
3. An event can coincide with a fence or an earlier allocation.
   Alter always calls `TAKE_BLOB` to get the resource ID and checked
   directory. A failed kick or the 128 ms watchdog also leads to
   `TAKE_BLOB`, which can finish the original request synchronously.
   A transport error cannot trigger a second allocation.
4. Alter installs the mapping only for the original renderer and
   pending ioctl. A late grant after cancellation is released. Closing
   the context retires any uncollected loan in the provider.

For both synchronous and queued requests, Alter keeps the checked
directory of page addresses for the lifetime of the render lease.
This also applies to linear transfer buffers. Each address belongs
to an individual page. Adjacent entries can refer to disjoint
mappings. A device-only lease has an empty directory. A mapping
outside the directory fails with `EFAULT`, and only the provider
can retire these pages.

See the [provider tests](../tests/native-performance/gpu/render.rs)
and [Linux ioctl tests](../tests/native-performance/linux-virtgpu.rs).

The optional private Mesa builds for Linux and FreeBSD share a
[feedback barrier patch](../nanami/servers/apps/alter/shared/mesa/mesa-26.0.3-feedback.patch). Two timeline
updates on the same Vulkan queue can overwrite the same eight-byte
slot. The buffer barrier names both source memory writes and the
destination transfer write without serializing other queues.

The guest ICD built by `build-mesa.sh` uses private CPU storage for
supervised command buffers that fit the primary ring's direct limit.
Mesa already copies those bytes into the ring at submission. A reset
can reuse the local allocation. On overflow the encoder moves the
prefix into shared storage once and stays pooled for subsequent
recordings. Indirect descriptors refer exclusively to renderer
resources. Other transports keep their original storage policy. See
[command recording tests](gpu-linux-kvm.md#recording-and-resetting-command-buffers).

After the last submitting description closes, a provider advertising
DRAIN_UNPOSTED can receive DRAIN in place of the next POLL. This stops
new submissions and permits a failed completion for a queue dependency
which has never reached hardware. Mappings and shared page grants have
their own lifetime through UNREF and CLOSE. A provider without this
capability continues normal polling. See the [client exit
test](gpu-linux-kvm.md#client-exit-behind-a-cpu-dependency).

## Worker protocol negotiation

REGISTER tries v7, v6, v5, v2 and v1 in order on EINVAL. Versions 3 and 4
belong to private native launchers. Versions 5 through 7 advertise PRIME import
on the render node. IMPORT (7) transfers a fresh close-on-exec DMA-BUF
descriptor in the blob field on RECEIVE. The worker passes it into
virgl_renderer_resource_import_blob, closes it on failure and attaches
a successful resource to the specified context. COMPLETE carries the
token and status. Alter retains the original window throughout the
call. The last UNREF releases the renderer reference. A late successful
reply after cancellation also receives UNREF.

Versions 2, 5, 6 and 7 use the same submission protocol. A v1 worker sends
COMPLETE for every SUBMIT. In v2 the single serial consumer acknowledges a
successful **unfenced** submission with its next RECEIVE, even if the queue
has become empty. The server retains one token to report an immediate
dispatch error. On failure the worker must send COMPLETE with that token
before requesting another job. OPEN, BLOB and all fence requests retain
their explicit completions, possibly out of order. Neither version treats
command acceptance as evidence that the GPU has finished rendering.

## Linear transfers

Versions 6 and 7 also handle non-blob RESOURCE_CREATE (8), TRANSFER_TO_HOST
(9) and TRANSFER_FROM_HOST (10) on an initialized Venus context.
Create accepts linear byte buffers and single-layer R8 or four-channel
BGRA/BGRX/RGBA/RGBX UNORM 2D resources. A guest mapping and the attached
host DMA-BUF have independent, shrink-sealed backing. The renderer
owns both mappings until UNREF. These are CPU transfers. Ordinary
Venus blob commands keep using their shared mappings.

For creation the blob field carries width and height, low word first.
The bytes field gives the page-rounded size. Flags carry bytes per
pixel and ring carries the pitch. COMPLETE exports the guest memfd.
For a transfer the two packed pairs are guest and host byte offsets
in blob, bytes per row and row count in bytes. Ring carries the pitch.
The worker checks both spans before copying. The supervisor publishes
one DMA reservation fence per transfer and dispatches after the
previous readers and writers have completed. No pixel data passes
through the ioctl control queue. The associated WAIT snapshots the
current reservation on entry. It parks on fence notifications or
reports EBUSY for a pending NOWAIT or an expired 15-second wait.

In v7 TRANSFER_NEXT (`_IOWR('N',0x73,struct request)`) accepts a
successful active TO_HOST or FROM_HOST token from the session worker.
It completes that transfer and returns one with the next 48-byte
header if the next ready transfer has a waiting consumer. Waiting
for a buffer or a blocking KMS commit increments a count on the
individual fences in the pinned snapshot. Resuming or cancelling the
wait removes that interest. A producer that is still submitting work
keeps the ordinary poll boundary. Zero tells the worker to poll again.
The same ordering and fence checks apply as for RECEIVE.
The worker checks the exit pipe after at most one queue capacity of
consecutive transfers. Errors still use COMPLETE. An invalid token
or a token belonging to a different kind of job cannot release work.
If copying the successor header to the worker faults, the completed
token is consumed and the successor remains queued.

Use `--venus-drm sync --venus-profile` to report the negotiated ABI,
transfer counts and bytes, number chained, and mean nanoseconds per
transfer for receive, copy and completion. Combined receive work is
included in the completion column. Exclude these clock calls from
ordinary throughput measurements by omitting `--venus-profile`.

## CPU renderer WSI build

The packaged client needs renderer-side SYNC_FD semaphore import to offer
VK_KHR_swapchain. With DMA_BUF_IOCTL_EXPORT_SYNC_FILE and SYNC_IOC_FILE_INFO
available on Alter/Linux, Mesa 26.0.8 supports this path with Lavapipe.
Use --venus-drm --vulkan-swapchain for the stock headless test.
For --venus-drm --vulkan-x11 stage the [DRI3 modesetting module](../tests/graphics/README.md#dri3-and-present).
The packaged ICD uses Xorg shared idle fences to reuse swapchain images.
Keep the separate CPU build for systems without renderer SYNC_FD support
and for software image comparisons. Build a second Venus
ICD from Ubuntu's Mesa 26.0.3 upstream archive, with Meson, Ninja, a C/C++
toolchain, the Mesa Python code-generation dependencies and X11, XCB, DRM,
compression and XML development files. Use an empty build location.

```sh
bash nanami/servers/apps/alter/shared/mesa/build-mesa.sh mesa_26.0.3.orig.tar.xz out/venus-wsi
bash tests/graphics/stage-cpu-wsi.sh out/lvp-root out/venus-wsi/build
```

Both the Linux and FreeBSD builds apply
`mesa-26.0.3-blob-buffers.patch`. The supervised renderer may export
host-visible allocations as blobs even for buffers private to one
client. The ICD queries the renderer's external memory properties once
per physical device. It declares the corresponding handle type for
buffer creation and maintenance4 memory requirements, including ordinary
buffers, to satisfy VUID-VkBindBufferMemoryInfo-memory-02726. This does
not grant the guest permission to share those buffers via PRIME.

For nested Weston add the Wayland development headers, wayland-scanner
and wayland-protocols and set `NANAMI_VENUS_PLATFORMS=x11,wayland` on
the build-mesa.sh invocation above. X11 remains the default. With
`--venus-cpu-wsi` the launcher explicitly selects Mesa software WSI.
This lets X11 present without DRI3 and Wayland use wl_shm with
Weston's Pixman renderer even if the Vulkan renderer supports SYNC_FD.
The packaged ICD tests use the GL renderer and leave WSI selection
to Mesa. Build the Wayland probe itself with `NANAMI_VK_WAYLAND=1`
when calling [build.sh](../tests/graphics/build.sh).

Rebuild the guest image. The private manifest lives outside the default
ICD search directory and is used only by the selected client.

```sh
python3 tests/alter-linux/qemu-smoke.py --image out/lvp.img --accel kvm \
  --smp 4 --gpu virtio --venus-drm --venus-cpu-wsi --vulkan-swapchain
```

The browser disk adds [X11 Present support](../nanami/servers/apps/alter/shared/mesa/mesa-26.0.3-x11-present.patch)
for coherent CPU blit buffers on local DRI3 connections. The ICD
creates a pixmap, damage region and shared idle fence for each image
before starting the queue threads. If any import fails, it releases
the partial set and keeps the upload path for the entire swapchain.
The X11 thread waits for the Vulkan transfer fence before presenting
a pixmap. The X server signals when the pixmap can be reused. With
the [private modesetting module](../tests/graphics/README.md#dri3-and-present)
a full-screen presentation can skip the copy into Xorg's screen
buffer. Set `NANAMI_X11_DRI3=false` to compare the upload path.

The patch keeps the existing imported-semaphore path where available.
On CPU devices without import, software WSI waits for rendering before
presenting. After the guest consumes the temporary acquisition payload,
a signal-only submit on the receiving queue signals the real binary
semaphore. This preserves the original wait array, its index mapping and
associated submission metadata. External synchronization extensions stay
disabled when unsupported. The headless platform selects software images
for software WSI. This build targets Linux x86-64 and is not a native
Nanami Vulkan library. It is separate from the renderer ICD.

With supervised blobs, the Linux ICD yields once when waiting for the
Venus ring to consume commands. It does the same for fence and semaphore
waits with an infinite timeout. If the condition still holds, it sleeps
for 800 µs between the next 30 checks. This gives the renderer time to
run and reduces the number of `sched_yield` calls through Alter. Longer
waits resume Mesa's normal backoff and watchdog. The ICD still checks
the ring sequence or Vulkan result before returning success. Finite
fence and semaphore waits keep their original timeout checks.

The signal-only submit and its dependent work use the same ordered
Venus ring. Check successful ring publication before sending the wait.
`VN_PERF=no_async_queue_submit` retains the synchronous submission path
for diagnostics. Pass `--venus-inline-present` alongside
`--venus-cpu-wsi --vulkan-swapchain` to separately measure the effect
of `VN_PERF=no_async_present`. Acquire latency includes previous present
work when the driver uses the asynchronous presentation thread.

## Native Nanami transport

The optional x86-64 client uses the generated Mesa 26.0.3 Venus
protocol (git-307d2d0b). Use the source tree extracted by build-mesa.sh
and install clang, binutils, glslangValidator and Vulkan headers. The archive is
freestanding. The generated code stays in the build directory.

```sh
bash nanami/servers/libs/nanami-venus/native/build.sh out/venus-wsi/source out/venus-native
export NANAMI_VENUS_NATIVE="$PWD/out/venus-native"
```

Stage the current worker and alter-virtgpu.sh as above. Rebuild the OS
and the disk image with the variable set. Omit the variable to retain
the ordinary build without any Mesa header dependency.

The native launcher runs the encoder and decoder. It invokes the
worker as `venus-server RENDERER_ICD --native` through the existing
graphics-enabled Linux session. The worker uses REGISTER ABI 3, appending
one little-endian file descriptor to the capset. This is a dedicated
context. Linux render-node opens cannot join it. Only the authenticated
launch owner can attach, once, to the shrink-sealed 8192-byte resource.
The two 4096-byte pages carry a single-producer command ring and replies.
The ring uses separate cache lines for head, tail and status. The payload
starts at byte 192 and wraps at 2048 payload bytes.

The client uses the launch mapping for a short copy of each setup,
wait or teardown command. The supervisor enforces one outstanding
submission per context. The CPU-timeline completion wakes the private
notification port. The client checks the token, ring head and fatal bit
before decoding a private reply snapshot. The same notification covers
worker registration and exit. A 30-second deadline bounds the probe.
The optional ATTACH payload requests the 32-word vk_extension_mask1
from the worker's registered Venus capset. The launcher snapshots
these words before its first control command. Legacy launchers request
zero bytes. A short or unversioned mask permits only core queries.
Each stream selects its own extensions. There is no mutable process
or driver-wide extension mask.

Inside the application callback, nn_venus_device_info returns an
immutable session-owned description. Copy it before returning. The
Rust mirror nanami_venus::device::DeviceInfo has the same 64-byte ABI.
Both UUIDs use Vulkan byte order. One round trip retrieves properties,
memory types and the capability data below. A set bit in queried
means the renderer was asked. Only features records a positive answer.
DeviceInfo::supports returns None for an empty or unqueried mask.

| Bit | Query |
| ---: | --- |
| 0 | Opaque FD buffer import and export with STORAGE_BUFFER, TRANSFER_DST and INDIRECT_BUFFER |
| 1 | Opaque FD binary semaphore import and export |
| 2 | Timeline semaphore feature |
| 3 | At least one host-visible memory type |
| 4 | Nonempty BGRA8 UNORM DRM modifier list when protocol extension 159 is present |

The staging allocation can be exposed as a host-visible blob. For
protocol extension 126 the same exchange also asks about DMA-BUFs
with the exact buffer usage above. The native client declares the
compatible external handles on the buffer before querying its memory
requirements, including when the renderer adds the export at allocation
time. A dedicated-only allocation must match the buffer requirement
exactly and still cover complete mapping pages. The FD capability bit
remains specific to opaque FDs. The guest never receives a host FD.

These results describe the ICD behind the worker. Transport permissions,
a particular compatible memory type, explicit synchronization and
scanout require separate checks. The full native build also runs
tests/graphics/native-device.c with HOST_CC (default clang) to check
wire data in the release configuration.

The native worker uses NATIVE_RECEIVE for a blocking dequeue. It
accepts one queued command immediately or sleeps until the supervisor
supplies the header and payload. The parked call retains the identity
of the broker even if a thread closes and replaces the file descriptor.
The original RECEIVE and poll path remains available to earlier workers.
For persistent sessions the Venus worker checks NATIVE_ALIVE on a
30 second receive timeout. Alter checks the attached launcher PID recorded at
registration. The caller cannot supply a different PID. An unattached,
closed or orphaned session still terminates. No periodic traffic is
required on an active command stream.
A context fence orders Venus command processing. Rendering requires
additional Vulkan synchronization.

An EXPORT request contains the Venus handle ID of one allocated
VkDeviceMemory and a page-aligned byte count. The worker exports that
allocation as a mappable host resource in the same context. The
supervisor applies the Linux blob access checks, rejects aliasing the
command resource, shares each page and release-publishes the page
vector with the completion token. A partial grant is rolled back using
a private list of granted addresses. The caller must not assume that
adjacent pages are contiguous in its address space. Host access in
this probe requires a coherent type, transfer-to-host barrier and
successful vkWaitForFences. The native client holds one mapped
allocation at a time, up to 256 pages. The worker keeps the exported
resources until context teardown.

### Native surface subset

The experimental [surface header](../nanami/servers/libs/nanami-venus/native/nanami_surface.h) uses a
process-local structure type for VK_NNM_nanami_surface. The private
platform supports one externally synchronized stream, one existing
graphics and compute family, a fixed BGRA8 window, two or three images,
and synchronous FIFO submission to Honoka. Device resources use ordinary
Venus VkImages and VkDeviceMemory. The internal presentation layout is
GENERAL. The client waits for the transfer before making an image
available. Native window lifetime belongs to the application.

This is a partial Vulkan client with a bounded command stream. It does
not support a general loader, arbitrary pNext chains, resize, replacement
of a live swapchain, concurrent use of the same stream, or a wait for a
future display refresh. Use independent streams for independent work.

### Using the native libraries

Build the driver alone with the following command. Both builds use
glslangValidator for the compositor shader. Only the optional smoke
archive needs the graphics tests.

```sh
bash nanami/servers/libs/nanami-venus/native/build.sh out/venus-wsi/source out/venus-native --library-only
```

Link libnanami_venus.a with the Rust nanami-venus transport. The native
process must own the launch control mapping and dedicated worker.
Reserve slots 27 and 31. Call nanami_venus::with_worker with a timer
port, timeout in milliseconds and a synchronous callback. Forward its
opaque pointer and resource ID to [nn_venus_run](../nanami/servers/libs/nanami-venus/native/nanami_venus.h)
with the desired staging size, application callback and local data.
Use all handles during this callback only. Quiesce queue work and destroy
application objects before returning. The application owns the optional
window returned by the transport and reaps the launched worker.

The full build also emits libnanami_venus_smoke.a. The optional Alter
probe calls the same driver entry point and supplies tests from
[the native workload](../tests/graphics/native-client.c). Its
protocol-level assertions use the internal header for instrumentation.

[The presentation example](../tests/graphics/native-present.c) uses
the public API. The client supports up to eight primary command buffers
from the supplied pool and 16 binary semaphores per session. Independent
recordings each accumulate 1 KiB of commands and flush on demand.
An individual encoded command must fit that buffer. Pipeline barriers
accept up to eight image barriers and translate the presentation layout
to GENERAL for the offscreen renderer. Use the presentation layout only
with swapchain images. This subset includes clear, image copy and
pipeline barrier commands. It cannot load arbitrary Vulkan programs.

## Optional Linux ring notification comparison

Build the patched Mesa client as above. To reproduce the private render
server also install the build dependencies for virglrenderer 1.2.0
or 1.3.0, including libepoxy, Linux futex and Vulkan headers, Meson
and Ninja. Use the matching upstream tarball from Ubuntu's source
package. The script verifies the SHA-256 before extraction. Set
`JOBS` to limit parallel compilation.

```sh
bash tests/graphics/virglrenderer/build.sh virglrenderer_1.2.0.orig.tar.bz2 out/renderer
bash tests/graphics/stage-cpu-wsi.sh out/lvp-root out/venus-wsi/build out/renderer/build
```

Substitute `virglrenderer_1.3.0.orig.tar.bz2` in the first command for
1.3. Both versions need the pending fence fix below. The two shared
patches retain their original filenames. Only 1.2 needs the glibc
patch. To run a QEMU host server use the executable under
`out/renderer/build/server` on the host. The optional [fixed mapping
path](gpu-linux-kvm.md#fixed-address-host-memory-experiment)
also requires QEMU to be built with a libvirglrenderer exposing
`virgl_renderer_resource_map_fixed`. Changing the server alone cannot
add that capability to a QEMU binary.

After rebuilding the image compare `--venus-drm multi --venus-profile`
with `--venus-notify protocol` and `--venus-notify futex` in separate
boots. Both select the staged private client and server. Use
`--venus-notify client` or `--venus-notify server` to test mixed versions
with one unmodified distribution endpoint. Without these flags the
ordinary system client and server stay selected.

With NANAMI_VENUS_FUTEX=1 the renderer sleeps on its shared status word
after publishing IDLE and rechecking the tail. Notification through
the ordinary transport or shutdown clears IDLE before a futex wake,
covering the race with entering the wait. After publishing commands the
client issues a shared wake on that word. Only an actual wake of one
thread can suppress the normal notification. The renderer rechecks
the tail on return. No additional ring fields or GPU ioctls are required.
The counters describe idle notifications, separate from Vulkan fences.

### Exporting pending Vulkan fences

The pinned render server build also patches SYNC_FD fence reset.
Use it with a stock Venus client and ordinary protocol notifications
via `--venus-notify server-protocol`. For a deployed tree, select its
absolute path with RENDER_SERVER_EXEC_PATH before starting venus-server.
Keep the distribution server available for comparisons.

A guest receives a separate completion token from the VirtGPU queue.
The old renderer reset the host fence by exporting it and closing the
result. With Lavapipe, export can block until a command waiting on a
timeline semaphore is submitted. A host signal later in the same Venus
ring cannot run while the renderer waits. The patched renderer records
the submitting queue for each successfully submitted fence, including
QueueSubmit2 and QueueBindSparse. For pending resets it swaps in a
fresh unsignaled payload and retires the old one through the queue's
existing wait thread. The old payload returns to the device pool after
completion without generating a second guest callback. Already completed
exports keep the original path. The change adds no client wire fields,
threads or global lock.

### Packed RGB composition

Inside a device callback, call `nn_venus_with_compositor` for a sequence
of damage rectangles. It records the indirect compute dispatch once.
Each `nn_venus_blend` takes two bounded, strided planes starting at the
clipped top left. The caller owns both spans and must reserve exclusive
access to the session's coherent staging buffer. Allow 24 header bytes
and 8 bytes per pixel in that buffer. Split larger areas before calling.
A single queue submission orders the host writes, indirect arguments,
compute shader writes and subsequent host read. Wait for its fence
before copying the result into the destination. The smoke test checks
32 dispatches against a separate integer reference, with 8 opacities,
odd widths, row padding, page crossings and invalid spans. Three more
dispatches exercise 2, 3 and 4 layers in order. The multi-layer payload
contains the destination followed by one equally sized plane per layer.

The private Honoka compositor uses version 3 of the composition mailbox.
The native launcher first obtains a control page from Honoka. It shares
the 128 coherent pages returned by nn_venus_compositor_page through
Alpha and publishes only the resulting peer aliases in that control
page. A second request from the same launched PID commits the list.
Honoka takes a private snapshot, rejects invalid or duplicate mappings
and returns incomplete grants. The native child is trusted to relay
Alpha's returned addresses. The Linux renderer cannot access that
directory, the window mappings or the display canvas.

Honoka packs the clipped spans directly into the shared allocation,
starting after the 24-byte dispatch header. nn_venus_blend_mapped
updates that header and submits the same pre-recorded commands. Each
tile has exactly one producer at a time. The completion notification
follows the fence. Only then can Honoka read the output or reuse the
buffer. A late result is drained without overwriting the CPU redraw.
There is still a copy between the display canvas and these planes.
