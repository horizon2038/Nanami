"""Shared checks on unscaled QEMU scanout, independent of the guest renderer."""
import time


def read_ppm(path):
    # QEMU's binary PPM avoids a host image-library dependency. Count complete
    # RGB pixels, not byte substrings that could straddle adjacent pixels.
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        try:
            fields = path.read_bytes().split(b"\n", 3)
        except FileNotFoundError:
            fields = []
        if len(fields) == 4:
            magic, dimensions, maximum, pixels = fields
            width, height = map(int, dimensions.split())
            if len(pixels) == width * height * 3:
                break
        # HMP may return its prompt before the screenshot is written.
        time.sleep(0.05)
    else:
        raise RuntimeError(f"QEMU screenshot was not completed: {path}")
    if magic != b"P6" or maximum != b"255":
        raise RuntimeError(f"Unexpected QEMU PPM format: {path}")
    return width, height, pixels


def has_triangle(path, cursor=None):
    width, height, pixels = read_ppm(path)
    # Locate the fixture inside the moving Honoka window, then check both
    # sides of the rasterized diagonal. Allow either edge fill convention.
    green = bytes((0, 255, 0))
    red = bytes((255, 0, 0))
    start = pixels.find(green * 255)
    while start >= 0:
        y, x = divmod(start // 3, width)
        if start % 3 == 0 and x + 256 <= width and y + 256 <= height:
            for row in range(256):
                offset = start + row * width * 3
                line = pixels[offset:offset + 256 * 3]
                prefix = green * (255 - row)
                if cursor == "x11" and 16 <= row < 32:
                    prefix = green * 16 + bytes((255, 0, 255)) * 16 + green * (255 - row - 32)
                if cursor == "kms" and 16 <= row < 48:
                    marker = bytes((0, 0, 255)) * 16 + bytes((128, 127, 0)) * 16
                    prefix = green * 16 + marker + green * (255 - row - 48)
                if not line.startswith(prefix) or not line.endswith(red * row):
                    break
            else:
                return True
        start = pixels.find(green * 255, start + 3)
    return False
