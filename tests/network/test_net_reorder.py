import unittest

from net_reorder import Reorder


def frame(sequence, port=18083, destination=49152, payload=b"data"):
    packet = bytearray(54 + len(payload))
    packet[12:14] = b"\x08\x00"
    packet[14] = 0x45
    packet[16:18] = (40 + len(payload)).to_bytes(2, "big")
    packet[23] = 6
    packet[26:34] = bytes([10, 0, 2, 2, 10, 0, 2, 15])
    packet[34:38] = port.to_bytes(2, "big") + destination.to_bytes(2, "big")
    packet[38:42] = sequence.to_bytes(4, "big")
    packet[46:48] = b"\x50\x10"
    packet[54:] = payload
    return bytes(packet)


class ReorderTest(unittest.TestCase):
    def test_each_flow_reorders_once_without_changing_or_losing_any_frame(self):
        reorder = Reorder()
        for port in [49152, 49153]:
            packets = [frame(index * 4, destination=port) for index in range(8)]
            actual = []
            for packet in packets:
                actual.extend(reorder.forward(packet))
            self.assertEqual(actual, [packets[index] for index in [0, 1, 3, 4, 2, 5, 6, 7]])
            self.assertCountEqual(actual, packets)
        self.assertEqual(reorder.released, 2)
        self.assertTrue(all(state["held"] is None for state in reorder.flows.values()))

    def test_arp_other_ports_acks_and_invalid_frames_are_not_held(self):
        reorder = Reorder()
        for packet in [b"", bytes(54), frame(0)[:53], frame(0, port=443), frame(0, payload=b"")]:
            self.assertEqual(reorder.forward(packet), [packet])
        self.assertEqual(reorder.flows, {})


if __name__ == "__main__":
    unittest.main()
