import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from syscall_crossover import MODES, ORDER, check, compare_replay, paired, verify_source


def fixture(order=ORDER):
    record = dict(start='2026-12-22T12:00:00+09:00',finish='2026-12-22T12:16:00+09:00',
                  status='completed',accel='kvm',order=order,modes=MODES,arms={},boots=[],
                  measurements={},entry_and_load_ranges_match={'kernel.elf':True})
    for arm in 'ab':
        info = dict.fromkeys(('spencer','A9N','Nun','a9nloader-rs','placement','build',
                              'backing','host','host_cpu'),'same')
        inputs = dict.fromkeys(('kernelPeriodic','syscall-latency','latency.dat','boot81',
                                'launch-81','paper.img'),'fixed')
        inputs.update({'guest.img':arm,'kernel.elf':'kernel'})
        info.update(nanami=arm,guest_vcpus=4,boots_per_mode=4,workload_threads=1,
                    qemu=dict(vcpu_host_affinity=[8,10,12,14],helper_host_affinity=2),
                    sha256=inputs,loaded={'kernel.elf':dict(entry=1,loads=[1],sha256='kernel')})
        record['arms'][arm] = info
    keys = ['timer_floor'] + [str(i) for i in range(30)]
    for i,arm in enumerate(order):
        for slot,mode in enumerate(MODES[::1 if i%2==0 else -1]):
            t = 2*i+slot
            median = 1 if arm=='a' else 2
            def stats():
                return dict(min=0,median=median,mean=median,p95=3,p99=None,max=4)
            result = dict(guest_apic_id=0,placement_checks=62,warmup_per_case=48,kvm_tsc_hz=10**9,
                          kernel='Nanami Alter/Linux',calibration_ticks=40,calibration_ns=40,
                          tsc_ticks_per_ns=1,guest_tsc_ticks_per_ns=1,
                          samples={k:dict(n=12,ns=stats(),guest_ns=stats(),tsc_ticks=stats()) for k in keys})
            record['boots'].append(dict(position=i,arm=arm,mode=mode,status='completed',exit=0,
                start=f'2026-12-22T12:{t:02}:00+09:00',finish=f'2026-12-22T12:{t+1:02}:00+09:00',
                manifest=dict(image_sha256=arm,kvm_tsc_hz=10**9,affinity=[0,4],
                    args=['-cpu','host','-accel','kvm','-m','4G','-smp','4,sockets=1,cores=4,threads=1']),
                result=result))
    for mode in MODES:
        record['measurements'][mode] = {k:dict(boots_ns=dict(a=[1]*4,b=[2]*4),
                                                before=1,after=2,ratio=2) for k in keys}
    return record


class Crossover(unittest.TestCase):
    def test_reverse_order_keeps_the_denominator_and_requires_identical_binaries(self):
        _, row = paired([10,11,12,13,17,18,21,22],ORDER[::-1])
        self.assertEqual(row['paired_ratios'],[10/11,13/12,18/17,21/22])
        with self.assertRaises(ValueError):
            check(fixture('abababab'))
        with tempfile.TemporaryDirectory() as folder:
            source = Path(folder)/'first.json'
            source.write_text(json.dumps(fixture()))
            second = json.loads(json.dumps(fixture(ORDER[::-1])).replace('T12:', 'T13:'))
            second.update(repeat_of=source.name,repeat_sha256=hashlib.sha256(source.read_bytes()).hexdigest())
            self.assertTrue(compare_replay(second,source)['identical_binaries'])
            for arm in second['arms'].values():
                arm['sha256']['latency.dat'] = 'other'
            with self.assertRaisesRegex(ValueError,'binary'):
                compare_replay(second,source)
            source.write_bytes(source.read_bytes()+b'\n')
            with self.assertRaisesRegex(ValueError,'source'):
                compare_replay(second,source)

    def test_preserves_order_and_all_pairs(self):
        _, row = paired([10,11,12,13,17,18,21,22])
        self.assertEqual(row['paired_ratios'],[11/10,12/13,17/18,22/21])
        self.assertEqual(row['faster_pairs'],2)
        self.assertEqual(check(fixture())['results']['utd']['timer_floor']['delta_pct'],100)
        self.assertEqual(check(fixture())['clocks'][0]['guest_rate_error_ppm'],0)

    def test_service_swap_requires_the_same_boot_payload(self):
        doc = fixture()
        inputs = {'esp.bin':'esp','a-alter-linux':'a','b-alter-linux':'b','syscall-latency':'fixed'}
        doc['components'] = dict(owner='nanami-verified-crossover',sha256=inputs)
        doc['entry_and_load_ranges_match']['alter-linux'] = False
        for key, arm in doc['arms'].items():
            arm.update(base_commit='a',esp_sha256='esp',alpha_sha256='alpha')
            for name in ('alpha','posix_server','negoto','alter','ext2_server'):
                arm['loaded'][name] = dict(entry=1,loads=[name],sha256=name)
                doc['entry_and_load_ranges_match'][name] = True
                if name != 'alpha':
                    arm['sha256'][name] = inputs['a-'+name] = name
            arm['sha256']['alter-linux'] = key
            arm['loaded']['alter-linux'] = dict(entry=1,loads=[key],sha256=key)
        check(doc)
        with tempfile.TemporaryDirectory() as folder:
            source = Path(folder)/'original.json'
            raw = json.dumps(doc).encode()
            source.write_bytes(raw)
            doc.update(source=source.name,source_sha256=hashlib.sha256(raw).hexdigest())
            doc['components']['run'] = doc['start']
            self.assertEqual(verify_source(doc,source)['same_alter_binary'],{'a':True,'b':True})
            doc['arms']['b']['nanami'] = 'new'
            with self.assertRaises(ValueError):
                verify_source(doc,source)
            doc['arms']['b']['nanami'] = 'b'
            source.write_bytes(raw+b'\n')
            with self.assertRaises(ValueError):
                verify_source(doc,source)
        inputs['a-negoto'] = 'different'
        with self.assertRaises(ValueError):
            check(doc)
        inputs['a-negoto'] = 'negoto'
        doc['arms']['b']['esp_sha256'] = 'other'
        with self.assertRaises(ValueError):
            check(doc)

    def test_rejects_incomplete_duplicate_wrong_image_and_stale_aggregate(self):
        for mutate in (lambda d:d['boots'].pop(),
                       lambda d:d['boots'][3].update(position=0),
                       lambda d:d['boots'][6]['result'].update(placement_checks=0),
                       lambda d:d['boots'][0]['manifest'].update(affinity=[8]),
                       lambda d:d['boots'][0]['manifest']['args'].append('-m'),
                       lambda d:d['boots'][2]['result'].update(calibration_ticks=41),
                       lambda d:d['boots'][7]['result']['samples']['1']['tsc_ticks'].update(median=8),
                       lambda d:d['boots'][7]['result']['samples']['1']['ns'].update(p95=8),
                       lambda d:d['boots'][5]['result']['samples']['1']['guest_ns'].update(mean=1.25),
                       lambda d:d['boots'][9]['manifest'].update(image_sha256='wrong'),
                       lambda d:d['boots'][10]['result']['samples'].pop('2'),
                       lambda d:d['measurements']['isolated']['timer_floor'].update(ratio=0)):
            doc = fixture()
            mutate(doc)
            with self.assertRaises(ValueError):
                check(doc)
