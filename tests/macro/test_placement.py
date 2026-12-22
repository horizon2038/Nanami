import unittest
from unittest.mock import patch
from placement import POLICIES,summarize_study


def fixture():
    records = []
    for i,policy in enumerate(POLICIES):
        marker = {} if policy=='default' else {'placement':'cpu0'}
        meta = dict(commit='x',run_id=str(i),binaries={},scripts={},firmware={},
                    runner_dependencies={},build_bundle={},profile=marker,
                    image_sha256=str(i),boot_region_sha256=policy)
        records.append(dict(metadata=meta,environment=dict(marker,vcpus=4,accel='kvm'),
                            workloads={'x':dict(boots=1,iterations=3)}))
    return records


def summary(record):
    elapsed = [100,48,52,102][int(record['metadata']['run_id'])]
    return dict(series=[dict(system=os,workload='x',
        boots=[dict(pair=0,count=3,median=dict(guest_ns=elapsed if os=='Alter/Linux' else 50))])
        for os in ('Linux','Alter/Linux')])


@patch('placement.summarize',summary)
@patch('placement.compatible',lambda a,b: True)
class DiagnosticPairs(unittest.TestCase):
    def test_separate_linux_control_and_equal_boot_weights(self):
        data = summarize_study(fixture())
        self.assertEqual([r['guest_time_ratio'] for r in data['results']],[1,50/101])
        self.assertEqual(data['results'][1]['median']['default']['guest_ns'],101)

    def test_reject_wrong_order_stale_images_and_missing_samples(self):
        for key,value in [('binaries',{'alter':'old'}),('run_id','0'),
                          ('boot_region_sha256','other'),('profile',{})]:
            records = fixture()
            records[1]['metadata'][key] = value
            with self.assertRaises(ValueError):
                summarize_study(records)
        records = fixture()
        records[0]['workloads']['x']['iterations'] = 4
        with self.assertRaises(ValueError):
            summarize_study(records)
        with self.assertRaises(ValueError):
            summarize_study(fixture()[1:])
