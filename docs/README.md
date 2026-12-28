# Nanami documentation

For a first build, follow [Build and run](../README.md#build-and-run).
To boot a published image, start with [Releases and prebuilt images](releases.md).

## Run Nanami

- [Boot tracing](boot-trace.md)
- [Expanding a flashed USB filesystem](usb-capacity.md)
- [Fullscreen and maximized windows in Honoka](honoka-fullscreen.md)
- [PCM playback, the audio service and ALSA](audio.md)
- [IPv4 configuration and HTTP serving](network.md)
- [Debian and Xfce](../thirdparty/debian/README.md) and [Tiny Core](../thirdparty/tinycore/README.md)

## Build applications and services

- [Architecture](architecture.md) and [service overview](../nanami/servers/README.md)
- [Application guide](application.md)
- [Messaging protocol (日本語)](message.md)
- [Device drivers](device-drivers.md) and [GPU service](gpu.md)
- [Alter/Linux syscalls](../nanami/servers/apps/alter/linux/linux-supported-syscalls.md) and [Under the Desk dispatch](../nanami/servers/apps/alter/linux/utd.md)
- [Alter/FreeBSD syscalls](../nanami/servers/apps/alter/freebsd/freebsd-supported-syscalls.md)

## Develop and test Nanami

- [Rust coding guidelines](coding-guideline.md) and [refactoring guidelines](refactor-guideline.md)
- [Capability reclamation and historical kernel requests](kernel-change-request.md)
- [Native regression tests](../tests/native-performance/README.md) and [syscall benchmarks](../tests/native-performance/syscall-latency.md)
- [Benchmark commands and latest results](benchmarks.md)
