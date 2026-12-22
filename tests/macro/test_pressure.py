import json
from pathlib import Path
import tempfile
import unittest

import pressure


class Pressure(unittest.TestCase):
    def test_whole_boot_and_desktop_records(self):
        a = dict(memory='some avg10=2.0 total=500\nfull total=400\n')
        b = dict(memory='some avg10=1.0 total=200500\nfull total=50400\n')
        snap = dict(before=dict(start_ns=10,end_ns=20,raw=a),
                    after=dict(start_ns=1000000010,end_ns=1000000020,raw=b))
        r = pressure.boot_pressure(dict(host_pressure=json.loads(json.dumps(snap))))
        self.assertEqual(r['fractions'],dict(memory_some=.2,memory_full=.05))
        desktop = dict(start='2026-01-01T00:00:00+00:00',end='2026-01-01T00:00:01+00:00',
                       pressure_before=a,pressure_after=b)
        self.assertEqual(pressure.boot_pressure(desktop),r)
        self.assertIsNone(pressure.interval(snap['after'],snap['before']))

    def test_no_zero_substitution_on_missing_reset_or_malformed_counter(self):
        with tempfile.TemporaryDirectory() as folder:
            first = pressure.snapshot(Path(folder))
            self.assertEqual(first['raw'],{})
            Path(folder,'cpu').write_text('some total=42\n')
            second = pressure.snapshot(Path(folder))
            self.assertIsNone(pressure.interval(first,second))
            for text in ('some total=3','some total=','some total=a','some total=50\nsome total=51'):
                self.assertIsNone(pressure.changes(second['raw'],dict(cpu=text),10**9))
        self.assertIsNone(pressure.boot_pressure({}))
        doc = dict(metadata=dict(run_id='test'),status='partial',
                   boots=[dict(system='Linux',status='failed')])
        row = pressure.summarize(doc)['boots'][0]
        self.assertEqual((row['status'],row['pressure']),('failed',None))
