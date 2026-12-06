#!/usr/bin/env python3
import importlib.util
import io
import pathlib
import struct
import unittest

spec = importlib.util.spec_from_file_location('download', pathlib.Path(__file__).with_name('pcap-download.py'))
download = importlib.util.module_from_spec(spec)
spec.loader.exec_module(download)


def frame(server=False, seq=1000, ack=1000, flags=16, payload=0, window=46720, options=b''):
    tcp = bytearray(20 + len(options))
    ports = (443, 49152)
    addresses = bytes([192, 0, 2, 1, 192, 0, 2, 2])
    if not server:
        ports = tuple(reversed(ports))
        addresses = addresses[4:] + addresses[:4]
    struct.pack_into('!HHII', tcp, 0, *ports, seq, ack)
    tcp[12] = (len(tcp) // 4) << 4
    tcp[13] = flags
    struct.pack_into('!H', tcp, 14, window)
    tcp[20:] = options
    ip = bytearray(20)
    ip[0] = 0x45
    struct.pack_into('!H', ip, 2, 20 + len(tcp) + payload)
    ip[9] = 6
    ip[12:20] = addresses
    return bytes(12) + b'\x08\x00' + ip + tcp + bytes(payload)


def capture(records, endian='<', nanos=False, snaplen=128):
    magic = 0xa1b2c3d4
    scale = 1000000
    if nanos:
        magic = 0xa1b23c4d
        scale = 1000000000
    data = struct.pack(endian + 'IHHIIII', magic, 2, 4, 0, 0, snaplen, 1)
    for timestamp, packet in records:
        captured = packet[:snaplen]
        data += struct.pack(endian + 'IIII', 1, round(timestamp * scale), len(captured), len(packet))
        data += captured
    return io.BytesIO(data)


class DownloadTests(unittest.TestCase):
    def test_snaplen_preserves_original_payload_size_and_cumulative_ack_spans(self):
        records = [(0.01, frame(server=True, payload=1000)),
                   (0.02, frame(server=True, seq=2000, payload=1000)),
                   (0.03, frame(ack=3000))]
        for endian in ['<', '>']:
            for nanos in [False, True]:
                row, = download.summarize(capture(records, endian, nanos))
                self.assertEqual(row['counts']['server_payload_bytes_including_repeats'], 2000)
                self.assertAlmostEqual(row['receive_to_cumulative_ack_ms']['p50'], 15)
                self.assertEqual(row['data_ranges_not_acked_in_capture'], 0)
                self.assertIsNone(row['receive_window_shift'])

    def test_repeats_preserve_first_receive_time_and_sequence_wrap(self):
        records = [(0.01, frame(server=True, seq=0xfffffff0, payload=32)),
                   (0.02, frame(server=True, seq=0xfffffff0, payload=32)),
                   (0.03, frame(ack=16))]
        row, = download.summarize(capture(records))
        self.assertEqual(row['counts']['repeated_data_ranges'], 1)
        self.assertAlmostEqual(row['receive_to_cumulative_ack_ms']['p50'], 20)
        self.assertEqual(row['receive_to_cumulative_ack_ms']['samples'], 1)

    def test_window_scaling_requires_both_offers_and_does_not_scale_syn_window(self):
        for server_options, expected in [(b'\x03\x03\x07\x00', 3), (b'', 0)]:
            records = [(0.00, frame(flags=2, options=b'\x03\x03\x03\x00', window=1000)),
                       (0.01, frame(server=True, flags=18, options=server_options)),
                       (0.02, frame(window=100)), (0.03, frame(window=0))]
            row, = download.summarize(capture(records))
            self.assertEqual(row['receive_window_shift'], expected)
            self.assertEqual(row['receive_window_raw'], dict(min=0, max=100, zero_samples=1))
            self.assertEqual(row['receive_window_bytes']['max'], 100 << expected)
            self.assertAlmostEqual(row['syn_to_synack_ms'], 10)

    def test_reused_tuple_has_separate_connection_metrics(self):
        records = [(0.00, frame(flags=2, seq=100)), (0.01, frame(server=True, flags=18)),
                   (0.02, frame(server=True, payload=10)), (0.03, frame(ack=1010)),
                   (0.04, frame(flags=2, seq=200)), (0.05, frame(server=True, flags=18))]
        rows = download.summarize(capture(records))
        self.assertEqual(len(rows), 2)
        self.assertEqual(rows[0]['counts']['server_payload_bytes_including_repeats'], 10)
        self.assertNotIn('server_payload_bytes_including_repeats', rows[1]['counts'])

    def test_truncated_record_and_malformed_options_fail_explicitly(self):
        with self.assertRaises(ValueError):
            download.summarize(io.BytesIO(capture([(0.00, frame())]).getvalue()[:-1]))
        with self.assertRaises(ValueError):
            download.window_scale(b'\x03\x04\x01\x00')


if __name__ == '__main__':
    unittest.main()
