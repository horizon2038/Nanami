"""Identify the native shell after an interactive child has returned."""
from graphics_pixels import read_ppm


class ShellPrompt:
    """Learn the status-zero line and empty prompt from the first command.

    Locate them by the shell's blinking block, independent of theme, window
    origin and scroll position. While a child is running, its output can
    resemble a prompt but the native shell doesn't blink its cursor.
    """
    cell, rows = 8 * 3, 12  # Shell FONT_W in RGB bytes, FONT_H in rows

    def __init__(self, logs, capture):
        self.capture = capture
        self.frame = logs / "shell.ppm"
        self.previous = None
        self.reference = None

    def observe(self, width, height, pixels):
        stride = width * 3
        before, self.previous = self.previous, pixels
        if before is None:
            return False
        if len(before) != len(pixels) or len(pixels) != stride * height:
            raise RuntimeError("Display changed during shell observation")
        # Collect only rows where a whole character cell changed between
        # two solid colours. Ignore the clock and unrelated screen updates.
        run = 0
        cursor = None
        for offset in range(0, len(pixels), stride):
            old, new = before[offset:offset + stride], pixels[offset:offset + stride]
            if old == new:
                run = 0
                continue
            col = next(i for i in range(0, stride, 3) if old[i:i+3] != new[i:i+3])
            end = col + self.cell
            if (end > stride or old[end:] != new[end:]
                    or any(row[col:end] != row[col:col+3] * (self.cell // 3) for row in (old, new))):
                run = 0
                continue
            if col != cursor:
                run = 0
            cursor = col
            run += 1
            if run != self.rows or col < 2 * self.cell:
                continue
            left = col - 2 * self.cell
            top = offset + stride - 2 * self.rows * stride
            length = len("exited status=0") * self.cell
            if top < 0 or left + length > stride:
                continue
            # Hack's descenders reach row 13 in the shell's 12-pixel
            # grid. The preceding line owns part of the first scanline.
            # Also exclude the blinking cursor itself.
            lines = [pixels[pos:pos + length] for pos in
                     range(top + left, offset + left + stride, stride)]
            signature = tuple(line if i < self.rows else line[:2 * self.cell] + line[3 * self.cell:]
                              for i, line in enumerate(lines) if i > 0)
            if self.reference is None:
                self.reference = signature
            if self.reference != signature:
                return False
            # Two observations from different commands cannot establish
            # that the shell is blinking again after the second command.
            self.previous = None
            return True
        return False

    def ready(self, _):
        self.capture(self.frame)
        return self.observe(*read_ppm(self.frame))
