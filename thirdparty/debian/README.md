# Debian trixie on Alter/Linux

## Build a disk

Run this from a recursive Nanami checkout on Linux x86_64 or macOS
with Apple Silicon. Use the [Nanami build tools](../../README.md#build-and-run),
Python 3.11 or newer, curl and Docker with Linux amd64 support. The host
needs no GPU. On macOS start Docker Desktop and enable x86_64 emulation.

```sh
./thirdparty/debian/build.py disk
(cd out/debian && shasum -a 256 -c SHA256SUMS)
```

On Linux, `sha256sum -c SHA256SUMS` also works. Boot the whole
`out/debian/nanami-debian.img` as an x86_64 UEFI disk. Choose one
session in the Nanami shell. Exit the console or log out of Xfce
before starting another session on the same writable root filesystem.

```text
negoto run -b /alter/linux/debian d
negoto run -b /alter/linux/debian-desktop --resolution 1280x720 x
negoto run -b /alter/linux/debian-user u
negoto run -b /alter/linux/debian-desktop-user --resolution 1920x1080 desktop
```

The first two sessions run as root. The `-user` sessions start as
`nanami` with UID and primary GID 1000, a private home in `/home/nanami`
and a private runtime directory in `/run/user/1000`. All four sessions
share the installed packages and passwords. See [Browsers in Xfce](#browsers-in-xfce).

### Update Nanami on an existing disk

For another boot, run `cargo xtask run --image out/debian/nanami-debian.img`.
You only need a build after editing code. With QEMU stopped and the disk
detached, choose the narrowest update that covers your changes.

| Change | Command |
| --- | --- |
| Alter/Linux supervisor or receiver | `./thirdparty/debian/build.py update --app alter-linux` |
| Several native applications | `./thirdparty/debian/build.py update --app negoto --app honoka` |
| Core services, Intel driver, Alpha, shared libraries or multiple layers | `./thirdparty/debian/build.py update` |
| Debian package selection, guest Mesa, Xorg, bundle scripts, size or imported files | `./thirdparty/debian/build.py disk --output out/debian-new` |

Install `e2fsprogs` on the host (`brew install e2fsprogs` on macOS).
Updates run as your normal user. Pass the **existing** `--output`
directory containing `manifest.json` and `nanami-debian.img`, or omit
it for `out/debian`. Keep any custom `--builder` and `--cache-dir`
settings. With warm caches, add `--offline`. For example, after the
[browser and audio build](../../README.md#debian-on-alterlinux) run

```sh
./thirdparty/debian/build.py update --output out/debian-audio --app alter-linux --offline
cargo xtask run --image out/debian-audio/nanami-debian.img --audio
```

`update` changes that image file in place. Back up valuable data first.
A full update replaces the EFI partition contents, refreshes the native
`/bin` applications and updates `/nanami/system-list` and
`/nanami/session-list`. Use `--app` to limit this to selected native
executables. Both paths preserve the Debian tree under `/alter/linux`,
including apt installations, passwords and home directories. They skip
the Debian tar and guest graphics builds. Neither path updates an
already flashed USB stick.

The updater checks GPT, stages ext2 edits on a sparse metadata copy
and records the original blocks before writing. If interrupted, keep
`.nanami-update.undo` next to the image and rerun the same update
before booting. The updater checks the journal and rolls back the
interrupted write first.

To avoid reading several GiB on each edit, an update that changes the
disk removes its old `SHA256SUMS`. Add `--checksum` to calculate it
again. A no-op leaves the image and any existing checksum alone.
Running `disk --offline` still assembles a fresh filesystem.

### Passwords and package installation

On a fresh disk the initial root password is `admin`. The `nanami`
password starts empty. Debian's `sudo` checks the invoking account
through PAM, so initially it runs without prompting. Any application
running as `nanami` can use this privilege. Set both passwords before
browsing or running untrusted programs.

```sh
passwd
sudo -K
sudo passwd root
```

The first command sets the password for `nanami`. The second clears
cached sudo authentication. When sudo prompts, enter the new password
for `nanami`. The last command then asks for a new root password twice.
The Nanami shell still starts each bundle directly with its configured
UID. Changing a guest password does not restrict access to that shell.

From the user console or an Xfce terminal with networking available, run

```sh
sudo apt update
sudo apt install hello
hello
```

These defaults apply to newly built disks. To keep an older installation,
build in a separate output directory. A custom `--rootfs-tar` needs
Debian's `sudo`, `passwd`, shadow accounts and default PAM configuration.
A configured root password in the archive is preserved.

The `disk` builder creates the account for a fresh Debian archive. When
reusing an archive it skips the two user profiles and prints a warning
if the account files are unavailable or the name, IDs or directories
conflict. Check `profiles` in the generated manifest. Rebuild into a new
output directory to add these profiles to a new disk.

The same image handles all three configurations.

| Device available to Nanami | Result |
| --- | --- |
| Supported Intel Gen8 or Gen9 Core GPU | Experimental Intel server with Mesa ANV or HasVK. See [the physical test guide](../../docs/gpu-bare-metal.md) and [the i3-8100T results](../../docs/gpu-surf.md). |
| VirtIO-GPU with a Venus capset | Forward rendering through the [host renderer](../../docs/gpu-venus.md#distribution-mesa-with-virtio-venus). |
| No usable render service | Xfce uses virtual KMS. Mesa provides software OpenGL through llvmpipe and Vulkan through Lavapipe. |

Alter presents the same DRM render node to applications for either GPU
service. Run `nanami-gpu-check --local` on a physical Intel machine or
`nanami-gpu-check --forwarded` for the Intel host path. The forwarded
check needs independent host engine measurements to establish GPU use.
Display and rendering are separate. The default Xorg configuration
uses software scanout even when a Vulkan or Zink application uses a GPU.
Honoka [selects its compositor](../../nanami/servers/apps/honoka/README.md#optional-vulkan-composition)
independently of the guest application. The CPU handles composition
when the display provider has no renderer.
Use the same bundle names with or without a render device. The disk
omits both the no-execution observer and test autostart unless built for testing.

### Choose a disk size

`--size-mib` sets the ext2 root filesystem capacity. The default is
2048 MiB or 4096 MiB with `--with-browsers`. Choose a larger root for
extra packages and home directories.
For example, a 4096 MiB root fits on an 8 GB drive.

```sh
./thirdparty/debian/build.py disk --size-mib 4096 --output out/debian-4g
```

The whole image includes another 65 MiB and 33 sectors for alignment,
EFI and GPT. The build reports the exact image size in bytes. Both
sizes are saved in `manifest.json` as `rootfs_size_mib` and
`disk_size_bytes`. Writing the image to a larger drive leaves the
remaining space unallocated. A new build starts with a fresh filesystem.
Run `df -h /` in Debian to see the remaining space shared with Nanami.
Use `df -k /` for a closer estimate in KiB before installing packages.
[Measured free space](../../docs/gpu-linux-kvm.md#sizing-the-debian-root-filesystem)
depends on the packages in the archive.

### Build hosts and caches

The pinned Rust toolchain builds Nanami on the host for x86_64 A9N
and x86_64 UEFI. Put LLVM 19 (including llvm-config, clang-scan-deps
and ld.lld), CMake 3.31, Ninja and NASM on PATH. Keep all of LLVM's
tools in the same bindir. The [component recipes](../../nanami/servers/README.md#graphics-dependencies)
produce the freestanding libraries for the servers. Debian's
[guest recipe](graphics.toml) builds the amd64 Mesa client and checks.

The default builder uses disposable Linux amd64 containers when
Docker is installed. The sources and outputs travel through tar
streams. No host directory or Docker socket is mounted. The rootfs
bootstrap is separate from compilation. The Linux amd64 alternative
`--builder native` needs mmdebstrap, the Debian archive keyring and
the packages listed in the graphics recipes, including Linux LLVM 19
tools on PATH. For `disk --with-browsers`, also install the build
dependencies listed in the [Surf recipe](surf.toml).
The Intel recipe downloads a private Zig 0.14.1.
Set `JOBS` to control compiler parallelism (default 3).

`out/dependencies/` holds the Debian archive, SHA-256 checked source
archives and compiled dependencies. Use a fresh `--cache-dir` to
refresh packages or after changing a native toolchain. An existing
graphics rootfs can be selected with `--rootfs-tar PATH`. Rebuild
offline with a populated cache and Cargo registry. Choose a new
output directory to keep any edits on the previous disk.

```sh
./thirdparty/debian/build.py disk --offline --output out/debian-2
```

The build publishes the disk, SHA256SUMS and manifest.json together.
Temporary copies of the rootfs and overlay are discarded. No local
files are imported unless you pass `--shared-linux-dir PATH`.
For a cross build without a local Docker daemon, copy the Docker
builder's `artifacts/` and `trixie-amd64-graphics-sudo.tar` together into
`out/dependencies/` and pass `--builder docker`. Only reuse a cache
from a trusted build of the same revision. The host still compiles and
links Nanami and creates both filesystems.
The lower-level commands below omit `disk`, retain the rootfs
and overlay, and preserve the original shared-linux import behavior.

## Debian userspace

This recipe adds a separate Debian 13 (`trixie`), amd64 userspace. It does not
replace Tiny Core or boot a Linux kernel. The default mmdebstrap include list is:

```text
systemd-sysv,xserver-xorg,xinit,xfce4,xfce4-terminal,dbus-x11,xserver-xorg-input-evdev,iputils-ping,ca-certificates,curl,openssh-client,inetutils-telnet,iproute2,bind9-dnsutils,netcat-openbsd,wget,sudo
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

### ALSA playback

Use `--with-audio` to include `alsa-utils` and its `aplay` command.
Adding `--with-browsers` also installs `gstreamer1.0-alsa`, which provides
the [ALSA sink](https://gstreamer.freedesktop.org/documentation/alsa/alsasink.html)
for Surf's WebKitGTK media pipeline. The disk builder caches
`trixie-amd64-graphics-sudo-audio.tar` or
`trixie-amd64-graphics-browsers-media-sudo-audio.tar` separately. A custom archive
must contain an executable `/usr/bin/aplay` when this option is selected.
With both options, include the GStreamer plugin `libgstalsa.so` as well.

```sh
./thirdparty/debian/build.py disk --with-audio --output out/debian-audio
cargo xtask run --image out/debian-audio/nanami-debian.img --audio
```

On Linux x86-64, `cargo xtask run` uses `-cpu host,+invtsc` for local KVM
guests when the host uses TSC for timekeeping and all reported Intel
processors support a constant, nonstop TSC. This assumes the VM stays on
the same host. Use `--cpu host` to keep QEMU's default CPU feature mask
or pass a specific model with `--cpu`. Alter checks the guest counter
against HPET before using it for [Linux time reads](../../tests/native-performance/guest-vdso.md).

Start `negoto run -b /alter/linux/debian-user d` in Nanami, then run
`aplay -l` in Debian. The Intel HDA provider currently offers one
48 kHz S16_LE stereo playback stream. See [PCM playback](../../docs/audio.md)
for QEMU host backends, recording to a WAV file and guest tests.

### SuperTuxKart in Xfce

In a graphics desktop terminal as `nanami`, install the Debian package once.
The desktop includes `/usr/games` in `PATH`. For an older disk, use
`/usr/games/supertuxkart` directly after updating Nanami.

```sh
sudo apt update
sudo apt install supertuxkart
supertuxkart
```

Check the OpenGL renderer in the terminal, start a race with effects
enabled, then quit and launch the game again. For a repeatable graphics
load, run the following command twice. The built-in profiler can mute
sound and counts frames drawn by the game, including frames that never
reach the display.

```sh
supertuxkart -R --track=lighthouse --numkarts=8 --screensize=1920x1080 --fullscreen --profile-time=30
```

OpenAL Soft uses signed 16-bit samples and five periods for the default
ALSA device. At 48 kHz with 960 frames per period this buffers 100 ms
of sound instead of 60 ms. The additional headroom can increase sound
latency. To tune it, set `periods` under `[ALSA Default]` in
`~/.config/alsoft.conf`. The profile leaves existing system settings in
`/etc/xdg/alsoft.conf` intact. On an older disk, the same settings can
be added to the user file without rebuilding Debian.

If the game exits and Zink can no longer enumerate a device, record
`nanami-info display --gpu` from the native shell and the serial log
around the **first** failure. See the
[physical GPU checks](../../docs/gpu-bare-metal.md).

### Browsers in Xfce

To include Chromium, Surf, GStreamer video plugins, the tools for Surf's
URL prompt and a fallback font for Japanese text, run this command on
the build host.

```sh
./thirdparty/debian/build.py disk --with-browsers --output out/debian-browsers
```

Boot `out/debian-browsers/nanami-debian.img` and start the regular desktop
below. The browser build uses a 4 GiB root by default and caches
`trixie-amd64-graphics-browsers-media-sudo.tar` separately from the standard archive.
Use the same flag with `--offline` to reuse that cache. A custom
`--rootfs-tar` needs the browser packages and their dependencies already
installed. Leave UID and GID 1000 available for the
[regular account](#build-a-disk).

For `disk --with-browsers` the builder also compiles a copy of Surf
from the pinned trixie sources with the Debian patches and WebGL
enabled. The [upstream default](https://git.suckless.org/surf/file/config.def.h.html#l48)
disables WebGL at compile time. On a GPU desktop, `command -v surf`
should print `/usr/lib/nanami/surf/bin/surf`. This build uses the
matching private web extension and the installed WebKitGTK libraries.
The launcher selects a private GStreamer GL plugin and a separate plugin
registry for the Vulkan desktop. On WebKit CPU video buffers it uploads the
texture planes and sets the GL fence in one dispatch. GL and DMA-BUF inputs
keep their original synchronization. Explicit GStreamer plugin paths or
registry settings take precedence. Run `GST_PLUGIN_PATH_1_0= surf` for a
comparison using the packaged plugin. See the
[upload and readback check](../../tests/graphics/README.md#surf-video-uploads).
The display-only desktop, manual rootfs import and in-guest APT
instructions below use the package-owned `/usr/bin/surf`. Installing
an updated Surf with APT updates that copy. Rebuild the image when
changing the [private source pins](../../nanami/servers/vendor/graphics.toml).
See the [WebGL check](../../tests/alter-linux/README.md#browser-gpu-rendering).

The GPU desktop selects a private GLVND vendor for Chromium, Surf and
their children. The [Zink recipe](zink.toml) uses the same Mesa source as
the Venus ICD and gives Gallium a separate library name. This version can
reuse ordinary upload buffers even with Vulkan device address flags.
Repeated creation and destruction of mapped buffers during video playback
can otherwise stall unrelated rendering while the device unmaps them.

The [Zink patch](mesa-26.0.3-zink-upload.patch) asks Venus to submit
work when a batch references at least 24 MiB. When multiple submissions
are outstanding, Zink reads the timeline semaphore counter so it can reuse
the buffers of every completed batch. This check does not wait for the
newest batch. The normal Vulkan heap threshold still controls when Zink
waits for completion. The 128 MiB shared resource limit per context
is unchanged.

For Venus uploads of at least 128 KiB per slice, Zink uses the normal
staging path. It estimates bytes from the source row pitch and the number
of rows of format blocks. Serializing a large video plane into a Vulkan
host image copy command would allocate a temporary command buffer and
copy the pixels again into shared storage. Smaller uploads remain eligible
for host image copies. See the [WebGL texture test](../../tests/alter-linux/README.md#browser-gpu-rendering)
and the [video upload check](../../tests/alter-linux/README.md#isolating-the-opengl-video-upload).

Debian's Chromium launcher sources `/etc/chromium.d/nanami-zink`. Surf's
launcher sets the same variables. When using private GLX and EGL, they
also select the matching GBM backend under `/usr/lib/nanami/venus/gbm`.
Explicit `GBM_BACKEND`, `GBM_BACKENDS_PATH` and GLVND overrides take
precedence. Other desktop clients retain Debian's GL vendor.

The supervised Venus driver requests write access when exporting a
shareable buffer for GPU import. A device-only buffer still cannot
be mapped by the CPU. Zink needs external semaphore file descriptors
to synchronize access across clients. It skips DMA-BUF sharing if
Vulkan lacks this feature, keeping ordinary GPU rendering available.

The Nanami KMS server needs a CPU mapping of a shared display buffer.
For new, shared, linear DMA-BUF scanout images on Venus, private Zink
selects coherent host-visible memory when the image supports it. Other
render targets and imported allocations keep the normal memory policy.
See the [GBM import check](../../tests/alter-linux/README.md#gbm-scanout-import).

On X11 with a render node, [Chromium](chromium-vulkan) requests Vulkan directly
for ANGLE and the compositor. It enables sync point graph validation so
Chromium can verify cross-channel dependencies without synchronously
flushing the GPU channel for each video submission. No video decoder is
forced. See the [browser check](../../tests/alter-linux/README.md#browser-gpu-rendering)
to inspect the selected renderer and measure displayed frames.

Images with both browsers and graphics omit Debian's native Intel and
Radeon Vulkan libraries and their ICD manifests. Chromium 156 loads
these libraries by name during device probing, even with Venus selected.
In Alter the guest sees a virtio render node. The Intel renderer runs
outside Debian. Both guest Venus drivers and Lavapipe stay available.

New browser archives use dpkg path exclusions. When importing an older
archive, the builder skips the same regular files in the output if the
ICD points at the expected library and neither file backs a hard link.
The source archive stays unchanged. Reinstalling Mesa inside an older
guest can restore the files.

Quit Chromium completely and run `NANAMI_CHROMIUM_VULKAN=0 chromium` to
compare the same private drivers with Debian's normal browser flags.
The launcher also skips these options for an explicit GLVND override,
a choice of GL, ANGLE or Vulkan backend, a GPU or compositing disable
switch, or an existing feature list. This keeps feature lists intact.
For a Wayland session or an explicit `--ozone-platform=wayland`, the
launcher leaves Chromium's rendering flags alone. Chromium 156's Wayland
surface factory reports native Vulkan as incompatible. The private EGL
and GBM libraries are still available for accelerated compositing.
The display-only desktop and sessions without a render node retain
Debian's defaults.

To compare with the distro driver on the same GPU, quit the browser
completely and run `/usr/lib/nanami/surf/libexec/surf` or
`__GLX_VENDOR_LIBRARY_NAME=mesa __EGL_VENDOR_LIBRARY_FILENAMES=/usr/share/glvnd/egl_vendor.d/50_mesa.json chromium`
from a fresh terminal. The image manifest records checksums of the four
private libraries and the EGL descriptor under `zink_sha256`.

The WebKitGTK media pipeline uses GStreamer. The browser archive includes
the OpenGL plugin for video presentation, WebM and MP4 demuxers,
parsers and decoders. The GL library alone lacks the GL elements. Video
decoding and GPU presentation are separate capabilities. For sound
add `--with-audio`. To check an installed guest, run this in Xfce.

```sh
for element in glupload glcolorconvert matroskademux vp9dec opusdec qtdemux h264parse avdec_h264 avdec_aac
do
    gst-inspect-1.0 --exists "$element" || echo "missing $element"
done
```

Older browser archives can display a box for every Japanese character.
Run `fc-list :lang=ja` in Xfce to check for a matching font. If the list
is empty, install `fonts-droid-fallback` from the admin console below
and restart the browsers. To build a fresh archive while keeping an old
one, specify a new `--cache-dir` on the build host.

To install the packages in a running Debian guest instead, use a
[4 GiB or larger root](#choose-a-disk-size). Start
`negoto run -b /alter/linux/debian admin` in Nanami Shell. In the
Debian console, install the packages and exit before launching Xfce.

```sh
apt-get update
apt-get install --no-install-recommends chromium chromium-sandbox surf suckless-tools x11-utils fonts-droid-fallback \
    gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad \
    gstreamer1.0-libav gstreamer1.0-gl gstreamer1.0-tools
exit
```

In Nanami Shell, start the desktop as the regular user.

```text
negoto run -b /alter/linux/debian-desktop-user --resolution 1920x1080 desktop
```

In an Xfce terminal, `id -u` should print `1000`. Start either browser
with a URL. Chromium rejects the root account in the original desktop.

```sh
chromium https://example.com
surf https://example.com
```

To test repeated Chromium launches offline, keep the window visible and run

```sh
nanami-youtube-check --webgl-only --launches 3
```

The check reuses a temporary profile and waits for Chromium to exit after
each launch. Look for `Nanami-WebGL-Passed` and `"exitCode": 0` three times.
The local page checks WebGL 1 and 2 texture transfers and rendered pixels.
The command fails if Chromium loses its GPU process during the check or
reports disabled Vulkan or GPU compositing.

On a 1920×1080 desktop, run `nanami-youtube-check` from the terminal
to measure [YouTube replay](../../tests/alter-linux/README.md#youtube-replay-on-a-full-hd-desktop).
It starts Chromium with a temporary profile, warms up the clip once and
reports dropped frames, the renderer and the video decoder. The check
requires Python 3, included in fresh browser builds.

The launchers retain Chromium's sandbox settings. Alter implements a
[subset of Linux namespaces and filters](../../nanami/servers/apps/alter/linux/linux-supported-syscalls.md#task-identity-and-control).
It lacks network and mount namespaces. Treat this as experimental browser
support and use trusted content. See the [local navigation check](../../tests/alter-linux/README.md#chromium-window-and-navigation).

To start without a URL, run `chromium` or `surf`. Press Ctrl+L in
Chromium or Ctrl+G in Surf, type a URL and press Enter. Surf starts
with a blank window. Its prompt uses `dmenu` and `xprop` from
`suckless-tools` and `x11-utils`.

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

For the complete console and Xfce disk with automatic graphics, start
Docker Desktop and use [the common disk command](#build-a-disk).
The following lower-level example builds a basic image without
the graphics packages and keeps the archive and overlay.

```sh
python3 thirdparty/debian/build.py --bootstrap --image
```

On macOS, `--bootstrap` automatically uses a disposable
`debian:trixie-slim` container with `--platform linux/amd64`, including on Apple
Silicon. For this basic image Docker only runs the bootstrap. It streams the tar to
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

Use `--bootstrap-backend docker` to select the same route explicitly. On
Linux, mmdebstrap skips chroot mounts and the container runs without
SYS_ADMIN. `--docker-image IMAGE` can select a trusted Debian image or digest.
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
  --include=systemd-sysv,xserver-xorg,xinit,xfce4,xfce4-terminal,dbus-x11,xserver-xorg-input-evdev,iputils-ping,ca-certificates,curl,openssh-client,inetutils-telnet,iproute2,bind9-dnsutils,netcat-openbsd,wget,sudo \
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

On x86_64 the default build parks the calling thread during regular file
`fsync` and `fdatasync`. Alter can process input and graphics requests
while POSIX waits for storage. A single control page carries the completion
status. Reads and writes keep their existing paths. If ext2 declines
completion registration, POSIX performs the sync directly. If the control
queue cannot attach, Alter uses the synchronous call.

Both services read `NANAMI_POSIX_QUEUED_IO` at build time. Set `sync` to
select the control queue explicitly or `0` to disable it. Other architectures
keep the synchronous default. The calling thread can wait longer under
load. The [file sync progress test](../../tests/alter-linux/README.md)
measures both its wait and the progress of other threads.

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
capacity is 2048 MiB or 4096 MiB with `--with-browsers`. You can set it with
`--size-mib`. The Debian tree is imported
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
800x600. Honoka clamps the guest mode to the physical display. On a Full HD
display, `--resolution 1920x1080` and **F11** use the full screen. The window
frame clips the edges until fullscreen. Recreate the context to select a
different Xorg mode.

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
driver with software rendering and private evdev devices. It does
not depend on PCI discovery, logind, udev, glamor or GPU render nodes.
The complete disk loads GLX even on a display-only device. Without a
render node, `/init` clears Venus, Zink and Kopper overrides and uses
Debian's packaged modesetting driver. On a `--with-browsers` disk, a
session with a render node uses the private DRI3 module. The basic
image keeps GLX disabled.
Both configurations disable Xfwm compositing. Honoka supplies absolute
pointer positions in framebuffer pixels and handles acceleration.
The desktop bundle sets `NANAMI_WINDOW_CURSOR=1` at launch. Alter sends
Xorg's CURSOR2 image and hotspot to Honoka. Mouse movement continues
to position the single native pointer even while Xorg is stopped.
The shape can lag until Xorg processes the input. The client cannot
move the native pointer with an X11 warp or KMS cursor request.

The native arrow remains available if a plane lacks hotspot support
or an image is missing, transparent or has no usable hotspot. Removing
the setting from the launch environment makes `/init` use `-nocursor`
and keeps the native arrow throughout. Other graphics sessions retain
guest-positioned KMS cursors. See the [X11 and scanout tests](../../tests/alter-linux/README.md#xfce-pointer-shapes).

`/init` creates a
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

The desktop profile retains GLib's persistent `keyfile` GSettings backend.
Settings are saved under `$HOME/.config/glib-2.0/settings/keyfile`. Ext2
supports writable shared mappings of regular files with [restrictions on
resizing](../../tests/alter-linux/README.md#growing-a-shared-file-mapping).
Continuing to use the keyfile keeps existing settings and avoids depending
on dconf's mapping behavior.

APT uses Debian's `_apt` account for downloads. Package installation
runs as root through `sudo` in the regular-user profiles.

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
its limits. The low-level build without graphics uses the software path.
The complete disk selects the render device automatically. The desktop runs in userspace
without logind or systemd services.
Filesystem change monitoring and replacement rename are provided by the native
VFS. Inotify ACCESS remains unsupported because cached reads bypass the provider;
unsupported flags and services still return explicit errors. This does not
claim compatibility with every Debian application or a complete Linux kernel ABI.

Reference: [mmdebstrap's trixie manual](https://manpages.debian.org/trixie/mmdebstrap/mmdebstrap.1.en.html).

## Intel GPU profiles

For a complete image, use [the unified disk command](#build-a-disk).
For a manual build on Linux amd64, start with the [private Intel and native Venus
build](../../nanami/servers/core-services/intel-graphics-server/mesa/README.md#build). Keep the three Nanami variables,
`dir` and `src` from those instructions in this shell. Install the
[graphics build dependencies](../../tests/graphics/README.md) for
Vulkan, XCB, libdrm, EGL and GL. The checks run under the Debian
userspace, so link against libraries and a libc compatible with trixie.

```sh
bash nanami/servers/apps/alter/shared/mesa/build-mesa.sh "$src/mesa_26.0.3.orig.tar.xz" "$dir/guest"
unset NANAMI_INTEL_TEST_OBSERVER NANAMI_HONOKA_VULKAN_DRIVER NANAMI_HONOKA_VULKAN_ICD
export NANAMI_INTEL_MODESET=1
python3 -B thirdparty/debian/build.py --bootstrap --image --with-graphics \
    --with-graphics-checks --venus-build "$dir/guest" --no-shared-linux \
    --rootfs-tar "$dir/trixie.tar" --output "$dir/debian"
sha256sum "$dir/debian/nanami-debian.img"
```

If an appropriate graphics archive is available, omit `--bootstrap`. A
minimal trixie archive lacks the required Mesa packages. Use a fresh
directory for the guest build. The desktop and console profiles share
the same rootfs. With `--with-graphics`, `debian` and `debian-desktop`
select the private guest ICD under `/usr/lib/nanami/venus` when
`--venus-build` is supplied. The loader uses Debian's virtio manifest
otherwise. Both profiles execute `/bin/sh /init` directly.
Alter publishes the DRM render node when a Venus provider is available
and owns the transport for the lifetime of the graphics session. No
guest-side registration or DRM master is required. The console uses
io.nanami.graphics.render-only, with no virtual monitor or modesetting.
The supervised Mesa client waits for the device memory allocation reply
before publishing the handle. A private allocation can retry once after
an explicit device memory shortage. See the
[Surf rendering tests](../../docs/gpu-surf.md#bounded-retry-for-a-private-allocation).
The modeset option compiles in the restricted Gen9 refresh control.
Leave NANAMI_HONOKA_REFRESH_MILLIHZ unset for firmware timing at boot.
See [testing on a physical PC](../../docs/gpu-bare-metal.md).

To test Debian's distribution Mesa through QEMU, omit `--venus-build`
from the image build and keep `--with-graphics`. Use the
[Linux host render server](../../docs/gpu-venus.md#distribution-mesa-with-virtio-venus)
and add `--validate-venus` to the GPU smoke tests. Some host servers
export memory without declaring a compatible handle type on the Vulkan
buffer. A successful guest pixel check alone will miss that error.
This QEMU setup does not replace the private Intel drivers required
for a direct hardware trial.

The following optional setup exercises distribution Mesa's DRI3 path.
Use the Xorg source matching the trixie server, a coherent, shared-memory
Intel GPU and QEMU with context-specific fences. The tested host pair
is QEMU 11.1.4 with virglrenderer 1.3.0 built using `--qemu
--coherent-dmabuf` as described in the host instructions above.

```sh
bash thirdparty/debian/xorg/build.sh xorg-server_21.1.16.orig.tar.gz "$dir/xorg"
NANAMI_VIRTIO_CONTEXT_FENCES=1 python3 -B thirdparty/debian/build.py \
    --image --with-graphics --with-tests --xorg-build "$dir/xorg" \
    --no-shared-linux --rootfs-tar "$dir/trixie.tar" --output "$dir/dri3"
```

This stages a second modesetting module and Xorg configuration.
Xfce selects this module when `/dev/dri/renderD128` is present and
keeps the packaged module otherwise. This setup
is experimental. See the [timeline constraints](../../docs/gpu-linux-kvm.md#context-timeline-qualification)
and [distribution Mesa validation results](../../docs/gpu-linux-kvm.md#debian-dri3-and-validation-controls)
before enabling it. Keep the default image settings for physical PCs.

In either Debian session, `nanami-gpu-check` runs Vulkan and
Zink pixel checks and prints the location of a private report under
`$TMPDIR` or `/tmp`. Use `--x11` in the desktop terminal for windowed
checks. Add `--glx` to run the same Vulkan and Zink/EGL checks followed
by Zink with a GLX core context. This flag implies `--x11`. Leave each
window visible. The X11 option reads each drawable
back from the X server after presentation and checks pixels on both
sides of the triangle diagonal. With a render node, Xfce sets
[`LIBGL_KOPPER_DRI2=true`](https://docs.mesa3d.org/envvars.html#envvar-LIBGL_KOPPER_DRI2)
for the shipped Xorg modesetting configuration without explicit modifiers.
Console sessions leave this setting unset.

The `--with-browsers` disk builds the private Xorg 21.1.16 modesetting
driver using [xorg.toml](xorg.toml). The browser profile can present a
coherent Venus transfer buffer to Xorg as a DRI3 pixmap. For an uncovered
full-screen window on a single unrotated output, Present can switch
the virtual KMS framebuffer directly to this pixmap. This saves the
copy into Xorg's screen buffer. Alter still copies the committed pixels
to Honoka. Smaller windows use Xorg's Present copy path.
Use `NANAMI_X11_DRI3=false chromium` with a fresh process to compare
the shared upload path. See [DRI3 and Present](../../tests/graphics/README.md#dri3-and-present)
for the flip and cleanup check.

On a local MIT-SHM 1.2 connection, the private Venus ICD can share the
linear 32-bit transfer buffer for each swapchain image with Xorg. This
requires a supervised renderer with exportable DMA-BUFs and cache-coherent
host memory. The queue manager waits for the present fence. Xorg maps the
buffer read-only and reads just the visible pixels, including on padded
rows. The ICD brackets the read with DMA-BUF synchronization and waits
for Xorg before recycling the image. This saves one full-frame CPU copy.
Xorg still copies the pixels into its drawable and presents through DRM/KMS.

If direct sharing is unavailable, the ICD can copy into a reusable
System V segment or send the image over the X socket. A rejected shared
upload retries the current frame on the socket. Use `NANAMI_X11_DMA_BUF=0`
to test staging and `MESA_VK_WSI_DEBUG=noshm` for the
[socket control](../../tests/graphics/README.md#comparing-zink-window-systems).
All these paths render with Vulkan. Video decoding is a separate operation.

When the imported graphics archive contains Debian's `libgallium-25.0.7-*.so`,
the builder installs `/usr/share/drirc.d/98-nanami-zink.conf`. Mesa 25.0.7
advertises `GLX_OML_sync_control` on Zink but its drisw path lacks the
callback for `glXGetSyncValuesOML`. The profile excludes that extension for
Zink so Chromium can select its fallback.

For `WebKitWebProcess` alone the same profile hides
`GL_EXT_multisampled_render_to_texture`. Both variants of the extension
share one Mesa capability. Surf on Misskey.io triggered a fault in
`zink_render_msaa_expand` while using this path. GPU compositing, WebGL
and Vulkan stay enabled. Other applications keep their own MSAA settings.
After an in-place Mesa upgrade, check both browsers before removing the file.
Fresh images with other Mesa versions keep the driver defaults.

Use `--record` for checked command recording and 512 repeated 8 KiB
updates. The boot harness accepts `--interactive-record` with
`--interactive-gpu`. Use `--timestamp` (`--interactive-timestamp` in the
boot harness) for 64 additional offscreen frames with timestamp queries
before the triangle and after compute. The time spans execution on the
selected Vulkan device and may include scheduler delays. It excludes
the CPU-side wait and query readback. Use `--transfer` or the boot
harness option `--interactive-transfer` for byte-checked 16 MiB copies
at two queue depths and two submit group sizes. See
[the fixture](../../tests/graphics/README.md#timeline-semaphore-and-transfer-measurements)
for the timing boundaries. Add `--timeline` for 65 wait-before-signal
points, `--sharing`
for two-process CPU mapping and Vulkan GPU writes over PRIME, and
`--sync` for explicit SYNC_FD transfers. The latter requires context
fences. The command returns an error on the first failed
check. The device name is reported by Mesa. Use the Nanami service
status to distinguish a direct Intel device from a virtual adapter.

For a physical Intel trial run `nanami-gpu-check --local`. Both the
Vulkan draw and Zink readback require positive GPU engine time from
the same DRM client before and after the measured frames. The times
are reported in nanoseconds. `--forwarded` checks for an identifiable
DRM client without a local engine field, as expected under QEMU.
Only separate host evidence can certify hardware rendering in this case.
These switches are mutually exclusive. They apply to the two main draw
tests, including `--x11`, and the `--timestamp`, `--record`, `--timeline`
and `--transfer` checks. Multi-process tests have separate reports.

With `--interactive-gpu`, add `--interactive-fdinfo` to check the
forwarded case. In the console this first requires a Vulkan render
that fails local qualification with status 79. Missing file information,
invalid output and failed pixels cannot satisfy this negative control.

With `--sharing` or `--sync`, the GPU-writing tests in the revised
fixture also apply `--local` or `--forwarded` in each peer. Look for
both `peer=exporter` and `peer=importer`. CPU-only mappings and queue
markers do not qualify for this check.

For CPU timing of each step, add `--profile` to `nanami-gpu-check --sharing`
or `nanami-gpu-check --sync`. In the interactive QEMU test combine
`--interactive-profile` with the corresponding check. See
[the sharing measurements](../../tests/graphics/README.md) for interpretation.

For CI, use `disk --with-tests --output out/debian-ci` to install the
Xfce autostart probe and package tests. Test disks have
`test_autostart` set to true in `manifest.json`. Omit these tests from
the interactive disk.

With a fresh test disk containing `negoto-smoke`, the following command
tests the regular-user console without networking. It builds and installs
a small local package, sets the user password with `passwd`, authenticates
with that password to run `sudo passwd root` and checks that
`no_new_privs` blocks setuid execution.
QEMU discards guest changes when the test ends.

```sh
python3 -B tests/negoto/qemu-smoke.py --debian --user-bundles \
    --image out/debian-ci/nanami-debian.img --net none --accel kvm --smp 2
```

For the negative control, add `--intel-observer` to a test build.
Cargo uses the same Intel server and Venus client recipes. This sets
`graphics` to `intel-observer` in the manifest. The observer records
commands without executing them on a GPU. The pixel checks must fail.
Keep this image separate from disks used to check real hardware.

```sh
./thirdparty/debian/build.py disk --with-tests --intel-observer --output out/debian-observer
image=out/debian-observer/nanami-debian.img
for driver in anv hasvk; do
    for cpu in 1 4; do
        python3 -B tests/negoto/qemu-smoke.py --debian --intel-observer "$driver" \
            --image "$image" --storage usb --accel kvm --smp "$cpu" --timeout 165
        python3 -B tests/negoto/qemu-smoke.py --debian-desktop --net user \
            --intel-observer "$driver" --image "$image" --storage usb \
            --accel kvm --smp "$cpu" --timeout 310
    done
done
```

The manual build without `disk` still requires `--with-graphics`,
`--image`, `--venus-build` and `NANAMI_INTEL_MESA` for this check.

This checks cross-process CPU mappings and resource release through
both private Intel drivers. In the console one peer also exits with
an unsubmitted dependency. The receiver must observe a failed fence
and remain usable. Vulkan and Zink must select the expected
driver and reject the first checked pixel. For windowed Zink the
vertical flip puts pixel zero on the edge, so pixel one must fail.
The desktop requires independent Zink failures for EGL and GLX. It also
checks that all four producers (PRIME, Vulkan, EGL, GLX) released their
resources. The desktop needs network access for Debian package checks.
A crash, early exit or
spurious success fails the control. See the
[observations](../../docs/gpu-linux-kvm.md#private-intel-memory-sharing-on-debian).

On Linux KVM with a working Venus-capable QEMU and an Intel render
node, test the manual image with the following commands. For a unified
`disk` image, add `--default-bundles` to each interactive check and use
`--image out/debian/nanami-debian.img`. Repeat with
--smp 1 and --storage ahci. For the CI image use --debian without
--interactive-gpu or use --debian-desktop --net user. Omitting
--virtio-venus from the CI run checks the standard Debian profiles.
The interactive run starts with two DRM clients. Add
--interactive-sharing for two more clients writing the shared buffer,
--interactive-timeline for another drawing client, or
--interactive-sync for two more pairs using explicit synchronization.
Check the [VirtIO requirements](../../tests/graphics/README.md#virtio-gpu-service-with-intel-host-rendering)
before testing the last option.

```sh
python3 -B tests/negoto/qemu-smoke.py --debian --interactive-gpu \
    --image "$dir/debian/nanami-debian.img" --storage usb --accel kvm \
    --virtio-venus /dev/dri/renderD128 --smp 4 --timeout 155
python3 -B tests/negoto/qemu-smoke.py --debian-desktop --interactive-gpu --interactive-glx \
    --image "$dir/debian/nanami-debian.img" --storage usb --accel kvm \
    --virtio-venus /dev/dri/renderD128 --smp 4 --timeout 155
```

On a unified disk add `--user-bundles` to either interactive test to
select the regular-user profiles. The shell checks for UID and primary
GID 1000, write access to both private directories, sudo on the fresh
disk and return to UID 1000 before accepting the graphics result.
This option also works with `--interactive-framebuffer`.

The second command opens the Xfce terminal with Ctrl+Alt+T, starts
`nanami-gpu-check --glx` and logs out only after it succeeds. The
runner checks all three triangles on the virtual display and requires
each to disappear before counting the next. Omit `--interactive-glx`
to check only Vulkan and EGL. Use the
default Xfce wallpaper, shortcuts and initial window placement for this
input test. No Debian network is needed for either manual profile.

To exercise the same interactive image with the firmware framebuffer,
use standard VGA. Pass `--interactive-framebuffer virtio` to repeat
with a display-only VirtIO-GPU. For example, boot the console and
desktop separately.

```sh
for profile in --debian --debian-desktop; do
    python3 -B tests/negoto/qemu-smoke.py "$profile" --interactive-framebuffer \
        --image "$dir/debian/nanami-debian.img" --storage usb --accel kvm \
        --smp 4 --timeout 155
done
```

This control uses the same bundle names. With no DRM render node,
the session drops the Zink and loader overrides and uses the standard
Xorg KMS configuration. The test checks the absence of the render node,
runs `dpkg --print-architecture` and checks the successful return to the
Nanami shell. No Venus session may bind. The desktop also requires a
visible Xfce session and a terminal opened from the USB keyboard.
This proves display compatibility only.

On a complete disk built after v0.12.1, check the default software
drivers and two moving application windows without setting any Mesa
environment variables.

```sh
python3 -B tests/negoto/qemu-smoke.py --debian-desktop --default-bundles \
    --interactive-framebuffer vga --interactive-apps \
    --image out/debian/nanami-debian.img --storage usb --accel kvm --smp 4 --timeout 180
```

The Xfce terminal must report llvmpipe in `glxinfo -B` and a CPU
llvmpipe device in `vkcube`. For each application, the runner requires
three distinct frames followed by disappearance of the window. It checks
the timeout status of glxgears, the exit status of vkcube and the return
to the native shell. Use `--interactive-framebuffer virtio` to test a
display-only VirtIO device with the same image.

Add `--host-process-stats` to either interactive desktop test on Linux
to record `xfce-startup.json` in the test log directory. The stream and
desktop intervals start after typing the launch command. The terminal
interval starts immediately before Ctrl+Alt+T. Screen observations include
the two-second settling check and host polling. The CPU time is for the
QEMU process, including guest execution. Separate renderer processes
are outside that measurement. Use isolated runs for comparisons.

To check software rendering separately, add `--interactive-software`
to the `--debian --interactive-framebuffer` test. The matching
interactive commands are

```sh
test ! -c /dev/dri/renderD128
vk-check lvp
LIBGL_ALWAYS_SOFTWARE=1 MESA_LOADER_DRIVER_OVERRIDE=zink GALLIUM_DRIVER=zink gl-check lvp
```

The Vulkan check requires a CPU device with Mesa's LLVMpipe driver ID.
The OpenGL check requires Zink on LLVMpipe. Both programs verify pixels.
Neither result qualifies as hardware acceleration.

For the same check in windows, use `--debian-desktop` with
`--interactive-framebuffer` and `--interactive-software`. The test
checks Vulkan, Zink/EGL and Zink/GLX in sequence. Each program reads
back its framebuffer and X11 window. The host verifies that each
triangle reaches Honoka and disappears before the next program starts.
With `--interactive-apps`, the unmodified demos run first. Only the
subsequent Zink checks select the Vulkan-backed OpenGL driver.

Add `--interactive-apps` to the `--interactive-gpu` desktop command to try stock Debian
`glxgears` and `vkcube` before the triangle checks. This test samples
the unscaled desktop in the host, looking for the rotating gears and
textured faces in trixie's demos. It checks motion across three samples
while the same new i915 client accumulates additional render time.
It then requires the image and client to disappear. It checks the
timeout status for the continuously running gears, requires vkcube
to exit successfully after 180 frames and starts a fresh measurement
for the triangle checks. Leave these applications at the default size.

The console test requires at least two distinct DRM clients with
increasing Intel render engine time. The desktop test with GLX requires
at least three. Both tests require a successful return to Nanami. Both exercise
VirtIO forwarding. Direct Intel GT ownership still needs a physical trial. For the individual results and limitations
see the [Linux KVM log](../../docs/gpu-linux-kvm.md).
