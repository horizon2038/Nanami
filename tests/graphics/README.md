# Offscreen graphics reference

The fixture exercises Vulkan 1.2 driver discovery, graphics and compute
pipelines, host-visible coherent memory and fence completion. It clears a
256×256 image red, draws a green triangle, copies the image to a storage buffer
and XORs each pixel with its index in a compute shader. The host checks every
pixel except the diagonal edge, including both colors. Clearing the mapping
before each submission prevents a skipped frame from passing on stale data.

Build with a C11 compiler, Linux DRM, GBM, Vulkan and XCB development
files (including DRI3, Present and Sync), libxshmfence, the Vulkan
loader and glslangValidator.
The shaders are compiled during the build and embedded as SPIR-V. For the Linux
software comparison, install Mesa Lavapipe, the Mesa virtio ICD and
virgl_test_server with Venus. The ICD names can vary by distribution.

```sh
sh tests/graphics/build.sh out/graphics
sh tests/graphics/linux-reference.sh out/graphics/vk-check \
  /usr/share/vulkan/icd.d/lvp_icd.json /usr/share/vulkan/icd.d/virtio_icd.json
```

Run once in each CPU configuration. Set LP_NUM_THREADS to the number of
available vCPUs to reproduce the Linux VM runs. The reference machine used
an unmodified Ubuntu 7.0.0-56 generic kernel with CONFIG_UDMABUF=y, a RAM
root containing the loader, both ICDs and their shared library dependencies,
virgl_test_server, virgl_render_server, BusyBox and the test. The caller
needs access to /dev/udmabuf on this Mesa build. Without it llvmpipe only
supports DMA-BUF import and can export an opaque Vulkan FD. virglrenderer
1.2.0's vtest host blob transport accepts DMA-BUF or SHM. In this configuration
vulkaninfo can enumerate Venus even when a real draw fails on blob export.
See [Mesa Venus requirements](https://docs.mesa3d.org/drivers/venus.html).

The test also accepts `intel` and `venus-intel` to require an Intel integrated
device with the expected driver ID. The device type, vendor, driver and PCI ID
are logged. For hardware sign-off independently verify the renderer process,
the actual PCI device and driver execution. A virtual device name by itself
does not prove physical execution.

Initialization includes instance creation through device and queue acquisition.
Each process submits the same command buffer once for warmup and 64 times for
measurement, with one frame in flight. Report submit and fence wall times
separately. Pixel checks, command recording and pipeline creation are excluded.
An asynchronous submit can move most of the cost into the fence wait. These
figures do not measure pure serialization time or sustained frame throughput.

## Alter/Linux on Nanami

On an x86-64 Linux host, stage the test and trusted system libraries into
an unused directory. The staging script uses GNU cp and ldd. Match the
Lavapipe library path with the ICD manifest. The final argument optionally
adds vulkaninfo and its dependencies.

```sh
bash tests/graphics/stage-linux.sh out/lvp-root out/graphics/vk-check \
  /usr/share/vulkan/icd.d/lvp_icd.json /usr/lib/x86_64-linux-gnu/libvulkan_lvp.so \
  /usr/bin/vulkaninfo
cargo xtask build --no-linux-bins --no-freebsd-bins --linux-rootfs-dir out/lvp-root \
  --size-mib 320 --rootfs-block-size 4096 --rebuild-rootfs \
  --rootfs out/lvp-root.img --output-image out/lvp.img
python3 tests/alter-linux/qemu-smoke.py --image out/lvp.img --accel kvm --smp 1 \
  --gpu std --expect-display-transactions --diagnostics --vulkan-kms
python3 tests/alter-linux/qemu-smoke.py --image out/lvp.img --accel kvm --smp 4 \
  --gpu virtio --expect-display-transactions --diagnostics --vulkan-kms
```

For KMS, GBM and atomic presentation, rebuild the guest fixture and
the OS together. After the triangle is visible, the fixture loads a
64 × 64 ARGB cursor using CURSOR2, closes its GEM handle, times 128
legacy CURSOR moves and places it at (16, 16). The QEMU check requires
the blue and half-red halves at that exact offset and checks the rest
of the triangle for trails. The guest reports elapsed nanoseconds for
the 128 calls. This measures software cursor updates including queue
publication. It does not measure physical scanout latency.

For offscreen checks replace `--vulkan-kms` with `--program 'vk-check lvp'`.
The KMS variant additionally launches with graphics enabled, requires Nanami's
virtual DRM card, tests cross-description PRIME sharing, and checks a page flip event and the RGB output on the QEMU
display. It presents by copying on the CPU after readback. The test pauses
five seconds to allow screen capture and teardown is checked by exit status.

## Local Venus client and renderer in Alter/Linux

Add the following after stage-linux.sh and before the image build above.
Use a static x86-64 BusyBox and a matching virglrenderer installation with
virgl_test_server on PATH and /usr/libexec/virgl_render_server. The Zink
test additionally needs GLVND, EGL, Xlib and OpenGL development headers.

```sh
bash tests/graphics/stage-venus.sh out/lvp-root /path/to/static/busybox \
  /usr/share/vulkan/icd.d/virtio_icd.json /usr/lib/x86_64-linux-gnu/libvulkan_virtio.so
sh tests/graphics/build-zink.sh out/graphics
bash tests/graphics/stage-zink.sh out/lvp-root out/graphics/gl-check
```

After rebuilding with the populated root, run the guest tests.

```sh
for smp in 1 4; do
  python3 tests/alter-linux/qemu-smoke.py --image out/lvp.img --accel kvm \
    --smp "$smp" --gpu virtio --expect-virtio-msix --exit-diagnostics \
    --venus-vtest --vulkan-kms --timeout 150
done
```

Replace `--venus-vtest --vulkan-kms` with `--venus-vtest info` for
vulkaninfo, `--venus-vtest` for an offscreen Vulkan run or
`--venus-vtest zink` for the EGL pbuffer and OpenGL test.
`--exit-diagnostics` enables Alter's exit records without tracing each
syscall. Use `--diagnostics` for full serial tracing when investigating
errors. The final shell screenshot contains the renderer identification
and process timings.

The fixture starts the packaged virgl_test_server and selects Lavapipe for
the renderer. The client loads Mesa's virtio ICD with VN_DEBUG=vtest.
The two processes communicate through guest UNIX sockets and shared RAM.
An actual graphics-enabled guest is needed for /dev/udmabuf and KMS.
The vtest protocol bypasses DRM VirtGPU. Neither the presence of a QEMU
VirtIO scanout nor the Venus driver ID establishes hardware acceleration.

## DRM synchronization

Compile the Linux syncobj test before creating the root image. Use
headers with `drm_syncobj_handle.point` and the timeline import and
export flags. With a libdrm 2.4.131 source tree, for example, pass
`-I"$libdrm/include"` if the system headers are older.

```sh
cc -std=c11 -Wall -Wextra -Werror -O2 tests/graphics/syncobj.c -o out/lvp-root/bin/sync-check
```

Run `--venus-service --venus-drm blob` to measure the time to create,
map, unmap and close a mappable HOST3D blob at five sizes from 4 KiB to
8 MiB, three cycles each. The first word of every page is written and
checked between mapping and unmapping. The timed intervals exclude
these accesses. This exercises memory management without GPU work.

To measure whether the supervisor can serve another thread during
allocation, run [venus-blob-timer](venus-blob-timer.c) inside the
graphics-enabled Alter/Linux session. It needs the same DRM UAPI
headers and an accessible Venus render node.

```sh
cc -std=c11 -Wall -Wextra -Werror -O2 -pthread -static \
    tests/graphics/venus-blob-timer.c -o out/venus-blob-timer
```

The second thread sleeps for 750 µs between monotonic timestamps.
Each row gives the size in KiB, time in the allocation ioctl, number
of timestamps inside the interval, and longest gap between successive
timestamps including the two ioctl boundaries. Times are in ns.
A short call can finish before the peer wakes. The test checks every
page, unmaps it and closes its handle outside that interval. A previous
unmap can still delay the next create. Compare repeated runs on the
same CPU count. Scheduling, clock access and device activity all
affect these measurements. See [queued allocations](../../docs/gpu-venus.md#direct-render-service).

Run `--venus-service --venus-drm record --venus-cpu-wsi` to submit
a fill and data updates of up to 256 KiB with the patched guest ICD.
Each pass checks every updated word and a trailing marker after a
host barrier, queue submit and idle wait. The marker must survive
promotion to shared storage. The same workload runs on Linux with
`vk-check intel record` and `vk-check lvp record` using the
corresponding driver. See the [measurements](../../docs/gpu-linux-kvm.md#recording-and-resetting-command-buffers).

Run it with a 640×480 graphics session.

```sh
python3 tests/alter-linux/qemu-smoke.py --image out/lvp.img --accel kvm \
  --smp 4 --gpu virtio --expect-virtio-msix --graphics --program sync-check --exit-diagnostics
```

The parent checks binary signal, reset and expiry of an absolute monotonic
deadline. A forked child imports an opaque syncobj fd into a new DRM open,
signals point 19 and destroys its handle. The parent must complete a wait
for point 18, query 19 and reap the child with a successful status.
Register a syncobj eventfd for point 18 before releasing the child and
check a single edge-triggered epoll notification, followed by EAGAIN.
It also verifies that a sync_file snapshot stays readable after reset.

With the worker installed, use `--venus-drm sync` instead of
`--graphics --program sync-check`. This checks an actual VirtGPU
ring-zero output fence, import and a second submission chained via
both its input FD and input syncobj. Check input RESET and completion
of the output FD and syncobj, re-export and poll after destruction.
The parent merges both control fences and sends the resulting sync_file
over SCM_RIGHTS to a child. The child polls, queries SYNC_IOC_FILE_INFO
for the name, status and fence count, then requests detailed status and
the monotonic signal timestamp of each retained fence.
The same run chains two additional control fences at 64-bit points,
queries the last submitted value, transfers a prefix to another object
and exchanges a point-specific sync_file across handle destruction.
Separate eventfds must report submission and completion exactly once,
including a sparse point above 32 bits and a read after handle destruction.
With the matching v6 worker it checks linear RESOURCE_CREATE, INFO,
MAP, both transfer directions and WAIT. A subrectangle has unrelated
guest and host offsets. Read the full image back after clearing the
guest copy and check every pixel, including untouched borders. The
timed loop alternates 64 pairs of 256 KiB transfers with two waits
and 64 with only a final wait. Both use disjoint guest ranges. Timing
excludes client fill, erase and verification. The copies run on the
worker CPU.

The [KMS transfer check](kms-transfer.h) imports a render-node linear
resource into card0 through PRIME. It interleaves eight updates per
combination of blocking or nonblocking and explicit or implicit sync.
Each update queues eight readbacks and issues an atomic commit without
a client wait. The guest checks the flip event and cookie, all buffer
bytes and the order of input and CRTC output timestamps. For nonblocking
updates it also verifies a syncobj eventfd and the display read fence
exported to the next DMA-BUF writer. Pending counts inputs signaled
after the pre-ioctl timestamp. Deferred counts outputs signaled after
the return sample. A zero count does not establish that particular
overlap. The ioctl time excludes the subsequent poll and verification.
The test then disables atomic mode and repeats the transfer with
SETCRTC, PAGE_FLIP and DIRTYFB. Each legacy ioctl must return after
the input fence has signaled. Page flips also check the event cookie.

The worker test also creates a host-visible Venus blob, exports two
PRIME aliases and exercises DMA_BUF_IOCTL_IMPORT_SYNC_FILE and
DMA_BUF_IOCTL_EXPORT_SYNC_FILE. It uses the exported fd as an input
dependency and checks the BO-list completion after GEM_CLOSE and last
DMA-BUF close. Build with Linux dma-buf.h and recent DRM UAPI headers
including DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_TIMELINE.

For the normal libdrm path, add the [session worker](../../docs/gpu-venus.md)
and use `--venus-drm` in place of `--venus-vtest`. The two modes are
mutually exclusive. The worker and client select distinct ICDs. An optional
`--key-interval 0.12` shortens command input in KVM.

Append `--venus-profile` to `--venus-drm zink` to print the mean time
issuing the draw, mean blocking readback time, frame median, p95 and worst
frame. The worker also counts submissions, requested fences, blob creations
and control bytes across the **whole** application lifetime. Receive and
dispatch timings include scheduling delays. The application and worker run
concurrently, so do not add their timings. The optional `--lp-threads N`
sets LP_NUM_THREADS only for a profiling run. Compare with an unprofiled
run on the same device at the same CPU count.

## Parallel Vulkan clients

Run `vk-check lvp multi` on Linux, or use `--venus-drm multi` on a
graphics image. Add `--venus-profile` for worker counters. The launcher
forks before loader startup. A pair of sockets gates the two clients
after warmup. Both clients retain their Vulkan objects across serial,
parallel, parallel and serial passes of 64 frames each. The per-pass
wall time covers 128 image and compute checks. The harness requires
successful exit of the parent and two distinct children.

Use `--venus-drm recovery` or `vk-check lvp recovery` for a separate
client termination check. After both devices complete warmup, one
client exits with status 73 immediately after vkQueueSubmit, without
waiting for the fence or destroying Vulkan objects. The parent checks
that exit, starts a replacement in the same session and runs all four
passes against the surviving device. The guest harness checks four
distinct process leaders and their expected statuses.

## Comparing Zink window systems

Build with `sh tests/graphics/build-zink.sh out/graphics` using the X11,
GLX and EGL development headers. On Linux, `gl-check intel glx` needs
GLX 1.3 and a direct GLX context supporting the OpenGL 3.3 core profile.
The term direct here describes the GLX protocol. It says nothing about
the physical location of the GPU. Compare with `gl-check intel x11` for
an EGL window and `gl-check intel` for surfaceless EGL. Use `venus-intel`
for the selected Venus ICD in Debian or `lvp` for CPU-only Mesa.

Both window paths draw the same triangle, read the framebuffer and
swap 64 times after warmup. Set `NANAMI_CHECK_X11=1` to require actual
X11 window pixels. Keep the window visible. Check DRM progress separately
with `NANAMI_CHECK_ENGINE=local` when using the same machine's GPU.
For a Linux control without a DRI3 display, such as Xvfb, select
`MESA_VK_WSI_DEBUG=sw` explicitly to measure GPU rendering with a
CPU copy for presentation. Classify it as such. A renderer string
alone can survive a failed swap.

For a transfer and resize check, keep the test window unobscured and run

```sh
export NANAMI_CHECK_X11=1 NANAMI_CHECK_X11_UPLOAD=1
for window in x11 glx; do
    gl-check venus-intel "$window"
    NANAMI_X11_DMA_BUF=0 gl-check venus-intel "$window"
    MESA_VK_WSI_DEBUG=noshm gl-check venus-intel "$window"
done
```

The additional check submits nine changing frames at each size. It reads
the first and last frames through Xorg, including the rightmost pixels of
513- and 269-pixel rows. All three runs must pass. To distinguish them,
trace the requests on the existing local X connection. A proxy that
cannot pass file descriptors can change the result. On a compatible
Nanami desktop expect a read-only `ShmAttachFd` per used swapchain
image, then repeated `ShmPutImage` requests and a matching `ShmDetach`
at teardown. The staging control uses a read-only `ShmAttach` per
swapchain. The socket control uses `PutImage`. Ignore the small
read-write segment used by the MIT-SHM availability probe.

## Comparing Zink readback paths

Use `--venus-drm zink-pbo` on the staged guest or run
`gl-check lvp pipeline` with the direct Zink environment on Linux.
The extra workload requires OpenGL 4.4. After a warmup for each method,
measure two 64-frame passes per method in forward and reverse order.

* Read immediately into caller storage.
* Rotate through four pixel pack buffers. Map and unmap each for checking.
* Keep one coherent allocation mapped and wait on one GL fence for
  each group of four disjoint readbacks.

All comparisons include draining and verifying each frame. The background
changes each time, so stale or swapped buffers fail the test. The
reported ns/frame values measure batch throughput including CPU checks.

## Surf video uploads

On a Debian 13 host, install the GStreamer core and base development
packages, the base runtime plugins, `gstreamer1.0-gl`, `libgl1-mesa-dri`,
`xauth`, `xvfb`, `pkg-config` and a C compiler. Run from the source root.

```sh
(
    set -eu
    plugin=$(python3 -B xtask/foreign.py --prepare thirdparty/debian/surf.toml)
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    mkdir "$tmp/plugin"
    cp "$plugin/libgstopengl.so" "$tmp/plugin/"
    cc -std=c11 -O2 -Wall -Wextra -Werror tests/graphics/gst-upload.c \
        -o "$tmp/check" $(pkg-config --cflags --libs gstreamer-app-1.0 gstreamer-gl-1.0 gstreamer-video-1.0)
    GST_PLUGIN_PATH_1_0="$tmp/plugin" GST_REGISTRY_1_0="$tmp/registry.bin" \
        GST_GL_API=opengl3 GST_GL_PLATFORM=glx GST_GL_WINDOW=x11 \
        LIBGL_ALWAYS_SOFTWARE=1 xvfb-run -a "$tmp/check"
)
```

Check that the first line names the copy in the temporary directory. The test
alternates one FastMalloc allocation, three FastMalloc planes, ordinary
memory and mixed allocators in each I420 stream. Only the two all-FastMalloc
layouts should own a populated fence before the first texture read. Each run
checks the timestamps and compares every visible byte in all three planes
at 1920×1080, 1280×720 and 126×70. The narrow frame exercises padded rows.
This host check uses a software GL context. Measure Surf on the guest desktop
to assess GPU performance and responsiveness.

An N150 KVM comparison used a 1920×1080 Xfce desktop, four vCPUs, 4 GiB
and Surf in fullscreen. The test alternated four launches per plugin
in balanced order, each with eight seconds of VP9 and eight seconds of
H.264 through Media Source Extensions. A diagnostic build logged the
first two uploads and then every 180th. The host sampled the numbered
video and input markers on scanout updates for eight seconds from the
playback notification. Each configuration received 144 keystrokes.

| GL plugin | Visible VP9 fps | Visible H.264 fps | Key to display p50 / p95 (ms) | Ended |
| --- | ---: | ---: | ---: | ---: |
| Debian | 14.22 | 12.38 | 147.3 / 236.7 | 8/8 |
| Batched upload with fence | 17.81 | 14.56 | 138.9 / 231.0 | 7/8 |

One H.264 run reached 8.033 s but timed out waiting for the browser's
`ended` event. Its eight-second sample is included. Counting through
the end of the wait instead gives 11.72 fps for this H.264 group.
These measurements cover short local files and do not establish 60 fps
on YouTube or performance on a physical Intel display.

## Presentation checks

The Vulkan fixture now also needs GBM headers and libgbm. Stage with
`stage-linux.sh`, which includes Mesa's dynamically loaded GBM backend
on Ubuntu. Keep the render and display paths distinct.

* `vk-check lvp swap` uses VK_EXT_headless_surface, queries queue,
  format and usage support and draws directly into acquired swapchain
  images. Each image has its own render-complete semaphore. The submission
  fence protects reuse of the acquire semaphore and shared readback.
  Presentation uses FIFO. This test has no physical display.
* `vk-check lvp gbm` allocates a CPU-writable XRGB8888 scanout with
  GBM, writes a marker, exports its handle with PRIME, destroys the GBM
  objects and the donor DRM open, and checks the marker through the
  imported mapping before the usual KMS presentation and event checks.
  The render target is read back and converted on the CPU.
* `vk-check lvp kms` retains the DRM dumb-buffer allocation path.

Use `--vulkan-swapchain`, `--vulkan-gbm` or `--vulkan-kms` in
`tests/alter-linux/qemu-smoke.py`. The last two modes also verify actual
Honoka pixels from QEMU. Pass `--exit-diagnostics` for comparable timings.
Use `--venus-drm` to select the standard Mesa VirtGPU client. For CPU
WSI with Lavapipe also follow the [separate ICD build](../../docs/gpu-venus.md)
and use `--venus-cpu-wsi`. Device selection and workload failures are
fatal. No failed test is retried with another ICD by the launcher.

## Xorg on the virtual card

Use the same disposable root as the earlier checks. The server uses the
Debian desktop profile's modesetting driver and the virtual KMS cursor.
The X11 fixture sets a magenta 16 × 16 window cursor, warps the pointer
twice and checks the final position on the captured triangle, including
the (3, 4) hotspot. With `--diagnostics`, the harness additionally
requires successful CURSOR2 and CURSOR ioctls on Xorg's card fd. The XCB
client selects BGRA8, verifies the graphics and compute outputs and keeps
the mapped window open for the independent QEMU screen check. The harness
checks exit status for the application, Xorg, xinit and the session owner.
An xinit exit by itself can hide an X server crash.

Example with Ubuntu 26.04 x86-64 packages, host xkb-data and a new
`out/xserver` directory, run from the repository root.

```sh
mkdir -p out/xserver/tree
(
  cd out/xserver
  apt-get download xserver-xorg-core xserver-common xserver-xorg-input-evdev \
    x11-xkb-utils xinit libxfont2 libevdev2 libmtdev1t64 libunwind8 \
    libxcvt0 libxkbfile1 libfontenc1
  for package in *.deb; do dpkg-deb -x "$package" tree; done
)
bash tests/graphics/stage-xorg.sh out/lvp-root out/xserver/tree
```

Rebuild the image, then run both paths for each CPU count.

```sh
for smp in 1 4; do
  python3 tests/alter-linux/qemu-smoke.py --image out/lvp.img --accel kvm \
    --gpu virtio --smp "$smp" --vulkan-x11
  python3 tests/alter-linux/qemu-smoke.py --image out/lvp.img --accel kvm \
    --gpu virtio --smp "$smp" --vulkan-x11 --venus-drm --venus-cpu-wsi
done
```

In the Venus case the renderer registers before launching xinit. That
leaves the session card available to the Xorg modesetting driver. This
XCB path exercises software WSI. DRI3 and hardware acceleration need
separate checks.

For Linux OpenGL, stage the Zink files above and substitute `--zink-x11`
for `--vulkan-x11` in both commands. The EGL client uses a native X11
window, checks the OpenGL renderer and every frame's readback, swaps
the buffers and holds the window for the independent screen check.
For stock Venus, install the DRI3 module below and omit
`--venus-cpu-wsi` to test the packaged ICD with this X server.

## Packaged Vulkan-Tools client

After staging Xorg, install the unmodified distribution program and
its shared libraries with `bash tests/graphics/stage-vkcube.sh out/lvp-root /usr/bin/vkcube`.
The package must support `--wsi xcb` and `--wsi xlib`. Rebuild the
image and replace `--vulkan-x11` in the commands above with either
`--vkcube xcb` or `--vkcube xlib`. The direct Lavapipe, Venus CPU WSI and
stock Venus with DRI3 configurations all request 180 frames. The harness looks
for a textured 320 by 320 window with a gray clear color at any screen
position, requires two visibly different captures at the same position
and checks successful exits of vkcube, Xorg, xinit and any renderer
worker. The captures are cube-first.ppm and cube.ppm in the run directory.
This check depends on the Vulkan-Tools demo's frame contents.

## Nested Weston and Wayland WSI

Use a vkcube build with Wayland support. After staging Xorg, vkcube,
Zink and the DRI3 driver below, add the Weston 14 X11 backend, GL
renderer, kiosk shell and dependencies. The second argument of
`stage-weston.sh` defaults to the host root. For a separate package
tree, extract weston, libweston-14-0 and their dependencies there
with dpkg-deb. Use packages matching the x86-64 guest libraries.

For the checked client, install libwayland-dev, wayland-scanner,
wayland-protocols and pkg-config on the build host. For a separate
sysroot set WAYLAND_PROTOCOLS_DIR to the directory containing stable/.

```sh
NANAMI_VK_WAYLAND=1 sh tests/graphics/build.sh out/graphics
cp out/graphics/vk-check out/lvp-root/bin/
bash tests/graphics/stage-weston.sh out/lvp-root out/weston/root
```

Rebuild the disk image. Run the two cases separately for direct
Lavapipe, the packaged Venus ICD and optionally the private CPU WSI
build with Wayland enabled (see docs/gpu-venus.md).

```bash
for smp in 1 4; do
  for output in '--vkcube wayland' '--vulkan-wayland'; do
    for backend in '' '--venus-drm' '--venus-drm --venus-cpu-wsi'; do
      python3 tests/alter-linux/qemu-smoke.py --image out/lvp.img --accel kvm \
        --smp "$smp" --gpu virtio --timeout 85 $backend $output
    done
  done
done
```

Weston runs on Xorg in a private runtime directory. The stock Venus
case requires the Weston renderer log to identify Zink over Venus and
uses linux-dmabuf. Both other cases require Pixman and use wl_shm.
The harness checks Weston, Xorg, xinit, client and worker exits and
independently checks either two cube frames or a triangle on the
Honoka display. The checked client verifies 64 GPU command submissions
by reading back the draw and compute results. Its acquire and present
times measure Vulkan calls in the client, including any waits inside
those calls. They do not measure physical display latency. This test
does not exercise Weston's DRM backend or direct scanout.

## DRI3 and Present

The Debian `--with-browsers` disk includes the Xorg modesetting
driver. For a separate build, match the source to the installed Xorg
server. The trixie image uses 21.1.16. The X server must export miSyncShmScreenInit.
Use Meson, Ninja, patch and the X server build dependencies including
xorgproto, libdrm, xtrans, pixman, libxkbfile, libxfont2, libpciaccess,
libxshmfence and Nettle development files. For private build sysroots
install chrpath so staging can strip host paths from the DDX and Venus ICD.

```sh
bash thirdparty/debian/xorg/build.sh xorg-server_21.1.16.orig.tar.gz out/xorg-ddx
bash tests/graphics/stage-dri3.sh out/lvp-root out/xorg-ddx/build
```

This adds a separate module directory and Xorg configuration. After
rebuilding the root and disk image, run the DRI3 test with the stock
Venus Vulkan ICD and the registered renderer.

```sh
for smp in 1 4; do
  python3 tests/alter-linux/qemu-smoke.py --image out/lvp.img --accel kvm \
    --gpu virtio --smp "$smp" --venus-drm --vulkan-dri3
done
```

The client requests a render node via DRI3 Open and checks its driver
and inability to become DRM master. It rejects read-only, short-pitch,
oversized and offset imports. It writes a checked BGRA8 Vulkan readback
through the re-exported pixmap, closes all client handles and checks
Present complete and idle events on a mapped window. It imports a
shared fence, re-exports it, verifies both mappings see one signal,
and requires the server to signal it again for each frame. The timed loop
reuses the same pixmap. It measures serialized X11 Present copy and
event round trips, independent of Vulkan draw time and physical scanout.

On the GPU desktop of a `--with-browsers` disk, run
`vk-check venus-intel dri3-flip` as the desktop user with the screen
unobstructed. It checks Present's async capability and alternates between
ordinary and asynchronous cycles. Each cycle submits two full-screen flips
and one forced copy. Check the completion modes, matching idle events and
the pixel in the restored screen buffer. The 34 cycles retire more than
the 64 imported GEM handles allowed at once.

Legacy async flips on Alter's virtual CRTC can publish immediately after
the buffer's writer fence signals. The virtual render node and atomic
modesetting do not advertise this capability. Honoka still controls the
physical display and its refresh timing.

Only coherent, writable, single-plane linear XRGB8888 and ARGB8888
imports and their re-export are supported. Other pixmaps stay with fb.
The DDX only flips full-screen 24-bit pixmaps on one active unrotated
CRTC with a linear front buffer and no software cursor. The client
finishes rendering before it sends Present. The regular Xorg fixture keeps the distribution
driver for direct Lavapipe and the optional Venus CPU WSI build. With
the module staged, test the stock Mesa Venus XCB swapchain using
`--venus-drm --vulkan-x11`. The launcher selects the DRI3 module for
stock Venus X11, vkcube, Zink X11 and Xfce sessions.

### Full-screen browser playback on a KVM desktop

On the same 1920×1080 desktop, run the flip check above, then compare
the [numbered YouTube replay](../alter-linux/README.md#youtube-replay-on-a-full-hd-desktop)
in separate browser processes.

```sh
nanami-youtube-check --launches 2 --replays 3
NANAMI_X11_DRI3=false nanami-youtube-check --replays 2
```

A run on `0f3fda9e` used an Intel N150, QEMU 11.1.4 with KVM, four
vCPUs, 4 GiB RAM, Xfce, Intel HDA and the Debian browser disk. The flip
check passed all 34 cycles. Chromium 156.0.8078.159 used ANGLE, Vulkan
and Venus on the host Intel GPU in both tests. Dav1d decoded AV1 on
the CPU. Each launch played the clip once before measurement. Chromium
reported the same GPU PID before and after the replays in each launch.

| X11 transfer | Replays | Browser drops / source frames | Renderer-backed / all KMS commits | Distinct frames on host | Host fps |
|---|---:|---:|---:|---:|---:|
| DRI3 | 6 | 507 / 10,800 | 10,278 / 10,278 | 10,269 | 56.31 |
| Shared upload | 2 | 322 / 3,600 | 0 / 3,260 | 3,253 | 53.54 |

The host observer sampled the numbered region of each QEMU DMA-BUF
update. It counted a number once until it changed and checked the 30
cycles of 60 numbers per replay. Host fps divides the count by total
replay time including startup (182.370 s and 60.763 s). The longest
gap between distinct frames with DRI3 was 182 ms. The tests ran in
the order shown, with different sample counts. They confirm the KMS
source switch. Playback still fell short of 60 fps. The physical
UHD 630 display needs [separate latch measurements](../../docs/gpu-bare-metal.md).

## Atomic virtual KMS

Install libdrm development headers and pkg-config before building vk-check.
With the rebuilt guest, use `--vulkan-atomic` instead of `--vulkan-kms`
for direct rendering or add `--venus-drm` for the render-node path. This
uses libdrm to discover the primary plane, enumerate properties by name,
create the fixed mode blob and submit the connector, CRTC and plane in
one request. It requires a TEST_ONLY modeset without ALLOW_MODESET to
fail, then validates a successful test leaves the plane disabled and the
event queue empty. The real commit must yield the requested framebuffer
and one flip event. The active mode remains queryable after dropping
the caller's blob reference. The harness separately verifies the pixels.

On Linux, the initial modeset is black. The client uses the primary
plane's FB_DAMAGE_CLIPS for two disjoint 32×32 squares, alternating
with full updates for 32 pairs. Each pair reverses the preceding
order. The two nanosecond totals cover libdrm commit calls, excluding
pixel writes, request and blob construction, and physical display time.
The separate block test times
two blocks of 16 calls per policy, in forward then reverse order,
with a 50 ms pause before each block. TEST_ONLY uses the two-property
request without changing pixels. The last update supplies the triangle rectangle. The guest destroys
its reference and reads back the active damage blob. It also rejects
the card fd as an input fence, checks TEST_ONLY returns -1 and chains
a pair of updates through OUT_FENCE_PTR and IN_FENCE_FD. It checks
FD_CLOEXEC, POLLIN and the sync_file timestamp. The QEMU pixel
check requires this final update to reach Honoka.

Legacy, GBM and atomic KMS checks first call drmWaitVBlank for a query,
a blocking two-frame wait and a next-on-miss event. They require a full
64-bit cookie and the correct CRTC ID. They call drmCrtcGetSequence and schedule
16 CRTC events with drmCrtcQueueSequence. They block on poll, check the
cookie, sequence and timestamp, and report mean and maximum time from
the virtual refresh boundary to the CPU sample after read. These figures
include guest scheduling and syscall overhead.

## Xfce session

Use only a disposable x86-64 test root. This stage installs a test
account, the Debian desktop settings and a session autostart entry.
Start with Xorg and either DRI3 or CPU WSI as described above. The tested Ubuntu 26.04
host provided GTK 3, dbus-run-session, dbus-daemon, shared-mime-info,
Adwaita, librsvg's GdkPixbuf loader, DejaVu fonts and GLib schemas.
Extract matching xfce4-session, xfwm4, xfce4-panel, xfdesktop4,
xfce4-settings, thunar, xfconf and their data and library packages
into one tree with dpkg-deb -x. Include their shared dependencies if
absent on the host. The stage uses ldd on trusted files.

For this small root build the distribution's gdk-pixbuf source with
in-process PNG decoding. This avoids requiring a separate Glycin
sandbox just to read the session icons. Install Meson, Ninja, GLib,
libpng and libjpeg development files for that build.

```sh
meson setup out/icons path/to/gdk-pixbuf-2.44.5 --prefix=/usr --wrap-mode=nofallback \
  -Dglycin=disabled -Dpng=enabled -Djpeg=enabled -Dbuiltin_loaders=all \
  -Dtests=false -Dinstalled_tests=false -Dintrospection=disabled -Dman=false \
  -Dthumbnailer=disabled
ninja -C out/icons
bash tests/graphics/stage-xfce.sh out/lvp-root out/xfce/tree \
  out/icons/gdk-pixbuf/libgdk_pixbuf-2.0.so.0
```

Rebuild the rootfs and disk image (448 MiB in the measured fixture).

```sh
for smp in 1 4; do
  python3 tests/alter-linux/qemu-smoke.py --image out/lvp.img --accel kvm \
    --gpu virtio --smp "$smp" --venus-drm --vulkan-xfce \
    --exit-diagnostics --timeout 110
done
```

Add `--venus-cpu-wsi` for the software WSI comparison.
The client checks the Xfwm4 EWMH identity, then creates a regular
managed window. The test moves the software cursor to the screen
corner, checks the complete image on Honoka and requests logout.
The client subscribes to X11 property changes before checking both
EWMH owner pointers and the manager name. Missing properties may
appear during startup. Malformed or inconsistent values still fail.
The xinit client runs dbus-run-session, then checks for remaining
panel, desktop and WM processes in its own group. The stage compiles
wait-desktop with the host C compiler for this x86-64 root. It waits
on pidfds so the X server is available while these clients finish.
Re-stage the Xfce fixture before running the new harness.

The harness requires successful leader exits from the Vulkan client,
Xfwm4, panel, desktop, session manager, logout tool, dbus-run-session,
wait-desktop, Xorg and xinit. This tests software presentation through
Xfce with compositing disabled. The settings daemon is outside that
list and can still receive SIGHUP during xinit teardown.

### Native client

Follow the [native codec build](../../docs/gpu-venus.md#native-nanami-transport)
and stage the same worker as for VirtGPU. Run without syscall tracing
for timing comparisons.

```sh
for smp in 1 4; do
  python3 tests/alter-linux/qemu-smoke.py --image out/lvp.img --accel kvm \
    --gpu virtio --expect-display-transactions --smp "$smp" --native-vulkan
done
```

On an image built with the Honoka Vulkan worker, add
`--expect-honoka-vulkan --expect-honoka-driver lavapipe` to verify
both renderer identities. The test requires valid UUIDs, capability
masks, Vulkan 1.2 or later, and host-visible memory. The optional
`--expect-honoka-driver intel` check requires Mesa driver ID 6, Intel
vendor 0x8086, a device ID and an integrated or discrete GPU. This is
an identity check only. The native application fixture selects
Lavapipe independently and requires CPU type 4 and Mesa driver ID 13.

This requires a native Vulkan instance, a CPU physical device matching
the staged Lavapipe ICD, 64 validated property replies per measurement,
and successful exit of the same renderer process. The two nanosecond
totals include encoding, ring publication, renderer dispatch, wait,
readback and decoding. The batch size is one or four respectively.
These totals measure transport costs, independent of frame rendering.

The native run also reports queue family, bytes verified, export/map
time and the latency of submitting a transfer and waiting on its fence.
The initial transfer writes a different word pattern to each of 16
pages and requires all 65536 bytes to match. A signaled CPU timeline
alone cannot satisfy this test.

The native composition check alternates four-layer draws on one
pipeline, one queue and one coherent allocation. Each group runs the
copying API, the mapped API twice, then the copying API again with
identical input. Across eight groups each path reports the total for
16 submissions of 13,106 pixels. The 24-byte header and five planes
fill 256 KiB exactly. Check all 419,392 output pixels against an
independent reference and verify that the four input planes are
unchanged all the way through the final word. Both intervals include
the queue wait. Preparing input and checking results are excluded.
The mapped test models a producer writing directly to staging. Time
for Honoka to pack or restore a real window is measured separately.

The 256×256 native graphics and compute run reuses the reference GLSL.
It reports the sum of 64 reset/submit/wait intervals and 4,177,920
checked pixels. The offscreen image is BGRA. Each submission copies
the image to a freshly cleared buffer, executes the compute XOR, and
makes shader writes visible to the host. The test checks every word
outside the diagonal, allowing either edge fill rule. Device creation,
shader compilation, host clear and verification are outside the timing.

After readback the client copies the unmodified BGRA attachment
using Vulkan. It sends the result to a native Honoka window, held
for 1.5 seconds outside the benchmark. QEMU checks the diagonal
and both color regions independently of guest-reported results.
The native client copies into the inactive one of two packed XRGB
images registered with Honoka. Require four successful commit replies
for Vulkan and one for WebGPU. Each reply must advance the per-window
sequence by one and release exactly the preceding front slot. QEMU also
checks the visible pixels. This does not measure scanout latency.

The native test now binds its window via VK_NNM_nanami_surface.
It checks the current extent, support, format and mode, obtains two
different Vulkan images, and repeats acquire, submit and present twice
per image. It verifies rejection of an incorrect extent and repeated
presentation without reacquisition. It also exercises VK_INCOMPLETE
with a one-element array. The present interval includes both Vulkan
transfers, semaphore ordering, fence completion and the copy to Honoka.
The screenshot checks the final presentation.

The separately compiled [presentation test](native-present.c) records
two primary buffers in interleaved order using the public Vulkan
commands. One clears to blue and the other copies the rendered image.
The test reads the first and last pixels after each present. This catches
stale transfers and accidental reuse of another buffer's recording.

### WebGPU on Alter/Linux

Use the isolated Rust manifest to build the wgpu Vulkan backend. Stage
the executable in the Linux root alongside vk-check and alter-virtgpu.sh.
Keep the same ICDs, Vulkan loader and renderer worker as the DRM test.

```sh
cargo build --manifest-path nanami/servers/apps/alter/linux/workers/webgpu/Cargo.toml --release --locked
install -m755 nanami/servers/apps/alter/linux/workers/webgpu/target/release/webgpu-check "$root/bin/"
python3 tests/alter-linux/qemu-smoke.py --accel kvm --image "$image" --smp 1 --webgpu-lvp
python3 tests/alter-linux/qemu-smoke.py --accel kvm --image "$image" --smp 1 --venus-drm webgpu
```

Repeat with four vCPUs. The client verifies both the driver string and
device type. The two software cases require llvmpipe and venus on a CPU
respectively. The WGSL graphics pipeline draws a green triangle on an
alternating red and blue BGRA attachment. The compute pipeline modifies
each word in a storage buffer by its index. The test maps each frame
and checks 65,280 interior and exterior pixels plus the 256 edge pixels.
The reported count excludes the edge, which permits either fill rule.
The nanoseconds include recording, submission, waiting for completion
and mapping. They exclude adapter setup, pipeline creation, CPU pixel
checks and unmapping.

### WebGPU from a native Nanami client

Use the optional native build described above and stage webgpu-worker
from the same build as webgpu-check. The dedicated worker requires
libgcc_s, glibc and a Vulkan ICD in the Alter/Linux root. The default
uses Lavapipe.

```sh
install -m755 nanami/servers/apps/alter/linux/workers/webgpu/target/release/webgpu-worker "$root/bin/"
for smp in 1 4; do
  python3 tests/alter-linux/qemu-smoke.py --image "$image" --accel kvm \
    --gpu virtio --expect-display-transactions --smp "$smp" --native-webgpu
done
```

For hardware, use the [Intel KVM setup](../../docs/gpu-linux-kvm.md)
with the guest VirtIO Vulkan ICD, the updated alter-virtgpu.sh, a
Venus-capable QEMU and a hardware render node. Run both the Linux client
and the native client on the same image. A software worker can be tested
on this desktop by changing `intel` after `--expect-native-driver` to
`lavapipe`. Honoka has its own independent GPU client.

```sh
for smp in 1 4; do
  webgpu_test() {
    python3 tests/alter-linux/qemu-smoke.py --image "$image" --accel kvm \
      --gpu virtio --virtio-venus /dev/dri/renderD128 --smp "$smp" \
      --expect-honoka-vulkan --expect-honoka-driver intel --network "$@"
  }
  webgpu_test --venus-drm webgpu --venus-service
  webgpu_test --native-webgpu --expect-native-driver intel
done
```

[Native API and worker limits](../../nanami/servers/apps/alter/linux/workers/webgpu/README.md).
The native program supplies the same shader and parameters as the Linux
client and checks every result in the native address space. It submits
a final draw with no compute pass for visual verification. The QEMU
harness checks the Honoka screen, adapter type, live worker PID, readback
counts and exit status. Native timings include the command round trip
and copying the mapped WebGPU result to shared memory. The last draw
and window presentation are outside the timed region.

### FreeBSD virtual KMS

Use the FreeBSD 14.4-RELEASE amd64 base archive from the
[release directory](https://download.freebsd.org/releases/amd64/amd64/14.4-RELEASE/)
and check the base.txz digest against MANIFEST. Extract usr/include and
usr/lib into the sysroot. The build uses clang, lld, llvm-ar, Meson,
Ninja and libdrm 2.4.131 sources. The resulting FreeBSD ELF statically
links the target libc and libdrm.

```sh
sh tests/graphics/build-freebsd.sh "$sysroot" "$libdrm_source" out/freebsd-graphics
cargo xtask build --no-linux-bins --no-freebsd-bins \
    --freebsd-bin out/freebsd-graphics/kms-bsd --rebuild-rootfs \
    --output-image out/freebsd-kms.img
for smp in 1 4; do
  python3 tests/alter-linux/qemu-smoke.py --image out/freebsd-kms.img --accel kvm \
    --gpu virtio --expect-display-transactions --smp "$smp" --freebsd-kms
done
```

The guest uses CPU pixels to isolate the display ABI. It checks the
virtual card's identity, master changes, rejection of a malformed GEM
close, resources, PRIME export, SCM_RIGHTS transfer after closing the
exporter's DRM handle, reimport, shared mappings, atomic
test-only validation and commit, page flip, poll and event consumption.
The harness checks pixels on Honoka and the status of the actual process.
The fixture returns the C source line on assertion failure. Add
--diagnostics to inspect the translated requests in serial.log.

### FreeBSD Venus and Zink on an Intel host

Use the same sysroot as above, including the clang resource headers and
static libraries. The amd64 FreeBSD 14.4 base.txz used here has SHA-256
`769f60a6eea2938ad6b7943cfbcc17dfaf7d1f7ba59a32b869a00349302df853`.
Use the libdrm 2.4.131 and Mesa 26.0.3 .tar.xz archives. The builder
checks both digests and applies the patches in nanami/servers/apps/alter/shared/mesa. It needs
Python 3.11+, Mesa's Python build dependencies, glslangValidator and
the cross-build tools for the KMS case. Use a fresh build directory if
the patches or sysroot change.

```sh
python3 tests/graphics/build-freebsd-venus.py "$sysroot" "$libdrm_archive" \
  "$mesa_archive" out/freebsd-venus -j 3
cargo xtask build --no-linux-bins --no-freebsd-bins \
  --freebsd-bin out/freebsd-venus/thr-bsd \
  --freebsd-bin out/freebsd-venus/vk-bsd \
  --freebsd-bin out/freebsd-venus/gl-bsd \
  --freebsd-bin out/freebsd-graphics/kms-bsd \
  --rebuild-rootfs --output-image out/freebsd-venus.img
export VK_DRIVER_FILES=/usr/share/vulkan/icd.d/intel_icd.json
export RENDER_SERVER_EXEC_PATH=/usr/libexec/virgl_render_server
for smp in 1 4; do
  for probe in vulkan zink zink-pbo; do
    python3 tests/alter-linux/qemu-smoke.py --image out/freebsd-venus.img \
      --accel kvm --gpu virtio --virtio-venus /dev/dri/renderD128 \
      --smp "$smp" --timeout 85 --freebsd-venus "$probe"
  done
  python3 tests/alter-linux/qemu-smoke.py --image out/freebsd-venus.img \
    --accel kvm --gpu virtio --smp "$smp" --freebsd-threads
done
```

Adjust host paths to the Intel ICD, virgl renderer and render node.
The tests need QEMU with Venus, host blobs, EGL headless and readable
i915 fdinfo counters for its render processes. The Vulkan fixture uses
FreeBSD libdrm discovery, the linked Venus ICD and the Intel triangle
and compute verifier. The GL fixture uses the same ICD via static Zink
and surfaceless EGL. No CPU driver is linked. The offscreen path requires
no exported memory fd. These tests do not assert FreeBSD desktop WSI
or direct Nanami ownership of the physical GPU. To measure Honoka
separately, build the [native codec](../../docs/gpu-venus.md#native-nanami-transport),
set `NANAMI_HONOKA_VULKAN_DRIVER=gpu-service` at OS build time and
add `--expect-honoka-vulkan --expect-honoka-driver intel` to the Venus runs.

## Timeline semaphore and transfer measurements

Run `vk-check lvp timeline` on Linux. In a staged graphics guest
use `--graphics --program 'vk-check lvp timeline' --exit-diagnostics`
or `--venus-drm timeline`. The fixture requires timeline semaphore
support. Each pass reports elapsed nanoseconds for 16 MiB in each
direction and checks all transferred bytes. Compare depths 1 and 4
on the same backend. A slot is 256 KiB. There is one queue submit per
slot and one completion wait per group. Lavapipe device-local memory
resides in host RAM.

Use `vk-check intel transfer`, `vk-check lvp transfer` or `--venus-drm transfer`
to keep depth and the number of signals fixed at four per wait. Pass
one or four submit records to each `vkQueueSubmit` call in the order
1, 4, 4, 1. The `*-submit-ns` fields are the time spent inside these
calls and are included in the direction totals. Subtract to estimate
the remaining wait time. Both modes exclude command recording, warmup,
host initialization and comparison. The rates describe checked Vulkan
buffer copies, including synchronization. No PCIe traffic is implied.
`Effective MiB/s` divides 16 MiB by each direction's total time in
seconds. Invalid or unmeasurable intervals fail the test. On Linux use
`NANAMI_CHECK_ENGINE=local` with `intel` or direct `venus-intel` to
require a positive render engine delta on the same DRM client. The
samples are taken after the first warmup and after the final pass,
outside the copy timers. With a forwarded device use `forwarded` for
the absence of local time and verify the host separately. The Debian
`nanami-gpu-check --transfer` option runs both tests. Its `--timeline`
option runs the independent future-signal test below.

Use `vk-check intel future`, `vk-check lvp future` or `--venus-drm future`
for a separate dependency check. Each of 65 submissions, including
warmup, waits on a future timeline value above 2³³. Both an immediate
fence query and a zero-timeout wait must find the fence pending.
The submitting thread then advances the timeline. The test checks the
fence, the exact 64-bit counter and the draw and compute pixels. Require
`PASS wait before signal points=65 final=8589934657` and 64 measured
frames. Submission time here includes the first two queries and signal.

## Intel topology interoperability

Use a trusted Mesa 26.0.3 source and a native x86-64 Meson build with
the Intel tools enabled. The consumer includes Mesa's i915 parser in
the test translation unit to exercise its internal static function.

```sh
meson setup out/mesa-intel /path/to/mesa-26.0.3 --wrap-mode=nodownload \
  --buildtype=debugoptimized -Dplatforms= -Dgallium-drivers= -Dvulkan-drivers= \
  -Dtools=intel -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dllvm=disabled \
  -Dshared-glapi=disabled -Dgles1=disabled -Dgles2=disabled -Dopengl=false \
  -Dbuild-tests=false -Dvideo-codecs= -Dvalgrind=disabled
python3 tests/graphics/mesa-topology.py out/mesa-intel
NANAMI_MESA_TOPOLOGY="$PWD/out/mesa-intel/nanami-mesa-topology" \
  cargo test --manifest-path tests/native-performance/Cargo.toml \
  --test intel-graphics -- mesa_reads --ignored --nocapture --test-threads=1
```

This is a host-side wire format check using synthetic register values.
The Intel driver retains its existing restrictions on real GT takeover.

## Intel shader compiler check

Use a trusted Mesa 26.0.3 source tree. With LLVM, Clang, libclc, the
LLVM SPIR-V translator, SPIRV-Tools, libdrm and libudev development
packages installed, build the Intel Vulkan drivers and Mesa's DRM test
library. The latter is only for offline compiler tests on the Linux
build host. Never stage it on a target or use it for a rendering test.

```sh
meson setup out/mesa-anv /path/to/mesa-26.0.3 --wrap-mode=nodownload \
  --buildtype=release -Dplatforms= -Dgallium-drivers= -Dtools=intel,drm-shim \
  -Dvulkan-drivers=intel,intel_hasvk -Dintel-rt=disabled -Dllvm=enabled \
  -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dshared-glapi=disabled \
  -Dgles1=disabled -Dgles2=disabled -Dopengl=false -Dbuild-tests=false \
  -Dvideo-codecs= -Dvalgrind=disabled
ninja -C out/mesa-anv src/intel/tools/libintel_noop_drm_shim.so \
  src/intel/vulkan/libvulkan_intel.so src/intel/vulkan/intel_devenv_icd.x86_64.json \
  src/intel/vulkan_hasvk/libvulkan_intel_hasvk.so \
  src/intel/vulkan_hasvk/intel_hasvk_devenv_icd.x86_64.json
sh tests/graphics/build.sh out/intel
bash tests/graphics/intel-compile.sh out/intel/vk-check out/mesa-anv
```

The optional third argument names a separate Mesa tools build. Each
run checks the selected ICD, driver ID and synthetic PCI ID, creates
the same graphics and compute pipelines as the pixel test and reads
GEN Assembly via VK_KHR_pipeline_executable_properties. It requires
an end-of-thread instruction for each stage. The process exits before
recording any workload. For hardware validation run the ordinary
`vk-check intel` and `vk-check venus-intel` tests on the corresponding
real device with no shim. Require the checked pixels and completion
fences as well as the driver identity.

For offline page table interoperability and CPU cost, run the ignored
test on an x86-64 host. Adjust the CPU set to use separate physical
cores. For separate driver and tools builds, set NANAMI_MESA_TOOLS to
the build containing the test library.

```sh
NANAMI_MESA_INTEL="$PWD/out/mesa-anv" NANAMI_MESA_TOOLS="$PWD/out/mesa-anv" \
NANAMI_VK_CHECK="$PWD/out/intel/vk-check" taskset -c 0,2,4,6 \
  cargo test --release --manifest-path tests/native-performance/Cargo.toml \
  --test gpu-blt -- mesa_execbuffer_layouts --ignored --nocapture --test-threads=1
```

The test invokes Mesa's nonexecuting shim in a child only. It requires
a pixel mismatch and checks the real submission layouts logged by the
driver against the private Intel page table implementation. Only the
CPU bind and retire operations are timed. Never use these timings as
hardware rendering performance.

## Cross-process Vulkan external memory on Linux

Stage the current vk-check, alter-virtgpu.sh and venus-server, then
rebuild the graphics-enabled guest. Both processes create independent
Vulkan instances after fork. Require a coherent memory type and the
DMA-BUF import and export feature bits. Send one exported fd over a
Unix socket and check the data in both directions. The test cycles
queue ownership through VK_QUEUE_FAMILY_EXTERNAL, synchronizing each
handoff by queue idle and socket notification.

```sh
for cpu in 1 4; do
  python3 tests/alter-linux/qemu-smoke.py --image "$image" --accel kvm \
    --gpu virtio --smp "$cpu" --graphics --program 'vk-check lvp external' --exit-diagnostics
  python3 tests/alter-linux/qemu-smoke.py --image "$image" --accel kvm \
    --gpu virtio --smp "$cpu" --venus-drm external
done
```

The first command runs Lavapipe directly. The second uses the unmodified
Mesa Venus ICD over the DRM node, with Lavapipe in the renderer.
Replace `external` with `external-sync` for a SYNC_FD binary semaphore
per writer submit. Both peers must export a real descriptor, inspect
the received sync_file, import it temporarily and wait on it in their
next reader submit. The reported pending count excludes descriptors
already signaled at receipt.

For queue and process-lifetime checks on the supervised render endpoint
use `vk-check venus-intel external-queue`. It tests coherent CPU access
through the shared DMA-BUF, a pending fence exported before a CPU signal,
binary semaphore imports, payload reuse and the resetting of the source
fence. This mode does not write the buffer on the GPU. Use
`external-sync` and `external-fence` to verify synchronized GPU writes.
The Debian command `nanami-gpu-check --sync` runs all three. On a
renderer with context fences, `--interactive-sync` adds these checks to
the interactive Negoto test. The two pairs doing GPU writes require
four additional host render clients. The queue-only test does not count
towards that requirement.

The private Intel console observer also runs `external-abandon`. First it
exports a 4096-byte device-local allocation without host visibility,
frees the original Vulkan allocation and passes the DMA-BUF to the other
process. The receiver checks that CPU mapping fails and Vulkan import
and binding succeed. This exercises the share-only blob used at Chromium
startup on Intel. After the ordinary mapped tests, the importing child
exits with a pending fence and no way to signal its
timeline. The parent must see an error on that fence and retain a
working queue. Run this case only with the synchronous resident provider.
It requires cancellation of software dependencies on last close.

Add `--venus-profile` to `--venus-service --venus-drm external`,
`external-sync` or `external-fence` to time the two peers. For a direct
invocation, use `NANAMI_VENUS_PROFILE=1 vk-check venus-intel external-sync`.
The client reports means for 16 reads and 16 writes in each process.
It prints the memory type and flags, command recording intervals and
the CPU time spent checking every word after each read. Each interval
uses elapsed time, including any time the process was descheduled.
Acquisition includes blocking on the other process. For semaphores,
publication measures the export call and send measures the descriptor
transfer. For pending fences, publication includes the gated submit,
export, transfer, peer acknowledgement and host signal. Avoid adding
overlapping reader and writer times. Keep a second, unprofiled run to
check the overall round trip.

## Reusing an Xorg pixmap across Vulkan frames

Stage the DRI3 module and configuration as above. Use the stock Venus
ICD. These tests alternate the background every frame. Both check the
complete pixmap after the Vulkan fence and wait for Present complete and
idle before the next use. The Vulkan variant imports the X server's
re-exported DMA-BUF as the Vulkan transfer destination and compute
storage buffer. The compute pass encodes the coordinates in the unused
XRGB high byte. The CPU control runs the same commands into private
memory and copies the result into the pixmap with memcpy. Both verify
the original mapping after DMA_BUF_SYNC_START.

```sh
for cpu in 1 4; do
  for producer in dri3-cpu dri3-vk; do
    python3 tests/alter-linux/qemu-smoke.py --image "$image" --accel kvm \
      --gpu virtio --smp "$cpu" --venus-drm --vulkan-dri3-stream "$producer"
  done
done
```

This uses a system RAM pixmap and Xorg Present copy. Physical page flip
and device-local memory are outside the test.

## Pending cross-process Vulkan fence on Linux

Build and stage the [private render server](../../docs/gpu-venus.md#optional-linux-ring-notification-comparison).
Keep the stock Mesa client and normal ring notifications.

```sh
for cpu in 1 4; do
  python3 tests/alter-linux/qemu-smoke.py --image "$image" --accel kvm \
    --gpu virtio --smp "$cpu" --venus-drm external-fence --venus-notify server-protocol
done
```

Each write waits on a new timeline value. After submitting the writer
[export its pending fence](https://docs.vulkan.org/refpages/latest/refpages/source/VkFenceGetFdInfoKHR.html)
and pass the fd to the other process. The reader checks pending state
via sync_file, poll and a zero-timeout Vulkan wait on a
[temporary import](https://docs.vulkan.org/refpages/latest/refpages/source/VkImportFenceFdInfoKHR.html).
Only then can the writer signal the timeline. The reader requires
poll wakeup, a completed sync_file and Vulkan fence and the expected
contents of all 256 KiB. Each endpoint must report 16 pending imports.
Both virglrenderer 1.2.0 with Lavapipe and 1.3.0 with host Intel ANV
timed out without the [pending fence reset patch](../../docs/gpu-venus.md#exporting-pending-vulkan-fences).

### VirtIO GPU service with Intel host rendering

Use QEMU with context fence dispatch (tested with 11.1.4), enable
`NANAMI_VIRTIO_CONTEXT_FENCES=1` at image build time, and use a
Venus-capable host with the pinned render server above. The server
executable below runs on the Linux host. The guest image needs
the graphics checks and a Venus ICD. Alter discovers the provider on
DRM enumeration and connects on the first render open. For the Honoka
checks also build with `NANAMI_HONOKA_VULKAN_DRIVER=gpu-service`.

```sh
export VK_DRIVER_FILES=/usr/share/vulkan/icd.d/intel_icd.json
export RENDER_SERVER_EXEC_PATH="$PWD/out/renderer/build/server/virgl_render_server"
for cpu in 1 4; do
  for test in external external-sync external-fence; do
    python3 tests/alter-linux/qemu-smoke.py --image "$image" --accel kvm \
      --gpu virtio --smp "$cpu" --storage virtio --network --timeout 150 \
      --virtio-venus /dev/dri/renderD128 --venus-service --venus-drm "$test" \
      --expect-virtio-msix --expect-display-transactions \
      --expect-honoka-vulkan --expect-honoka-driver intel --host-resources
  done
done
```

Repeat with `--venus-cpu-wsi` to select the supervised ICD if installed.
Use `--diagnostics` only for investigation. It traces system calls,
queue submissions and fence responses and changes latency. The
[results](../../docs/gpu-linux-kvm.md#pending-fence-completion-and-counterexample)
include the unmodified host renderer comparison.

For the [completion latency measurement](../../docs/gpu-linux-kvm.md#interrupts-for-exported-fences),
set `NANAMI_RENDER_DIAG=timings` when building the Alter supervisor.
The external-fence test generates 32 pending points per boot. Check
`alter.gpu` for samples, queries, wakes, median-ns, p95-ns and max-ns.
A wake triggers a request for exact retirement bits. The device does
not release memory on a notification alone. With IRQs unavailable,
the same interface uses timer checks. Do not enable context fences
on a host without working per-ring completion.

The independent `vk-check venus-intel external-map` checks both CPU
mappings of a Vulkan DMA-BUF through SCM_RIGHTS. It checks the import
again after the exporter frees its allocation. It performs no GPU
writes and cannot establish hardware acceleration.

### Inspecting i915 requests

To check i915 request fields, sync objects and batch bytes, build the
additional host observer in the trusted Mesa 26.0.3 tools build. Use
the same environment and compiler dependencies as its Ninja build.

```sh
python3 tests/graphics/mesa-exec.py out/mesa-anv
NANAMI_MESA_INTEL="$PWD/out/mesa-anv" NANAMI_MESA_TOOLS="$PWD/out/mesa-anv" \
NANAMI_VK_CHECK="$PWD/out/intel/vk-check" taskset -c 0,2,4,6 \
  cargo test --release --manifest-path tests/native-performance/Cargo.toml \
  --test gpu-blt -- mesa_execbuffer_requests --ignored --nocapture --test-threads=1
```

The new library is separate from the original test library. The test
requires both initialization and a draw/compute submit. Its inspection
engine refuses execution after checking translation and batch selection.
No packet reaches a GPU. A successful render with this library would
invalidate the test. Keep it out of Nanami images and hardware runs.

For an in-process Linux x86-64 check, build the same vk-check fixture
as a shared library beside the executable. This only affects the named
build directory. Run the observer build above first.

```sh
NANAMI_VK_HOST_LIBRARY=1 sh tests/graphics/build.sh out/intel
NANAMI_MESA_INTEL="$PWD/out/mesa-anv" NANAMI_MESA_TOOLS="$PWD/out/mesa-anv" \
NANAMI_VK_CHECK="$PWD/out/intel/vk-check" taskset -c 0,2,4,6 \
  cargo test --release --manifest-path tests/native-performance/Cargo.toml \
  --test gpu-blt -- mesa_execbuffer_live --ignored --nocapture --test-threads=1
```

The host test spawns a fresh child for each PCI identity and registers
a synchronous observer in the preloaded Mesa test library. The observer
registers GEM storage at creation and tracks both legacy and offset
CPU mappings. Only the test DMA allocator uses a shared Linux file
mapping. The private driver borrows the submitter's actual object
array. Every translated PTE must resolve to the expected page in the
original allocation and all bytes must match an independent read
while the ICD holds the handles. Set NANAMI_MESA_CLFLUSH=1 to run
the driver's x86 cache instructions in the host process. PREPARE
reports setup since the last call and handle resolution separately.
SUBMIT excludes the byte comparison and includes VM bind and retire.
The inert shim can reuse a probe handle. Its prior mapping stays
pinned until the end of the child. The child must
reach vk-check's pixel mismatch. A signal or a successful draw is a
test failure. Keep libvk-check.so out of the guest.

## Linux host CPU and memory measurements for QEMU

Pass `--host-resources` to the Alter/Linux QEMU smoke test on a Linux
host with procfs. Keep the CPU set, vCPU count, firmware and guest
memory fixed when comparing images. For each program, the interval
starts immediately before sending Return and ends on observing the
guest's exit. It includes loading, rendering, any intentional display
hold, screen captures, serial detection latency and shutdown of the
program. The smoke test checks the serial log every 200 ms. For
`--profile-composition`, the interval covers the typed echo command
and one second to drain the final damage.

Read `host-resources.log` in the associated test directory. CPU time
covers all QEMU threads and includes Linux KVM guest time. The latter
is also reported separately. One fully used logical CPU is 100%.
Tick frequency comes from SC_CLK_TCK. RSS is QEMU's process resident
set at each endpoint. The peak is VmHWM since process start, including
boot. These measurements cannot attribute memory or CPU consumption
to a particular guest process or GPU allocation.

For KVM scheduling measurements add `--kvm-stats`. This requires QEMU
HMP support for `info cpus` and cumulative `info stats vcpu * kvm`
counters and readable per-thread Linux procfs entries. It enables
host sampling and records each vCPU's affinity, migrations (when
available), scheduling, interrupt delivery and VM exits. A host
without schedstats can report zero wait even when delayed.
`--pin-vcpus 1,3,5,7` optionally binds four vCPU threads to distinct
Linux CPUs within the process's allowed CPU set. The QEMU I/O threads
retain that set. Check the topology with `lscpu -e=CPU,CORE,SOCKET`
first. For example, on the measured host use

```sh
taskset -c 1,3,5,7,9,11 python3 tests/alter-linux/qemu-smoke.py \
    --image "$image" --accel kvm --smp 4 --gpu virtio --storage virtio \
    --expect-display-transactions --native-vulkan --kvm-stats \
    --pin-vcpus 1,3,5,7 --timeout 85 --key-interval 0.1
```

Repeat without pinning, then with `--smp 1` and one or zero pins.
Compare the same release, CPU topology and firmware when testing
nested and bare Linux KVM. Sampling reads the threads in sequence.
KVM exit totals include idle time, firmware activity within the
sampling interval and every vCPU. Linux runnable delay and the time
a vCPU spent halted are distinct. Windows-level scheduling is not
directly observed inside WSL2.

For KMS use `--venus-drm --vulkan-atomic --expect-honoka-images`
instead of `--native-vulkan`. This checks a registered image stream
publication, final pixels, cursor restoration, and successful guest
exit. The same image-stream check works with `--vulkan-x11`.

### Overlapping Honoka windows

Use `--honoka-layers` on a release image with a packed-image provider.
The guest runs `nanami-info display --layers` with five swapchains
sharing one GPU session. The host finds the window contents in two
QEMU screendumps and independently computes all 192 × 112 pixels of
each image, including the unchanged area surrounding a 128 × 64
update under four translucent windows. Add `--expect-honoka-vulkan`
to require registered coherent staging pages and a real four-layer
dispatch. The harness also rejects worker failures.
The checked Lavapipe configuration is CPU rendering.

```sh
python3 tests/alter-linux/qemu-smoke.py --image "$image" --accel kvm \
    --smp 4 --gpu virtio --storage virtio --expect-display-transactions \
    --honoka-layers --expect-honoka-vulkan --timeout 85 --key-interval 0.1
```

Repeat with one vCPU. For the CPU compositor control, build without
`NANAMI_HONOKA_VULKAN_ICD` and omit `--expect-honoka-vulkan`.

### Independent cursor plane

Run the Alter/Linux smoke test with `--gpu virtio --expect-display-transactions
--expect-display-cursor`. Repeat with and without MSI-X and with the
VirtIO Venus device. The harness inspects the separate VNC AlphaCursor
rectangle and QEMU's cursor queue trace. A software pointer in the primary
frame cannot satisfy those assertions. The optional cursor feature also
has host tests under `gpu`, `honoka-motion`, `virtio-gpu` and `intel-graphics`.

### Display service round trips

Run `nanami-info display --bench` at a native prompt or pass
`--display-bench 7` to `tests/alter-linux/qemu-smoke.py` with a current
image. The harness waits for the shell between independent launches.
Each `display.bench` record follows successful offscreen buffer release.
It reports the clock source and nanoseconds per GET_INFO, 1 ms shared
timer wait and 1 ms private timer wait. Each mean covers 16 operations
following a warmup. Keep local clock results separate from timer RPCs.
Compare the median of the means on an idle host with SMP 1 and 4.
GET_INFO measures a minimal display RPC. A hardware latch check also
needs device access and might require additional timer waits.

### Physical frame counter

On Intel, `nanami-info display` reports measured refresh when the initial
live pipe sample was consistent. Compare this with the display's own
timing diagnostics. An omitted line indicates an unknown rate.

On a machine using the native Intel driver, run `nanami-info display
--vblank`. The command observes progress for one initial partial period
and 16 intervals. It reports the initial and final wrapping 32-bit
sequences, actual frame count (including any skipped frames) and the
elapsed monotonic time. The client sleeps between unchanged samples.
Treat a stopped pipe as a failure. These samples give an average period
and cannot measure the exact start of blanking or interrupt latency.

QEMU smoke tests with both `--gpu-resources` and
`--expect-display-transactions` require an unsupported report for the
VirtIO and framebuffer providers. A virtual timer or commit sequence
must never pass this check as a physical vblank event.

### Distinguishing guest CPU placement from host pinning

Run the same release on both hosts, using an identical processor
model, QEMU version, firmware, GPU and disk. Choose a mask of logical
CPUs on distinct physical cores for each host. Keep tracing off and
leave vCPU scheduling inside that mask to Linux.

```sh
for smp in 1 2 3 4; do
    case "$smp" in 1|2) placement=same ;; *) placement=split ;; esac
    taskset -c "$mask" python3 tests/alter-linux/qemu-smoke.py \
        --image "$image" --accel kvm --smp "$smp" --storage virtio \
        --gpu virtio --expect-display-transactions --gpu-resources \
        --gpu-resource-runs 3 --expect-channel-placement "$placement" \
        --kvm-stats --key-interval 0.1 --timeout 85
done
```

The expected placements above describe the normal Alpha policy on
this fixture. The test matches the two PIDs in each channel result to
the guest CPU assignments at spawn. Each launch includes one warm-up
and 64 timed request/reply pairs per payload size. Channel means are
guest measurements. Host counters span the complete command including
resource creation, peer startup and exit, and driver polling by the
harness. They do not isolate the IPC loop.

To measure both placements within one normal guest, run the following
with a CPU mask appropriate for the host. This keeps each sender alive
as it connects to nine fresh peers. No affinity change is made inside
the guest. Use `nanami-info display --resources 9` from the shell for
a single sender. The optional number of peers is bounded to 1 through
64. The default remains one peer.

```sh
taskset -c "$mask" python3 tests/alter-linux/qemu-smoke.py \
    --image "$image" --accel kvm --smp 4 --storage virtio \
    --gpu virtio --expect-display-transactions --gpu-resources \
    --gpu-resource-runs 3 --gpu-channel-peers 9 \
    --expect-channel-placement mixed --kvm-stats --timeout 85
```

The harness requires one sender and nine distinct peers per run,
with both local and remote CPU assignments. Compare the two medians
printed per sender. For a single-vCPU control use `same` in place of
`mixed`. To measure the emulator on the same host, replace `--accel kvm`
with `--accel tcg`, remove `--kvm-stats` and increase the timeout.
A TCG run changes the CPU model and the execution engine. To test
a WSL2-specific hypothesis, rerun the KVM cases on native Linux
with equivalent hardware, topology, QEMU, firmware and CPU mask.

Build a second diagnostic image with `NANAMI_SAME_CORE_DIAGNOSTIC=1`
as in [the same-core isolation test](../usb/README.md#same-core-isolation-opt-in-no-kernel-changes).
Run the four-vCPU command with `--expect-channel-placement bsp` and
this image. The harness checks the boot marker and the recorded CPU
assignments. Follow with `--native-vulkan` in place of the resource
options on both builds, reverse the order and repeat. The switch
also affects other user processes and VM workers. Use it for diagnosis
only and unset it when building the normal release.

## Device timestamps and local engine time

`vk-check intel timestamp` and `vk-check lvp timestamp` run the same
offscreen triangle, copy and compute workload on separate ICDs.
In Alter/Linux use `--venus-drm timestamp` with the appropriate
provider. Both commands check pixels, the availability of two 64-bit
timestamps and a positive delta every frame including warmup.
The result contains the queue's valid bit count, period and 64
measured intervals. Subtract modulo the valid bits. Reject ambiguous
intervals of at least half the counter range. The interval starts at
top of pipe and ends at bottom of pipe before the query copy.
The device can be descheduled during this interval. The query results
and pixels share one host-coherent readback and one fence.

On Linux set `NANAMI_CHECK_ENGINE=local` to require positive render time
on the same DRM client across measured frames. This works with both
`vk-check intel` and `gl-check intel` on i915, and with
`vk-check venus-intel` and `gl-check venus-intel` on Nanami's direct
provider. `NANAMI_CHECK_ENGINE=forwarded` requires the DRM description
to be present without local engine time. Verify host counters separately.
Timestamp availability alone cannot distinguish software, forwarded and
local GPU rendering.

## Linux Vulkan validation

With the Khronos validation layer installed or available via
`VK_LAYER_PATH`, run the controls outside benchmark intervals.

```sh
tests/graphics/build.sh "$dir"
tests/graphics/validate-linux.sh "$dir/vk-check" lvp /usr/share/vulkan/icd.d/lvp_icd.json
tests/graphics/validate-linux.sh "$dir/vk-check" intel /usr/share/vulkan/icd.d/intel_icd.json
```

The script requires both loader insertion and the validation layer's
startup report listing synchronization validation under Current Enables
or Current Validation Enabled. It uses `VK_LAYER_VALIDATE_SYNC=1`.
It rejects warnings and errors even if the program exits successfully.
The Intel tests require local i915
render time, except CPU mapping and queue-only checks. For
`external`, `external-sync` and `external-fence`, set
`NANAMI_CHECK_ENGINE=local` or `forwarded` to check the exporter and
importer independently. Both measurements exclude initialization and
both samples are outside the round-trip interval. Do not request engine
timing for `external-map`, `external-queue` or `external-abandon`.

The Linux Intel control exchanges a timeline semaphore once per pair.
The writer submits a wait and sends the reader an OPAQUE_FD reference
to the unsignaled Vulkan fence. The reader imports it, requires a
zero-timeout wait to expire, checks the previous timeline value, then
signals the next value. This permits ANV to defer kernel submission
until the timeline is ready. A second fence follows the same queue's
work and supplies a real SYNC_FD. Each peer checks Linux and Vulkan
completion. The measured number of SYNC_FDs pending at receipt can vary.
This avoids signaling a [host event](https://docs.vulkan.org/refpages/latest/refpages/source/vkSetEvent.html)
while a submitted command is waiting on it.

The Venus test still requires the SYNC_FD itself to be pending on
receipt. The reader also requires a zero-timeout Vulkan wait to expire
before acknowledging it. Only then does the writer release its local
timeline. This path exercises export ahead of a pending wait and
abandonment before submission. Keep the timings of the two protocols
separate.

### Host validation with a Venus guest

Pass `--validate-venus` alongside `--virtio-venus /dev/dri/renderD128`
to either the Alter/Linux or Negoto QEMU runner. Point `VK_LAYER_PATH`
and the library search path at the host Khronos validation layer when
using a private install. Each instance must report active synchronization
validation. The check compares the count with Vulkan loader insertions
in `qemu.log`, drains the child processes through one FIFO, and rejects
errors or warnings in `validation.log`, including on a successful guest
exit. Keep this opt-in run separate from performance measurements.

The check covers the Vulkan calls made by the host renderer. It does
not establish direct Intel execution by Nanami or validate unexecuted
commands on the private ICDs.
