import struct
import unittest

import scope_events


def fixture():
    packet = bytearray(struct.pack('<8Q', 0x00315043534E414E, 7, 1, 10, 110, 1, 513, 2)
                       + bytes(513 * 16))
    struct.pack_into('<2Q', packet, 64 + 9 * 16, 1, 15)
    header = '[alter.scope-events] epoch=7 valid=true start=10 end=110 clock=2\n'
    rows = []
    for name in scope_events.EVENTS:
        ns = 30 if name == 'syscall-fault-inclusive' else 2
        rows.append(f'[alter.scope-event] epoch=7 kind={name} calls=1 ns={ns}\n')
    return packet, header + ''.join(rows)


class EventScopeTest(unittest.TestCase):
    def test_nested_dispatch_subtracted_once_and_residual_kept(self):
        result = scope_events.decode(*fixture())
        rows = {row['kind']: row['elapsed_ns'] for row in result['exclusive_intervals']}
        self.assertEqual(rows['mmap-dispatch'], 15)
        self.assertEqual(rows['syscall-fault-outside-dispatch'], 15)
        self.assertEqual(rows['unclassified-and-observer-boundaries'], 52)
        self.assertEqual(sum(rows.values()), 100)
        self.assertFalse(result['is_cpu_accounting'])

    def test_bad_packet_clock_validity_count_and_span_rejected(self):
        for word, value in [(0, 0), (1, 0), (2, 0), (4, 0), (5, 0), (6, 512), (7, 1)]:
            packet, serial = fixture()
            struct.pack_into('<Q', packet, word * 8, value)
            with self.assertRaises(ValueError):
                scope_events.decode(packet, serial)

    def test_stale_missing_duplicate_and_invalid_event_rows_rejected(self):
        packet, serial = fixture()
        for wrong in [serial.replace('epoch=7', 'epoch=8'),
                      serial.replace('valid=true', 'valid=false'),
                      serial[:serial.rfind('[alter.scope-event]')],
                      serial + serial[serial.rfind('[alter.scope-event]'):],
                      serial.replace('kind=memory-fault', 'kind=unknown')]:
            with self.assertRaises(ValueError):
                scope_events.decode(packet, wrong)

    def test_negative_remainders_and_mismatched_scope_rejected(self):
        packet, serial = fixture()
        for wrong in [serial.replace('start=10', 'start=11'),
                      serial.replace('kind=syscall-fault-inclusive calls=1 ns=30',
                                     'kind=syscall-fault-inclusive calls=1 ns=14'),
                      serial.replace('kind=memory-fault calls=1 ns=2',
                                     'kind=memory-fault calls=1 ns=200')]:
            with self.assertRaises(ValueError):
                scope_events.decode(packet, wrong)


if __name__ == '__main__':
    unittest.main()
