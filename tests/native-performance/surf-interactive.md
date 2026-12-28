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

Start `python3 tests/alter-linux/serve-surf-performance.py` on the KVM
host. Build the observer as described [below](#debian-startup-and-page-latency)
and run `./surf-interactive http://10.0.2.2:18086/interactive` in Xfce.
The host serves the second page at `/page2` and logs the JavaScript
acknowledgements under `/interactive-event`. Require all seven
`x11-pixels=pass` stages and `SURF-INTERACTIVE-STATUS=0`. An event
acknowledgement alone cannot establish that the page was painted.

To check key repetition under rendering load, run
`./surf-interactive http://10.0.2.2:18086/interactive --repeat-input`.
The observer appends a fragment to enable twelve rounds in the same input.
Each round requires the exact string `nanami`, six ordered press and release
pairs, and no repeat flag. Only the final key release acknowledges a round.
The page alternates two green colors so a previous paint cannot satisfy
the next check. Keep the X server's keyboard repeat settings unchanged.
Require all 18 stages, including `input-00` through `input-11`, and
`SURF-INTERACTIVE-STATUS=0`. The server should receive `round-00` through
`round-11` once each. A `bad-round-` event records the first incorrect
sequence with uppercase presses, lowercase releases and `!` for repeats.

On the Debian disk at `8aec8a78`, both modes passed on display-only
VirtIO and on VirtIO Venus with Intel ANV. Each of the four boots used
four KVM vCPUs and a 1920×1080 Xfce desktop. Both repeated-input runs
had all twelve distinct acknowledgements and all 18 X11 paint checks.
These were functional runs. Some overlapped host compilation.

At `5b462ee0`, the seven stages passed with both a display-only VirtIO
device and Intel ANV through VirtIO Venus. Both trials used Debian
trixie, Surf 2.1+git20250419-1, WebKitGTK 2.54.5, four KVM vCPUs,
4 GiB of RAM and a 1920×1080 Xfce screen. The server recorded the
complete input value and the link request. The trials overlapped
other host work and only establish functionality.

GTK's unmapped group leader is not the application window. Stock Surf's
configuration/security indicators remain enabled: the exact document title
must be the suffix of the actual title. The pointer moves off the link after
navigation because Surf otherwise displays its hovered URI instead of the
document title. A focus/title/pixel timeout is a failure, not a skipped gate.
The browser remains alive for the owned VM controller's independent final
framebuffer screenshot; that controller terminates and reaps its snapshot VM.

Observation subscribes to root/child creation, mapping, reparenting and
property changes before launching Surf, and rejects an existing visible Surf
window. A bounded one-second discovery fallback covers subscription races.
Stage-title queries follow WM_NAME events with a one-second fallback.
Only a matching title awaiting its expected pixels uses 20-ms pixel
polling. Pending Xlib events are drained before waiting
on the connection, including events queued by a synchronous query. Query and
discovery-visit counts are reported separately from the functional gates.

This is a functional X11-level test, **not** physical keyboard/mouse or
end-to-end display latency. It still makes synchronous Xlib queries, and has
fallback/pixel polling, so its nanosecond fields are observer elapsed intervals,
not an unperturbed performance measurement. Old and new observer intervals
must not be treated as a product speed comparison. It does not establish
commercial-OS parity. Ctrl+Home did not return to the top in the preceding trial and is not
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

The event-driven refresh is `bootstrap-events-interactive.log` under the same
owned directory. Strict Linux compilation passes with`-Wall -Wextra -Werror`.
All seven gates pass on the ordinary bootstrap-hash Alpha, unchanged Alter and
unchanged Kernel. The run reports289 discovery visits and54 stage-title queries,
with20 pixel checks across the seven stages. No speed ratio is inferred from
these counts. Its producer completed and was collected, the original ordinary
session was restored exactly, and the independent final framebuffer in
`/private/tmp/nsp-lipt9s0q/clang-finished.png` shows the purple navigation marker
and stock Surf title. The browser's configuration/security indicators stay on.

The refreshed, separate normal full-phase execution profile is
`current-normal-fullphase.tsv.gz` in the same owned directory. Its producer
and both ELF-fingerprint symbolizers completed before compression. All
565,793 populated rows were exported, with zero dropped translations and
confirmed paused/acknowledged boundaries. These are TCG execution diagnostics,
not elapsed CPU-time shares. Alpha/Booter/Alter match the accepted `cfebd50`
checkpoint; Kernel and archive were not replaced. The existing local
HTTP/JavaScript/title/HTTPS/EWMH fixture also passed.

## Debian startup and page latency

Use an owned Debian desktop snapshot with Surf, Fastfetch and libXtst installed.
Build both observers for the guest's amd64 libc and Xlib. From the repository
root, the following commands use the development libraries on a Debian builder.

```sh
cc -O2 -Wall -Wextra -Werror tests/alter-linux/surf-interactive.c -lX11 -ldl -o surf-interactive
cc -O2 -Wall -Wextra -Werror tests/alter-linux/fastfetch-latency.c -o fastfetch-latency
```

Start `python3 tests/alter-linux/serve-surf-performance.py` on the QEMU host.
With user networking, launch the observers from a visible Xfce terminal on
display :0 in the guest. Keep the browser unobscured.

```sh
./fastfetch-latency /tmp/ff
./surf-interactive http://10.0.2.2:18086/latency --latency > /tmp/browser
```

To measure memory across launches, start with no Surf window and use
`--latency-close`. This mode sends `WM_DELETE_WINDOW` to the painted
window after navigation and waits up to 30 seconds for its own child.
Require a distinct `SURF-CHILD-PID`, `SURF-CHILD-STATUS=0` and
`SURF-INTERACTIVE-STATUS=0` each time. Other modes leave the browser
visible for screenshots. Run the loop on a fresh desktop for each
display configuration.

```sh
for n in $(seq 1 24); do
    timeout 165 ./surf-interactive http://10.0.2.2:18086/latency --latency-close || break
    sync
    sleep 1
    printf 'cycle=%s ' "$n"
    grep '^MemFree:' /proc/meminfo
    ps -eo pid,comm | grep -E ' (surf|WebKit[^ ]*)$' || :
done
sleep 10
grep '^MemFree:' /proc/meminfo
```

WebKit helpers can exit later than the window owner. Record any
remaining helpers alongside each sample. Compare the change from
cycle 8 to 24 and from 16 to 24 to separate later activity from
cold loads. Cached RAM is included in the drop in free memory.

Fastfetch must have a tty. The output directory must be new. Check for
`FF-PASS` in `ff.log`. Trial 0 measures first use in the current session.
Trials 1–5 repeat the same command in the same terminal. Each measures guest
monotonic time from just before fork through waitpid, including exec and writes
to the terminal. A terminal may still have pending drawing after process exit.
Trial 6 saves redirected output in `redirect`. Trial 7 separately saves the
module timings from `--stat --format json` in `json`. Module times do not cover
all process startup and shutdown work. Keep diagnostics separate from the tty
samples. Dynamic values such as uptime and free memory vary between runs.

The Surf latency mode uses a fresh browser and the same event and pixel
observer as the interactive test. It records three intervals from before fork.

- `mapped-ns` ends on discovery of a mapped Surf client window.
- `responsive-ns` ends on the first matching EWMH ping reply. The ping
  round trip is included in this time.
- `first-paint` ends when the first document title matches and the observer
  detects text and the blue SVG in the client window.

The observer then clicks the link. `navigation` measures from click injection
through the second title, text and purple SVG. The local HTTP fixture keeps
external DNS and site latency out of the measurement. Check both HTTP requests,
`SURF-INTERACTIVE-STATUS=0`, the process status, and the final screenshot.
The stages are observed sequentially. Paint times include observation overhead
and are upper bounds on X11 readiness. Test with a 24-bit TrueColor X display
at scale 1. Repeat boots on fresh snapshots to measure launch variation.

For a separate diagnostic boot, build Alter/Linux with `--features syscall-scope`
and compile both observers with `-DNANAMI_LATENCY_SCOPE`. The Fastfetch
observer scopes the first warm tty run (trial 1). Surf's `--latency` mode
scopes launch through the second page. Each launcher checks the completed
timing packet and prints its epoch as `FF-SCOPE` or `SURF-SCOPE`. Match that
epoch to the serial `alter.scope-caller` rows. Filter by image and PID for
application counts. The scope also includes the observer, Xorg and other
clients. Keep the whole diagnostic boot out of elapsed-time comparisons.

### Pinned Venus runs before and after the RAM ownership change

Compare a baseline and candidate using the [pinned setup](alter-isolated-smp.md#reproduction),
VirtIO Venus and identical Debian packages. Run the local `--latency`
test on a fresh snapshot with the same X11 observer on every boot.
Keep the renderer at its default affinity. Verify the masks of the
vCPU threads before the test and after the second paint.

Require both HTTP requests, window titles and pixel checks. Compare the
medians and ranges of at least three boots per configuration on four
vCPUs and one vCPU. The observer sends its ping when it discovers the
window. An earlier window can mean a longer ping while the browser is
still starting. Record both measures. See the
[GPU allocation checks](../../docs/gpu-surf.md) for the separate failure
and recovery tests.

### Local HTTPS check

Use a disposable VM and a test certificate for a local fixture hostname.
Keep the private key on the host. For example, map `desktop.test` to
`10.0.2.2` inside a QEMU user-network guest and run the following on
the host with the matching certificate and key.

```sh
python3 tests/alter-linux/serve-surf-performance.py --tls test.crt test.key
```

With a self-signed test certificate, first check that
`curl -fsS https://desktop.test:18086/latency` rejects the untrusted
certificate with code 60. Trust the test certificate only in the temporary
guest. Repeat the request and then run
`./surf-interactive https://desktop.test:18086/latency --latency`
in Xfce. Check both HTTPS requests from WebKit, both X11 paint stages
and `SURF-INTERACTIVE-STATUS=0`. Discard the guest overlay after the run.

### Public HTTPS measurement

Record the packages inside the actual benchmark snapshot before comparing
two builds. A previously prepared image can still contain WebKitGTK 2.52.6
even after the Debian build configuration has changed. On the software
Xorg profile this version can crash in `AcceleratedBackingStore::update`
after first paint. See the [Debian update instructions](../../thirdparty/debian/README.md).
Keep any failed boots in the original series. If the packages change,
rerun both builds with the same updated libraries as a separate series.

```sh
dpkg-query -W surf libwebkit2gtk-4.1-0 libjavascriptcoregtk-4.1-0
```

Use the same stock Surf, Fastfetch run and observer on a fresh, signed-out
desktop snapshot with Internet access. Use a 24-bit TrueColor 800×600 Surf
client at scale 1, with no other window covering it. Run this command once
per boot in place of the local HTTP measurement.

```sh
./surf-interactive 'https://www.google.com/?hl=en' --google > /tmp/browser
```

This workload requests the live English home page. The browser handles DNS,
TLS and JavaScript as usual. No search or sign-in is performed. The observer
checks Surf's TLS indicator and title, the four colors of the wordmark and
the search field outline. The first paint interval includes startup through
the first confirmed display of these elements. The Images link can arrive
later. The observer waits for visible text and checks the destination shown
by Surf on hover before clicking. The link ready interval runs from launch
to this confirmation. Navigation runs from click through the Google Images
title, wordmark, field and distinct blue Images label.

These are upper bounds on X11 display and link availability. They include
the observer's queries. They do not establish completion of all requests.
Inspect the final framebuffer separately. A different layout, consent
screen, interstitial, logo, link or title can invalidate the workload.
Keep failures and report their frequency. Do not count error pages or
substitute a local result. Network, CDN and page changes can dominate
individual boots. Interleave control and candidate boots, compare like
accelerators and report the spread. The comparison tool rejects pooling
this workload with the local HTTP fixture.

### Signed-out public page check

Use a fresh desktop with the stock CA store. Check
`curl -fsS https://example.com/` and run the `--google` observer above
on both VirtIO Venus and display-only VirtIO. Stay signed out. Verify
both paint stages, the link destination, the final framebuffer and the
browser exit status. Check the logs for GLib child status warnings,
unsupported syscall 239 and Zink allocation errors. Keep this functional
check separate from local timing comparisons.

### Comparing desktop boots

Collect `ff.log`, `redirect` and `json` from `/tmp/ff` alongside the
`browser` file from the same boot. Save Surf and WebKit stderr as
`browser-err` and the guest serial output as `serial.log`. The tool checks
these logs for browser crashes, allocator errors, invalid GLib reference
counted boxes and fatal HAL faults even after both paints succeed. Some
protection tests deliberately generate guest signals, so check unexpected
signals separately. Older captures without these logs still work.
Keep each boot in a separate directory.
Run the comparison once per accelerator with the same image settings,
commands and observation conditions in each group.

```sh
python3 tests/native-performance/desktop_latency.py --accel kvm \
    --before captures/base-kvm-* --after captures/candidate-kvm-*
python3 tests/native-performance/desktop_latency.py --accel tcg \
    --before captures/base-tcg-* --after captures/candidate-tcg-*
```

The table gives counts, medians and observed maxima in seconds. The
percentage compares medians. Negative values mean shorter intervals.
The repeat row pools the five repeats per boot. The first-paint row
already includes startup. Navigation has its own time origin.

The script checks trial order, exit records, the Fastfetch module list
and both X11 pixel confirmations. Inspect the module results for changes
and verify HTTP requests and screenshots separately. If all boot
directories include `mode.json` with the QMP `query-kvm` result in
`accel` and the disk's `inserted.cache` object in `cache`, the script
also checks the KVM flag, matching cache settings and enabled flushes.
Without those files the accelerator label comes from the command line.

To compare both accelerators together, include `mode.json` in every boot
directory and collect at least two independent boots per accelerator on
each side. The script groups boots by the QMP result.

```sh
python3 tests/native-performance/desktop_latency.py --accel both --surf-stages \
    --before before/kvm-* before/tcg-* --after after/kvm-* after/tcg-*
```

`--surf-stages` shows the median time from window mapping to the first
response and from response to first paint. The public Google test also
reports the interval from first paint to link confirmation. The tool
subtracts timestamps within each boot before computing medians. These
intervals include scheduling and network waits. The count of first
paints under five seconds uses unrounded time from launch.

Add `--fastfetch-gpu` to compare Fastfetch's GPU module separately. Each
boot contributes one module time from the JSON `--stat` invocation. The
tool converts milliseconds to nanoseconds before aggregation and checks
that the device names, vendors and platform APIs match across captures.
It rejects missing or failed GPU results. The cold and repeated terminal
samples remain independent of this extra invocation. A software renderer
such as llvmpipe measures discovery through Mesa on that configuration.

The final table pairs the changes in elapsed time for each metric. When
the KVM median falls by at least 5% and TCG stays flat or gets slower,
the table flags that row for review using the unrounded medians. Check
the size of the TCG change, other intervals, maxima and application
output before accepting a change.

### Measuring another process during input

Use [wake-gaps.c](../alter-linux/wake-gaps.c) to time a separate
process during the normal X11 checks. It runs the given command,
samples the monotonic clock after a 3 ms sleep and checks for exit
with `waitpid(WNOHANG)`. It prints a summary on standard error and
preserves the command's exit code. There is no latency pass threshold.

Build with the same Debian toolchain as the observer. Serve the local
test page, then run the second command from the Xfce terminal.

```sh
cc -std=c11 -O2 -Wall -Wextra -Werror tests/alter-linux/wake-gaps.c -o wake-gaps
./wake-gaps ./surf-interactive http://10.0.2.2:18086/interactive --repeat-input
```

The interval includes scheduling, the previous child status check and
the sleep. The sum over 50 ms counts the entire duration of each such
interval. The observer itself waits for X11 titles and colors. Its
input column is the median time across twelve rounds of typing, in
milliseconds, including the observer's own checks. Use nearest-rank
p50 and p99 on the raw intervals within a boot.

Use a fresh desktop on four vCPUs pinned to separate host cores. Leave
the A9N kernel, observer, monitor binary, HTTP server and browser packages
unchanged. Require all 18 paint checks and one report from every input
round, in order. Compare the per-boot percentiles over at least three
boots. Inspect the count and sum of gaps over 50 ms as well. The input
time includes the six keystrokes and the page acknowledging and painting
that round. These observations do not measure physical display latency.
See the [GPU release protocol](../../docs/gpu-surf.md#keeping-linux-responsive-during-a-venus-unmap)
for a separate redraw test.
