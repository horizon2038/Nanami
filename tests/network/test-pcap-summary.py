import importlib.util
import pathlib
import struct
import unittest

spec = importlib.util.spec_from_file_location('pcap_summary', pathlib.Path(__file__).with_name('pcap-summary.py'))
summary = importlib.util.module_from_spec(spec)
spec.loader.exec_module(summary)


def frame(server, flags, sequence=100, payload=b'', port=80):
    ip = bytearray(20)
    ip[0], ip[9] = 0x45, 6
    struct.pack_into('!H', ip, 2, 40 + len(payload))
    ip[12:16] = bytes([10, 0, 2, 15 if server else 2])
    ip[16:20] = bytes([10, 0, 2, 2 if server else 15])
    source, destination = (port, 50000) if server else (50000, port)
    tcp = struct.pack('!HHIIBBHHH', source, destination, sequence, 0, 0x50, flags, 4096, 0, 0)
    return bytes(12) + b'\x08\x00' + ip + tcp + payload


def capture(records, endian='<', nano=False):
    magic = 0xa1b23c4d if nano else 0xa1b2c3d4
    data = struct.pack(endian + 'IHHIIII', magic, 2, 4, 0, 0, 65535, 1)
    scale = 1_000_000_000 if nano else 1_000_000
    for time, packet in records:
        data += struct.pack(endian + 'IIII', int(time), round((time-int(time))*scale), len(packet), len(packet)) + packet
    return data


class SummaryTests(unittest.TestCase):
    def test_repeated_syn_and_first_request_are_timed_separately(self):
        records = [(1, frame(False, 2)), (2, frame(False, 2)), (2.1, frame(True, 0x12)),
                   (2.2, frame(False, 0x18, 101, b'GET / HTTP/1.0\r\n\r\n')),
                   (2.3, frame(False, 0x18, 101, b'GET / HTTP/1.0\r\n\r\n')),
                   (2.4, frame(True, 0x18, 200, b'HTTP/1.1 200 OK\r\n\r\n'))]
        rows, counts = summary.summarize(capture(records))
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]['syn_count'], 2)
        self.assertEqual(rows[0]['request_count'], 2)
        self.assertAlmostEqual(rows[0]['syn_ack'] - rows[0]['syn'], 1.1)
        self.assertAlmostEqual(rows[0]['response'] - rows[0]['request'], 0.2)
        self.assertEqual(counts, {'client_frames': 4, 'server_frames': 2})

    def test_endian_nanosecond_and_custom_port(self):
        for endian in ['<', '>']:
            for nano in [False, True]:
                rows, _ = summary.summarize(capture([(1, frame(False, 2, port=8080)),
                    (1.125, frame(True, 0x12, port=8080))], endian, nano), 8080)
                self.assertEqual(rows[0]['syn_ack'] - rows[0]['syn'], 0.125)

    def test_same_tuple_with_a_new_initial_sequence_is_a_new_flow(self):
        rows, _ = summary.summarize(capture([(1, frame(False, 2, 100)), (2, frame(False, 2, 200))]))
        self.assertEqual(len(rows), 2)
        self.assertTrue(all(r['syn_count'] == 1 for r in rows))

    def test_truncated_or_unsupported_captures_fail_loudly(self):
        for data in [b'', b'bad header', capture([]) + b'\0', capture([(1, frame(False, 2))])[:-1]]:
            with self.assertRaises(ValueError):
                summary.summarize(data)


if __name__ == '__main__':
    unittest.main()
