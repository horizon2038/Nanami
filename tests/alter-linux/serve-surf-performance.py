"""Local HTTP/JavaScript observer; Surf itself performs any HTTPS navigation."""
import argparse
import http.server
import pathlib


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == "/page":
            body = pathlib.Path(__file__).with_name("surf-performance.html").read_bytes()
        elif self.path in ("/latency", "/latency/second"):
            body = pathlib.Path(__file__).with_name("surf-latency.html").read_bytes()
        elif self.path == "/rendered":
            body = b"ok"
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bind", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=18086)
    args = parser.parse_args()
    with http.server.ThreadingHTTPServer((args.bind, args.port), Handler) as server:
        try:
            server.serve_forever()
        except KeyboardInterrupt:
            pass


if __name__ == "__main__":
    main()
