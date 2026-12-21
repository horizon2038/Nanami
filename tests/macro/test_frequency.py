import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from plots import ALTER, LINUX, booklet, frequency_panels


class DispatchFrequency(unittest.TestCase):
    @patch('plots.intervals')
    def test_uninstrumented_denominator_and_one_vote_per_boot(self, samples):
        rows = [dict(system=ALTER,workload='sort',pair=p,calls=n) for p,n in
                [(0,500),(1,100),(1,100),(1,100)]]
        samples.return_value = [*rows,dict(system=LINUX,workload='sort',pair=0,calls=5000)]
        after = dict(environment=dict(vcpus=4,accel='kvm'),metadata=dict(
            commit='1'*40,debian={'input':'sample'},run_id='20261221T120000Z'),
            workloads={'sort':dict(amount=20,boots=2,iterations=3)})
        profile = dict(after,workloads={'sort':dict(amount=20,boots=2,iterations=1)})
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            def render():
                frequency_panels(out,after,profile,['sort'],{ALTER:{'sort':[10,20]}},
                                 {ALTER:{'sort':[1.25]}})
            render()
            booklet(out,after,None,None)
            self.assertIn('sort & 300 & 20.00 & 1.25',(out/'frequency.tex').read_text())
            self.assertIn('frequency.tex',(out/'report.tex').read_text())
            self.assertIn('calls-0.tex',(out/'frequency.tex').read_text())
            self.assertIn('(0,20)',(out/'calls-0.tex').read_text())
            profile['workloads']['sort']['amount'] += 1
            with self.assertRaisesRegex(ValueError,'different task'):
                render()
            samples.return_value = []
            with self.assertRaisesRegex(ValueError,'no matched'):
                render()
