"""Observe the final QEMU display independently of X11's backing pixels.

Screenshot polling yields an observation bound, not a hardware scanout timestamp.
No observer is included in normal performance runs.
"""

MAX_PIXELS = 16 * 1024 * 1024


def ppm_rgb(raw):
    cursor = 0

    def token():
        nonlocal cursor
        while cursor < len(raw):
            if raw[cursor] in b" \t\r\n":
                cursor += 1
            elif raw[cursor] == 35:
                end = raw.find(b"\n", cursor)
                if end < 0:
                    raise ValueError("unterminated PPM comment")
                cursor = end + 1
            else:
                break
        start = cursor
        while cursor < len(raw) and raw[cursor] not in b" \t\r\n#":
            cursor += 1
        if cursor == start:
            raise ValueError("missing PPM token")
        return raw[start:cursor]

    if token() != b"P6":
        raise ValueError("expected P6 screenshot")
    dimensions = [token(), token(), token()]
    if any(not field.isdigit() for field in dimensions):
        raise ValueError("invalid PPM dimensions")
    width, height, maximum = map(int, dimensions)
    if width == 0 or height == 0 or width * height > MAX_PIXELS or maximum != 255:
        raise ValueError("unsupported PPM geometry")
    if cursor >= len(raw) or raw[cursor] not in b" \t\r\n":
        raise ValueError("missing PPM raster delimiter")
    # Consume the delimiter, not arbitrary whitespace-valued RGB samples.
    if raw[cursor:cursor + 2] == b"\r\n":
        cursor += 2
    else:
        cursor += 1
    pixels = raw[cursor:]
    if len(pixels) != width * height * 3:
        raise ValueError("incomplete or trailing PPM raster")
    return width, height, pixels


def find_marker(raw, rgb):
    if not 0 <= rgb <= 0xffffff:
        raise ValueError("invalid RGB marker")
    width, height, pixels = ppm_rgb(raw)
    needle = rgb.to_bytes(3, "big")
    start = 0
    while True:
        index = pixels.find(needle, start)
        if index < 0:
            return None
        start = index + 1
        if index % 3:
            continue
        x, y = (index // 3) % width, (index // 3) // width
        if x + 82 >= width or y + 82 >= height:
            continue
        # Four separated 3x3 patches reject isolated matching pixels, row wrap
        # and a single small icon. The real fixture paints a 128x128 marker.
        matches = True
        for dy in (0, 80):
            for dx in (0, 80):
                for row in range(3):
                    offset = ((y + dy + row) * width + x + dx) * 3
                    if pixels[offset:offset + 9] != needle * 3:
                        matches = False
                        break
        if matches:
            return x, y
