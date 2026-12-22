import unittest
from unittest.mock import patch
import analyze


class Statistics(unittest.TestCase):
    def test_intervals(self):
        self.assertIsNone(analyze.median_interval(list(range(5))))
        self.assertEqual(analyze.median_interval(list(range(6))),[0,5])
        self.assertEqual(analyze.median_interval(list(range(12))),[2,9])
        self.assertIsNone(analyze.describe([1]*99)['p99'])
        self.assertEqual(analyze.describe([1]*99+[101])['maximum'],101)

    def test_deadline_only_ignored_for_completed_guests(self):
        def doc(timeout):
            return dict(status='completed',workloads={'sort':dict(timeout_s=timeout,threads=1)})
        before,after = doc(70),doc(80)
        self.assertTrue(analyze.matching_cases(before,after))
        after['status']='partial'
        self.assertFalse(analyze.matching_cases(before,after))
        after['status']='completed'
        after['workloads']['sort']['threads']=4
        self.assertFalse(analyze.matching_cases(before,after))

    def test_boot_weight(self):
        dist = analyze.distribution([[1,2,3],[50,51,52],[4,5,600]])
        self.assertEqual(dist['boots']['median'],5)
        self.assertEqual(dist['samples']['maximum'],600)
        self.assertEqual(dist['samples']['n'],9)

    @patch('analyze.replayed_pair',return_value=True)
    def test_failed_warmup_and_profile_are_ineligible(self,_):
        doc = dict(metadata={'phase':'baseline'},workloads={'copy':dict(amount=4,unit='bytes',
                   boots=1,iterations=1)},boots=[])
        for system,ns in [(analyze.LINUX,100),(analyze.ALTER,200)]:
            record = dict(system=system,pair=0,trials=[],samples=[])
            for index in (0,1):
                record['trials'].append(dict(index=index,iteration=index-1,workload='copy',
                                             warmup=index==0,valid=True,errors=[]))
                elapsed = 777 if not index else ns
                record['samples'].append(dict(elapsed_ns=elapsed,monotonic_ns=elapsed,host_elapsed_ns=elapsed))
            doc['boots'].append(record)
        r = analyze.summary(doc)['copy']['relative']
        self.assertEqual((r['execution_time'],r['throughput'],r['overhead_pct']),(2,.5,100))
        doc['metadata']['phase']='profile'
        self.assertNotIn('relative',analyze.summary(doc)['copy'])
        doc['metadata']['phase']='baseline'
        record['trials'][0]['valid']=False
        self.assertNotIn('relative',analyze.summary(doc)['copy'])

    def test_parallel_make_needs_verified_transport(self):
        case = dict(package='make',command=['make','-j4'],threads=4)
        self.assertTrue(analyze.unverified_jobserver(case))
        self.assertFalse(analyze.unverified_jobserver(dict(case,threads=1)))
        self.assertFalse(analyze.unverified_jobserver(dict(case,prepare=[(['check'],'fifo-ok\n')])))
        self.assertFalse(analyze.unverified_jobserver(dict(case,command=['make','-j4','--jobserver-style=pipe'])))
