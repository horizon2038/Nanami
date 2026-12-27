# Alter/Linux software DRM/KMS

Graphics-enabled processes now see `/dev/dri/card0` (226:0) and a minimal
`/sys/class/drm/card0/{dev,uevent}`. Non-graphics contexts do not see this
device. The card belongs to the context's existing Honoka graphics session;
it does not expose the physical GPU or take scanout ownership from Nanami.
`/dev/fb0` remains available for existing Xfbdev applications.

The implementation uses the Linux LP64
[DRM UAPI](https://www.kernel.org/doc/html/latest/gpu/drm-uapi.html) and
[mode structure layouts](https://github.com/torvalds/linux/blob/v6.12/include/uapi/drm/drm_mode.h).
It provides one virtual connector, encoder and CRTC at the session's current
dimensions, plus:

- Version, capability, resource, connector, encoder and CRTC queries, including
  empty optional-property lists on legacy opens.
- Exclusive DRM master per session; descriptions shared across dup/fork.
- XRGB8888 dumb-buffer creation, GEM handle close, mmap and destruction.
- Legacy ADDFB and linear, single-plane ADDFB2; framebuffer removal.
- Legacy SETCRTC, DIRTYFB and PAGE_FLIP, including event read/poll/epoll.
- CURSOR and CURSOR2 on the CRTC, with both cursor dimensions set to 64.

Buffers use the existing sparse RAM-file machinery, including shared mapping,
fork, protection and unmap accounting. A framebuffer retains its backing after
GEM handle close; mappings retain RAM after the last DRM description closes.
Handles and mmap tokens are not reused within a description. Create failures
do not publish an unowned buffer. Limits per description are 64 buffers, 64
framebuffers and 64 total pending and unread events; each dumb buffer is at most 64 MiB.

Presentation copies the selected buffer into the private Honoka canvas and
notifies the compositor. A flip event acknowledges that software transfer,
not a physical display vblank. Its timestamp is monotonic. There is no new
sleep, busy wait or Kernel/HAL change. DIRTYFB validates its clip list and
copies the individual damaged rectangles; an empty list means the full screen.
Distant clips do not copy unchanged pixels between them, and consecutive
scanlines reuse a source-page lookup while they stay on the same page.
The source pages are already shared with Alter, so presentation uses local
copies rather than Alpha process-memory-copy RPCs. Damage is published through
Honoka's shared queue. Each batch updates the tail once after all copies
and sends one notification. When the free slots cannot hold a complete
batch, a single synchronous invalidation covers the union. Only the
requested pixels are copied. Sparse pages are materialized on demand.

The Linux legacy cursor uses one tightly packed 64 × 64 premultiplied
ARGB8888 image. Uploads wait for prior DMA-BUF writers and snapshot the
selected bytes before replacing the image. Moves use signed top-left
coordinates. The hotspot is metadata. A zero handle with CURSOR_BO
hides the image. Only the master can set or move it. Closing the GEM
handle does not hide a snapshot. Dropping master, removing the current
framebuffer, disabling the CRTC or closing the last description erases it.

Alter composites the image in software onto the session canvas. Moves
restore the saved background without resampling unrelated changes to
the primary buffer. Primary damage refreshes the saved pixels where it
intersects the cursor. A move excludes fully transparent padding and
publishes both affected regions with one notification. There is no
physical cursor or separately enumerated atomic cursor plane.

The virtual CRTC follows the session's 60 Hz monotonic clock. Query
DRM_IOCTL_CRTC_GET_SEQUENCE for the last boundary. Queue an absolute or
relative target with DRM_IOCTL_CRTC_QUEUE_SEQUENCE. NEXT_ON_MISS advances
a missed target to the next boundary. The descriptor becomes readable
with a DRM_EVENT_CRTC_SEQUENCE containing the requested cookie, 64-bit
sequence and scheduled timestamp. The flip sequence refers to the same
clock, so two software flips in a refresh interval may share a sequence.
Only outstanding events participate in the deadline index. The clock
continues across virtual modesets and does not measure physical scanout.

For legacy DRM_IOCTL_WAIT_VBLANK, CRTC index zero supports queries,
blocking waits, EVENT and NEXTONMISS. Absolute 32-bit targets are
resolved in the closest epoch. A blocking call uses the existing
readiness deadline and writes the sampled sequence and timeval at wake.
The event path delivers DRM_EVENT_VBLANK through the same per-open
queue as sequence and flip events. Other CRTCs and Unix signal delivery
are unsupported.

Enabling DRM_CLIENT_CAP_UNIVERSAL_PLANES exposes the primary plane.
DRM_CLIENT_CAP_ATOMIC also exposes the fixed-mode plane, CRTC and
connector properties. MODE_ID accepts a blob matching the advertised
mode. Each open may own 64 blobs across both mode and damage types.
FB_DAMAGE_CLIPS accepts an immutable snapshot of 1 to 256 drm_mode_rect
entries in integer framebuffer coordinates. Every rectangle must have
positive area inside the mode. The active binding retains both blobs
after userspace drops its references. Only damage supplied by the
current commit limits the copy. Omitting damage, changing mode,
regaining master or recovering from a transfer error forces a full
frame. The virtual display uses one canvas across framebuffer IDs.

IN_FENCE_FD accepts a sync_file including merged fences. With -1 or
no explicit input, wait on existing DMA-BUF writers. TEST_ONLY validates
the input, writes -1 to a requested output and never waits. An actual
commit snapshots its dependencies and request before parking. Concurrent
display changes invalidate a sleeping request with EBUSY. OUT_FENCE_PTR
accepts the address of an int and returns a close-on-exec sync_file with
the virtual transfer completion timestamp. It does not wait for Honoka
composition. Legacy SETCRTC, PAGE_FLIP and DIRTYFB also snapshot
outstanding writers to the selected framebuffer on PRIME. Only a
caller that needs to wait retains the validated packet and damage
clips. A later mode change or queued atomic update prevents stale
display work from completing. Disabling an output or dirtying an
inactive framebuffer does not read from it or wait for a writer.

A nonblocking commit returns a close-on-exec output descriptor if
requested. The supervisor stores the input snapshot, mode, framebuffer,
damage data and completion cell. It retains no caller pointer. One
pending update per virtual CRTC reserves the event slot and pins the
framebuffer until publication. Conflicting updates and loss of master
return EBUSY. Later implicit writers wait for this reader through the
DMA-BUF reservation, even without a requested output. Closing the last
card description fails the queued output with EIO. An input or copy
failure signals an error without producing a successful flip event.

A test commit checks the entire request before any display update.
An actual commit with a flip event uses the same completion queue
as legacy page flips. The virtual card supports XRGB8888 at the
session size. It rejects scaling, cropping, hardware cursors,
GEM global names and dynamic mode changes. See the
[libdrm atomic test](../graphics/README.md#atomic-virtual-kms).

### VirtGPU discovery

With graphics permission, a client can enumerate `/dev/dri`, read
`/sys/class/drm/renderD128/dev` and open `/dev/dri/renderD128` (226:128)
without a launcher, a card fd or DRM master. Alter checks the Venus
capset of the registered service before exposing the device. The render
node reports `virtio_gpu` and supports VirtGPU GETPARAM, GET_CAPS,
CONTEXT_INIT, resource creation and submission. A display-only endpoint
does not enable it.

The first open creates a queue for the graphics session. Each client
has its own DRM file, handles and context. Last-session cleanup releases
the provider. Buffer mappings and pending fences retain their own
references. Render-only opens never allocate a display. The separate
card0 endpoint handles Xorg KMS, inherited framebuffer output and input.

The service distinguishes a shareable resource from a CPU mapping.
A nonzero HOST3D allocation with only USE_SHAREABLE can be attached
to another authorized render context. It still consumes its full
byte quota. VirtIO skips the BAR reservation and MAP_BLOB. The
supervisor receives a resource ID with zero page addresses. As in
[Linux VirtGPU](https://github.com/torvalds/linux/blob/master/drivers/gpu/drm/virtio/virtgpu_vram.c),
the map ioctl supplies an offset but mmap rejects device-only storage
with EINVAL. A PRIME round trip cannot make it CPU-visible. Software
KMS and DMA_BUF_IOCTL_SYNC require CPU-visible storage as well.

The optional [CPU worker](../../thirdparty/venus/README.md) registers a
private transport for software rendering tests. A worker control fd
cannot replace an active service queue. Closing the worker invalidates
that transport without redirecting the application to another device.

## Checks

```sh
cargo test --manifest-path tests/native-performance/Cargo.toml \
  --target-dir target --target aarch64-apple-darwin \
  --test linux-drm --test drm-damage-queue --test linux-readiness -- --test-threads=1
```

The host tests exercise production ioctl encodings and handlers, ownership,
master exclusion, events, copy failures and exact dirty-rectangle copying with
zero Alpha copy RPCs. The readiness suite also checks
retention through the real memfd collector and the existing blocking-read
wait. Native graphics and memory IPC are mocked.
`drm-damage-queue` also exercises the production shared queue with the actual
protocol capacity, including overflow RPCs, wraparound and failure retention.

The freestanding `drm.c` fixture exercises guest ioctls, shared mmap, software
modeset, flip, poll/event read, a 256-rectangle DIRTYFB batch and teardown inside
a negoto context. The batch's final blue square can also be checked on the
native display independently of guest framebuffer queries:

```sh
python3 thirdparty/tinycore/build.py --offline --no-shared-linux \
  --with-tests --image --output-dir out/linux-kms-network/tinycore
python3 tests/negoto/qemu-smoke.py \
  --image out/linux-kms-network/tinycore/nanami-tinycore.img \
  --kms-network --net user --smp 4
```

The same probe runs Tiny Core's unmodified `/bin/ping` against QEMU's
gateway and a DNS lookup of `example.com`, checks zero exit status through
negoto, and checks the DHCP resolver (10.0.2.3). DNS requires a working host
resolver/network; external ICMP is not a pass condition because QEMU user
networking can restrict it independently of the guest API. Snapshot mode
preserves the source image. Set both `TMPDIR` and `QEMU_TMPDIR` to a private temporary directory and
remove it after copying desired logs.

## Shared CPU buffers

With graphics enabled, /dev/udmabuf supports single-region UDMABUF_CREATE
for shrink-sealed RAM files. A DMA-BUF fd can travel over SCM_RIGHTS, map
shared pages, query the size and synchronize CPU access to coherent RAM.
It retains the exported region through descriptor aliases and queued rights.
These exports are independent of the KMS card. See the
[Venus fixture](../graphics/README.md) for an end-to-end example.


The [PRIME ioctls](https://docs.kernel.org/gpu/drm-uapi.html) share coherent
DMA-BUF ranges, up to the same 64 MiB limit as dumb buffers. Export accepts
DRM_CLOEXEC and DRM_RDWR. Without DRM_RDWR, write access is denied through
mmap, mprotect, re-export and imported GEM handles. Repeated imports of
the same range and permissions resolve to an existing live local handle.
ADDFB2 validates the single XRGB8888 plane's offset, pitch and last pixel
against that range. The descriptor carries neither dimensions nor a pixel
format. A protected view can be displayed without granting a CPU write map.

The KMS Vulkan fixture creates a dumb buffer on a separate open, exports it
and closes the donor before importing it twice. It maps both the DMA-BUF and
receiver GEM handle, installs a framebuffer and closes the fd and handle.
The mapped pixels must agree, the flip must deliver its completion event and
an external observer must see the test triangle.

## DRM synchronization objects

The [Linux syncobj interface](https://docs.kernel.org/gpu/drm-uapi.html)
uses per-description handles. The CPU backend implements binary creation,
reset and signal, timeline signal and query, waits with absolute monotonic
deadlines, and opaque handle to fd conversion in both directions. The limits
are 256 handles per open and 256 points per array. All targets are resolved
before a signal. A blocked thread retains its own point snapshot and object
references until completion, interruption or exit. The existing Alter
readiness loop wakes it on a synchronization event or timer expiry.

These syncobjs represent completed CPU work. No syncobj to sync_file
conversion, deadline hints, TRANSFER or SYNCOBJ_EVENTFD are implemented.
VirtGPU EXECBUFFER can separately return a pollable completion fd.
See the [guest syncobj test](../graphics/README.md).
