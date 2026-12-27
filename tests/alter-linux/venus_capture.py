"""Capture QEMU EGL scanout via its private, local raw RFB framebuffer."""
import os
import socket
import zlib
import struct


def capture(path, *, cursor=False):
    if not cursor:
        return _capture(path, cursor=False)
    x, y, pixels = capture_window_cursor(path)
    if (x, y) != (0, 0):
        raise RuntimeError("Expected the native arrow's top-left hotspot")
    alpha = pixels[3::4]
    if (not alpha[0] or not any(0 < a < 255 for a in alpha)
            or not 60 < alpha.count(255) < 300
            or any(a and (i % 64 >= 18 or i // 64 >= 24) for i, a in enumerate(alpha))):
        raise RuntimeError("Unexpected arrow coverage or alpha in the VNC cursor")


def capture_window_cursor(path):
    """Read the separate 64×64 pointer plane and return hot x, hot y and BGRA bytes."""
    return _capture(path, cursor=True)


def _capture(path, *, cursor):
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(3)
        client.connect(os.path.relpath(path.parent / "vnc.sock"))

        def read(size):
            data = bytearray()
            while len(data) < size:
                block = client.recv(size - len(data))
                if not block:
                    raise RuntimeError("QEMU closed the display during capture")
                data.extend(block)
            return data

        if read(12) != b"RFB 003.008\n":
            raise RuntimeError("QEMU RFB version mismatch")
        client.sendall(b"RFB 003.008\n")
        if 1 not in read(read(1)[0]):
            raise RuntimeError("Expected a private QEMU display")
        client.sendall(b"\1")
        if read(4) != bytes(4):
            raise RuntimeError("QEMU rejected the display connection")
        client.sendall(b"\1")
        width, height, name = struct.unpack(">HH16xI", read(24))
        if not 0 < width <= 8192 or not 0 < height <= 8192 or name > 4096:
            raise RuntimeError("Invalid QEMU display geometry")
        read(name)
        # 32-bit little endian true colour. The first three bytes are RGB.
        client.sendall(struct.pack(">4xBBBBHHHBBB3x", 32, 24, 0, 1, 255, 255, 255, 0, 8, 16))
        if cursor:
            # QEMU's AlphaCursor pseudo-encoding sends the original
            # premultiplied BGRA pixels separately from the primary.
            client.sendall(struct.pack(">BBHii", 2, 0, 2, -314, 0))
            client.sendall(struct.pack(">BBHHHH", 3, 0, 0, 0, 1, 1))
            if struct.unpack(">BxH", read(4)) != (0, 1):
                raise RuntimeError("Expected a single VNC cursor update")
            x, y, w, h, encoding, subencoding = struct.unpack(">HHHHii", read(16))
            if (w, h, encoding, subencoding) != (64, 64, -314, 0) or x >= w or y >= h:
                raise RuntimeError("Missing 64×64 pointer plane with a valid hotspot")
            pixels = read(64 * 64 * 4)
            path.write_bytes(pixels)
            alpha = pixels[3::4]
            if any(max(pixels[i*4:i*4+3]) > a for i, a in enumerate(alpha)):
                raise RuntimeError("Expected premultiplied BGRA in the VNC cursor")
            return x, y, pixels
        client.sendall(struct.pack(">BBHi", 2, 0, 1, 0))
        client.sendall(struct.pack(">BBHHHH", 3, 0, 0, 0, width, height))
        kind, count = struct.unpack(">BxH", read(4))
        if kind or not count:
            raise RuntimeError("Expected a raw framebuffer update")
        raw = bytearray(width * height * 4)
        for _ in range(count):
            x, y, w, h, encoding = struct.unpack(">HHHHi", read(12))
            if encoding or x + w > width or y + h > height:
                raise RuntimeError("Invalid QEMU display rectangle")
            pixels = read(w * h * 4)
            for row in range(h):
                start = ((y + row) * width + x) * 4
                raw[start:start + w * 4] = pixels[row * w * 4:(row + 1) * w * 4]
        rgb = bytearray(width * height * 3)
        for channel in range(3):
            rgb[channel::3] = raw[channel::4]
        if path.suffix == ".png":
            def chunk(name, data):
                return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))
            header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
            rows = b"".join(b"\0" + rgb[i:i + width * 3] for i in range(0, len(rgb), width * 3))
            path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
                             + chunk(b"IDAT", zlib.compress(rows, 1)) + chunk(b"IEND", b""))
            return
        path.write_bytes(f"P6\n{width} {height}\n255\n".encode() + rgb)
