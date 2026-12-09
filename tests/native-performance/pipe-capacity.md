# Linux pipe bursts and the Wikipedia startup stall

The real `https://ja.wikipedia.org` workload reproduced a white Surf window
stuck at 49% in a normal four-CPU/4-GiB x86_64 TCG snapshot VM. A separate
GStreamer diagnostic shows its plugin scanner writing a 6,784-byte reply while
the parent is still sending roughly 70-byte requests. Both directions used
Alter's one-page pipes and stopped making progress. This is distinct from the
ordinary writable-file MAP_SHARED failures also present in the log.

Use the usual Linux default of sixteen 4-KiB pages for each active pipe, but
keep `PIPE_BUF` at 4 KiB. Capacity policy remains entirely in Alter; a one-page
pipe is not inherently a POSIX violation. Atomicity must compare the original
write length with `PIPE_BUF`, not the ring capacity or a bounded copy quantum.
Larger writes can make short progress when only part of the ring is free.
The existing raw allocation, initialization-before-publication, wrap handling,
copy-failure rollback, notification and release rules remain unchanged. An
active buffer uses 60 KiB more RAM; unused capacity is not eagerly initialized
or copied. There is no Kernel/ABI change, new wait loop, fixed sleep, codec
disablement or application package/configuration workaround.

These distinctions follow [Linux pipe(7)](https://man7.org/linux/man-pages/man7/pipe.7.html).
GStreamer's [plugin loader](https://github.com/GStreamer/gstreamer/blob/1.26.2/subprojects/gstreamer/gst/gstpluginloader.c)
finishes the current blocking packet write before returning to its polling
loop, explaining why the request/reply burst matters here.

## Verification

The host pipe, sendfile and readiness targets pass 176 tests on AArch64 and
176 on x86_64/Rosetta, with none ignored. All three harnesses import the actual
production pipe limits rather than a duplicate 4-KiB capacity. New checks cover
the 4-KiB atomic boundary independently of ring capacity, bounded large-write
progress, and the request/reply payloads. Existing wrap, fault, EOF and wake
checks remain. Linux and FreeBSD Alter cross-build on both architectures;
only x86_64 guest execution is exercised here.

`tests/alter-linux/pipe-duplex-burst.c`, linked with `signals-x86_64.S`, sends
64 request records of 70 bytes and a 6,784-byte response over two real pipes,
with fork, close, complete payload checks and wait/reap. The same integer-only
static fixture hits its five-second SIGALRM guard with the old implementation
(status 142, no PASS) and completes with PASS/status zero with the fix. Each
uses a separate completed snapshot VM on the same owned image.

An additional normal Surf run displays the live Japanese Wikipedia page,
including its layout and images. The before/after screenshots were separately
viewed and preserved as `wikipedia-before-pipe.png` (white at 49%) and
`wikipedia-after-pipe.png` (page content) under `out/vm-peers-8t4X3i/`.
The title fixture incorrectly expected Japanese text while this response's
title is `Wikipedia`, so its status 7 is **not** relabeled as a passing test or
used for a document-time comparison. Visible page content is independent
evidence, not proof of satisfactory scrolling/input latency or real-hardware
speed. Much of the CJK text still appears as missing-glyph boxes in this guest;
full font/rendering correctness is not claimed. The reported hardware SIGTRAP is not reproduced or explained by this
fresh-VM check; no claim is made that this fixes every browser failure.

Frozen normal Alter hashes:

- Control: `1345edea2f520a67fdfcfb119f67937dc377c1e50bed6db6591166ddf8bb374b`.
- Fixed: `0cec3d165cdf02b84f76711bf2708ee2278258b17d652fa1c89cf37686b75a38`.
- Native fixture: `7a44b50c72fa1664b6ffa68196302878b031899ba998b8afb4283b3988444028`.

Raw evidence and owned runners are `pipe-capacity-*`, `pipe-burst-*` and
`wikipedia-*` under `out/vm-peers-8t4X3i/`. Kernel, Alpha, Booter, packages and
Xorg configuration are held constant. Each producer is collected before
reinjection; exact readback restores the original Alter and session afterward.
The real-hardware `build-desktop` image and physical USB are not changed.
