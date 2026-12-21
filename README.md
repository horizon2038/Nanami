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
