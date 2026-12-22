import unittest
from unittest.mock import patch

from activity import metrics,summarize


def observation(ns,pair):
    threads = {name:dict(runtime_ns=n,runnable_wait_ns=3,timeslices=4)
               for name,n in [('vcpu0',50),('vcpu1',75),('main',20)]}
    return dict(system='Linux',workload='pipeline',pair=pair,elapsed_ns=ns,
                host_threads=dict(threads=threads,first_read_ns=[11,17],last_read_ns=[109,119]))


class Activity(unittest.TestCase):
    def test_host_window_and_main_accounting(self):
        sample = observation(200,1)
        row = metrics(sample,2)
        self.assertEqual(row['host_window_ns'],100)
        self.assertEqual(row['host_read_span_ns'],16)
        self.assertEqual(row['host_to_guest_ratio'],.5)
        self.assertEqual(row['host_cores'],1.25)
        self.assertEqual(row['runnable_wait_ns'],6)
        self.assertEqual(row['timeslices'],8)
        self.assertEqual(row['main_runtime_ns'],20)
        with self.assertRaises(ValueError):
            metrics(sample,1)
        with self.assertRaises(ValueError):
            metrics(dict(sample,host_threads=None),2)

    @patch('activity.intervals')
    def test_equal_weight_for_each_boot_and_no_partial_run(self,read):
        doc = dict(metadata=dict(run_id='test',profile={}),environment=dict(vcpus=2))
        read.return_value = [observation(ns,1) for ns in (100,200,300)]+[observation(400,2)]
        data = summarize(dict(doc,status='completed'))
        self.assertEqual(data['series'][0]['median']['guest_ns'],300)
        with self.assertRaises(ValueError):
            summarize(dict(doc,status='partial'))
