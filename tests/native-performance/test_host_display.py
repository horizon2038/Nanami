import unittest

from host_display import find_marker, ppm_rgb


def image(width, height, pixels):
    return f"P6\n{width} {height}\n255\n".encode() + pixels


class HostDisplayTests(unittest.TestCase):
    def test_binary_whitespace_and_hash_samples_are_not_header_data(self):
        pixels = b" \n#\r\t\0"
        self.assertEqual(ppm_rgb(image(2, 1, pixels)), (2, 1, pixels))

    def test_comments_and_crlf_header_are_supported(self):
        raw = b"P6\r\n# display\r\n2 1\r\n255\r\n" + b"\n" * 6
        self.assertEqual(ppm_rgb(raw), (2, 1, b"\n" * 6))

    def test_bad_geometry_truncated_and_trailing_rasters_are_rejected(self):
        for raw in (b"P3\n1 1\n255\nabc", b"P6\n0 1\n255\n", b"P6\n-1 1\n255\n",
                    b"P6\n999999 999999\n255\n", b"P6\n1 1\n65535\nabcdef",
                    b"P6\n1 1\n255", image(1, 1, b"ab"), image(1, 1, b"abcd")):
            with self.subTest(raw=raw):
                with self.assertRaises(ValueError):
                    ppm_rgb(raw)

    def test_marker_is_detected_only_after_final_display_pixels_change(self):
        width, height, rgb = 160, 140, 0x1256a1
        old = bytearray(width * height * 3)
        self.assertIsNone(find_marker(image(width, height, old), rgb))
        for y in range(7, 135):
            for x in range(11, 139):
                offset = (y * width + x) * 3
                old[offset:offset + 3] = rgb.to_bytes(3, "big")
        self.assertEqual(find_marker(image(width, height, old), rgb), (11, 7))
        self.assertIsNone(find_marker(image(width, height, old), 0x3a9c57))

    def test_four_isolated_pixels_and_wrapped_rows_do_not_pass(self):
        width, height, rgb = 100, 100, 0xbe8c19
        pixels = bytearray(width * height * 3)
        for x, y in ((1, 1), (81, 1), (1, 81), (81, 81)):
            offset = (y * width + x) * 3
            pixels[offset:offset + 3] = rgb.to_bytes(3, "big")
        self.assertIsNone(find_marker(image(width, height, pixels), rgb))
        self.assertIsNone(find_marker(image(82, 2, rgb.to_bytes(3, "big") * 164), rgb))


if __name__ == "__main__":
    unittest.main()
