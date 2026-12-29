# Alpha boot smoke tests

Build a separate boot image, then exercise the normal launcher and configured
services through to Honoka. All guest disk and firmware writes use QEMU snapshots.
Commands run from the repository root:

```sh
cargo xtask build --output-image out/boot-test.img
python3 tests/alpha/boot-smoke.py --arch x86_64 --image out/boot-test.img --accel tcg --smp 4
python3 tests/alpha/boot-smoke.py --arch x86_64 --image out/boot-test.img --accel kvm --smp 1
python3 tests/alpha/boot-smoke.py --arch x86_64 --image out/boot-test.img --accel kvm --smp 4
```

For a standard AArch64 build the QEMU virt machine has a headless boot
configuration. Verify the handoff, mounted root filesystem, terminal and
Alter/Linux services and completion of the empty session list. To check
files extracted from an AArch64 release archive, use the matching checkout
and build the host launcher with `cargo build --locked -p nanami-xtask`.

```sh
for cpus in 1 4; do
    python3 -B tests/alpha/boot-smoke.py --arch aarch64 --accel tcg --smp "$cpus" \
        --image out/arm/nanami.img --rootfs out/arm/rootfs.img --u-boot out/arm/u-boot.bin
done
```

Omit `--u-boot` for the firmware in the normal Spencer build directory.
For x86_64, each test starts from a separate copy of the OVMF variables
template. Existing firmware settings are left alone.
The release workflow boots both architectures with one and four vCPUs
before collecting each archive. This covers the
[4 KiB bootstrap regression](../native-performance/bootstrap-frame-hash.md#permanent-4-kib-mappings-at-boot)
seen in the AArch64 images from v0.11.2 and v0.12.0.

Multiple CPUs can interleave character output even between a carriage
return and a line feed. The smoke test reads the bytes directly. For
registrations and the headless session summary it first checks for a
complete line. If another writer interrupted a line, it checks all bytes
of the tagged message in order within the mixed output, stopping at the
next line starting with a tag. This avoids inferring a registration from
separate launch and service messages. On AArch64 a new system-manager
tag can start while Alter is still printing its buffer sizes. The test
also accepts an exact interleaving of the two complete streams from
session-list loading and Alter registration through both final newlines.
Every byte must belong to one of those messages in the original order.
Run the log parser tests with
`python3 -B -m unittest discover -s tests/alter-linux -p 'test_serial_records.py'`.

The x86_64 launcher and the Debian smoke test use the default interrupt
capabilities of QEMU's xHCI model. Ubuntu 24.04's QEMU 8.2.2 rejects
`msi=off,msix=off` on that device before firmware starts. Driver Manager
already [disables message interrupts and configures INTx](../../nanami/servers/core-services/driver-manager/src/arch/x86_64/usb.rs).
Both QEMU 8.2.2 and 10.0.13 booted the USB disk with `irq=true` on xHCI.

KVM requires a host with accessible `/dev/kvm`; its default CPU model is `host`.
Use `--cpu` to override it. The runner defaults to the launcher's `auto`
accelerator selection when `--accel` is omitted. Logs include the exact QEMU
command and serial output. A failed boot with a VirtIO block queue also
captures the queue state.

Run the KVM cases on an AMD host to cover SYSRET's stack-selector behavior.
A9N must set RPL=3 in STAR[49:48]: AMD SYSRET copies those bits into SS, so
leaving them zero causes a later interrupt return to fail with `#GP(0x20)`.
TCG alone does not expose this failure. See the STAR register description in the
[AMD64 Architecture Programmer's Manual, Volume 2](https://docs.amd.com/api/khub/documents/sD1_QL~h4Afq2_tvzxqqSQ/content).

The `--expect-*` modes require images built with the corresponding optional
domain fixtures; see [kernel change requests](../../docs/kernel-change-request.md) for those workflows.
