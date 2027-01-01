# PCM audio on Nanami

Nanami applications open `audio-service`. The protocol describes digital
samples and playback progress. A provider owns the hardware. The first
provider is [intel-hd-audio-server](../nanami/servers/core-services/intel-hd-audio-server).
Alter/Linux adapts the same protocol to the Linux ALSA ABI.

## Build and listen

From a [recursive checkout](../README.md#build-and-run), build a new
x86_64 disk and attach a playback device in QEMU.

```sh
./thirdparty/debian/build.py disk --with-audio --with-browsers --output out/debian-audio
cargo xtask run --image out/debian-audio/nanami-debian.img --audio
```

`--with-audio` adds Debian's `alsa-utils`. Combining it with `--with-browsers`
includes the GStreamer ALSA plugin for Surf. Omit `--with-browsers` for
a smaller disk. For just the native services, use `cargo xtask build` and
`cargo xtask run --audio`. The standard x86_64 image includes the HDA driver.

`--audio` selects PulseAudio on Linux, CoreAudio on macOS and SDL on other
hosts. Pass an explicit QEMU driver such as `--audio pipewire` or
`--audio alsa` if needed. List the drivers in the installed QEMU with
`qemu-system-x86_64 -audio driver=help`. Use `--audio none` to attach
a silent device. Omitting both audio options leaves the card out of the VM.
See [QEMU audio backends](https://www.qemu.org/docs/master/system/invocation.html)
for host configuration.

To record playback without using a sound device, choose an unused filename
and exit QEMU normally to finish the WAV header.

```sh
cargo xtask run --image out/debian-audio/nanami-debian.img --audio-wav out/playback.wav
```

For WAV capture, xtask and the smoke test check `-device hda-output,help`.
If the codec offers `use-timer`, they set it to `off` so the WAV sink
requests samples directly. A late host callback can otherwise make the
[QEMU codec](https://github.com/qemu/qemu/blob/master/hw/audio/hda-codec.c)
discard a full buffer. Live playback keeps QEMU's default timing.
`--print-command` and `--dry-run` skip the probe and show the portable
command without this optional setting.

Start a console from the Nanami shell.

```text
negoto run -b /alter/linux/debian-user d
```

In Debian, list the card and play a local file you supplied. `hw:0,0`
requires a native profile. Use `plughw:0,0` for conversion by libasound.

```sh
aplay -l
cat /proc/asound/cards
aplay -D plughw:0,0 sample.wav
```

The current Intel provider offers signed 16-bit little-endian stereo
at 48,000 Hz. A frame contains one sample per channel. One open playback
stream is shared by duplicated descriptors and inherited across fork.
A second independent playback open returns `EBUSY`. Capture, hardware
mixer controls, concurrent mixing and jack switching are unsupported.

## Write a provider

Implement [PlaybackDevice](../nanami/servers/libs/nanami-audio/src/device.rs),
initialize the device, then call `nanami_audio::serve(timer_port, device)`.
Driver Manager selects the executable. Only a ready provider registers the
service. Each [profile](../nanami/servers/uapi/src/audio.rs) pairs one exact
sample encoding, rate and channel count with a queue capacity in frames.
List supported combinations in preference order. Clients can enumerate
the list even during playback.

The [common server](../nanami/servers/libs/nanami-audio/src/service.rs)
owns discovery, IPC, handles, sender checks and the staging window.
Each `OPEN` gives the client a new handle and a private 32 KiB exchange
window shared with its provider. The service verifies ownership on every
stream request. The window has a fixed transfer limit independent of the
queue capacity. Only complete interleaved frames cross the interface.

| Operation | Provider behavior |
| --- | --- |
| `prepare` | Configure the chosen profile, reset counters and enter `READY`. |
| `write` | Consume or copy up to the requested number of frames. Return the accepted count without retaining the source pointer. |
| `start` | Begin consuming queued frames and enter `PLAYING`. |
| `advance`, `status` | Update progress on a request or notification. Report the cumulative count played since prepare and the current state. |
| `drain` | Finish queued frames asynchronously and transition through `DRAINING` to `STOPPED`. |
| `stop` | Stop output and discard pending data. Recover from an underrun with a new prepare. |

IRQ-driven providers can consume the notification badge in `advance`.
A polling provider returns its active interval from `poll_interval_ms`.
The common loop keeps at most one timer request outstanding. The
[native client](../nanami/servers/libs/nanami-client/src/audio.rs) uses
`profile_count`, `profile` and `Playback::open`. Finish by calling
`Playback::close` to release both sides of the shared window. The
[service tests](../tests/native-performance/audio-service.rs) exercise
a second implementation with different rates, sample widths and queue sizes.

## Intel HDA backend

On an x86_64 Intel PCI function of class `040300`, Driver Manager can
start `intel-hd-audio-server`. The server resets the controller, sends
immediate codec commands and follows connections from an analog output
pin to a PCM converter. It selects the first usable analog path.
See the [Intel High Definition Audio specification](https://www.intel.com/content/dam/www/public/us/en/documents/product-specifications/high-definition-audio-specification.pdf)
for the register and verb formats.

The driver owns a pinned circular list of 16 DMA buffers. At most
8,192 frames are queued. A silent second half separates the writer from
the next hardware wrap. During playback, the driver samples the DMA
link position and controller clock on every request. It also schedules
a timer based on the remaining audio and any drain silence, with a
minimum delay of 4 ms and a maximum of 32 ms. Underruns become
`XRUN`. QEMU's [codec FIFO](https://github.com/qemu/qemu/blob/master/hw/audio/hda-codec.c)
can still contain samples after the DMA pointer reaches the end. For
that codec, the driver sends a FIFO's worth of silence before stopping.
The reported position counts client frames only.

Physical codecs still require hardware testing. Boards that need DSP
firmware, codec-specific initialization or HDMI audio may have no usable
output. A machine with no supported output boots without an audio service.

## ALSA playback

[Alter/Linux](../nanami/servers/apps/alter/shared/src/personality/linux/alsa.rs)
discovers the provider on demand. It exposes `/dev/snd/controlC0` (116,0),
`/dev/snd/pcmC0D0p` (116,16) and `/proc/asound` only when a provider
advertises usable profiles. The card ID is `Nanami`. The selected PCI
function, codec and DMA addresses stay inside the driver.

The LP64 adapter refines format, rate and channels together. It supports
[interleaved writes and memory-mapped playback](https://www.alsa-project.org/alsa-doc/alsa-lib/pcm.html).
The mapped data ring consists of ordinary shared guest pages. The
`SYNC_PTR` ioctl publishes the application pointer and returns progress.
It commits only the newly written frames, including a wrap in the ring.
Reopening a stream gets fresh pages even when the former owner retains a
mapping. Blocking writes, polls and drains use Alter's readiness timer.

For interleaved writes and mapped playback, libasound can read both
pointers several times between commits. With timestamps disabled and at
least one period queued, a read-only [`SYNC_PTR` without `HWSYNC`](https://github.com/torvalds/linux/blob/v6.12/sound/core/pcm_native.c#L2847-L2907)
can use the last observed hardware position for less than one period,
capped at 2 ms. The adapter never extrapolates progress from elapsed time.
Explicit syncs, delay queries, status and polls still query the provider
during playback. A write or mapped commit that already fits gets the new
position in the write reply. The provider checks for underrun before
accepting samples. If the known space is too small, the client requests
a hardware sync or the stop threshold is below the buffer size, Alter
checks the position before writing. Read-only queries can reuse the
observation from a write, delay query or explicit sync. Age runs from
the last clock reading before the service call to a fresh reading at the
pointer query. An old bound shortens the reuse interval.

The x86 [boot list](../nanami/servers/boot-list) gives the Intel HD
Audio driver the same CPU preference as Alter. This keeps synchronous
calls local when the preferred CPU is available. The driver's priority
stays at 23. Other providers can choose their own placement.

In two four-vCPU KVM runs of Chromium playing a 1080p60 clip on an
Intel N150, the supervisor spent 743 ms in `SYNC_PTR`, `WRITEI_FRAMES`
and `DELAY` over a 14.30 s sample with the driver on another CPU
(2,408 calls). With the driver local, the total was 520 ms over
14.19 s (2,365 calls). These elapsed times include scheduling delays.
The median request cost depends on the operation and on whether the
adapter already has a recent position.

## Verify a disk

The following checks use a snapshot and require no host sound service.
The first runs Debian `aplay` and compares the WAV bytes with known data
for writes, mapped transfers and mono conversion. It also checks the
duration of a 44.1 kHz input after resampling to 48 kHz. The second checks
the guest without a sound card. Logs are in the directory printed by
the runner.

```sh
for mode in playback absent; do
    python3 -B tests/negoto/qemu-smoke.py --debian --interactive-framebuffer virtio \
        --user-bundles --interactive-audio "$mode" --accel kvm --smp 4 \
        --image out/debian-audio/nanami-debian.img || exit 1
done
```

[alsa-playback.c](../tests/alter-linux/alsa-playback.c) checks Linux
ioctls, poll, fork, descriptor reuse, draining, underrun recovery and
mapping lifetime. Use a file sink for these synthetic tests. The provider,
controller and negotiation tests run on the host.

```sh
cargo test --locked --manifest-path tests/native-performance/Cargo.toml \
    --test audio-service --test intel-hda --test linux-alsa-params -- --test-threads=1
```

### Verify Web Audio in Xfce

Build with both package options. Run the local test server and start
the VM in a second terminal with a new WAV filename.

```sh
python3 -B tests/alter-linux/serve-surf-performance.py
```

```sh
cargo xtask run --image out/debian-audio/nanami-debian.img --snapshot --net user --audio-wav out/browser.wav
```

In Nanami, start `negoto run -b /alter/linux/debian-desktop-user --resolution 1920x1080 desktop`.
In Xfce, run each browser separately. Click **Play two seconds of test data**
once, wait for **Finished**, then close the browser before starting the next one.

```sh
chromium http://10.0.2.2:18086/audio
surf http://10.0.2.2:18086/audio
```

Exit QEMU normally, then check the recording on the host. The page reports
when Web Audio has finished processing. The WAV check detects silent
output, missing steps, swapped channels and timing gaps in either clip.

```sh
python3 -B tests/negoto/audio_playback.py out/browser.wav --browser-clips 2
```
