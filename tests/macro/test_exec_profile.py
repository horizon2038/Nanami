import unittest
from exec_profile import decode

ROW = '[Nanami][  INFO] [exec.profile] pid=32 image-pages=95 unmap=10 space=12 plan=14 image=600 stack=8 counter-ticks=true'


class ExecProfile(unittest.TestCase):
    def test_cycles_and_page_counts_are_distinct(self):
        rows = [ROW, '[exec.drop.profile] pid=32 refs=5 reset=4 unmap=10 remove=4 ram=2 deferred=2 counter-ticks=true',
                '[reap.profile] pid=32 refs=6 invalidate=8 revoke=4 remove=10 tables=12 ram=2 deferred=2 references=6 arena=4 entry=8 counter-ticks=true',
                'unrelated log',ROW]
        d = decode(rows,2_000_000_000)
        self.assertEqual(len(d['records']),4)
        self.assertEqual(d['records'][0]['size'],95)
        self.assertEqual(d['totals_ns']['exec']['image'],600)
        self.assertEqual(d['totals_ns']['exec']['unmap'],10)
        self.assertEqual(d['totals_ns']['exec.drop']['unmap'],5)
        self.assertEqual(d['totals_ns']['reap']['tables'],6)

    def test_incomplete_or_unscaled_report(self):
        for bad in [ROW[:-3],ROW.replace('pid=32','pid=0'),ROW.replace('plan=14','plan=-1'),
                    ROW.replace('unmap=10','space=10'),ROW.replace('space=12 ','')]:
            with self.assertRaises(ValueError):
                decode([bad],3_000_000_000)
        with self.assertRaises(ValueError):
            decode([ROW],None)
