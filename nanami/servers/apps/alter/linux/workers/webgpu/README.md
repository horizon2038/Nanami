# Native WebGPU worker

The [worker](worker.rs) and its Cargo build run under the Linux ABI.
The Cargo manifest excludes the helper from the A9N service payload.

[Build and boot tests](../../../../../../../tests/graphics/README.md#webgpu-on-alterlinux)
use a separate Cargo manifest so the target OS never needs Rust std.
The wgpu dependency enables only Vulkan, std and WGSL. Restrict
VK_DRIVER_FILES in the launch environment and check the adapter identity.
The default probe uses Lavapipe. For hardware use
`alter -g --native-webgpu-service /alter/linux/bin/busybox sh /bin/alter-virtgpu.sh service native-webgpu`.
This selects the guest Venus ICD and requires an integrated or discrete
adapter with nonzero vendor and device IDs. The Intel boot test additionally
matches the physical PCI device and measures its render engine.

## Calling from native Rust

Use [nanami_venus::webgpu](../../../../../libs/nanami-venus/src/webgpu.rs)
with a fresh Alter graphics launch of webgpu-worker. The launcher owns the
control mapping, worker process and timer port. Reserve notification slot
31 and window slot 27. The [example](../../../src/native.rs)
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
size. The worker snapshots the command once. See the [wire contract](../../../../../uapi/src/alter/webgpu.rs).

On integrated and CPU adapters offering MAPPABLE_PRIMARY_BUFFERS, the
compute pass writes directly to the readback buffer. Other adapters
keep storage device-local and copy after compute. Render-only commands
always copy the texture directly to the readback buffer.

The worker submits to wgpu's Vulkan backend, waits for its map callback
and copies the mapped buffer to a separate sealed allocation shared with
the launcher. The supervisor publishes completion with release ordering.
The client sleeps on its private notification with a deadline. No frame
data passes through the IPC payload. Native Venus and wgpu both use this
mapping and notification infrastructure. wgpu opens the selected Vulkan
ICD inside the Linux ABI worker. It bypasses the native Vulkan command
encoder. With `--gpu-service`, the root worker uses REGISTER_GPU before
adapter enumeration. The private WebGPU control queue and the worker's
ordinary Venus render node have separate brokers. The render node can
only use the supervisor's GPU service. A missing service or a CPU-only
adapter fails the hardware request. Both paths still read back each
result for validation. The visual check commits the final, unmodified
triangle to Honoka separately.

Run the worker tests with an installed Lavapipe ICD. The additional
render-only shader verifies a non-aligned width and a multi-page result.

```sh
VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json \
  cargo test --manifest-path nanami/servers/apps/alter/linux/workers/webgpu/Cargo.toml --locked --release \
  -- --include-ignored
```

### Profiling

Build the Linux binaries with `--features profile`. To obtain stage times
on the Nanami serial console also build the native launcher with
`NANAMI_WGPU_PROFILE=1`. It requests cumulative counters once after 64
draws, before the extra presentation draw. Both builds must enable this
optional query. Completion time can overlap the calling thread and its
validation, especially with one vCPU. The standalone fixture's callback
validates pixels while the worker's callback copies them to shared output.

To measure the Linux fixture on one and four allowed CPUs use the
following command. Pass `--reference /path/to/old/webgpu-check` to
alternate two builds. For software select `--driver lvp` and its ICD.

```sh
python3 tests/graphics/webgpu/measure.py nanami/servers/apps/alter/linux/workers/webgpu/target/release/webgpu-check \
  --driver intel --icd /usr/share/vulkan/icd.d/intel_icd.json \
  --render-node /dev/dri/renderD128 --cores 1 4 --runs 9
```
