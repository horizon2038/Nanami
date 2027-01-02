# Nanami Releases

## v0.14.0

- Negotiate USB 3 root transfers up to 4 MiB on xHCI 1.x. Larger reads and writes use separate DMA windows when available. USB 2 retains the 64 KiB limit.
- Overlap sequential ext2 reads and writeback, batch contiguous file growth and preserve the ordering of data and metadata flushes. Alter/Linux reports the completed part of a write when a subsequent request fails.
- Reduce the cost of shared memory, fork, timers and event delivery for Linux applications. Improve allocation and reuse of GPU buffers on systems with fragmented RAM.
- Improve Intel render recovery, Venus resource lifetime and full-screen presentation through DRI3 and KMS. The standard Debian desktop sessions now select the available graphics path. The separate `-gpu` launchers have been removed.
- Add [incremental Debian disk updates](https://github.com/horizon2038/Nanami/blob/v0.14.0/thirdparty/debian/README.md#update-nanami-on-an-existing-disk) for native services and applications. Use `./thirdparty/debian/build.py update` on a detached disk, or add `--app alter-linux` for just the supervisor.
- Support `sudo`, `passwd` and APT in the Debian user sessions. Fresh Debian disks start with the root password `admin` and an empty password for `nanami`. **Set both passwords before browsing or running untrusted programs.** See [account setup](https://github.com/horizon2038/Nanami/blob/v0.14.0/thirdparty/debian/README.md#passwords-and-package-installation).

The release images include native services, Alter and Negoto. Build [Debian and the optional browser and audio packages](https://github.com/horizon2038/Nanami/blob/v0.14.0/thirdparty/debian/README.md#browsers-in-xfce) separately. To pick up changes to the Debian packages, Mesa or launchers, build a new Debian disk.

The kernel remains A9N v0.6.1. The AArch64 image targets headless QEMU. The new storage paths were tested in QEMU. Physical USB throughput and full-HD video performance depend on the hardware and remain unverified.

## v0.13.0

- Add a hardware-independent PCM playback service. The first provider, `intel-hd-audio-server`, supports a 48 kHz stereo stream on x86_64. Alter/Linux exposes an ALSA playback device with interleaved writes, mapped buffers, polling and underrun recovery.
- Add optional Debian browser and audio packages and a regular-user Xfce profile. Start Chromium and Surf with their normal commands and use Web Audio through ALSA.
- Report unread bytes on UNIX sockets and preserve the user's ownership of socket files. Support single-node `get_mempolicy`, CPU affinity and guest thread and process clocks.
- Preserve the full guest framebuffer in Honoka. F11 can reveal all 1920×1080 pixels. Keep the native cursor aligned with Xfce during stalls and preserve button and drag events.
- Improve Intel graphics memory allocation and propagate Venus allocation errors. Keep unrelated Linux tasks running during GPU buffer teardown.
- Reduce the memory needed by large thread groups, reuse process slots and improve worker placement and wakeups on multiple CPUs.
- Make last-syscall exit diagnostics and successful network bind logs opt-in.

The standard images include native services and Alter. Debian and the optional Mesa libraries are built separately. The kernel remains A9N v0.6.1. The AArch64 image is for headless QEMU.

To build [Debian with Xfce and browsers](https://github.com/horizon2038/Nanami/blob/v0.13.0/thirdparty/debian/README.md#browsers-in-xfce) and [ALSA playback](https://github.com/horizon2038/Nanami/blob/v0.13.0/docs/audio.md) from a recursive checkout, run `./thirdparty/debian/build.py disk --with-browsers --with-audio`. Boot with `cargo xtask run --image out/debian/nanami-debian.img --audio`.

Browser support is experimental. Use trusted content. Guest CPU clocks estimate execution time from runnable intervals. The new audio driver and the browser fixes have been tested in QEMU. Physical Intel systems still need validation.

## v0.12.1

- Fix the AArch64 boot failure in v0.11.2 and v0.12.0. Alpha now tracks permanent heap and stack mappings separately, leaving the temporary frame slots available on systems with 4 KiB pages.
- Boot both release images in QEMU with one and four vCPUs before publishing. Check the handoff from Booter to Alpha, the root filesystem and the configured services.
- Support the xHCI controller in Ubuntu 24.04's QEMU and recognize interleaved service registration messages during SMP boot tests.
- Wait for the Nanami shell to regain input after compositor queries in the Debian GPU tests.
- Report the ext2 root filesystem capacity and the complete disk size in the Debian build output and `manifest.json`.

The kernel remains A9N v0.6.1. The AArch64 image is for headless QEMU. The standard images omit Debian and the optional Mesa libraries.

To build [Debian with Xfce for x86_64 UEFI](https://github.com/horizon2038/Nanami/blob/v0.12.1/thirdparty/debian/README.md#build-a-disk), run `./thirdparty/debian/build.py disk` from a recursive checkout. The default root is 2048 MiB. Use `--size-mib 4096` for a 4 GiB root. The same disk supports VirtIO Venus, the experimental Intel driver and framebuffer display. Direct GPU execution on physical Intel systems remains unverified. The [optional Xfce application validation issues](https://github.com/horizon2038/Nanami/blob/v0.12.1/docs/gpu-linux-kvm.md#stock-xfce-applications) from v0.12.0 remain open.

## v0.12.0

- Add GPU sessions, shared buffers, timelines and display transactions. Keep the firmware framebuffer available when native display setup is unavailable.
- Add Vulkan rendering through Mesa Venus, native swapchains and GPU composition in Honoka. Support OpenGL over Zink and a Vulkan-backed WebGPU integration.
- Expose VirtGPU render nodes through normal Linux and FreeBSD DRM discovery. Keep rendering independent of DRM master and the lifetime of a display file. Provide a single Debian trixie disk with framebuffer fallback and tests for Xfce, EGL, GLX, buffer sharing and synchronization.
- Add an experimental Intel Core Gen8 and Gen9 graphics driver, with platform detection, per-client address spaces, Execlists and private Mesa ANV and HasVK builds. Add display handoff, page flips and monitor diagnostics on supported Gen9 configurations.
- Verify Intel hardware rendering through VirtIO Venus on Linux KVM with one and four vCPUs. Direct execution on the Core i3-8100 and other physical Intel systems remains unverified.

The standard images include native Nanami services and Alter. They omit Debian and the optional Mesa libraries. The kernel remains A9N v0.6.1. To build the Debian disk with both native Venus and the experimental Intel Vulkan drivers, run `./thirdparty/debian/build.py disk` from a recursive checkout on Linux x86_64 or macOS arm64. The [same x86_64 UEFI disk](https://github.com/horizon2038/Nanami/blob/v0.12.0/thirdparty/debian/README.md#build-a-disk) also supports VirtIO Venus and the firmware framebuffer. Honoka starts its Vulkan compositor only when the render service accepts clients.

Debian's `glxgears` and `vkcube` both displayed motion on Intel through VirtIO. The [optional host validation tests](https://github.com/horizon2038/Nanami/blob/v0.12.0/docs/gpu-linux-kvm.md#stock-xfce-applications) still report unused Zink outputs and a memory binding error for a preinitialized image in `vkcube`.

## v0.11.2

- Deliver synchronous CPU faults directly to Alter/Linux signal handlers without consuming unrelated pending signals. Include the x86_64 trap number and page fault details or the AArch64 fault address in the signal frame.
- Preserve x87, SSE and AVX state across nested Linux signal handlers on x86_64, including handlers that use `SA_RESTORER`.
- Report the signal that killed a worker thread in the thread group's wait status, even if the leader already exited. Keep explicit exit codes such as `exit_group(139)` distinct from signal termination.
- Allow up to 253 file descriptors per `SCM_RIGHTS` batch on Unix sockets and accept `MSG_NOSIGNAL` on receive.
- Include the last trapped syscall in Linux exit and fault diagnostics. Report Unix socket disconnects once per endpoint and event.
- Add host regression tests for signal delivery, wait status and Unix sockets, plus x86_64 guest tests for nested signal handlers and page fault recovery.

The prebuilt images include native Nanami services and Alter. Debian and other guest programs require a custom rootfs. The kernel remains A9N v0.6.1.

## v0.11.1

- Route supervised sparse unmaps, initialized mappings, protection changes and deferred snapshot faults through the local Alpha worker. Batch page view revocations.
- Keep dense sequences of private loader requests and shared address space write faults close to the UtD receiver for a bounded time.
- Batch physical allocation accounting during process teardown while preserving ownership of unprocessed pages on failure.
- Coalesce sequential ext2 reads and metadata writes, retain more clean blocks and skip writes when cached contents match the durable copy.
- Reuse larger versioned ELF executables and place ext2 and virtio-net near the services that use them.
- Expand paired KVM benchmarks with CPU placement checks, fork and mapping lifetime measurements, and per-workload disk counters.

The prebuilt images include native Nanami services and Alter. Debian and other guest programs require a custom rootfs. The kernel remains A9N v0.6.1.

## v0.11.0

- Run Alpha workers on x86_64 application processors with separate address spaces, capability roots, stacks and IPC endpoints.
- Handle supervised fork, thread creation, process queries, kill, reap and private memory updates on the Alter controller's CPU. Serialize shared ownership changes across Alpha instances.
- Let eligible UtD receivers request anonymous page installation and bounded copy-on-write repairs from the guest's local Alpha.
- Keep independent anonymous page grants concurrent and batch contiguous scratch mappings.
- Add pinned CPU checks, fork and CoW isolation probes, and paired Linux and Alter/Linux macro benchmarks with validated JSON checkpoints.

The prebuilt images include native Nanami services and Alter. Debian and other guest programs require a custom rootfs. The kernel remains A9N v0.6.1.

## v0.10.0

- Add Under the Desk (UtD) syscall handling on x86_64. Threads sharing a Linux address space can answer identity queries locally.
- Serve Linux monotonic clock and clock resolution queries through the x86_64 vDSO.
- Defer physical allocation for private anonymous mappings, release untouched reservations with less IPC, and reduce fork overhead.
- Reuse cached file pages and map nearby pages on a fault within the same virtual memory area.
- Overlap ext2 reads with writeback and add optional asynchronous file synchronization across Alter, POSIX and ext2.
- Improve Linux file locking, process memory reporting, TCP receive handling and recovery from packet loss.
- Support fullscreen and maximized windows in Honoka and reduce first-login work on Debian Xfce desktops.
- Expand Nanami disk images and grow a flashed USB filesystem in place on macOS.
- Add syscall latency and throughput benchmarks with CPU placement checks, plus startup and page navigation tests for Surf.
- Collect the project guides and messaging protocol under `docs/` with a new documentation index.
- Update Spencer to use A9N v0.6.1 with `a9n_abi` 0.11.0 and `a9n-types` 0.6.0.

The prebuilt images include native Nanami services and Alter. Debian and other guest programs require a custom rootfs.

## v0.9.0

- Add Debian trixie console and Xfce guests, including a Docker-based bootstrap on macOS.
- Support virtual DRM/KMS and configurable guest display resolutions through Alter/Linux and Negoto.
- Expand Linux syscall and filesystem compatibility, including memory advice, residency queries, range writeback, file allocation, and change notifications.
- Improve process creation and executable loading, and fix private-page inheritance, page-table growth, and supervisor stack usage.
- Improve TCP receive capacity and recovery from lost segments.
- Correct USB storage cache flushing and ACPI shutdown on hardware.
- Replace fixed random data with hardware-seeded ChaCha20 for getrandom and process startup.
- Import shared Linux and FreeBSD payload directories recursively and support tar-based rootfs assembly.

## v0.7.2

- Optimize process creation and executable loading with bounded ELF caching, batched page cloning, and reusable supervisor mappings.
- Isolate Linux guests from native memory capabilities and share private read-only pages across x86_64 forks with safe write detachment.
- Index virtual-memory and physical-allocation bookkeeping, preserve active and deferred ownership, and safely reclaim aliased backing.
- Batch sealed-process exec capability retirement and prevent destructive exec failures from returning to the old image.
- Streamline syscall replies, cache session identity, and reduce AF_UNIX payload copies and redundant readiness scans.
- Reduce Tiny Core desktop startup helper work and fix shared-VM task priority to prevent single-core starvation.
- Expand native, sanitizer, SMP, memory-lifetime, and desktop restart regression coverage without changing the A9N Kernel or IPC fastpath.

## v0.7.1

- Reduce process-creation overhead with bulk fork mapping inheritance and batched private-page cloning.
- Reuse validated ELF snapshots within a bounded cache while preserving executable and interpreter lifetimes.
- Stream executable staging from current Frames and reuse bounded temporary mappings to reduce allocation, lookup, and mapping work.
- Reduce trapped-syscall reply data, avoid redundant AF_UNIX receive payload copies, and coalesce adjacent credential outputs while preserving validation and error semantics.
- Build Tiny Core's default desktop links into the rootfs instead of spawning helpers on every startup, while preserving session customizations.
- Expand memory, process-lifecycle, desktop-restart, and performance regression coverage without changing the A9N Kernel or IPC fastpath.

## Release CI

`.github/workflows/release.yml` follows A9N's annotated-tag release model.
Pushing a `vMAJOR.MINOR.PATCH` tag validates the annotation and checks that the
tag matches `nanami/Cargo.toml`. The reusable `build.yml` runs host regression
tests, builds both supported targets in Release mode, boots each with one and
four vCPUs, and uploads the artifacts. Once these checks succeed, the release
job publishes a GitHub Release using the annotated tag's message as its notes.

The build workflow also runs on pull requests, pushes to `main`/`develop`, and
manual dispatch. These runs upload build artifacts without publishing a release.
Build jobs have read-only repository permissions; only the publication job gets
`contents: write`. No additional release secret is required.

For example, after committing the version and release changes:

```sh
git tag -a v0.14.0 -F /path/to/release-notes.txt
git push origin v0.14.0
```

Use an English bullet list for `release-notes.txt`. Do not create a lightweight
tag. The workflow does not create tags or replace an existing GitHub Release.

## Assets

Each release contains two archives and a top-level `SHA256SUMS`:

- `nanami-vMAJOR.MINOR.PATCH-x86_64-pc99.tar.gz`: `nanami.img` with an EFI boot
  partition and an embedded ext2 root partition.
- `nanami-vMAJOR.MINOR.PATCH-aarch64-qemu.tar.gz`: `nanami.img` for boot,
  `rootfs.img` as a separate virtio-mmio disk, `u-boot.bin`, and the U-Boot
  source archive and Docker build recipe.

Both archives contain file checksums, project licenses, these instructions,
and `BUILD-INFO.txt` recording the commit, recursive submodule revisions, and
toolchain versions. Verify the archive checksum before extraction and the inner
checksums afterwards:

```sh
sha256sum --check SHA256SUMS
tar -xzf nanami-v0.14.0-x86_64-pc99.tar.gz -C /path/to/empty-directory
cd /path/to/empty-directory
sha256sum --check SHA256SUMS
```

CI uses the pinned Rust nightly, LLVM 19, and CMake 3.31.6. It installs
`clang-tools-19` alongside Clang to provide `clang-scan-deps` for CMake's C++20
dependency scanning, and verifies the scanner before building images. The
AArch64 build uses SPENCER's Docker-based U-Boot build (upstream `v2025.10`, source at
<https://source.denx.de/u-boot/u-boot/>). Dependency licenses remain applicable;
the included Nanami license does not relicense A9N, the loader, or U-Boot.

Images are built from a fresh rootfs with `--no-linux-bins --no-freebsd-bins`. Native services,
applications, Alter, and Negoto are included; locally supplied Linux/FreeBSD
binaries and downloaded BusyBox bundles are not embedded. To add guest programs,
build a custom image using `--linux-bin-dir` or `--linux-rootfs-dir`.

## Running an Extracted Image

Run from a Nanami checkout at the commit recorded in `BUILD-INFO.txt`, with the
usual QEMU prerequisites and recursive submodules initialized. Do not pass
`--build`, which would replace the downloaded image.

x86_64:

```sh
cargo xtask run --output-image /path/to/extracted/nanami.img
```

AArch64 (headless):

```sh
mkdir -p spencer/out/aarch64-qemu-release/u-boot
cp /path/to/extracted/u-boot.bin spencer/out/aarch64-qemu-release/u-boot/u-boot.bin
cargo xtask run --arch aarch64 --net none \
  --output-image /path/to/extracted/nanami.img \
  --rootfs /path/to/extracted/rootfs.img
```

The root disk is writable and retains guest changes between runs. Keep a copy
of the downloaded image if you need to return to the original state.
