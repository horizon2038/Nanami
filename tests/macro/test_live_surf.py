import unittest
from unittest.mock import patch
from live_surf import summarize


def record(order):
    boots = [dict(arm=k,folder=str(i)+order,elapsed_ns={'Surf navigation':n})
             for i,(k,n) in enumerate(zip(order,[15,6,4,9]))]
    meta = dict(run_id=order,order=order,control='a',commit='b',production_main='c',
                builds={},fixture={},paired_payloads={k:dict(files={},esp=k) for k in 'ab'})
    return dict(metadata=meta,status='completed',schema_version='desktop-live-2',
                environment={},workload={},boots=boots)


@patch('live_surf.signatures',lambda meta,dirs: {})
@patch('live_surf.verify_trial',lambda trial,payload: None)
class LiveSurf(unittest.TestCase):
    def test_reversed_order_uses_arm_labels_and_retains_all_sessions(self):
        a = record('abba')
        b = record('baab')
        for boot,n in zip(b['boots'],[4,10,7,6]):
            boot['elapsed_ns']['Surf navigation'] = n
        data = summarize([a,b],[])
        self.assertEqual(len(data['boots']),8)
        self.assertEqual(data['summary']['Surf navigation']['ratio'],5/9.5)

    def test_incomplete_reordered_and_changed_images_are_rejected(self):
        for field,value in [('status','partial'),('environment',{'cpus':[1]})]:
            b = record('baab')
            b[field] = value
            with self.assertRaises(ValueError):
                summarize([record('abba'),b],[])
        b = record('baab')
        b['metadata']['paired_payloads']['a']['esp'] = 'other'
        with self.assertRaises(ValueError):
            summarize([record('abba'),b],[])
        b = record('baab')
        b['boots'][2]['arm'] = 'b'
        with self.assertRaises(ValueError):
            summarize([b],[])
        with self.assertRaises(ValueError):
            summarize([record('abba'),record('abba')],[])
