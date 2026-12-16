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

UtD joins the guest's low 512 GiB of user page tables to the address space
where Alter runs its Linux handlers. A fixed offset per VM keeps guest code,
stack and heap separate from native mappings at overlapping addresses.
The guest continues on its own restricted root. A9N still delivers syscalls
to the controller by fault IPC, so even an operation such as getpid still
pays for delivery and reply. The dispatcher, descriptor tables, signal
handling, VM policy and I/O actors are shared with isolated mode.

**Trust boundary.** The controller can see the entire joined subtree for
the life of the VM. A bug in the controller could access other guest data
through this mapping. Guest page permissions still apply. Alter checks the
Linux range and Alpha checks actual resident RAM and write permissions.
Only the controller uses validated addresses, synchronously. Deferred or
shared pages and ranges outside the subtree use the existing checked path.
No supervisor capability, stack or heap is mapped into the guest.

Initial attachment failure fails the launch. Other VMs attach on demand.
The supervisor has 96 concurrent slots. If a new VM cannot attach, its
copies use the checked path. See [table retirement](../../../src/nanami_core/memory/README.md#optional-supervisor-view-on-x86-64).
Build with `NANAMI_UTD_DIAG=1` for cumulative controller counters at
process exit. These include checked and cached resolutions, and requests
denied by Alpha. Keep this setting unset for timing.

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
