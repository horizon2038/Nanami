# Debian trixie on Alter/Linux

This recipe adds a separate Debian 13 (`trixie`), amd64 userspace. It does not
replace Tiny Core or boot a Linux kernel. The default mmdebstrap include list is:

```text
systemd-sysv,xserver-xorg,xinit,xfce4,xfce4-terminal,dbus-x11,xserver-xorg-input-evdev,iputils-ping,ca-certificates,curl,openssh-client,inetutils-telnet,iproute2,bind9-dnsutils,netcat-openbsd,wget
```

`systemd-sysv` is installed, but the supplied `/init` starts an ordinary session,
not systemd as PID 1. Alter owns the virtual devices, process lifecycle, network
and mounts. Installing these packages does not imply that all their Linux
syscalls or system services are supported by Alter.

Networking clients are included by default: `ssh`, `scp`, `sftp`, `telnet`,
`ip`, `ss`, `dig`, `nslookup`, `nc`, `wget`, `curl` and `ping`. No SSH or telnet
server is installed or started. Telnet is unencrypted; prefer SSH for logins.
The include list applies when bootstrapping a new archive; reusing an older tar
does not install newly added packages. Existing guests can use
`apt install openssh-client inetutils-telnet iproute2 bind9-dnsutils netcat-openbsd wget`.

Surf can load a website directly with `surf https://example.com`. Starting
`surf` without a URL opens a blank window. Its Ctrl+G URL prompt additionally
needs `dmenu` and `xprop` (`apt install suckless-tools x11-utils`); these are
optional and are not added to the default image.

The default bootstrap includes Debian's `trixie-security` source. Run
`apt-get update` before installing Surf so APT can select matching WebKitGTK
and JavaScriptCore updates. On the software-only Xorg profile, WebKitGTK
2.52.6 can dereference a missing backing store during page navigation.
[Debian's 2.54.3 build](https://sources.debian.org/src/webkit2gtk/2.54.3-1~deb13u1/Source/WebKit/UIProcess/gtk/AcceleratedBackingStore.cpp/#L265)
creates the store even when GTK cannot initialize GL.

For an existing guest built with only the default `trixie main` source,
add the following line to `/etc/apt/sources.list` if absent.

```text
deb https://deb.debian.org/debian-security trixie-security main
```

Close Surf, then run these commands inside Debian to update an existing install.

```sh
apt-get update && apt-get install --only-upgrade libwebkit2gtk-4.1-0 libjavascriptcoregtk-4.1-0
dpkg-query -W surf libwebkit2gtk-4.1-0 libjavascriptcoregtk-4.1-0
```

## Build on macOS

Start Docker Desktop, then run from the Nanami repository:

```sh
python3 thirdparty/debian/build.py --bootstrap --image
```

On macOS, `--bootstrap` automatically uses a disposable
`debian:trixie-slim` container with `--platform linux/amd64`, including on Apple
Silicon. Only mmdebstrap runs in Docker. Its tar output is streamed to
`thirdparty/debian/downloads/trixie-amd64.tar`; profiles,
`shared-linux/` import and `cargo xtask build` run on macOS. No manual
archive transfer, Linux VM setup or Linux Rust toolchain is required. Nanami's
normal macOS build tools must still be installed.

The container receives `SYS_ADMIN` for mmdebstrap's temporary `/proc`, `/sys`
and device mounts inside the Linux VM. It does not use `--privileged`, bind any
host directories, expose the Docker socket or modify macOS packages. Apt and
mmdebstrap diagnostics go to stderr, separately from the binary tar stream.
`--rm` and cleanup of the uniquely named container cover completion, failures
and interruption; temporary and partial host archives are removed. Existing
archives and guest data are never replaced. Docker's base-image cache is kept;
the script does not prune unrelated Docker data.

The disposable container uses Bash for `/bin/sh` during bootstrap to handle
mmdebstrap's multi-digit apt-hook descriptors under Rosetta. This does not
change the target Debian rootfs's shell or package configuration.

Use `--bootstrap-backend docker` to select the same route explicitly, including
on Linux. `--docker-image IMAGE` can select a trusted Debian image or digest.
Docker bootstrap uses mmdebstrap's root mode; `--mode unshare` is native-only.
`--print-bootstrap-command` prints the selected backend's command without
starting it. A previously generated archive can be reused without `--bootstrap`;
choose a fresh `--output` if a prior output directory already exists.

## Bootstrap on Linux

Install `mmdebstrap` and `debian-archive-keyring` using the Linux host's package
manager. On an amd64 Debian host, run from the Nanami repository:

```sh
python3 thirdparty/debian/build.py --bootstrap --mode unshare
```

Unprivileged user namespaces must be enabled for `unshare` mode. Alternatively,
generate the archive using mmdebstrap with suitable privileges, then import it:

```sh
python3 thirdparty/debian/build.py --print-bootstrap-command
sudo mmdebstrap --architectures=amd64 --variant=minbase \
  --aptopt=Apt::Install-Recommends=false \
  --include=systemd-sysv,xserver-xorg,xinit,xfce4,xfce4-terminal,dbus-x11,xserver-xorg-input-evdev,iputils-ping,ca-certificates,curl,openssh-client,inetutils-telnet,iproute2,bind9-dnsutils,netcat-openbsd,wget \
  trixie /tmp/trixie-amd64.tar https://deb.debian.org/debian \
  'deb https://deb.debian.org/debian-security trixie-security main'
```

An arm64 Linux build host needs amd64 binfmt/QEMU user emulation for package
configuration, or can use `--bootstrap-backend docker` with an engine providing
amd64 emulation. Alternatively, an archive generated elsewhere can still be
copied to the Mac and imported. The archive retains dpkg's package
database, and the import manifest records its SHA-256. For reproducible
package versions, use `--mirror` with a Debian snapshot. Custom mirrors and
imported archives retain their own source lists.

## Optional I/O and display settings

These are compile-time options. Set them in the build shell before running
the image recipe below. Rebuild the participating services together. Use a
fresh output directory for experiments and keep the original disk intact.

To experiment with concurrent file synchronization on x86_64, build both
Alter and POSIX with `NANAMI_POSIX_QUEUED_IO=sync`. A single control page
lets Alter park fsync and fdatasync callers without reserving a transfer
window. POSIX can serve other requests while ext2 completes device barriers.
If ext2 declines completion registration, POSIX handles the sync directly.
This mode can increase the caller's wait under load. Leave the variable
unset for the default synchronous path. See the
[file sync progress test](../../tests/alter-linux/README.md) for a comparison.

On x86_64 with `--storage ahci`, optionally build the AHCI server with
`NANAMI_AHCI_ASYNC_IRQ=1` to wake it when a device flush completes. This
also works with the sync-only queue above, without an asynchronous read
window. The driver requests a dedicated MSI vector from Alpha when the
controller supports MSI. Otherwise it tries the firmware INTx line.
If setup fails or the watchdog detects a missed completion, the driver
polls on a timer. In either case it checks command and error status before
reporting completion. Leave this option unset for timer polling.

For x86_64 guests using the AHCI driver, the following options let Alter
park a caller while POSIX and ext2 handle eligible reads. The driver reports
DMA completion to ext2. An interrupt can wake the driver, with a timer as
a fallback.

```sh
export NANAMI_POSIX_QUEUED_IO=1 NANAMI_POSIX_QUEUED_VECTORS=1
export NANAMI_EXT2_ASYNC_CHANNEL=1 NANAMI_AHCI_ASYNC_READ=1
export NANAMI_AHCI_ASYNC_IRQ=1
export NANAMI_EXT2_BULK_ASYNC_READ=1 NANAMI_AHCI_BULK_ASYNC_READ=1
export NANAMI_MMAP_READ_ACTOR=1 NANAMI_EXT2_STREAM_SOURCE_READ=1
```

Use `--storage ahci` with `cargo xtask run` for this driver. The default
QEMU storage device is USB. For a comparison on Linux, choose
`--accel kvm` or `--accel tcg` explicitly and boot a fresh copy of the
same test image each time. Look for `queued file I/O capacity=` in the
Alter log to confirm queue setup. The mmap actor handles eligible large
private mappings. A cached mapping may need no device reads. Ordinary writes
can still block POSIX during a filesystem call.

With these settings, build ext2 and Alter together and set
`NANAMI_GRANT_CACHED_PREAD=1` when building Alter to enable the optional
x86_64 path for readonly `pread` requests of up to 4096 bytes. Look for
`granted cached pread enabled` in the Alter boot log. Alter parks the
caller and sends the read grant and offset to ext2 through a dedicated
mailbox. A cache miss returns to the POSIX queue before any data reaches
the guest. Ordinary reads that advance a shared cursor always use POSIX.
The [positioned read test](../../tests/native-performance/writeback.md#positioned-reads-through-a-readonly-descriptor)
checks EOF, mutation and descriptor reuse.

The settings below control separate parts of the build.

| Build setting | Scope |
| --- | --- |
| `NANAMI_READ_ACTOR_PRIORITY_8=1` | Use priority 8 for the mmap read actor. Its default priority is 4. |
| `NANAMI_EXT2_FILE_FSYNC=1` | Skip writeback when ext2 can prove the requested file is already durable. Dirty dependencies can still cause a full flush. |
| `NANAMI_EXT2_ASYNC_BARRIERS=0` | Disable periodic FLUSH completions. By default ext2 can service cache hits during data and metadata barriers on supported AHCI devices. Set `NANAMI_AHCI_ASYNC_WRITEBACK=0` to disable device support. |
| `NANAMI_EXT2_ASYNC_WRITEBACK=1` and `NANAMI_AHCI_ASYNC_WRITEBACK=1` | With file fsync and the asynchronous device window enabled, submit eligible periodic data writeback separately from completion. |
| `NANAMI_MEMFD_PAGE_BATCH=1` | Request independent pages in batches for eligible memfd allocations. |
| `NANAMI_HONOKA_FBDEV_TIMER=1` | Let Honoka schedule checks of visible legacy framebuffer windows. Enable it for both Alter and Honoka. |
| `NANAMI_LINUX_UNSUPPORTED_TRACE=0` | Suppress the default synchronous trace for unsupported Linux syscalls. Keep it enabled when diagnosing compatibility. |

## Assemble and build the disk

On either Linux or macOS with the usual Nanami build tools:

```sh
python3 thirdparty/debian/build.py --rootfs-tar /path/to/trixie-amd64.tar --image
```

The output is `thirdparty/debian/build/nanami-debian.img`. The default rootfs
capacity is 2048 MiB, configurable with `--size-mib`. The Debian tree is imported
directly from `overlay.tar` into ext2, without extracting it onto the host.
Case-distinct names such as `Thunar` and `thunar` are preserved on ordinary
case-insensitive macOS volumes. Debian images use 4 KiB ext2 blocks so large
libraries such as LLVM fit the existing double-indirect file mapping. The usual
Nanami and Tiny Core builds retain their 1 KiB default.

Keep enough free space for the downloaded archive, overlay tar, rootfs and boot
disk. Existing output or archive files are never overwritten; use `--output`
for a new build directory.
`--offline` prevents bootstrap and Cargo downloads. Without `--image`, only the
overlay tar and manifest are assembled. No downloaded archives or rootfs trees
are tracked in Git, and temporary build directories are cleaned on failure.

`shared-linux/` is imported recursively under `/opt/nanami`, as with Tiny Core.
Use `--no-shared-linux` or `--shared-linux-dir PATH` to change that selection.
The build-host resolver is removed from the imported rootfs, allowing Alter to
supply the native DHCP DNS configuration; a guest-created resolver takes
precedence thereafter.

Boot the image with `cargo xtask run --image thirdparty/debian/build/nanami-debian.img`,
then use Nanami Shell:

```text
negoto run --bundle /alter/linux/debian debian
negoto delete debian
negoto run --bundle /alter/linux/debian-desktop debian-desktop
```

Choose the desktop resolution when creating/running the context:

```text
negoto run --bundle /alter/linux/debian-desktop --resolution 1280x720 debian-desktop
```

Alternatively set `"io.nanami.graphics.resolution": "1280x720"` in the bundle's
`annotations`. The CLI overrides that default; without either the size remains
800x600. Honoka may clamp it to fit the native desktop. Changes take effect on
recreation of the context, not by resizing an already running Xorg server.

For the automated console check, build with `--image --with-tests` in a fresh
output directory, then run:

```sh
python3 tests/negoto/qemu-smoke.py \
  --image thirdparty/debian/build/nanami-debian.img --debian
```

This starts the Debian bundle through the real negoto CLI, runs `/init` using
Alter/Linux, sends a command to its interactive Bash and checks clean exit.
It does not boot a Linux kernel or assert that the Xfce desktop works.
This console path was checked in 4-vCPU QEMU using an image bootstrapped and
packaged on Apple Silicon macOS. The generated 4 KiB ext2 filesystem also passes
read-only `e2fsck -fn` validation.

The desktop profile explicitly selects `/dev/dri/card0`, Xorg's `modesetting`
driver with software rendering, the virtual KMS cursor and private evdev devices. It does
not depend on PCI discovery, logind, udev, glamor or GPU render nodes. GLX and
Xfwm compositing are disabled for this software-only KMS device. Pointer
acceleration is left to Nanami rather than applied twice. `/init` creates a
missing/empty D-Bus machine ID, then runs `xfce4-session` inside a session bus.
It does not start systemd or a system bus, or invoke the optional
`startxfce4`/GCC preprocessing wrapper.

When the archive includes `/usr/share/xfwm4/defaults`, the importer copies
the settings that trigger a full window manager reload into the system
Xfconf profile. This avoids repeated theme and shortcut setup at first
login. The values come from the installed package. The profile still
disables compositing and leaves per-user settings to Xfconf. For a fresh
root home the importer also seeds the editable panel layout from
`/etc/xdg/xfce4/panel/default.xml`, avoiding a synchronous first-login
migration. It skips this if there is existing Xfce configuration in the
home or an existing system panel channel. Rebuilding a separate image
does not update an existing guest home.

The minimal image includes Xfce's SVG wallpaper but lacks the GdkPixbuf
SVG loader. When the packaged `xfce-blue.jpg` is available, the importer
sets it as the system default for the Nanami KMS output `Virtual-1`.
It preserves existing system and root desktop channels and skips this
default when the SVG loader is installed. The user can still change the
wallpaper in Desktop Settings. On an existing image with a black background,
select `/usr/share/backgrounds/xfce/xfce-blue.jpg` there. To set that
image on an existing default session, run this in the Xfce terminal.

```sh
xfconf-query -c xfce4-desktop \
    -p /backdrop/screen0/monitorVirtual-1/workspace0/last-image \
    -n -t string -s /usr/share/backgrounds/xfce/xfce-blue.jpg
```

Xorg runs with `-dumbSched` to check time between requests and avoid a
periodic scheduling signal. This also moves input processing onto Xorg's
main thread. A long request can delay input until it finishes.

The desktop defaults to one Mesa shader cache database partition. The
disk cache remains enabled. Set `MESA_DISK_CACHE_DATABASE_NUM_PARTS`
before starting the desktop to use another partition count.

The test image also supports a desktop check:

```sh
python3 tests/negoto/qemu-smoke.py \
  --image thirdparty/debian/build/nanami-debian.img --debian-desktop --net user --timeout 420
```

This uses the real Debian Xorg, Xfwm and Xlib, not an emulated X11 protocol.
The native observer uses `negoto create --resolution 1280x720`, and the Xlib
client checks the Xorg root window's actual geometry. A test-only autostart
client checks `posix_spawn` both with a live sibling pthread and from a worker,
real file/memfd reservations, persistent GSettings, Debian ping, DNS, HTTPS and
APT repository updates (requiring Internet access),
installation of fastfetch through the real apt/dpkg tools and its version command,
an uncached `ldconfig -i` scan followed by repeated shell forks (mmap/allocation
warnings and fork failures fail the check even if apt exits successfully),
filesystem notifications, replacement rename with an open old file, and pidfd
poll/waitid/reaping semantics. It
waits for the window manager, and receives a keyboard/pointer challenge from
QEMU's USB devices through Nanami. It then requires Xfce panel/desktop/terminal,
Thunar, settings-manager and About Xfce
windows and a shell command executed inside the default terminal launched via
`exo-open --launch TerminalEmulator`, including its Perl wrapper. The native
observer also requires a command typed into that terminal through the USB
keyboard. That command reinstalls fastfetch/libyyjson0 through a PTY, so APT's
interactive progress and debconf fork paths are checked as well as redirected
output. A separate fork/read/fork check covers a syscall-written private page
whose native PTE is still absent, including child-write isolation.
The observer then stops/deletes the bundle and checks cleanup. Screenshots and logs are
saved in the reported test directory. The autostart client is included only
with `--with-tests`, never in normal desktop images.
This desktop path, including terminal command input and bundle cleanup, was
checked with Debian trixie's Xorg 21.1.16 and Xfce in 4-vCPU QEMU on Apple
Silicon macOS. This does not constitute physical-hardware validation.

To exercise TCP recovery rather than only a loss-free HTTPS connection, add
`--drop-tls-packet` to the desktop check above. A test-only Ethernet relay
drops the first data packet on the second HTTPS flow (APT, after curl).
Success requires observing its retransmission and completing `apt update`
without partial-download warnings. `network-loss.json` records whether both
events occurred. This mode requires QEMU user networking; it does not validate
macOS bridging or a physical NIC.

VTE passes the slave FD as `TIOCSCTTY`'s third argument. Alter follows Linux's
argument handling here rather than rejecting values above 1; controlling-TTY
ownership checks still apply, and stealing another session's terminal remains
unsupported. See [VTE's spawn path](https://github.com/GNOME/vte/blob/0.80.1/src/spawn.cc)
and [Linux's TTY job control](https://github.com/torvalds/linux/blob/v6.12/drivers/tty/tty_jobctrl.c).

The desktop profile uses GLib's persistent `keyfile` GSettings backend. Ordinary
file-backed writable `MAP_SHARED` is not implemented by Alter; dconf's writer
requires it and must not be run as if private snapshots provided shared writes.
Settings are saved under `$HOME/.config/glib-2.0/settings/keyfile`.

The current profile has only UID/GID 0, not Linux multi-user access control.
`etc/apt/apt.conf.d/99nanami` therefore sets `APT::Sandbox::User "root"` rather
than pretending a drop to `_apt` succeeded. Package downloads run with the
container's existing authority; there is no `_apt` privilege separation.

Alter follows `#!` interpreters during `execve`, including one optional argument,
so Debian's Perl `x-terminal-emulator` wrapper works through the default launcher.
Interpreter headers are limited to 256 bytes and interpreter chains to five.
Linux `fallocate` supports ordinary reservation and `FALLOC_FL_KEEP_SIZE`, using
real zero-initialized ext2 blocks or memfd pages. It preserves existing data and
the open-file cursor, reports storage exhaustion, and does not allocate twice
for an already reserved range. Other range operations return `EOPNOTSUPP`.
`O_TMPFILE` is explicitly unsupported, rather than returning a directory FD;
APT uses its normal create/unlink temporary-file fallback. Signature checking
remains enabled.

TCP connect/readiness keeps temporary transmit backpressure pending instead of
returning `EAGAIN` from `select`. Device TX-credit notifications wake rejected
connection attempts even when no packet arrives. The native TCP stack also
retains unacknowledged bytes for bounded, deadline-based retransmission and
honors the peer's MSS. A dropped TLS packet must not leave the connection
waiting forever for bytes that will never be resent. The desktop check uses the
actual `apt update` frontend and rejects partial-download warnings as well as
nonzero exit status.

The check also verifies missing-source rename (`ENOENT`), rmdir on a regular
file (`ENOTDIR`), unlink on a directory (`EISDIR`) and nonempty-directory removal
(`ENOTEMPTY`). Dpkg needs these distinctions for interrupted-install recovery
and secure cleanup; transport/storage failures must remain errors, not missing
files. Installation includes normal package configuration and triggers, not
only archive extraction. These changes affect Alter, POSIX and ext2 userspace
services, not Kernel/HAL.

`DEBIAN-APT-UPDATE` and `DEBIAN-APT-INSTALL` log wall-clock seconds separately.
`DEBIAN-TCP-DOWNLOAD` times an HTTPS download of the same compressed Packages
index into `/dev/null`, excluding filesystem writes. These measurements help
separate TCP/TLS transfer limits from APT verification, index processing and
package installation. QEMU throughput is not physical/bridged-NIC throughput.
The ext2 streaming-write path also accounts newly linked data and pointer-table
blocks incrementally, avoiding a whole-file sector recount after each append.
Truncation/deallocation retains full recounting; this does not weaken fsync or
writeback ordering.

`/proc/stat` provides the native online CPU count and the context's runnable
task count. CPU-time counters are currently unmeasured and zero, not elapsed
wall time or a CPU-utilization estimate. This lets libgtop-based About Xfce
read the expected file without fabricating native accounting.

The immutable file/ELF snapshot cache retains up to 128 identities under a
64 MiB byte budget. Xfce's dependencies outgrew both the old 64-entry table and
24 MiB budget, repeatedly refilling the same large shared library. The desktop
probe logs `posix_spawn` call time separately from child execution/reaping and
GIO launcher time. These are guest monotonic wall times, include scheduling,
and are not equivalent to time until an application window is ready.
It also measures `fork`, `vfork` and `posix_spawn` from a worker with a live
sibling and 8 MiB of touched private memory. Multithreaded `vfork` shares the
VM until exec/exit instead of falling back to a private fork; only its caller
waits. Timings describe this specific workload, not overall desktop speed.

Some optional Xfce services are not installed or started by this profile:
`org.a11y.Bus` warnings mean the accessibility bus is unavailable;
Thumbnailer warnings mean thumbnail discovery failed; system-bus and
`pm-is-supported` warnings refer to unavailable system/power-management
integration. These do not indicate filesystem corruption or prevent ordinary
X11 keyboard input, but the named features are not provided. The profile does
not suppress those errors or claim that their services succeeded.

See [Alter DRM/KMS](../../tests/alter-linux/drm.md) for the implemented ABI and
its limits. This is a userspace desktop, not full Debian/systemd compatibility;
3D acceleration, logind and system services are not provided.
Filesystem change monitoring and replacement rename are provided by the native
VFS. Inotify ACCESS remains unsupported because cached reads bypass the provider;
unsupported flags and services still return explicit errors. This does not
claim compatibility with every Debian application or a complete Linux kernel ABI.

Reference: [mmdebstrap's trixie manual](https://manpages.debian.org/trixie/mmdebstrap/mmdebstrap.1.en.html).
