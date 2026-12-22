import unittest
from exec_profile import decode

ROW = '[Nanami][  INFO] [exec.profile] pid=32 image-pages=95 unmap=10 space=12 plan=14 image=600 stack=8 counter-ticks=true'


class ExecProfile(unittest.TestCase):
    def test_fork_counts_share_a_denominator_but_deferred_is_nested(self):
        row = ('[fork.profile] pid=6 pages=81 plan=20 collect=30 check=10 share=50 copy=100 '
               'rest=2 aliases=50 devices=1 deferred=41 counter-ticks=true')
        d = decode([row],2_000_000_000)
        self.assertEqual(d['records'][0]['fork'],dict(copied=30,shared=50,devices=1,deferred=41))
        self.assertEqual(d['totals_ns']['fork'],dict(plan=10,collect=15,check=5,share=25,copy=50,rest=1))
        for broken in (row.replace('pages=81','pages=50'),row.replace('deferred=41','deferred=51')):
            with self.assertRaises(ValueError):
                decode([broken],2_000_000_000)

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

    def test_private_and_alias_intervals_are_subsets_of_image_construction(self):
        row = ROW.replace('counter-ticks', 'aliases=80 runs=3 private=14 alias-ticks=80 private-ticks=450 counter-ticks')
        d = decode([row],2_000_000_000)
        self.assertEqual(d['records'][0]['image']['private_ns'],225)
        self.assertEqual(d['totals_ns']['exec']['image'],300)
        for old,new in [('private=14','private=16'),('runs=3','runs=0'),
                        ('alias-ticks=80','alias-ticks=170'),('aliases=80 ','')]:
            with self.assertRaises(ValueError):
                decode([row.replace(old,new)],2_000_000_000)

    def test_staging_ticks_and_request_local_bytes(self):
        row = ROW.replace('counter-ticks', 'aliases=80 runs=3 private=14 alias-ticks=80 private-ticks=450 '
                          'admission=14 stage=1200 prepare=16 window-fills=2 window-bytes=8192 counter-ticks')
        d = decode([row],2_000_000_000)
        self.assertEqual(d['totals_ns']['exec']['stage'],600)
        self.assertEqual(d['records'][0]['window'],dict(fills=2,bytes=8192))
        for old,new in [('8192','8193'),('8192','1'),('stage=1200 ',''),('prepare=16','stage=16')]:
            with self.assertRaises(ValueError):
                decode([row.replace(old,new)],1_000_000_000)

    def test_paired_exec_scope_excludes_nested_events(self):
        from exec_profile import reconcile
        row = ROW.replace('counter-ticks', 'aliases=80 runs=3 private=14 alias-ticks=80 private-ticks=450 '
                          'admission=14 stage=1200 prepare=16 window-fills=2 window-bytes=8192 counter-ticks')
        nested = '[exec.drop.profile] pid=32 refs=5 reset=4 unmap=10 remove=4 ram=2 deferred=2 counter-ticks=true'
        alpha = decode([row,nested,row],1_000_000_000)
        entry = dict(calls=1,elapsed_ns=1874)
        io = {'exec-replace-shareable':entry,'exec-replace-private':entry.copy()}
        attribution = dict(phases=dict(io=io))
        result = reconcile(alpha,attribution)
        self.assertEqual(result['calls'],2)
        self.assertEqual(result['window'],dict(images=2,bytes=16384,fills=4,stage_ns=2400))
        self.assertEqual(result['service_ns']['unmap'],20)
        self.assertNotIn('ram',result['service_ns'])
        entry['calls'] = 2
        with self.assertRaises(ValueError):
            reconcile(alpha,attribution)
        entry.update(calls=1,elapsed_ns=1000)
        with self.assertRaises(ValueError):
            reconcile(alpha,attribution)
