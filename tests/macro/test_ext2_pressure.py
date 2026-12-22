import unittest
from unittest.mock import patch

from ext2_pressure import report, shape, snapshot


LINE = 'ext2: [ext2.pressure] bytes=4096 need=2 data=95 meta=5 released=80 submitted=30 pending=40'


class PressureRecords(unittest.TestCase):
    def test_status_counts_can_overlap(self):
        data = shape([LINE, LINE.replace('released=80', 'released=0')])
        self.assertEqual(data['released_share_of_data'], 80/190)
        self.assertEqual(data['with_released_data'], 1)
        self.assertEqual(data['counts']['dirty_bytes']['median'], 409600)
        self.assertEqual(data['counts']['released_bytes']['maximum'], 327680)
        metadata = LINE.replace('data=95 meta=5 released=80', 'data=0 meta=100 released=0')
        self.assertIsNone(shape([metadata])['released_share_of_data'])

    def test_refuse_missing_corrupt_or_mixed_observations(self):
        for line in (LINE[:-2], LINE+LINE, LINE[18:], LINE.replace('need=2', 'need=0'),
                     LINE.replace('80', '96'), LINE.replace('30', '101'), LINE+' extra'):
            with self.subTest(line=line), self.assertRaises(ValueError):
                snapshot(line)
        for lines in ([], [LINE, LINE.replace('4096', '1024')]):
            with self.assertRaises(ValueError):
                shape(lines)

    @patch('ext2_pressure.boot_costs', return_value={'boot_wr_bytes': 123})
    @patch('ext2_pressure.replay', return_value={'valid': True})
    def test_requires_the_instrumented_service_and_full_replay(self, replay, costs):
        source = dict(base='base', commit='rev', sha256='digest')
        meta = dict(run_id='test', phase='profile', commit='rev', base_commit='base',
                    ext2_build=dict(source=source, commit='rev', sha256='digest'),
                    profile=dict(ext2_pressure='enabled'), binaries={'ext2-server':'digest'})
        doc = dict(status='completed', metadata=meta, events=[], environment=dict(accel='kvm', vcpus=1),
                   boots=[dict(system='Linux', pair=0),
                          dict(system='Alter/Linux', pair=0, ext2_pressure=[LINE])])
        rows = report(doc)['boots']
        self.assertNotIn('pressure', rows[0])
        self.assertEqual(rows[1]['pressure']['observations'], 1)
        self.assertEqual(rows[1]['device']['boot_wr_bytes'], 123)
        for changed in (dict(profile={}), dict(phase='candidate'), dict(commit='other'),
                        dict(binaries={'ext2-server':'other'}), dict(base_commit='other')):
            with self.assertRaises(ValueError):
                report(dict(doc, metadata={**meta, **changed}))
        with self.assertRaises(ValueError):
            report(dict(doc, status='partial'))
        replay.return_value = {'valid': False}
        with self.assertRaises(ValueError):
            report(doc)
