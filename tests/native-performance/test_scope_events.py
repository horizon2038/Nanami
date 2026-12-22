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
    def test_caller_counts_and_time_must_exactly_reconstruct_dispatch(self):
        packet, serial = fixture()
        name = b'Xorg'.ljust(16, b'\0').hex()
        image = b'Xorg'.ljust(24, b'\0').hex()
        header = '[alter.scope-callers] epoch=7 rows=1 version=1\n'
        row = (f'[alter.scope-caller] epoch=7 pid=28 tgid=28 comm={name} image={image} '
               'number=9 counts=0,0,0,0,0,1,0,0,0,0 ns=15\n')
        result = scope_events.decode(packet, serial + header + row)
        self.assertEqual(result['callers']['rows'][0]['comm'], 'Xorg')
        self.assertEqual(result['callers']['rows'][0]['outcomes']['park'], 1)
        self.assertEqual(sum(item['elapsed_ns'] for item in result['exclusive_intervals']), 100)
        self.assertIsNone(scope_events.decode(packet, serial)['callers'])
        for wrong in [header + row + row, header.replace('rows=1', 'rows=2') + row,
                      header.replace('version=1', 'version=2') + row,
                      header.replace('epoch=7', 'epoch=8') + row,
                      header + row.replace('pid=28', 'pid=0'),
                      header + row.replace('tgid=28', 'tgid=0'),
                      header + row.replace('number=9', 'number=47'),
                      header + row.replace('ns=15', 'ns=14'),
                      header + row.replace('ns=15', 'ns=101'),
                      header + row.replace('0,1,0,0,0,0', '0,2,0,0,0,0'),
                      header + row.replace('counts=0,0,', 'counts=0,'),
                      header + row.replace('0,1,0,0,0,0', '0,0,0,0,0,0'),
                      header + row.replace('0,1,0,0,0,0', f'0,{2**64},0,0,0,0'),
                      header + row.rstrip('\n') + 'garbage\n',
                      header + row + '[alter.scope-caller] interrupted\n']:
            with self.assertRaises(ValueError):
                scope_events.decode(packet, serial + wrong)

    def test_distinct_entry_names_and_raw_outside_numbers_keep_separate_caller_rows(self):
        packet, serial = fixture()
        struct.pack_into('<2Q', packet, 64 + 512 * 16, 2, 3)
        name = b'probe'.ljust(16, b'\0').hex()
        image = b'observer'.ljust(24, b'\0').hex()
        rows = []
        for pid, number, ns in [(1, 9, 15), (2, 65539, 1), (3, 2**64 - 1, 2)]:
            rows.append(f'[alter.scope-caller] epoch=7 pid={pid} tgid=1 comm={name} image={image} '
                        f'number={number} counts=1,0,0,0,0,0,0,0,0,0 ns={ns}\n')
        header = '[alter.scope-callers] epoch=7 rows=3 version=1\n'
        result = scope_events.decode(packet, serial + header + ''.join(rows))
        self.assertEqual(len(result['callers']['rows']), 3)
        with self.assertRaises(ValueError):
            scope_events.decode(packet, serial + header + ''.join(reversed(rows)))

    def test_shared_inner_phases_are_complete_and_enclosed_without_double_counting(self):
        packet, serial = fixture()
        for name in scope_events.MMAP_PHASES:
            ns = 8 if name == 'shared-construct' else 0
            serial += f'[alter.scope-mmap] epoch=7 phase={name} calls=1 ns={ns}\n'
        for name in scope_events.SHARED_PHASES:
            serial += f'[alter.scope-shared] epoch=7 phase={name} calls=1 ns=1\n'
        result = scope_events.decode(packet, serial)
        self.assertEqual(result['shared_phases']['measured_leaf_ns'], 4)
        self.assertEqual(sum(row['elapsed_ns'] for row in result['exclusive_intervals']), 100)
        for wrong in [serial.replace('phase=backing-pages', 'phase=unknown'),
                      serial.replace('epoch=7 phase=backing-pages', 'epoch=8 phase=backing-pages'),
                      serial[:serial.rfind('[alter.scope-shared]')],
                      serial + serial[serial.rfind('[alter.scope-shared]'):],
                      serial.replace('phase=backing-pages calls=1 ns=1', 'phase=backing-pages calls=0 ns=1'),
                      serial.replace('phase=backing-pages calls=1 ns=1', 'phase=backing-pages calls=1 ns=6'),
                      serial + '[alter.scope-shared] interrupted\n']:
            with self.assertRaises(ValueError):
                scope_events.decode(packet, wrong)

    def test_graphics_quantities_do_not_turn_bytes_into_elapsed_time(self):
        packet, serial = fixture()
        row = ('[alter.scope-graphics] epoch=7 regions=2 full=1 pixels=3073 '
               'copied-bytes=12292 page-queries=4 publishes=2 publish-errors=1 overflow=false\n')
        result = scope_events.decode(packet, serial + row)
        self.assertEqual(result['graphics']['copied_bytes'], 12292)
        self.assertEqual(result['graphics']['full_regions'], 1)
        self.assertEqual(sum(value['elapsed_ns'] for value in result['exclusive_intervals']), 100)
        self.assertIsNone(scope_events.decode(packet, serial)['graphics'])
        for bad in [row + row, row.replace('epoch=7', 'epoch=8'),
                    row.replace('overflow=false', 'overflow=true'),
                    row.replace('full=1', 'full=3'), row.replace('publishes=2', 'publishes=3'),
                    row.replace('publish-errors=1', 'publish-errors=3'),
                    row.replace('copied-bytes=12292', 'copied-bytes=12293'),
                    row.replace('pixels=3073', 'pixels=3072'),
                    row.replace('page-queries=4', 'page-queries=0'),
                    row.replace('regions=2', 'regions=0'),
                    row.replace('pixels=3073', f'pixels={2**64}'),
                    '[alter.scope-graphics] interrupted\n']:
            with self.assertRaises(ValueError):
                scope_events.decode(packet, serial + bad)

    def test_io_phases_are_complete_and_independent_of_outer_and_mapping_totals(self):
        packet, serial = fixture()
        legacy = serial + ''.join(f'[alter.scope-io] epoch=7 phase={name} calls=1 ns=1\n'
                                  for name in scope_events.BASE_IO_PHASES)
        self.assertEqual(scope_events.decode(packet, legacy)['io_phases']['measured_leaf_ns'],
                         len(scope_events.BASE_IO_PHASES))
        for name in scope_events.IO_PHASES:
            serial += f'[alter.scope-io] epoch=7 phase={name} calls=1 ns=1\n'
        result = scope_events.decode(packet, serial)
        self.assertEqual(result['io_phases']['measured_leaf_ns'], len(scope_events.IO_PHASES))
        self.assertEqual(sum(row['elapsed_ns'] for row in result['exclusive_intervals']), 100)
        self.assertIsNone(result['mmap_phases'])
        for wrong in [serial.replace('phase=read-unix', 'phase=unknown'),
                      serial.replace('epoch=7 phase=read-unix', 'epoch=8 phase=read-unix'),
                      serial[:serial.rfind('[alter.scope-io]')],
                      serial + serial[serial.rfind('[alter.scope-io]'):],
                      serial.replace('phase=read-unix calls=1 ns=1', 'phase=read-unix calls=0 ns=1'),
                      serial.replace('phase=read-unix calls=1 ns=1', 'phase=read-unix calls=1 ns=99'),
                      serial + '[alter.scope-io] damaged row\n']:
            with self.assertRaises(ValueError):
                scope_events.decode(packet, wrong)

    def test_mmap_phase_rows_are_complete_same_epoch_and_not_added_to_outer_time(self):
        packet, serial = fixture()
        for name in scope_events.MMAP_PHASES:
            serial += f'[alter.scope-mmap] epoch=7 phase={name} calls=1 ns=1\n'
        result = scope_events.decode(packet, serial)
        self.assertEqual(result['mmap_phases']['measured_leaf_ns'], len(scope_events.MMAP_PHASES))
        self.assertEqual(sum(row['elapsed_ns'] for row in result['exclusive_intervals']), 100)
        for wrong in [serial.replace('phase=file-stat', 'phase=unknown'),
                      serial.replace('epoch=7 phase=file-stat', 'epoch=8 phase=file-stat'),
                      serial[:serial.rfind('[alter.scope-mmap]')],
                      serial + serial[serial.rfind('[alter.scope-mmap]'):],
                      serial.replace('phase=file-stat calls=1 ns=1', 'phase=file-stat calls=0 ns=1'),
                      serial.replace('phase=file-stat calls=1 ns=1', 'phase=file-stat calls=1 ns=99')]:
            with self.assertRaises(ValueError):
                scope_events.decode(packet, wrong)

    def test_gap_distributions_reconstruct_events_and_keep_endpoint_observations(self):
        packet, serial = fixture()
        for kind in scope_events.GAPS:
            serial += f'[alter.scope-gap-max] epoch=7 kind={kind} ns=2\n'
            for bucket, upper in enumerate(scope_events.LIMITS_NS):
                calls, ns = (1, 2) if bucket == 0 else (0, 0)
                serial += (f'[alter.scope-gap-bin] epoch=7 kind={kind} bucket={bucket} '
                           f'upper={upper} calls={calls} ns={ns}\n')
        for rank, kind in enumerate(scope_events.GAPS):
            serial += (f'[alter.scope-gap] epoch=7 rank={rank} kind={kind} ns=2 '
                       'from=3/99/45553 to=1/17/9\n')
        result = scope_events.decode(packet, serial)['gap_distributions']
        self.assertEqual(result['largest'][0]['from'], [3, 99, 45553])
        self.assertIsNone(result['fault_endpoints'])
        extra = ('[alter.scope-turns] epoch=7 rows=1\n'
                 '[alter.scope-turn] epoch=7 kind=other-syscall bucket=0 calls=1 ns=2\n')
        groups = scope_events.decode(packet,serial+extra)['gap_distributions']['fault_endpoints']
        self.assertEqual(groups['other-syscall'],[dict(upper_ns=10000,calls=1,elapsed_ns=2)])
        self.assertEqual(groups['unpaired'],[])
        pairs = ('[alter.scope-pairs] epoch=7 rows=1\n'
                 '[alter.scope-pair] epoch=7 number=8 same=0/0 other=1/2\n')
        result = scope_events.decode(packet,serial+extra+pairs)['gap_distributions']
        self.assertEqual(result['syscall_pairs']['8']['other-syscall'],dict(calls=1,elapsed_ns=2))
        for bad in [pairs.replace('epoch=7','epoch=8'),pairs.replace('number=8','number=513'),
                    pairs.replace('other=1/2','other=1/3'),pairs.replace('same=0/0','same=0/1'),
                    pairs.replace('rows=1','rows=2')+pairs.splitlines(keepends=True)[1]]:
            with self.assertRaises(ValueError):
                scope_events.decode(packet,serial+extra+bad)
        with self.assertRaises(ValueError):
            scope_events.decode(packet,serial+pairs)
        for bad in [extra.replace('epoch=7','epoch=8'),extra.replace('bucket=0','bucket=1'),
                    extra.replace('ns=2','ns=1'),extra.replace('calls=1','calls=2'),
                    extra.replace('rows=1','rows=0'),extra.replace('other-syscall','wrong'),
                    extra.replace('rows=1','rows=2')+extra.splitlines(keepends=True)[1]]:
            with self.assertRaises(ValueError):
                scope_events.decode(packet,serial+bad)
        for wrong in [serial.replace('upper=10000', 'upper=9999', 1),
                      serial.replace('kind=service-reply-receive ns=2', 'kind=service-reply-receive ns=0', 1),
                      serial.replace('rank=1', 'rank=0'),
                      serial[:serial.rfind('[alter.scope-gap]')],
                      serial.replace('upper=10000 calls=1 ns=2', 'upper=10000 calls=1 ns=3', 1),
                      serial + serial[serial.rfind('[alter.scope-gap-bin]'):serial.rfind('[alter.scope-gap]')]]:
            with self.assertRaises(ValueError):
                scope_events.decode(packet, wrong)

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
