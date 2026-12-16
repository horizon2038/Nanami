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

For repeated identity queries A9N delivers faults to a **second thread in
the exact guest address space**. After eight eligible calls by a single
thread group leader with an exclusive VM, the next calls go to this peer.
It handles getpid, gettid and already cached POSIX getuid, geteuid, getgid
and getegid values. Each still incurs a fault IPC and reply. The peer uses
register arguments and one temporary RX page with a separate capability
root and an IPC buffer that is never mapped into guest memory.

Alter looks for a free page below the vDSO, then in the normal private
mapping range. It uses the current VMAs, including PROT_NONE reservations.
Alpha rejects occupied or uncertain pages before mapping. Only an explicit
occupancy result permits retry at another address. The guest and peer use
the same top-level page table. No guest subtree is attached to Alter.

All other operations use the common controller. It owns the dispatcher,
descriptor tables, signal handling, VM policy and I/O actors. Both modes
use the same checked memory access paths.

The peer cannot issue filesystem or memory management operations. On the
first other fault it calls the controller **before** emulation. Alpha stops
both PCBs, restores the controller as resolver, detaches the peer and removes
the RX page. A9N rewinds an unresolved syscall when suspended. The original
instruction then runs under the controller. Signal delivery uses the same
stop path. Failed stops retain the mapping. The inactive PCB belongs to the
process arena until reap. Syscall tracing and profiling suppress activation.

**Trust boundary.** The guest can see the temporary executable page.
The receiver cannot access the controller's stack or heap. Its only two
ports are a private fault endpoint and an identified controller callback.
The guest retains its sealed root. If another thread shares the VM or
no suitable RX page is available, the controller keeps the request path.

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
