"""Local browser playback and HTTP range checks."""
import http.client
import http.server
import importlib.util
import pathlib
import threading
import unittest

spec = importlib.util.spec_from_file_location(
    "browser_test", pathlib.Path(__file__).with_name("serve-surf-performance.py"))
browser = importlib.util.module_from_spec(spec)
spec.loader.exec_module(browser)


class Handler(browser.Handler):
    def log_message(self, *args):
        pass


class BrowserVideo(unittest.TestCase):
    def setUp(self):
        self.server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
        self.addCleanup(self.server.server_close)

    def get(self, path, header=None):
        worker = threading.Thread(target=self.server.handle_request)
        worker.start()
        conn = http.client.HTTPConnection(*self.server.server_address, timeout=3)
        try:
            conn.request("GET", path, headers={"Range": header} if header else {})
            response = conn.getresponse()
            body = response.read()
            self.assertEqual(int(response.headers["Content-Length"]), len(body))
            return response, body
        finally:
            conn.close()
            worker.join(timeout=3)

    def test_only_generated_files_are_published(self):
        self.assertEqual(self.get("/video")[0].status, 404)
        self.server.media = {path: b"0123456789" for path in browser.MEDIA}
        response, page = self.get("/video")
        self.assertEqual(response.status, 200)
        self.assertEqual(self.get("/video/private.mp4")[0].status, 404)
        for path, mime in browser.MEDIA.items():
            self.assertIn(path.encode(), page)
            response, data = self.get(path)
            self.assertEqual((response.status, data), (200, b"0123456789"))
            self.assertEqual(response.headers["Content-Type"], mime)
            self.assertEqual(response.headers["Accept-Ranges"], "bytes")

    def test_range_requests(self):
        path = "/video/pattern.mp4"
        self.server.media = {path: b"0123456789"}
        for header, expected, span in [
            ("bytes=0-0", b"0", "0-0"), ("bytes=3-5", b"345", "3-5"),
            ("bytes=8-", b"89", "8-9"), ("bytes=-2", b"89", "8-9"),
            ("bytes=8-22", b"89", "8-9"), ("bytes=-13", b"0123456789", "0-9"),
            ("bytes=10-", b"", "*"), ("bytes=3-1", b"", "*"), ("bytes=-0", b"", "*"),
        ]:
            with self.subTest(header=header):
                response, data = self.get(path, header)
                self.assertEqual(response.status, 206 if expected else 416)
                self.assertEqual(response.headers["Content-Range"], f"bytes {span}/10")
                self.assertEqual(data, expected)
        for header in ["bytes=1-2,4-5", "bytes=-", "bytes=" + "9" * 5000 + "-"]:
            response, data = self.get(path, header)
            self.assertEqual((response.status, data), (200, b"0123456789"))


if __name__ == "__main__":
    unittest.main()
