# Nanami OS

Nanami is an experimental operating system written primarily in Rust, built on
the [A9N Microkernel](https://github.com/horizon2038/A9N). Drivers, filesystems,
networking, the Honoka desktop, and Linux/FreeBSD compatibility run in user space.

![Nanami running Debian Xfce through Alter/Linux and Negoto](resources/screenshot.png)

Under active development; compatibility is not guaranteed.

## Build and run

Requires the pinned Rust nightly, LLVM/Clang, CMake, Ninja, NASM, and QEMU.
The default target is x86_64 UEFI.

```sh
git clone --recursive https://github.com/horizon2038/Nanami.git
cd Nanami
cargo xtask build
cargo xtask run
```

Rebuilding can replace the boot disk. Back up guest data first.
See `cargo xtask build --help` and `cargo xtask run --help` for options.

### Debian on Alter/Linux

From macOS on Apple Silicon or Linux on x86_64, use Python 3.11 or
newer, Docker, curl and the normal Nanami build tools.

```sh
./thirdparty/debian/build.py disk
```

The default root filesystem is 2 GiB. For 4 GiB, add
`--size-mib 4096`. The complete disk needs about 65 MiB more for
UEFI and partition metadata. To boot again, use
`cargo xtask run --image out/debian/nanami-debian.img`.

After editing Nanami, stop the VM and [update the same disk](thirdparty/debian/README.md#update-nanami-on-an-existing-disk)
with `./thirdparty/debian/build.py update`. For just Alter/Linux, use
`./thirdparty/debian/build.py update --app alter-linux`. Both require
`e2fsprogs` and keep your Debian packages and home directory. To build
another fresh Debian installation, use `disk --output NEW_DIRECTORY`.

Boot `out/debian/nanami-debian.img` on an x86_64 UEFI system. This
single disk includes the console and Xfce. Nanami detects graphics
devices at boot. Alter exposes a VirtGPU DRM render node for a ready
Intel or VirtIO Venus service. Without a renderer, the desktop can
still use the firmware framebuffer.

```text
negoto run -b /alter/linux/debian d
negoto run -b /alter/linux/debian-desktop --resolution 1280x720 x
```

For [Chromium and Surf](thirdparty/debian/README.md#browsers-in-xfce), build
with `--with-browsers` for a 4 GiB root with both browsers installed.
Run Xfce as UID 1000 from the Nanami shell.

```text
negoto run -b /alter/linux/debian-desktop-user --resolution 1920x1080 desktop
```

On a fresh disk, `nanami` can use `sudo` without a password. Before
browsing, [set both passwords](thirdparty/debian/README.md#passwords-and-package-installation)
with `passwd`, `sudo -K` and `sudo passwd root`.

For [PCM playback](docs/audio.md), add `--with-audio` to include
`aplay` in Debian and `--audio` to attach Intel HD Audio in QEMU.

```sh
./thirdparty/debian/build.py disk --with-browsers --with-audio --output out/debian-audio
cargo xtask run --image out/debian-audio/nanami-debian.img --audio
```

See the [build options](thirdparty/debian/README.md#build-a-disk) and
[physical Intel test guide](docs/gpu-bare-metal.md). The experimental
Intel driver passed [draw and compute checks on an i3-8100T](docs/gpu-surf.md).
The browser fixes still need a repeat run on that machine.

## Tested hardware

- Intel Core i3-8100T / 8 GB RAM
- Intel Core i7-9700 / 32 GB RAM

## Documentation

- [Documentation index](docs/README.md) · [Releases and prebuilt images](docs/releases.md)
- [Architecture](docs/architecture.md) · [Applications](docs/application.md)
- [Debian / Xfce](thirdparty/debian/README.md) · [Tiny Core](thirdparty/tinycore/README.md)
- [Alter/Linux](nanami/servers/apps/alter/linux/linux-supported-syscalls.md) · [Alter/FreeBSD](nanami/servers/apps/alter/freebsd/freebsd-supported-syscalls.md)

## License

[MIT](LICENSE) — Rekka "horizon" IGUMI.
