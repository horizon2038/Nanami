import unittest
from unittest.mock import patch
import analyze


class Statistics(unittest.TestCase):
    def test_history_distinguishes_guest_placement_with_identical_host_pins(self):
        def boot(**extra):
            env = dict(accel='kvm', vcpus=4, cpus=[8,10,12,14], helper=2, ram_mib=4096,
                       qemu='qemu', kernel='kernel', disk='disk', mode='headless', env={}, cwd='/tmp')
            deb = dict(archive_sha256='a', measure_sha256='m', input_sha256='i', config={})
            meta = dict(debian=deb, linux={}, plan_sha256='p', submodules={}, **extra)
            return dict(environment=env, metadata=meta, status='completed', workloads={},
                        method={}, events=[])
        fixed = boot(build_bundle={'placement':'1'})
        self.assertTrue(analyze.compatible(fixed, boot(build_bundle={'placement':'1', 'commit':'new'})))
        for other in ('0', 'default', None):
            self.assertFalse(analyze.compatible(fixed, boot(build_bundle={'placement':other})))
        self.assertFalse(analyze.compatible(fixed, boot()))
        self.assertFalse(analyze.compatible(boot(profile={'placement':'@placement 4 0'}), boot()))
        self.assertTrue(analyze.compatible(boot(), boot()))
        local = boot(placement_boot_list='@fork-local 4\n@placement 21 1\n')
        same = boot(placement_boot_list='@fork-local 4\n@placement 21 1\n')
        other = boot(placement_boot_list='@fork-local 4\n@placement 21 0\n')
        self.assertTrue(analyze.compatible(local, same))
        self.assertFalse(analyze.compatible(local, other))
        self.assertFalse(analyze.compatible(local, boot()))
        same['environment']['placement'] = 'priority 21 moved'
        self.assertFalse(analyze.compatible(local, same))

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
