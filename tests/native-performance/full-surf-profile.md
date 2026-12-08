# Unsaturated full-phase Surf diagnostic

The optional host-only TCG profiler accepts explicit entry and output-row
bounds up to 1,048,576 each. Its standalone default remains 65,536 entries
and 512 output rows; the Python controller still defaults to 131,072 and
512. Captures record both configured bounds in their boundary metadata.
Invalid/noninteger Python bounds are rejected before creating any output.
This does not enable profiling in ordinary runs or change guest binaries.

The preceding 131,072-entry captures saturated. A larger capture of stock
Surf with the normal `14cc8a5` Alter binary completed with:

- Capacity 1,048,576; 768,611 translated-block records used.
- Zero dropped translations overall and in the measured phase.
- 1,335,923,296 TB entries, all tracked.
- 6,509,110,532 translated-slot weights, all tracked.
- All 568,718 phase-populated rows exported, not just the largest 512.

These are execution diagnostics, not CPU-time shares, retired-instruction
counts or latency improvements. REP re-entry and partial block execution
still limit interpretation. The phase covers launch, the window, event-loop
pings, local HTTP/JavaScript/title, HTTPS and browser-parent termination/wait.
It is **not startup-only**, and waiting for the browser parent does not prove
that all WebKit descendants have completed their asynchronous teardown.

Exact whole-block byte/fingerprint matching identifies substantial work in
Alter process lookup/readiness/clock handling, Alpha mapping/physical-page
metadata and the guest dynamic loader. Loader private code must not be named
after the nearest exported symbol. Guest libc memset work also appears.
These counts motivate investigation; they do not by themselves establish a
commercial-OS comparison or a dominant wall-time bottleneck.

Evidence remains under the owned `out/vm-peers-8t4X3i/` directory:

- `wide-startup-profile.log`, producer log, and per-ELF attribution text.
- `wide-startup-profile.tsv.gz`, relocated from the terminal diagnostic
  producer's `/private/tmp/nsp-gsl0w725/profile.tsv`. The uncompressed file
  SHA-256 is `1c86cbeec86dadd5e203ab0e0a67098f3b7afd7d053a6d0e1e720d6a95b03dbf`.
  Compression preserves the complete 38,867,099-byte table, reduces disk
  usage, and avoids retaining another uncompressed copy.
- Original boundary metadata, serial log, request log and guest report remain
  in `/private/tmp/nsp-gsl0w725/`. Both snapshot boundaries require QMP stop
  acknowledgement, confirmed paused state and plugin acknowledgement.

The producer and symbolizers exited successfully and were collected before
compression. The normal guest session was restored with exact readback;
Alter, Alpha, Booter, Kernel, the initramfs archive and Xorg configuration
were not replaced for this diagnostic. The HTTP/JS/title/HTTPS/EWMH fixture
passed. No timing from this instrumented VM is used as an ordinary result.

Validation: the actual installed QEMU-header C model passes strict C11
warnings and separately ASan/UBSan; the Python controller has five passing
tests including default/explicit limits and rejection before output creation.
