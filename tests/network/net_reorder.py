"""Reorder one incoming data segment per local download; never lose a frame."""
import json
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "negoto"))
import net_loss


class Reorder:
    def __init__(self):
        self.flows = {}
        self.released = 0

    def forward(self, frame):
        if len(frame) < 54 or frame[12:14] != b"\x08\x00" or frame[23] != 6:
            return [frame]
        ihl = (frame[14] & 15) * 4
        total = int.from_bytes(frame[16:18], "big")
        tcp = 14 + ihl
        if ihl < 20 or 14 + total > len(frame) or tcp + 20 > 14 + total:
            return [frame]
        if int.from_bytes(frame[tcp:tcp + 2], "big") != 18083:
            return [frame]
        header = (frame[tcp + 12] >> 4) * 4
        if header < 20 or tcp + header >= 14 + total:
            return [frame]
        key = frame[26:34] + frame[tcp:tcp + 4]
        state = self.flows.setdefault(key, dict(count=0, held=None))
        state["count"] += 1
        if state["count"] == 3:
            state["held"] = frame
            return []
        if state["count"] == 5:
            held = state["held"]
            state["held"] = None
            self.released += 1
            return [frame, held]
        return [frame]


class Relay(net_loss.Relay):
    def __init__(self, expected=2):
        self.expected = expected
        self.reorder = Reorder()
        super().__init__(self.reorder.forward)

    def arguments(self):
        return [argument.replace("queue=rx", "queue=tx") for argument in super().arguments()]

    def close(self, path):
        super().close(path)
        pending = sum(state["held"] is not None for state in self.reorder.flows.values())
        path.write_text(json.dumps(dict(released=self.reorder.released, pending=pending,
                                        error=self.error), indent=2) + "\n")

    def assert_reordered(self):
        if self.error or self.reorder.released != self.expected:
            raise AssertionError(f"Both download flows must be reordered: {self.error}")
