# Stock Surf input and painted-pixel gate

`tests/alter-linux/surf-interactive.c` starts the unmodified `/usr/bin/surf`
with an HTTP URL serving `surf-interactive.html`. The same HTML is served at
`/page2`. No Surf options, scripts, packages or acceleration settings change.
The observer uses the guest's existing X11/XTest libraries and checks:

- Initial document title and four samples of its blue painted marker.
- Input focus acknowledgement before sending the string `nanami`.
- The complete input string and green marker, not just key delivery.
- Button activation and the pink marker.
- PageDown and a gold marker, then PageUp and the initial blue marker.
- A real link click, second HTTP request and purple navigation marker.

GTK's unmapped group leader is not the application window. Stock Surf's
configuration/security indicators remain enabled: the exact document title
must be the suffix of the actual title. The pointer moves off the link after
navigation because Surf otherwise displays its hovered URI instead of the
document title. A focus/title/pixel timeout is a failure, not a skipped gate.
The browser remains alive for the owned VM controller's independent final
framebuffer screenshot; that controller terminates and reaps its snapshot VM.

This is a functional X11-level test, **not** physical keyboard/mouse or
end-to-end display latency. It polls every 20 ms and makes synchronous Xlib
queries, so its nanosecond fields are observer elapsed intervals, not an
unperturbed performance measurement. It does not establish commercial-OS
parity. Ctrl+Home did not return to the top in the preceding trial and is not
covered by the passing PageUp gate; its failure log is retained.

Strict x86_64 Linux compilation uses the existing LP64 Xlib declarations,
`thirdparty/tinycore/tools/start-x86_64.S`, guest `libX11.so.6` and libc. The
normal native Linux build can instead link with `cc ... -lX11 -ldl`.
The probe dynamically resolves XTest and rejects an unavailable extension.

The accepted pre-optimization run is `browser-interactive-final.log` under
the owned `out/vm-peers-8t4X3i/` directory, with all seven stages passing.
Its producer exited and was collected; the ordinary session was restored
with exact readback. The final screenshot remains in `/private/tmp/nsp-nlz2jzz8/`.
Earlier selection, focus, Ctrl+Home and hovered-title failures remain in
separate logs rather than being overwritten.

The refreshed, separate normal full-phase execution profile is
`current-normal-fullphase.tsv.gz` in the same owned directory. Its producer
and both ELF-fingerprint symbolizers completed before compression. All
565,793 populated rows were exported, with zero dropped translations and
confirmed paused/acknowledged boundaries. These are TCG execution diagnostics,
not elapsed CPU-time shares. Alpha/Booter/Alter match the accepted `cfebd50`
checkpoint; Kernel and archive were not replaced. The existing local
HTTP/JavaScript/title/HTTPS/EWMH fixture also passed.
