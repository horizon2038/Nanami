# Native WebGPU worker

[Build and boot tests](../../tests/graphics/README.md#webgpu-on-alterlinux)
use a separate Cargo manifest so the target OS never needs Rust std.
The wgpu dependency enables only Vulkan, std and WGSL. The worker uses
the first adapter exposed by the chosen ICD. Restrict VK_DRIVER_FILES
in the launch environment and check the returned device identity.
The reference script and probes explicitly require software rendering.

## Calling from native Rust

Use [nanami_venus::webgpu](../../nanami/servers/libs/nanami-venus/src/webgpu.rs)
with a fresh Alter graphics launch of webgpu-worker. The launcher owns the
control mapping, worker process and timer port. Reserve notification slot
31 and window slot 27. The [example](../../nanami/servers/apps/alter/src/native.rs)
creates an adapter query, a render target and a sequence of draws. After a
draw succeeds use pixel(x, y) to read a BGRA word, or present() to copy
the result to a native Honoka window. Keep the returned surface alive
until the consumer has displayed the frame. Reap the worker on all paths.

The application supplies one WGSL module with one vertex and one fragment
entry point. The primitive topology is triangle list. The render pipeline
has no user bindings or vertex buffers. The optional single compute entry
point sees the resulting BGRA8Unorm attachment at group 0 binding 0 as
read-write storage. Rows align to 256 bytes. The caller selects the clear
color, vertex count, instance count and optional dispatch dimensions.
One worker owns one target and one submission can be outstanding. There
is a 4080-byte shader limit and a 1 MiB limit on the padded output.
WebGPU validation errors abort the isolated session. This subset lacks
general resource binding, multiple queues and JavaScript bindings.

## Transport and ownership

The worker registers ABI 4 of the private graphics worker interface with
a shrink-sealed two-page memfd. The first page carries requests, the
second holds adapter information. A matching native application uses
a typed attach and publishes a command by sequence number and length.
The supervisor checks the launcher, worker session, sequence and maximum
size. The worker snapshots the command once. See the [wire contract](../../nanami/servers/uapi/src/alter/webgpu.rs).

The worker submits to wgpu's Vulkan backend, waits for its map callback
and copies the mapped buffer to a separate sealed allocation shared with
the launcher. The supervisor publishes completion with release ordering.
The client sleeps on its private notification with a deadline. No frame
data passes through the IPC payload. Native Venus and wgpu both use this
mapping and notification infrastructure. wgpu opens the selected Vulkan
ICD inside the Linux ABI worker. It bypasses the native Vulkan command
encoder. The software path additionally copies presented pixels into
Honoka's logical framebuffer.

Run the worker tests with an installed Lavapipe ICD. The additional
render-only shader verifies a non-aligned width and a multi-page result.

```sh
VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json \
  cargo test --manifest-path thirdparty/webgpu/Cargo.toml --locked --release \
  --bin webgpu-worker -- --include-ignored
```
