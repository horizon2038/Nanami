"""Serve local browser fixtures over HTTP or HTTPS."""
import argparse
import http.server
import pathlib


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

    def do_GET(self):
        content_type = "text/html; charset=utf-8"
        if self.path == "/page":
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
    args = parser.parse_args()
    with http.server.ThreadingHTTPServer((args.bind, args.port), Handler) as server:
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
