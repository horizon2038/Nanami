import unittest

from net_loss import DropOnce


def frame(port, seq=1, flags=2, data=b""):
    result = bytearray(54 + len(data))
    result[12:14] = b"\x08\x00"
    result[14] = 0x45
    result[16:18] = (40 + len(data)).to_bytes(2, "big")
    result[23] = 6
    result[26:34] = bytes([10, 0, 2, 15, 192, 0, 2, 1])
    result[34:38] = port.to_bytes(2, "big") + (443).to_bytes(2, "big")
    result[38:42] = seq.to_bytes(4, "big")
    result[46:48] = bytes([0x50, flags])
    result[54:] = data
    return bytes(result)


class LossTest(unittest.TestCase):
    def test_only_second_flow_loses_one_data_packet_and_requires_exact_retry(self):
        dropper = DropOnce()
        self.assertFalse(dropper.drop(frame(1000)))
        self.assertFalse(dropper.drop(frame(1000, flags=16, data=b"curl")))
        self.assertFalse(dropper.drop(frame(1001)))
        self.assertFalse(dropper.drop(frame(1001)))  # Duplicate SYN is not a new flow.
        packet = frame(1001, seq=99, flags=16, data=b"apt")
        self.assertTrue(dropper.drop(packet))
        self.assertFalse(dropper.drop(frame(1001, seq=102, flags=16, data=b"later")))
        self.assertFalse(dropper.recovered)
        self.assertFalse(dropper.drop(packet))
        self.assertTrue(dropper.recovered)

    def test_malformed_frames_and_ack_only_packets_do_not_count_as_loss(self):
        dropper = DropOnce()
        for packet in [b"", bytes(54), frame(1000)[:40], frame(1000)[:53]]:
            self.assertFalse(dropper.drop(packet))
        dropper.drop(frame(1000))
        dropper.drop(frame(1001))
        self.assertFalse(dropper.drop(frame(1001, flags=16)))
        self.assertIsNone(dropper.lost)


if __name__ == "__main__":
    unittest.main()
