# Nanami User-space API and Libraries

`nanami/servers` contains boot services, rootfs applications and reusable
user-space libraries. There is no umbrella `sdk/` directory.

## Layout

```text
servers/
  boot-list, system-list, session-list   # Startup manifests
  core-services/                        # Boot services and manager-selected drivers
  apps/                                 # Upper services and apps
  uapi/                                 # nanami-uapi: dependency-free no_std ABI
    include/                            # Public C++ headers
  targets/{x86_64,aarch64}/              # Target JSON and linker scripts
  libs/
    nanami-runtime/                     # Entry, allocator, OS requests and IPC
      arch/                             # Architecture-specific C++ runtime/ABI
      cpp/                              # C++ implementation
    nanami-client/                      # Typed service clients
    ...                                 # Reusable subsystem implementations
```

## Dependency Direction

```text
nanami-uapi <- nanami-runtime <- nanami-client <- applications/services
      ^              ^
      |              |
    Alpha        C++ runtime uses uapi/include
```

- `nanami-uapi` owns request/response numbers, flags and wire value types.
  It has no allocator, IPC execution or kernel-ABI crate dependency.
  Alpha and native clients share the same OS definitions.
- `nanami-runtime` implements native entry/exit, diagnostics, allocation,
  capabilities, OS requests and IPC. It re-exports UAPI values needed by callers.
- `nanami-client` implements registration/connection and typed wrappers for
  block, VFS, exec, terminal, POSIX, graphics, input, timers, RTC, power,
  device management and networking. Protocol values are re-exported from UAPI,
  not copied into client implementations.
- Other `libs/` crates contain subsystem implementations, not the public ABI.

Rust package names use hyphens; imports use underscores
(`nanami_runtime`, `nanami_client`, `nanami_uapi`).
The wire numbers and Linux/FreeBSD guest ABIs are unchanged by this split.

## Graphics dependencies

Run `cargo xtask servers --arch x86_64 --graphics` to build the graphics
components independently of a guest root filesystem. The ordinary
target builds without the optional upstream libraries. The
[Debian disk command](../../thirdparty/debian/README.md#build-a-disk)
passes this feature automatically.

- [intel-graphics-server](core-services/intel-graphics-server/mesa/recipe.toml)
  builds its private ANV and HasVK archives with the Venus renderer.
- Alter depends on [nanami-venus](libs/nanami-venus/native/recipe.toml)
  for the native client. Its Linux and FreeBSD guest ICD build scripts
  live under [Alter](apps/alter/shared/mesa/).
- [Honoka](apps/honoka/README.md#optional-vulkan-composition) checks
  renderer availability before it starts the native Vulkan worker.
- [WebGPU](apps/alter/linux/workers/webgpu/README.md) is a separate
  Linux worker. Its Cargo manifest opts out of native service packaging.

The [source registry](vendor/graphics.toml) pins shared archives. Each
component declares its commands, inputs and outputs in its own TOML file.
The [build helper](../../xtask/foreign.py) uses Docker on Apple Silicon
and on Linux with Docker installed. Linux x86_64 can also use local
tools. Set `NANAMI_BUILD_BACKEND` to `docker` or `native` and
`NANAMI_BUILD_CACHE` to override `out/dependencies`. The native builds
and Docker builds have separate cache keys. Only the component selecting
a library links it. At runtime the driver manager discovers the hardware
and the driver verifies readiness before accepting a render session.

## Components and Packaging

Boot services and manager-selected hardware drivers live in `core-services/`.
Their binaries and the architecture-specific `boot-list` are packaged in
Rust-generated `initramfs.cpio`. Driver Manager selects platform PCI, timer,
storage, input, display, audio and network-device drivers. The ext2-server and
system-manager consume the mounted filesystem. In particular, `fb-server`,
`ps2-server` and `virtio-net` are no longer unconditional rootfs services.
PS/2 is gated by the FADT controller-present flag and status-port presence read. Supported Intel NICs select
`intel-net` (e1000e/I219 and igb/I211 backends), using the same `net-device`
SHM/batch/notification protocol as virtio networking. Only one network-device
provider is published; see its [hardware guide](core-services/intel-net/README.md).
`system-list` starts logical services, including input distribution, the network
stack and Honoka, which connect to those selected hardware providers.

The [audio service](../../docs/audio.md) accepts interleaved PCM frames.
`libs/nanami-audio` handles IPC for playback providers, including
`core-services/intel-hd-audio-server`. Native clients use
`nanami_client::audio` and Alter/Linux exposes the selected profiles via ALSA.

On x86_64/pc99, `pci-server` owns configuration I/O and caches enumeration.
Clients use `nanami-client::pci`; DMA, MMIO and packet/block data paths remain
direct. `intel-graphics-server` selects its backend by PCI ID; the first backend
implements inherited-mode Gen9 scanout with GGTT-backed double buffering,
VBT-aware active-output discovery and monitor EDID over GMBUS/I2C-over-AUX.
Honoka submits one vblank flip per composed frame on this backend. Monitor
queries are read-only. The optional Gen9 refresh control has a narrower
[set of supported configurations](../../docs/gpu-linux-kvm.md#opt-in-refresh-selection-on-a-single-gen9-core-display).
Other display configurations use `fb-server`. See
[device drivers](../../docs/device-drivers.md) for the protocol, ownership rules,
supported modes and validation limits.

The display providers also implement `gpu-service`, the common synchronous
buffer/fill/copy/present protocol in `nanami-uapi::gpu`, with typed wrappers in
`nanami-client::gpu` and provider validation in `nanami-gpu`. Gen9 uses a private
PPGTT/Execlists BCS context after a scratch self-test; the framebuffer provider
implements CPU fallback with zero hardware flags. Honoka accelerates large
opaque fills, background copies and native presentation while keeping CPU
text/alpha/cursor rendering. See [GPU service](../../docs/gpu.md) for wire details,
failure ownership and model-versus-hardware validation boundaries.

`virtio-gpu-server` is a third provider for modern PCI `1af4:1050` displays.
It implements standard virtio 2D resource/backing/transfer/scanout commands via
a fenced split queue. Shared CPU/DMA surfaces avoid an extra presentation copy;
fill/copy use the CPU and accelerated flags remain zero. Driver Manager selects
it automatically on QEMU; normal x86_64 `xtask run` now uses virtio-vga, with
`--gpu std` available for GOP fallback.

Rendering is negotiated independently. A Venus-capable service supplies
the capset, contexts, shared buffers and fences. The native client lives
in [nanami-venus](libs/nanami-venus). [Alter](apps/alter/README.md#render-devices)
implements the Linux and FreeBSD DRM ABIs, including VirtGPU discovery.
An opt-in Honoka build uses Vulkan for composition. The VirtIO backend
can forward commands to a host renderer. The experimental Intel backend
links private Mesa libraries into the graphics server. See the
[validation results](../../docs/gpu-acceleration.md#where-to-resume)
for the separate hardware, software and model checks.

Normal services/apps under `apps/` are installed into ext2 `/bin`.
Nested paths join with `-`: `apps/alter/linux` becomes `/bin/alter-linux`.
Rust binaries are discovered from Cargo manifests. Freestanding x86_64 C++
apps use declarative `nanami-app.toml` manifests, not Makefiles:

```toml
name = "cpp-hello"
sources = ["src/main.cpp"]
```

xtask invokes Clang/LLD directly, linking the shared runtime and matching target
script. AArch64 currently omits the x86-only PCI, Intel graphics/Ethernet, PS/2, virtio-net,
ACPI/AHCI/HPET/PIT services and C++ sample.

The headless AArch64 configuration has no timer provider yet. Alter/Linux can
register and handle non-clock work without one; clock-dependent operations
resolve the timer on demand and return an error while it is absent, rather than
blocking the boot manager in a high-priority retry loop.

## Build

Run from the repository root:

```text
cargo xtask servers
cargo xtask servers --arch aarch64
cargo xtask rootfs --rootfs out/new-ext2.img
cargo xtask build --rebuild-rootfs
cargo xtask run
```

`servers` builds all native components and the initramfs; `rootfs` packages
previously built applications using the reusable `crates/ext2-image` library.
The complete `build` task also builds `nanami`'s `alpha` executable using its
own boot linker script, then stages it as the ignored `nanami/alpha.elf` input
to the init Booter build. Use `cargo xtask build` to regenerate both phases;
building servers alone does not update an already embedded Alpha executable.
The complete image also packages the common Alpha ELF as `./nanami/alpha` for
externally configured child launches. `--boot-list PATH` supplies First Alpha's
configuration, and repeatable `--boot-module PATH` adds regular files under
`./modules/<basename>`; duplicate names and wrong-architecture ELF modules are
rejected. Explicit module paths are not restricted to `bin/`, and ambiguous bare
executable names fail instead of silently selecting another directory's file.
See the [root README](../../README.md) for payload directories, bridge options,
macOS/Linux prerequisites and image-overwrite rules.

## Registry API migration

Registration and lookup use externally supplied names (1..24 UTF-8 bytes), not
Service-kind numbers. The core rejects replacement of an existing name by a
different owner/endpoint and accepts exact registration retries. It still
returns local owner PIDs for existing shared-memory APIs; those are not global
domain identities or a replacement for connection authority.

Rust `service_info_by_ordinal` now returns `ServiceInfo` with the actual name;
the former `(pid, fixed-kind)` result and `SERVICE_KIND_*` constants are removed.
Rebuild native clients/rootfs images together with Alpha for the changed list
wire format. Existing images are deliberately not rewritten by `build`.

C++ components can use `register_service(name, service_slot)` and
`connect_service(name, destination_slot, &owner_pid)`. The old net-device
convenience wrapper delegates to name registration rather than sending the
obsolete numeric-kind request. A retained connection is still direct IPC;
these legacy connections do not add an Alpha proxy or implement Provider exchange.

Managed stateless-control Services use the additive Rust
`nanami_runtime::service` API: register a Provider, explicitly publish it from a
`services=1` configuration component, and connect to a `Connection` containing
ServiceId, SessionId and a WRITE-only endpoint (not a Provider PID). `Receiver`
handles cooperative quiescence after replying to accepted calls. The manager
prepares a compatible successor, quiesces, waits for acknowledgement, then
commits. Existing handles keep the same endpoint; ordinary requests do not
traverse Alpha. Legacy connect rejects managed names rather than granting RW
client authority. See the
[managed lifecycle](../../docs/architecture.md#managed-services-and-cooperative-receiver-exchange)
for commit/failure behavior, supported scope, limits and quarantined reclamation.
C++ clients have `connect_managed_service` returning `ServiceConnection` and
`close_managed_session`; the endpoint can be used by compatible stateless protocol
calls. Neither SDK presents the Session identifier as a Provider PID.

External `@import <child-label> <local-alias> <source-name> <connection-limit>`
entries delegate only named managed stateless-control Services to a Child Alpha.
Clients keep using `service::connect` / `connect_managed_service` in that child's
namespace. An imported connection's local SessionId is a close handle; the
upstream Provider observes the separately scoped shared import Session badge.
No PID-based shared-memory or notification API is implicitly forwarded.
See [Explicit Service Imports](../../docs/architecture.md#explicit-service-imports)
for authority, accounting and reclamation limits. Rebuild the common Alpha ELF
and Booter together for AlphaEnvironment ABI version 2.

`Receiver::register_buffered` opts into the opaque managed-buffer profile (2).
`create_buffer(SessionId, bytes)` grants a client-local view (up to 64 KiB);
`session_buffer(SessionId)` returns the current Provider's view of that same
backing. These are Session-authorized operations, not peer-PID lookup. No Frame
capability is delivered to either process. New Provider mappings are installed
before receiver commit; abort restores the old VAs. An attached buffer currently
requires whole-Service quiescence before closing, and its backing/quota stays
charged. C++ clients use `create_session_buffer` / `session_buffer` with
`SessionBuffer` outputs. Imports, legacy Notification subscriptions, DMA and private
application-state migration are not part of this profile. See
[Opaque Managed Session Buffers](../../docs/architecture.md#opaque-managed-session-buffers).

`Receiver::register_buffered_events(interface, receiver, management, event)`
opts into profile 3: the same local buffers plus a stable pending-work
Notification. Rust `connect_event` / C++ `connect_session_event` grants a
WRITE-only client handle. Work NOTIFYs go directly to the current Provider;
Alpha neither proxies events nor interprets queue cursors. The runtime/Alpha
withdraw old visible and PCB-held event aliases before data/control handover,
then seed a rescan before activating the successor. See
[Managed pending-work Events](../../docs/architecture.md#managed-pending-work-events-and-retained-queue-state).

## Adding a Component

See the [Application Guide](../../docs/application.md) for entry code, Cargo
layout, startup manifests and verification.
