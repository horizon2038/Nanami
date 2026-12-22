import unittest

from fork_phases import summarize


def record(child, views, create, parent=23):
    return (f'[          alter.fork] parent={parent} child={child} setup=1 stop=0 '
            f'views={views} create={create} registers=1 install=0 tid=0 files=0 '
            'mappings=0 resume=0')


class ForkPhases(unittest.TestCase):
    def setUp(self):
        self.boot = dict(status='completed', diagnostics=True, manifest=dict(kvm_tsc_hz=2000000),
                         worker=['[alpha.vm] started', record(24, 300, 100),
                                 record(25, 4, 0), record(99, 2, 4, 98),
                                 record(26, 0, 4), record(27, 2, 0)])

    def test_parent_warmup_and_per_operation_totals(self):
        result = summarize(self.boot, 23, 1, 3)['median_us']
        self.assertEqual((result['views'], result['create'], result['total']), (1, 0, 3))

    def test_missing_or_truncated_records_are_rejected(self):
        with self.assertRaises(ValueError):
            summarize(self.boot, 23, 1, 4)
        self.boot['worker'][-1] = self.boot['worker'][-1][:-1]
        with self.assertRaises(ValueError):
            summarize(self.boot, 23, 1, 3)

    def test_reject_invalid_calibration_and_incomplete_boot(self):
        for change in [dict(status='failed'), dict(diagnostics=False),
                       dict(manifest=dict(kvm_tsc_hz=0))]:
            with self.assertRaises(ValueError):
                summarize({**self.boot, **change}, 23, 1, 3)
