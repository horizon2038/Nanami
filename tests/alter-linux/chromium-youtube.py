#!/usr/bin/python3 -IS
"""Check Chromium with WebGL or a visible 1080p60 YouTube or local replay."""
import argparse
import array
import contextlib
import errno
import fcntl
import json
import os
from pathlib import Path
import select
import signal
import sys
import tempfile
import time

VIDEO = "OLxY0HDakRk"  # 1800 numbered frames, about 30 seconds
WEBGL = "file:///usr/local/share/nanami/browser-webgl.html"


def wait_for_exit(pid, reply=None):
    deadline = time.monotonic() + 10
    while True:
        child, status = os.waitpid(pid, os.WNOHANG)
        if child:
            return os.waitstatus_to_exitcode(status)
        if time.monotonic() >= deadline:
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGKILL)
            os.waitpid(pid, 0)
            raise RuntimeError("Chromium did not exit")
        if reply is None:
            time.sleep(0.1)
        elif select.select([reply], [], [], 0.1)[0]:
            # Browser.close acknowledges the request before the final
            # target and session notifications have been written.
            if not os.read(reply, 65536):
                reply = None


@contextlib.contextmanager
def chromium(profile, launch):
    # DevTools uses two inherited pipes. Never open a debugging port.
    read_cmd, write_cmd = os.pipe()
    read_reply, write_reply = os.pipe()
    pid = os.fork()
    if not pid:
        try:
            # os.pipe() returns close-on-exec fds. dup2(fd, fd) can be a no-op.
            os.dup2(read_cmd, 3)
            os.set_inheritable(3, True)
            os.dup2(write_reply, 4)
            os.set_inheritable(4, True)
            os.execv("/usr/bin/chromium", [
                "chromium", "--remote-debugging-pipe", "--user-data-dir=" + profile,
                "--no-first-run", "--kiosk", "--window-size=1920,1080", "about:blank"])
        finally:
            os._exit(127)
    os.close(read_cmd)
    os.close(write_reply)
    browser = Browser(write_cmd, read_reply)
    try:
        yield browser
    finally:
        try:
            try:
                browser.call("Browser.close", timeout=5)
            except (OSError, RuntimeError):
                # A failed request may leave Chromium waiting for input.
                os.close(write_cmd)
                write_cmd = None
            code = wait_for_exit(pid, read_reply)
        finally:
            if write_cmd is not None:
                os.close(write_cmd)
            os.close(read_reply)
        print(json.dumps(dict(launch=launch, pid=pid, exitCode=code)), flush=True)
    if code:
        cause = f"signal {-code}" if code < 0 else f"status {code}"
        raise RuntimeError(f"Chromium exited with {cause}")


def clocksource():
    try:
        with open("/sys/devices/system/clocksource/clocksource0/current_clocksource", "rb") as f:
            return f.read(64).strip().decode("ascii", errors="replace") or None
    except OSError:
        return None


class Browser:
    def __init__(self, tx, rx):
        self.tx, self.rx = tx, rx
        self.buffer = bytearray()
        self.seq = 0
        self.session = None
        self.players = {}
        self.player = PLAYER

    def call(self, method, params=None, timeout=30):
        self.seq += 1
        cmd = dict(id=self.seq, method=method, params=params or {})
        if method.split(".")[0] in ("Media", "Runtime", "Page"):
            cmd["sessionId"] = self.session
        data = memoryview(json.dumps(cmd).encode() + b"\0")
        while data:
            data = data[os.write(self.tx, data):]
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            end = self.buffer.find(b"\0")
            if end < 0:
                if len(self.buffer) > 4 << 20:
                    raise RuntimeError("oversized DevTools message")
                if not select.select([self.rx], [], [], max(0, deadline - time.monotonic()))[0]:
                    break
                part = os.read(self.rx, 65536)
                if not part:
                    raise RuntimeError("Chromium closed the pipe")
                self.buffer.extend(part)
                continue
            try:
                event = json.loads(self.buffer[:end])
            except ValueError as error:
                raise RuntimeError("invalid DevTools message") from error
            finally:
                del self.buffer[:end + 1]
            if event.get("id") == self.seq:
                if "error" in event:
                    raise RuntimeError(f"{method} failed ({event['error']['code']})")
                return event["result"]
            if (event.get("method") == "Media.playerPropertiesChanged" and
                    event.get("sessionId") == self.session):
                item = event["params"]
                for p in item["properties"]:
                    if p["name"] in ("kResolution", "kVideoDecoderName", "kIsPlatformVideoDecoder"):
                        self.players.setdefault(item["playerId"], {})[p["name"]] = p.get("value")
        raise RuntimeError(f"{method} timed out")

    def evaluate(self, script, timeout=15):
        reply = self.call("Runtime.evaluate", {
            "expression": "(()=>{" + self.player + script + "})()",
            "userGesture": True, "awaitPromise": True, "returnByValue": True,
        }, timeout=timeout)
        if "exceptionDetails" in reply:
            raise RuntimeError("player script failed")
        return reply["result"].get("value")

    def gpu(self, launch, stage):
        gpu = self.call("SystemInfo.getInfo")["gpu"]
        flags = gpu["featureStatus"]
        processes = self.call("SystemInfo.getProcessInfo")["processInfo"]
        gpu_pids = [p["id"] for p in processes if p["type"] == "GPU"]
        sample = dict(renderer=gpu["auxAttributes"].get("glRenderer"),
                      compositor=flags.get("gpu_compositing"),
                      rasterization=flags.get("rasterization"),
                      vulkan=flags.get("vulkan"), clocksource=clocksource(),
                      launch=launch, stage=stage, gpuPids=gpu_pids)
        print(json.dumps(sample), flush=True)
        return sample


VIDEO_STATE = """
const hd = () => v.videoWidth === 1920 && v.videoHeight === 1080;
const full = () => document.fullscreenElement && !document.hidden &&
    v.clientWidth === 1920 && v.clientHeight === 1080;
const layout = () => v ? `video=${v.videoWidth}x${v.videoHeight} ` +
    `box=${v.clientWidth}x${v.clientHeight} fullscreen=${!!document.fullscreenElement} ` +
    `hidden=${document.hidden} rate=${v.playbackRate}` : 'no video';
"""

PLAYER = """
const p = document.getElementById('movie_player');
const v = p?.querySelector('video.html5-main-video');
const clip = () => p?.getVideoData?.()?.video_id === '%s' && !p.classList.contains('ad-showing');
""" % VIDEO + VIDEO_STATE

LOCAL_PLAYER = """
const v = document.querySelector('video');
const p = {playVideo: () => v.play()};
const clip = () => !!v && v.src === v.currentSrc;
""" + VIDEO_STATE

LOCAL_PREPARE = """
if (v?.error) return 'video error ' + v.error.code;
if (!clip() || !v.readyState) return 'loading';
if (!hd()) return 'expected 1080p, ' + layout();
if (!document.fullscreenElement) return v.requestFullscreen().then(() => 'fullscreen');
if (!full()) return 'waiting for fullscreen ' + layout();
if (v.ended) return 'ready';
if (v.paused) return v.play().then(() => 'warmup');
return 'warmup';
"""

# Operate the ordinary player controls. Leave ads, consent and login to the user.
PREPARE = """
if (!v || !clip()) return 'waiting for test video';
if (v.ended && (!hd() || !window.nanamiWarmup)) return 'unexpected end';
if (window.nanamiWarmup && !hd()) return 'warmup';
if (!v.readyState && p.getPlayerState?.() === 5) p.playVideo();
if (!v.readyState) return 'loading';
if (v.paused && v.readyState < 2 && !window.nanamiSelected) { p.playVideo(); return 'starting'; }
if (!window.nanamiWarmup && !v.paused && (!window.nanamiSelected || hd())) {
    v.pause();
    return 'pause';
}
if (!hd()) {
    if (window.nanamiSelected) {
        if (v.paused && v.readyState >= 3 && !v.seeking) p.playVideo();
        return 'switching resolution';
    }
    const menu = [...p.querySelectorAll('.ytp-settings-menu .ytp-menuitem')]
        .filter(x => x.getBoundingClientRect().width > 0);
    const option = menu.find(x => /^1080p/.test(x.textContent.trim()) &&
        !/Premium|プレミアム/i.test(x.textContent));
    if (option) { option.click(); window.nanamiSelected = true; return '1080p'; }
    const quality = menu.find(x => /Quality|画質/.test(x.querySelector('.ytp-menuitem-label')?.textContent));
    if (quality) { quality.click(); return 'quality'; }
    if (!menu.length) p.querySelector('.ytp-settings-button')?.click();
    return 'settings';
}
// The player may briefly report a fullscreen element while still resizing,
// or return to the normal layout during warmup. Space out button presses.
if (!full()) {
    const now = performance.now();
    if (!document.hidden && document.fullscreenElement && window.nanamiNextFullscreen) {
        // The player can stay at its old size after the browser has
        // entered fullscreen. Retry at most twice, only during setup.
        window.nanamiSmallSince ??= now;
        if (now - window.nanamiSmallSince >= 8000 && (window.nanamiRetries ?? 0) < 2) {
            window.nanamiRetries = (window.nanamiRetries ?? 0) + 1;
            window.nanamiSmallSince = null;
            window.nanamiNextFullscreen = now + 1000;
            document.exitFullscreen().catch(() => {});
        }
    } else {
        window.nanamiSmallSince = null;
        if (!document.hidden && !document.fullscreenElement &&
                now >= (window.nanamiNextFullscreen ?? 0)) {
            window.nanamiNextFullscreen = now + 5000;
            p.querySelector('.ytp-fullscreen-button')?.click();
        }
    }
    return 'waiting for fullscreen ' + layout();
}
window.nanamiSmallSince = null;
if (window.nanamiWarmup) {
    if (v.ended) return 'ready';
    // The last few pictures can stop advancing without an ended event.
    // Retry only setup, once. Require a real end before any timed replay.
    const now = performance.now();
    if (window.nanamiPosition !== v.currentTime) {
        window.nanamiPosition = v.currentTime;
        window.nanamiProgress = now;
    } else if (!window.nanamiRestarted && !v.seeking && !v.error &&
               v.duration > 0 && v.currentTime >= v.duration - 0.5 &&
               now - window.nanamiProgress >= 8000) {
        window.nanamiRestarted = true;
        v.currentTime = 0;
        p.playVideo();
        return 'restarting stalled warmup';
    }
    return 'warmup';
}
if (p.querySelector('.ytp-autonav-toggle-button')?.getAttribute('aria-checked') === 'true')
    p.querySelector('.ytp-autonav-toggle-button').click();
window.nanamiWarmup = true;
v.currentTime = 0;
p.playVideo();
return 'warmup';
"""

REPLAY = """
const valid = () => v && clip() && hd() && full() && v.playbackRate === 1;
if (!valid() || !v.ended) return {error:'replay needs an ended fullscreen 1080p video at 1x, ' + layout()};
return new Promise(resolve => {
    const listeners = new AbortController();
    const before = v.getVideoPlaybackQuality();
    const start = performance.now();
    let frames = 0, previous = start, waits = 0;
    let first = 0, between = 0, gapsOver50 = 0;
    let initial, last, submissionGaps = 0, validSamples = true;
    function submissions() {
        if (!validSamples || frames < 2) return null;
        const delta = last.presentedFrames - initial.presentedFrames;
        const elapsed = last.presentationTime - initial.presentationTime;
        if (elapsed <= 0) return null;
        // The two endpoints span delta intervals. Count both endpoints
        // when comparing the browser's counter with observed callbacks.
        return {frames:delta + 1, fps:Math.round(delta * 100000 / elapsed) / 100,
                unobserved:delta + 1 - frames, gapsOver50Ms:submissionGaps};
    }
    function finish(error) {
        listeners.abort();
        const after = v.getVideoPlaybackQuality();
        resolve({error, duration:v.duration, seconds:(performance.now()-start)/1000,
            total:after.totalVideoFrames-before.totalVideoFrames,
            dropped:after.droppedVideoFrames-before.droppedVideoFrames,
            callbacks:frames, maxCallbackGapMs:Math.round(Math.max(first, between)), waits,
            firstCallbackMs:Math.round(first), maxBetweenCallbacksMs:Math.round(between),
            callbackGapsOver50Ms:gapsOver50, submissions:submissions()});
    }
    function frame(now, sample) {
        if (listeners.signal.aborted) return;
        if (!valid()) return finish('playback conditions changed, ' + layout());
        if (frames === 0) first = Math.max(0, now - start);
        else {
            const gap = now - previous;
            between = Math.max(between, gap);
            if (gap > 50) gapsOver50++;
        }
        if (!Number.isInteger(sample?.presentedFrames) || !Number.isFinite(sample.presentationTime)) {
            validSamples = false;
        } else if (frames === 0) {
            initial = sample;
        } else if (validSamples) {
            const count = sample.presentedFrames - last.presentedFrames;
            const elapsed = sample.presentationTime - last.presentationTime;
            if (count <= 0 || elapsed < 0) validSamples = false;
            // A skipped callback leaves the intermediate timings unknown.
            if (count === 1 && elapsed > 50) submissionGaps++;
        }
        last = sample;
        previous = now;
        frames++;
        v.requestVideoFrameCallback(frame);
    }
    for (const name of ['resize','ratechange','emptied','error','ended','waiting',
                        'fullscreenchange','visibilitychange']) {
        const target = ['fullscreenchange','visibilitychange'].includes(name) ? document : v;
        target.addEventListener(name, () => {
            if (!valid() || name === 'error' || name === 'emptied') {
                finish('interrupted by ' + name + ', ' + layout());
            } else if (name === 'ended') finish(null);
            else if (name === 'waiting') waits++;
        }, {signal:listeners.signal});
    }
    v.requestVideoFrameCallback(frame);
    p.playVideo()?.catch?.(() => finish('playback failed'));
});
"""


def measure(report):
    if not isinstance(report, dict):
        raise RuntimeError("missing replay results")
    if report.get("error"):
        raise RuntimeError(report["error"])
    if not (29.75 < report["duration"] < 30.3 and report["seconds"] > 29.5 and
            report["total"] == 1800 and 0 <= report["dropped"] <= 1800 and
            report["callbacks"] > 0):
        raise RuntimeError(f"unexpected replay counters {report!r}")
    # Include the replay start and stalls. Only an independent display
    # recording can establish which of these frames reached the screen.
    return round((report["total"] - report["dropped"]) / report["seconds"], 2)


@contextlib.contextmanager
def display_card():
    # 0x60 is driver-specific. Only send it to an identified Nanami KMS
    # device. Keep the same file across both samples. Never request master.
    with contextlib.ExitStack() as stack:
        card = None
        try:
            candidate = stack.enter_context(open("/dev/dri/card0", "rb", buffering=0))
            name = array.array("B", bytes(16))
            version = array.array("Q", [0] * 8)
            version[2], version[3] = len(name), name.buffer_info()[0]
            fcntl.ioctl(candidate, 0xc0406400, version)  # DRM_IOCTL_VERSION, LP64
            if name[:version[2]].tobytes() == b"nanami":
                card = candidate
        except OSError:
            pass
        yield card


def display_sample(card):
    if card is None:
        return None
    # DRM_IOCTL_NANAMI_PRESENT_COUNTERS. Older Alter builds support only
    # the first three counters. Never retry a failed device read.
    for request, words in ((0x80206460, 4), (0x80186460, 3)):
        data = array.array("Q", [0] * words)
        try:
            fcntl.ioctl(card, request, data)
        except OSError as error:
            if error.errno == errno.ENOTTY:
                continue
            return None
        return (time.monotonic_ns(), *data)
    return None


def display_counts(start, end):
    if not start or not end:
        return None
    t0, kms0, pipe0, flips0, *render0 = start
    t1, kms1, pipe1, flips1, *render1 = end
    if t1 <= t0 or kms1 < kms0:
        return None
    result = dict(windowMs=(t1 - t0) / 1e6, kmsCommits=kms1 - kms0)
    if render0 and render1:
        delta = render1[0] - render0[0]
        if 0 <= delta <= result["kmsCommits"]:
            result["renderBufferCommits"] = delta
    # Counters cover the whole physical display while the native profile
    # is active. A restart or modeset invalidates only the pipe sample.
    if pipe0 >> 32 and pipe0 >> 32 == pipe1 >> 32:
        refreshes = (pipe1 - pipe0) & 0xffffffff
        latches = (flips1 - flips0) & 0xffffffff
        adjacent = ((flips1 >> 32) - (flips0 >> 32)) & 0xffffffff
        if 0 < refreshes < 2**31 and adjacent <= latches <= refreshes + 1:
            result.update(pipeRefreshes=refreshes, latched=latches, consecutive=adjacent)
    return result


def check_gpu(before, after):
    if not before["gpuPids"] or before["gpuPids"] != after["gpuPids"]:
        raise RuntimeError("Chromium GPU process missing or restarted")
    for sample in (before, after):
        for feature in ("compositor", "vulkan"):
            if not (sample[feature] or "").startswith("enabled"):
                raise RuntimeError(f"Chromium {feature} disabled")
        renderer = (sample["renderer"] or "").lower()
        if not renderer or any(s in renderer for s in ("swiftshader", "llvmpipe", "lavapipe", "softpipe")):
            raise RuntimeError("no hardware renderer reported by Chromium")


def summarize(reports, launch, min_fps=None, min_latched_fps=None):
    # Sum durations before dividing. A long stall must carry its full
    # weight, even if the following replays are smooth.
    seconds = sum(r["seconds"] for r in reports)
    total = sum(r["total"] for r in reports)
    dropped = sum(r["dropped"] for r in reports)
    fps = (total - dropped) / seconds
    result = dict(replays=len(reports), total=total, dropped=dropped,
                  seconds=round(seconds, 3), nonDroppedFps=round(fps, 2))
    latched = None
    displays = [r.get("display") for r in reports]
    if all(d and d["windowMs"] > 0 for d in displays):
        window = sum(d["windowMs"] for d in displays)
        display = dict(windowMs=round(window, 1))
        for key in ("kmsCommits", "renderBufferCommits", "latched"):
            if all(key in d for d in displays):
                rate = sum(d[key] for d in displays) * 1000 / window
                display[key + "PerSecond"] = round(rate, 2)
                if key == "latched":
                    latched = rate
        result["display"] = display
    print(json.dumps(dict(launch=launch, summary=result)), flush=True)
    if min_fps is not None and fps < min_fps:
        raise RuntimeError(f"nonDroppedFps below {min_fps:g}")
    if min_latched_fps is not None:
        if latched is None:
            raise RuntimeError("physical latch count unavailable for one or more replays")
        if latched < min_latched_fps:
            raise RuntimeError(f"latchedPerSecond below {min_latched_fps:g}")


def local_document(profile, video):
    if not video.is_file():
        raise RuntimeError("expected a local video file")
    page = Path(profile).resolve() / "replay.html"
    page.write_text(
        '<!doctype html><style>body{background:black;margin:0;cursor:none}'
        'video{display:block;width:100vw;height:100vh}</style>'
        f'<video preload="auto" src="{video.resolve().as_uri()}"></video>')
    return page


def check_webgl(browser, launch, before):
    result = browser.call("Page.navigate", {"url": WEBGL}, timeout=60)
    if result.get("errorText"):
        raise RuntimeError(f"cannot open WebGL test ({result['errorText']})")
    deadline = time.monotonic() + 75
    while time.monotonic() < deadline:
        time.sleep(0.5)
        title = browser.evaluate("return document.title;")
        if title in ("Nanami-WebGL-Passed", "Nanami-WebGL-Failed"):
            break
    else:
        raise RuntimeError("WebGL test timed out")
    details = browser.evaluate("return document.body.innerText.slice(0, 1200);")
    print(json.dumps(dict(launch=launch, webgl=title, details=details)), flush=True)
    after = browser.gpu(launch, "after")
    check_gpu(before, after)
    if title != "Nanami-WebGL-Passed":
        raise RuntimeError("WebGL pixel checks failed")


def run_browser(profile, launch, replays, *, local_video=None, min_fps=None, min_latched_fps=None):
    start = time.monotonic()
    with chromium(profile, launch) as browser:
        product = browser.call("Browser.getVersion", timeout=60)["product"]
        elapsed = time.monotonic() - start
        print(json.dumps(dict(launch=launch, browser=product,
                              devToolsReadyMs=round(elapsed * 1000, 1))), flush=True)
        before = browser.gpu(launch, "before")
        tabs = browser.call("Target.getTargets")["targetInfos"]
        tab = next((t for t in tabs if t["type"] == "page" and t["url"] in ("", "about:blank")), None)
        if not tab:
            raise RuntimeError("no blank tab")
        browser.session = browser.call("Target.attachToTarget", {
            "targetId": tab["targetId"], "flatten": True})["sessionId"]
        browser.call("Page.bringToFront")
        if not replays:
            return check_webgl(browser, launch, before)
        browser.call("Media.enable")
        if local_video is None:
            url, prepare = "https://www.youtube.com/watch?v=" + VIDEO, PREPARE
        else:
            browser.player = LOCAL_PLAYER
            url, prepare = local_document(profile, local_video).as_uri(), LOCAL_PREPARE
        opened = browser.call("Page.navigate", {"url": url}, timeout=60)
        if opened.get("errorText"):
            raise RuntimeError(f"cannot open video ({opened['errorText']})")
        deadline = time.monotonic() + 180
        last = None
        while time.monotonic() < deadline:
            time.sleep(1)
            state = browser.evaluate(prepare)
            if not isinstance(state, str):
                raise RuntimeError("missing player state")
            if local_video is not None and state.startswith(("video error", "expected 1080p")):
                raise RuntimeError(state)
            if state == "ready":
                break
            if state == "unexpected end":
                raise RuntimeError("warmup ended before 1080p was available")
            if state != last:
                print(state, flush=True)
                last = state
        else:
            raise RuntimeError(f"no full HD replay available ({last})")
        reports = []
        for i in range(replays):
            with display_card() as card:
                start_sample = display_sample(card)
                report = browser.evaluate(REPLAY, timeout=120)
                counts = display_counts(start_sample, display_sample(card))
            report["nonDroppedFps"] = measure(report)
            if counts is not None:
                report["display"] = counts
            del report["error"]
            reports.append(report)
            row = dict(report, seconds=round(report["seconds"], 3), launch=launch, replay=i + 1)
            if counts is not None:
                row["display"] = dict(counts, windowMs=round(counts["windowMs"], 1))
            print(json.dumps(row), flush=True)
        print(json.dumps(dict(players=list(browser.players.values()), launch=launch)), flush=True)
        after = browser.gpu(launch, "after")
        if min_fps is not None or min_latched_fps is not None:
            check_gpu(before, after)
        summarize(reports, launch, min_fps, min_latched_fps)


def run(replays, launches=1, **options):
    # Share only this invocation's disposable profile. Wait for the previous
    # process to exit before Chromium can forward a command to another window.
    with tempfile.TemporaryDirectory(prefix="nanami-youtube-") as profile:
        for launch in range(1, launches + 1):
            try:
                run_browser(profile, launch, replays, **options)
            except (OSError, RuntimeError) as error:
                raise RuntimeError(f"launch {launch} of {launches} failed ({error})") from error


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--replays", type=int, choices=range(1, 6), default=2)
    mode.add_argument("--webgl-only", action="store_const", dest="replays", const=0,
                      help="check local WebGL 1 and 2 pixels and GPU process stability offline")
    parser.add_argument("--launches", type=int, default=1,
                        help="run Chromium repeatedly with the same temporary profile")
    parser.add_argument("--local-video", type=Path, metavar="PATH",
                        help="use a local 30-second 1800-frame 1080p60 video instead of YouTube")
    parser.add_argument("--min-fps", type=float,
                        help="require GPU compositing, Vulkan and this average non-dropped rate per launch")
    parser.add_argument("--min-latched-fps", type=float,
                        help="require GPU rendering and this physical display latch rate per launch")
    args = parser.parse_args()
    if not args.replays and any(x is not None for x in (
            args.local_video, args.min_fps, args.min_latched_fps)):
        parser.error("--webgl-only cannot be combined with video options")
    for rate in (args.min_fps, args.min_latched_fps):
        if rate is not None and not 0 < rate <= 60:
            parser.error("minimum rates must be greater than 0 and at most 60")
    if args.launches < 1:
        parser.error("--launches must be positive")
    if os.getuid() == 0:
        parser.error("use the ordinary desktop account")
    try:
        run(args.replays, args.launches, local_video=args.local_video,
            min_fps=args.min_fps, min_latched_fps=args.min_latched_fps)
    except (OSError, RuntimeError) as failure:
        sys.exit(str(failure))
