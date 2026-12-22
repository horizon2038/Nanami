import io
import struct
import unittest

from machine import scope_packet
from profiles import breakdown, intervals, placement_replies


class Scope(unittest.TestCase):
    def packet(self, **overrides):
        header = dict(magic=0x00315043534e414e,epoch=1,mode=1,start=12,end=123,
                      valid=1,slots=513,clock=2)
        header.update(overrides)
        totals = [0]*1026
        totals[118:120] = [65,100]
        return io.BytesIO(b'SCOPE 8272\n'+struct.pack('<1034Q',*header.values(),*totals))

    def test_placement_counts_are_bound_to_the_epoch_and_requested_direction(self):
        header = '[ alter.scope-moves] epoch=3 rows=2'
        row = ('[alter.scope-move] epoch=3 number=257 startup=false '
               'local=true accepted=2 declined=1 failed=0')
        restore = row.replace('local=true', 'local=false')
        self.assertIsNone(placement_replies([], 3))
        self.assertEqual(placement_replies([header.replace('rows=2', 'rows=0')], 3), [])
        result = placement_replies([header, row, restore], 3)
        pilot = [x.replace('scope-moves]', 'scope-placemen]').replace(
            'scope-move]', 'scope-placemen]') for x in [header,row,restore]]
        self.assertEqual(placement_replies(pilot, 3), result)
        with self.assertRaises(ValueError):
            placement_replies(pilot[:-1], 3)
        self.assertTrue(result[0]['local'])
        self.assertFalse(result[1]['local'])
        self.assertEqual(result[1]['declined'], 1)
        for lines in ([row], [header, row], [header, row, row],
                      [header, header, row, restore], [header, row, restore + ' bad'],
                      [header, row, restore.replace('epoch=3','epoch=4')],
                      [header, row, restore.replace('number=257','number=513')],
                      [header, row, restore.replace('accepted=2 declined=1','accepted=0 declined=0')]):
            with self.subTest(lines=lines), self.assertRaises(ValueError):
                placement_replies(lines, 3)

    def test_counter_readout(self):
        self.assertIsNone(scope_packet(io.BytesIO(b'SCOPE 0\n')))
        data = scope_packet(self.packet())
        self.assertEqual(data['syscalls'],{'59':dict(calls=65,elapsed_ns=100)})

    def test_reconcile_caller_rows_with_packet(self):
        lines = ['[  alter.scope-events] epoch=1 valid=true start=12 end=123 clock=2',
                 '[ alter.scope-callers] epoch=1 rows=2 version=1',
                 '[ alter.scope-caller] epoch=1 pid=1 tgid=1 comm=00 image=736800 number=59 counts=0,0,0,0,0,0,64,0,0,0 ns=90',
                 '[ alter.scope-caller] epoch=1 pid=2 tgid=2 comm=00 image=736800 number=59 counts=0,0,0,0,1,0,0,0,0,0 ns=10']
        lines.extend(f'[ alter.scope-event] epoch=1 kind=k{i} calls=1 ns=10' for i in range(10))
        sample = dict(scope=scope_packet(self.packet()),profile=lines)
        result = breakdown(sample)
        self.assertEqual(result['scope_ns'],111)
        # A slow serial dump can make the host and QMP intervals far longer
        # than either the command or the enclosing controller ledger.
        timed = dict(sample,elapsed_ns=90,host_elapsed_ns=1000,disk=dict(flush_total_time_ns=700))
        trial = dict(valid=True,warmup=False,index=0,workload='x')
        boot = dict(samples=[timed],trials=[trial],system='Alter/Linux',pair=0)
        doc = dict(environment={},metadata=dict(phase='profile'),boots=[boot],workloads={'x':dict(amount=1)})
        record, = intervals(doc)
        self.assertIsNone(record['flush_fraction'])
        self.assertEqual(record['block']['flush_total_time_ns'],700)
        self.assertEqual(record['dispatch_span_ns'],111)
        self.assertEqual(record['syscall']['59']['elapsed_fraction'],100/111)
        self.assertEqual(record['calls_per_s'],65e9/111)
        self.assertEqual(result['by_image']['sh']['syscalls']['59']['outcomes'],{'resume':64,'error':1})
        for target,old,new in [(0,'valid=true','valid=false'),(1,'rows=2','rows=3'),
                              (2,'ns=90','ns=80'),(3,'epoch=1','epoch=2'),(5,'k1','k0')]:
            mutated = lines.copy()
            mutated[target] = mutated[target].replace(old,new)
            with self.assertRaises(ValueError):
                breakdown(dict(sample,profile=mutated))

        lines += ['[  alter.scope-waits] epoch=1 min_ns=10 rows=1 truncated=false',
                  '[   alter.scope-wait] epoch=1 pid=3 parent=1 syscall=7 deadline=true count=1 fd=3 events=1 pipe=1 end=1 readers=1 writers=2 bytes=0 samples=2 ns=25']
        snapshots = breakdown(sample)['receive_snapshots']
        self.assertFalse(snapshots['truncated'])
        self.assertEqual(snapshots['observations'][0]['writers'],2)
        with self.assertRaises(ValueError):
            breakdown(dict(sample,profile=lines[:-1]))
        with self.assertRaises(ValueError):
            breakdown(dict(sample,profile=lines[:-1]+[lines[-1].replace('ns=25','ns=19')]))

        lines += ['[ alter.scope-tails] epoch=1 rows=2 min_ns=10',
                  '[ alter.scope-tail] epoch=1 index=0 calls=2 ns=44 max_ns=34',
                  '[ alter.scope-tail] epoch=1 index=1 calls=1 ns=10 max_ns=10']
        tails = breakdown(sample)['dispatch_tails']['observations']
        self.assertEqual([(r['pid'],r['slow_ns'],r['max_ns']) for r in tails],[(1,44,34),(2,10,10)])
        for old,new in [('index=1','index=0'),('index=1','index=2'),('max_ns=10','max_ns=8'),
                        ('ns=10','ns=11'),('calls=1','calls=2')]:
            with self.assertRaises(ValueError):
                breakdown(dict(sample,profile=lines[:-1]+[lines[-1].replace(old,new)]))
        with self.assertRaises(ValueError):
            breakdown(dict(sample,profile=lines[:-1]))

    def test_reject_invalid_or_unverified_packet(self):
        for mutation in [dict(magic=0),dict(valid=0),dict(clock=1),dict(epoch=0),
                         dict(mode=0),dict(slots=0),dict(end=100),dict(end=0)]:
            with self.assertRaises(ValueError):
                scope_packet(self.packet(**mutation))
        with self.assertRaises(EOFError):
            scope_packet(io.BytesIO(b'SCOPE 8272\n'))

    def test_require_verified_tsc_and_enclosed_agent_interval(self):
        hz = 3_194_099_000
        source = hz<<8 | 3
        data = scope_packet(self.packet(clock=source),hz,(40,390))
        self.assertEqual(data['clock'],source)
        self.assertEqual(data['stop_ns']-data['start_ns'],111)
        for rate,bounds in [(None,(40,390)),(hz+1,(40,390)),(hz,None),
                            (hz,(30,390)),(hz,(40,400)),(hz,(200,199))]:
            with self.assertRaises(ValueError):
                scope_packet(self.packet(clock=source),rate,bounds)
