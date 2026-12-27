from pathlib import Path
import tempfile
import unittest

from graphics_pixels import has_triangle


class ScanoutTests(unittest.TestCase):
    green = bytes((0, 255, 0))
    red = bytes((255, 0, 0))

    def check_frame(self, rows):
        width = 286
        margin = bytes(3 * 15)
        frame = bytes(width * 3) * 2 + b"".join(margin + row + margin for row in rows)
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "display.ppm"
            path.write_bytes(b"P6\n286 258\n255\n" + frame)
            return has_triangle(path)

    def test_moved_window_and_both_raster_edges(self):
        for edge in (0, 1):
            rows = [self.green * (255 + edge - y) + self.red * (y + 1 - edge) for y in range(256)]
            self.assertTrue(self.check_frame(rows))

    def test_stale_black_and_corrupt_scanout_fail_even_with_green_first_row(self):
        rows = [self.green * (256 - y) + self.red * y for y in range(256)]
        self.assertFalse(self.check_frame([bytes(256 * 3)] * 256))
        self.assertFalse(self.check_frame([rows[0]] * 256))
        for y, x in ((8, 5), (193, 161), (255, 255)):
            damaged = rows.copy()
            damaged[y] = rows[y][:x * 3] + bytes(3) + rows[y][(x + 1) * 3:]
            self.assertFalse(self.check_frame(damaged))
