# Alter launcher

```text
alter [-t] [-d] [-g [--fb-size WIDTHxHEIGHT]] [-os linux|freebsd] [--mode isolated|utd] <binary> [args]
```

## Linux execution mode

The default is `isolated`. On x86-64, `utd` selects **Under the Desk** for
one launch. Set the option before the executable, or when creating a Negoto
container. For example, use one of the following in the Nanami shell.

```sh
alter --mode isolated linux /alter/linux/bin/busybox uname -a
alter --mode utd linux /alter/linux/bin/busybox uname -a
negoto run --mode utd --bundle /alter/linux/debian-desktop --resolution 1280x720 debian-desktop
```

To switch back, stop the container and launch a new one with `--mode isolated`
or omit the option. `negoto create` records the choice when preparing the
guest. A later `start` uses that choice. Fork, thread creation and exec keep
the launch mode. No guest argument, environment variable or runtime syscall
changes it. The option is Linux-only.

### Identity calls on x86-64

After eight consecutive eligible calls, Alter can ask Alpha to start a
receiver on the guest thread's CPU. Each thread can then issue `getpid`,
`gettid`, `getppid`, `getpgrp`, `getuid`, `getgid`, `geteuid`, `getegid` and
`sched_yield` without queuing at the central controller. The receiver uses a fault IPC
and a reply for each call. The kernel and its scheduling rules are unchanged.
Tracing, exit diagnostics, active syscall filters and pending signal
delivery suppress activation. A blocked signal in a different task does not. Profiling uses the controller unless explicitly measuring UtD.

In `isolated` mode each receiver runs in a separate address space. Alpha
maps one read-only executable page there with the code, thread and group
IDs, parent ID and cached POSIX credentials. The receiver has no guest
mappings, stack or user-accessible IPC frame. No address is reserved in
the guest. Other calls, memory faults and uncached values return to Alter.
If the optional receiver is unavailable, the controller continues to
handle every fault. Alter revokes affected receivers before updating a
parent, group or session.

### Under the Desk

In UtD the receiver shares the guest's page table. When multiple tasks use
the VM, each receiver uses the same register-only entry as in isolated mode,
with its own RX page in a checked guest reservation. The IPC frame and stack
stay outside the guest mappings.

For a sole UtD VM user, the register-only entry answers the eight identity
queries from an immutable copy of the admitted values. A flag on the RX page
allows only this private receiver to call Rust for other queries.
Alter finds four free pages below the vDSO or in the private
mapping range. It respects PROT_NONE reservations. Alpha checks all four
pages against resident, lazy, device and shared mappings. Only an explicit
occupancy response permits trying a different address.

| Offset | Access | Contents visible to both threads |
| --- | --- | --- |
| 0–8191 | RX | Position-independent entry, Rust dispatcher and immutable task values |
| 8192 | R | The receiver's fault IPC frame with the guest's register arguments |
| 12288 | RW | A non-executable stack. Each call to Rust resets the stack pointer. |

The receiver uses a separate capability root with a private fault port and
an identified callback to Alter. The guest retains its sealed root. Alter's
management stack, heap and capabilities stay in the controller. The sole
VM user can read the entire reservation and write the stack. No guest
pointer is taken as a trusted Rust reference. The calling thread is
blocked during a local call.

A [shared Rust dispatcher](linux/utd.md) handles stable queries and selected
virtual-device operations. The controller checks eligibility against its
live state and the projected snapshot. A shared file table contributes no
descriptor entries. The snapshot covers up to 512 low descriptors. Higher
descriptors use the normal Linux path and retain the same limits.

On a miss, the receiver hands back the pending fault before applying any
effect. Alpha stops both threads, restores the original resolver, detaches
the receiver and unmaps the reservation. A9N rewinds an unresolved syscall
when suspended. The original instruction then runs under the controller.
Signal delivery uses the same stop path. A partial installation cannot be
rearmed. The inactive PCB belongs to the process arena until reap.

Use `cargo xtask build` for a complete x86-64 build. It builds a small
release receiver even for debug supervisors and embeds it in Alter/Linux.
A standalone build without the embedded receiver uses the controller.

Build with `NANAMI_UTD_DIAG=1` to count local replies at normal handback
in the serial log under `[alter.utd.peer]`. Asynchronous interruption can
end a run without that record. Keep this setting unset for timing.

## Tracing and graphics

`-t` prints syscall traces to the guest terminal. Combining `-t -d` sends them
to serial instead, so diagnostics do not overwrite an ncurses/TUI screen.

`-g` / `--graphics` exposes the graphics devices to the guest. For Linux,
`--fb-size` selects the initial `/dev/fb0` content size, for example:

```sh
alter -g --fb-size 640x400 /alter/linux/bin/doomgeneric-fbdev -iwad /bin/doom1.wad
```

Without `--fb-size`, the requested size remains 800x600. Width and height must
be positive decimal integers separated by `x`; `--fb-size` requires `-g` and
must precede the guest executable. It is not passed to the guest's argv or
environment. Zero, malformed, duplicate, and overflowing sizes are rejected.

Honoka adds the title bar/borders and may constrain the content size to its
minimum window size or the desktop bounds. Alter queries the resulting content
size and uses it consistently for fbdev screen information, stride, byte length,
stat, and mappings. Clients must use `FBIOGET_VSCREENINFO` / `FBIOGET_FSCREENINFO`
to discover the actual mode, not assume their requested dimensions were accepted
unchanged. The pixel format remains 32-bit BGR with opaque alpha.

The launch setting is inherited across fork and retained across exec. Processes
in the same graphics session share its dimensions; unmapping/remapping does not
reset them to the default. This option sets the **initial** mode, not a runtime
window-resize API. `FBIOPUT_VSCREENINFO` mode changes remain unimplemented.

The launch IPC remains backward-compatible for callers using the existing
16-byte `argc, envc` header. `ALTER_LAUNCH_FLAG_FB_SIZE` (bit 3) adds an 8-byte
word at offset 16: width in its low 32 bits, height in its high 32 bits. Strings
then start at offset 24. The receiver validates the flag, header extent, and
dimensions before spawning. Both client and server must support the extension
to use an explicit size; legacy launches still use the original wire format.

See `tests/alter-linux/framebuffer.md` in the repository root for regression
tests. No kernel or Honoka protocol extension is required.

### Render devices

With graphics access, Linux and FreeBSD applications can discover a
VirtGPU render node through libdrm. Alter queries the Nanami GPU service
for a usable Venus capset. When present, Mesa opens `/dev/dri/renderD128`
and issues VirtGPU ioctls. Linux also exposes the corresponding DRM
entries in sysfs. FreeBSD uses its own device enumeration and ioctl ABI.
The service can use a different physical GPU without changing this ABI.

Opening a render node requires neither a window nor DRM master. Alter
owns the connection for the process tree and creates separate file
descriptions for independent opens. Closing `/dev/dri/card0` does not
revoke an open render node. A display-only service keeps the KMS and
framebuffer paths available without advertising Venus.

The [Debian profiles](../../../../thirdparty/debian/README.md#intel-gpu-profiles)
start their normal init directly. The [Linux workers](linux/workers)
are optional programs for the software renderer and WebGPU. They do
not participate in standard DRM discovery. See the
[VirtGPU tests](../../../../tests/alter-linux/drm.md#virtgpu-discovery).
