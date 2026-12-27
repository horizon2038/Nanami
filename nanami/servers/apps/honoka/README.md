# Honoka Compositor and Window Manager

Honoka is Nanami's native compositing desktop and window service. It runs as a
user-space process and registers `honoka-service` through Alpha's service
registry.

## Responsibilities

- map and compose the framebuffer provided by `fb-server`;
- create and destroy client windows;
- share a logical framebuffer with each client;
- render rounded window frames, title bars, close buttons, shadows, and titles;
- alpha-compose translucent client content;
- track focus, z-order, dragging, and close requests;
- render the desktop wallpaper, top bar, clock, and cursor;
- consume input from `input-server`;
- load desktop configuration and themes from the ext2 root filesystem;
- process damage notifications without redrawing unchanged regions.

## Data Flow

```text
fb-server shared framebuffer
  <- Honoka compositor
       <- per-window shared logical framebuffer
       <- client damage notification

ps2-server -> input-server -> shared input queue -> Honoka
```

Clients specify drawable content dimensions. Window decorations are outside the
client framebuffer and remain compositor-owned.

## Themes and Assets

Source assets are stored under `assets`:

- `assets/themes/config` selects the theme;
- `assets/themes/*.theme` contains theme values;
- `assets/wallpapers` contains desktop backgrounds;
- `assets/fonts/hack.ttf` is the bundled UI font.

The rootfs image builder installs the configuration and theme files under
`/.honoka`. Themes are data files rather than hard-coded compositor palettes.

The Hack font license is preserved in [licenses/hack.md](licenses/hack.md).

## Client Protocol

The typed protocol lives in
`nanami/servers/libs/nanami-client/src/gfx/honoka.rs`. A client connects to
`honoka-service`, creates a window, attaches its framebuffer and event queue,
draws content, and submits damage or a present notification.

Reference clients include the shell, performance monitor, image viewer,
`honoka-client`, and `eg-test`.

### Window cursors

The window owner can use `honoka_attach_window_cursor` once to obtain
a 16 KiB staging area. Write a 64×64 premultiplied ARGB8888 image with
transparent padding, then call `honoka_set_window_cursor` with a hotspot
inside that image. The caller can reuse the staging area after the
reply. Both peers release their respective mappings on window teardown.
An empty image or a `None` hotspot restores the native arrow.

Honoka selects the topmost window under the pointer and uses its private
image snapshot only over visible content. Native decorations, drags and
windows without a shape retain the arrow. Ownership checks use the full
window id and sender identity. The client never supplies screen
coordinates. Repeating the same shape and hotspot avoids a display
upload. Pointer motion still uses one coordinate message per batch on
a hardware plane. Without a plane the compositor restores and repaints
the old and new bounds. A legacy plane without hotspot support keeps
its native arrow.

## Build

From the repository root:

```bash
cargo xtask build --rebuild-rootfs
cargo xtask rootfs --rebuild-rootfs
```

Compositor changes must be verified in QEMU at the configured desktop
resolution. Check full-screen composition, cursor movement, window dragging,
transparency, repeated text updates, and close/reap behavior.

## Optional Vulkan composition

The standard build blends translucent content on the CPU. With
`cargo xtask build --graphics`, including the unified Debian image, Honoka
queries the registered render service once before starting its child.
It uses the native Vulkan path for a verified local renderer or a
Venus forwarding endpoint. A display-only service keeps the CPU path
without starting a renderer. A forwarding endpoint still needs a host
device check to establish whether hardware executes its commands.
Set `NANAMI_HONOKA_VULKAN_DRIVER=cpu` when building a CPU composition
control with GPU applications enabled.

For the separate software worker test, build the [native Venus libraries](../../../../docs/gpu-venus.md)
and include the matching Linux renderer, virglrenderer, Vulkan loader and
ICD in the graphics root. Set both variables for the image build.

```sh
export NANAMI_VENUS_NATIVE="$PWD/out/venus-native"
export NANAMI_HONOKA_VULKAN_ICD=/usr/share/vulkan/icd.d/lvp_icd.json
```

The ICD path is an absolute path inside Alter/Linux. The example selects
Lavapipe and runs on the CPU. Only enable this path with a trusted renderer
and graphics root. A compromised renderer can see the submitted pixels.
Check the device type and vendor in the `honoka.venus` serial record.
`nanami-info display --profile vulkan` queries the completed tile and
pixel counts for the attached worker. Display transfer capabilities are
independent of the Vulkan renderer.

Honoka starts a dedicated native launcher through exec. The Linux
render-only session uses the same DRM worker protocol without a second
desktop window. Honoka accepts one attach from its child's authenticated
PID after Vulkan initialization. The resulting 512 KiB shared region
holds two packed RGB spans and a cache-line header. Each side release
publishes its sequence after writing its data. Notifications wake the
other process and the acquire load verifies the exact sequence. No
client or display mapping is granted to the worker.

For the top intersecting translucent window, Honoka snapshots the
affected source and background rows before returning to the service
loop. The worker submits the compute blend and returns the resulting
pixels after the fence signals. Honoka then draws the cursor and drag
outline, and presents the original damage once all affected rows are
ready. New damage is queued independently. Pending jobs retain only
the permanent canvas destination, so a client can detach or resize
its source during execution. On a missed 250 ms deadline the CPU redraws
the in-flight band and handles new damage while the worker still owns
the mailbox. Only a matching successful completion permits reuse. Its
stale pixels are discarded and excluded from both counters. An error
or another five seconds without completion disables the worker.
Startup, lower layers, opaque copies, decorations and unsupported
formats use the existing CPU paths. This is a staged implementation
with extra copies and a single in-flight tile per display.

For a KVM test add `--expect-honoka-vulkan` to the Alter/Linux smoke
test with `--native-vulkan` or `--native-webgpu`. Add
`--honoka-idle-seconds 31` to cross the renderer's idle poll deadline.
The test verifies the independent display capture, worker identity and
progress of composition counters before and after the client. Use
`--profile-composition` for a repeatable translucent shell workload.
Build with `NANAMI_HONOKA_VULKAN_PROFILE=1` to report mean nanoseconds
per 64 tiles. Honoka measures preparation, response and copy back.
Within that response time the worker measures upload, Vulkan submit
through fence completion, and readback. Do not add the two sets of
measurements. The services share no profiling counters.
