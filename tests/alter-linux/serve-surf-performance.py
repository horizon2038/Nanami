"""Serve local browser fixtures over HTTP or HTTPS."""
import argparse
import http.server
import pathlib


# Only these generated files can be served. Keep FFmpeg optional for
# users of the existing browser tests.
MEDIA = {
    "/video/pattern.webm": "video/webm",
    "/video/picture.webm": "video/webm",
    "/video/signal.webm": "audio/webm",
    "/video/pattern.mp4": "video/mp4",
}


def clips(profile="360p24"):
    """Encode the same moving pattern and test tone for progressive playback and MSE."""
    import subprocess
    import tempfile

    with tempfile.TemporaryDirectory(prefix="nanami-video-") as tmp:
        def encode(*args):
            subprocess.run(["ffmpeg", "-nostdin", "-v", "error", *args], cwd=tmp, check=True)

        fhd = profile == "1080p60"
        size, fps, seconds = ("1920x1080", "60", 8) if fhd else ("640x360", "24", 4)
        source = ["-f", "lavfi", "-i", f"testsrc2=size={size}:rate={fps}:duration={seconds}",
                  "-f", "lavfi", "-i", f"sine=frequency=440:sample_rate=48000:duration={seconds}",
                  "-threads", "2" if fhd else "1", "-g", fps, "-ac", "2", "-pix_fmt", "yuv420p"]
        vp9 = ["-cpu-used", "7", "-row-mt", "1", "-tile-columns", "1", "-b:v", "6M"] if fhd else [
            "-cpu-used", "5", "-b:v", "800k"]
        avc = ["-profile:v", "high", "-level", "4.2", "-b:v", "6M", "-maxrate", "9M",
               "-bufsize", "12M"] if fhd else ["-profile:v", "baseline", "-level", "3.0"]
        # Keep the index before the first cluster so a progressive player
        # can discover all the keyframes without seeking to the end.
        cues = ["-cues_to_front", "1"] if fhd else []
        encode(*source, "-c:v", "libvpx-vp9", "-deadline", "realtime", *vp9,
               "-c:a", "libopus", *cues, "pattern.webm")
        encode(*source, "-c:v", "libx264", *avc,
               "-preset", "veryfast", "-c:a", "aac",
               "-movflags", "+frag_keyframe+empty_moov+default_base_moof", "pattern.mp4")
        for track, name in [("v", "picture"), ("a", "signal")]:
            encode("-i", "pattern.webm", "-map", "0:" + track, "-c", "copy",
                   "-dash", "1", name + ".webm")
        return {path: (pathlib.Path(tmp) / pathlib.Path(path).name).read_bytes() for path in MEDIA}


def byte_range(header, size):
    """A single inclusive HTTP byte range, or None for a full response."""
    import re

    match = re.fullmatch(r"bytes=([0-9]{0,18})-([0-9]{0,18})", header or "")
    if not match or not any(match.groups()):
        return None
    first, last = match.groups()
    if not first:
        return max(0, size - int(last)), size - 1
    return int(first), min(int(last), size - 1) if last else size - 1


class Handler(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        if self.path != "/workers/start":
            self.send_error(404)
            return
        if self.headers.get("Content-Length") != "9" or self.rfile.read(9) != b"test=demo":
            self.send_error(400)
            return
        self.send_response(303)
        self.send_header("Location", "/workers/page")
        self.send_header("Content-Length", "0")
        self.end_headers()

    def media(self, body):
        size = len(body)
        span = byte_range(self.headers.get("Range"), size)
        if span:
            first, last = span
            if first > last:
                self.send_response(416)
                self.send_header("Content-Range", f"bytes */{size}")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            self.send_response(206)
            self.send_header("Content-Range", f"bytes {first}-{last}/{size}")
            body = body[first:last + 1]
        else:
            self.send_response(200)
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Type", MEDIA[self.path])
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        content_type = "text/html; charset=utf-8"
        if self.path in MEDIA or self.path == "/video":
            media = getattr(self.server, "media", None)
            if not media:
                self.send_error(404, "Start the test server with --video to enable playback")
                return
            if self.path in MEDIA:
                return self.media(media[self.path])
            body = pathlib.Path(__file__).with_name("browser-video.html").read_bytes()
            if getattr(self.server, "video_profile", None) == "1080p60":
                body = body.replace(b'data-video="360p24"', b'data-video="1080p60"', 1)
        elif self.path == "/page":
            body = pathlib.Path(__file__).with_name("surf-performance.html").read_bytes()
        elif self.path == "/webgl":
            body = pathlib.Path(__file__).with_name("browser-webgl.html").read_bytes()
        elif self.path == "/audio":
            body = pathlib.Path(__file__).with_name("browser-audio.html").read_bytes()
        elif self.path in ("/interactive", "/page2"):
            body = pathlib.Path(__file__).with_name("surf-interactive.html").read_bytes()
        elif self.path.startswith("/interactive-event?event="):
            content_type = "text/plain"
            body = b"ok"
        elif self.path in ("/latency", "/latency/second"):
            body = pathlib.Path(__file__).with_name("surf-latency.html").read_bytes()
        elif self.path == "/parallel":
            body = pathlib.Path(__file__).with_name("parallel-workers.html").read_bytes()
        elif self.path.startswith("/parallel/done?") or self.path == "/parallel/failed":
            content_type = "text/plain"
            body = b"ok"
        elif self.path == "/workers":
            body = b"""<!doctype html><title>Worker test</title>
                <form method="POST" action="/workers/start">
                <input type="hidden" name="test" value="demo"></form>
                <script>setTimeout(() => document.forms[0].submit(), 350)</script>"""
        elif self.path == "/workers/page":
            body = pathlib.Path(__file__).with_name("surf-workers.html").read_bytes()
        elif self.path == "/workers/job.js":
            content_type = "text/javascript"
            body = b"""onmessage = ({data}) => {
                const bytes = new Uint8Array(1048576);
                bytes.fill(data);
                postMessage(bytes.buffer, [bytes.buffer]);
            };"""
        elif self.path in ("/rendered", "/workers/done", "/workers/failed"):
            body = b"ok"
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=18086)
    parser.add_argument("--tls", metavar=("CERT", "KEY"), nargs=2, type=pathlib.Path,
                        help="Serve HTTPS with this test certificate chain and private key")
    parser.add_argument("--video", nargs="?", choices=("360p24", "1080p60"), const="360p24",
                        help="Generate local video fixtures with FFmpeg and enable /video (default 360p24)")
    args = parser.parse_args()
    with http.server.ThreadingHTTPServer((args.bind, args.port), Handler) as server:
        if args.video:
            try:
                server.video_profile = args.video
                server.media = clips(args.video)
            except FileNotFoundError:
                parser.error("--video needs ffmpeg on the test host")
        if args.tls:
            import ssl

            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            context.load_cert_chain(*args.tls)
            server.socket = context.wrap_socket(server.socket, server_side=True)
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
