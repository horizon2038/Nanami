import tempfile
import unittest
from pathlib import Path

from syscall_kvm_stats import SerialActivity, summarize


class CounterWindows(unittest.TestCase):
    def setUp(self):
        self.capture = dict(samples={'getpid': {'n': 2048}}, warmup_per_case=48,
                            guest_apic_id=0, tsc_ticks_per_ns=3)

        def batch(n):
            # The observer runs after BEGIN and before END. Two vCPUs have
            # different counter rates and a nonzero initial value.
            return dict(count=n, guard_ticks=1200, batch_ticks=600, start_ns=0, end_ns=1000,
                        samples=[[t-1, t+1, {'0': {'exits': x}, '1': {'exits': 2*x}}]
                                 for t, x in [(70, 3), (200, 5), (800, 4101), (930, 4104)]])

        self.batches = dict(getpid=batch(2096), cpuid_control=batch(2048))

    def test_per_cpu_and_background_counts_are_separate(self):
        results = summarize(self.batches, self.capture)
        self.assertEqual(results['cpuid_control']['exits_per_iteration'], 2)
        sample = results['getpid']
        self.assertEqual(sample['quiet_ns'], 260)
        self.assertEqual(sample['quiet_exits'], 5)
        self.assertEqual(sample['snapshot_interval_ns'], 600)
        self.assertEqual(sample['counters_by_vcpu']['1']['exits'], 8192)
        self.assertEqual(sample['iterations'], 2096)

    def test_serial_counts_cover_only_the_inner_interval(self):
        batch = self.batches['getpid']
        for row, size in zip(batch['samples'], (50, 75, 81, 100)):
            row.append(dict(output_bytes=size, reads=size, writes=size))
        results = summarize(self.batches, self.capture)
        self.assertEqual(results['getpid']['uart_vm'], dict(output_bytes=6, reads=6, writes=6))
        self.assertNotIn('uart_vm', results['cpuid_control'])
        batch['samples'][2][3]['reads'] = 0
        with self.assertRaisesRegex(ValueError, 'serial counter decreased'):
            summarize(self.batches, self.capture)

    def test_uart_trace_split_records_and_polling(self):
        with tempfile.TemporaryDirectory() as folder:
            trace, output = Path(folder) / 'trace', Path(folder) / 'output'
            output.write_bytes(b'A')
            trace.write_bytes(b'123@0.1:serial_read read addr 0x05 val 0x00\n'
                              b'serial_read read addr 0x05 val 0x20\nserial_write write addr')
            uart = SerialActivity(output, trace)
            first = uart.snapshot()
            with trace.open('ab') as stream:
                stream.write(b' 0x00 val 0x41\nserial_write write addr 0x01 val 0x00\n')
            second = uart.snapshot()
            self.assertEqual(first['writes'], 0)
            self.assertEqual(second, dict(reads=2, writes=2, lsr_reads=2, data_writes=1, output_bytes=1))
            self.assertEqual(uart.snapshot(), second)
            trace.write_bytes(b'')
            with self.assertRaisesRegex(ValueError, 'truncated'):
                uart.snapshot()

    def test_late_marker(self):
        self.batches['getpid']['end_ns'] += 120
        with self.assertRaisesRegex(ValueError, 'inconsistent timing'):
            summarize(self.batches, self.capture)
        rejected = {}
        valid = summarize(self.batches, self.capture, rejected=rejected)
        self.assertEqual(set(valid), {'cpuid_control'})
        self.assertEqual(rejected['getpid']['skew_ns'], 120)

    def test_no_snapshot_during_guard(self):
        del self.batches['getpid']['samples'][1]
        with self.assertRaisesRegex(ValueError, 'no guarded sample'):
            summarize(self.batches, self.capture)

    def test_counter_reset(self):
        self.batches['getpid']['samples'][2][2]['0']['exits'] = 1
        with self.assertRaisesRegex(ValueError, 'decreased'):
            summarize(self.batches, self.capture)

    def test_delayed_marker_does_not_sample_inside_the_control(self):
        samples = self.batches['cpuid_control']['samples']
        samples.insert(2, [298, 302, {'0': {'exits': 3950}, '1': {'exits': 40}}])
        self.assertEqual(summarize(self.batches, self.capture)['cpuid_control']['exits_per_iteration'], 2)

    def test_positive_control_with_too_few_exits(self):
        self.batches['cpuid_control']['samples'][2][2]['0']['exits'] = 500
        with self.assertRaisesRegex(ValueError, 'CPUID control'):
            summarize(self.batches, self.capture)

    def test_missing_control(self):
        del self.batches['cpuid_control']
        with self.assertRaisesRegex(ValueError, 'names'):
            summarize(self.batches, self.capture)


if __name__ == '__main__':
    unittest.main()
