"""Collect QMP KVM vCPU counter deltas inside guarded diagnostic batches."""

import json
import re
import socket
import time


class SerialActivity:
    """Count QEMU UART activity across the VM, independently of the marker channel."""

    def __init__(self, output, trace):
        self.output = output
        self.trace = trace
        self.offset = 0
        self.counts = dict(reads=0, writes=0, lsr_reads=0, data_writes=0)

    def snapshot(self):
        # Only consume complete records. Never include the serial data in the report.
        with self.trace.open('rb') as stream:
            end = stream.seek(0, 2)
            if end < self.offset:
                raise ValueError('QEMU trace truncated')
            stream.seek(self.offset)
            while self.offset < end:
                line = stream.readline(end - self.offset)
                if not line.endswith(b'\n'):
                    break
                self.offset = stream.tell()
                event = re.search(rb'\bserial_(read|write) \w+ addr (0x[0-9a-fA-F]+)', line)
                if not event:
                    if b'serial_write ' in line or b'serial_read ' in line:
                        raise ValueError('unrecognized QEMU serial event')
                    continue
                address = int(event[2], 16)
                if event[1] == b'read':
                    self.counts['reads'] += 1
                    self.counts['lsr_reads'] += address == 5
                else:
                    self.counts['writes'] += 1
                    self.counts['data_writes'] += address == 0
        return dict(self.counts, output_bytes=self.output.stat().st_size)


class BatchStats:
    """Poll on the launcher thread. No QMP stop/cont inside a timed batch."""

    def __init__(self, call, serial=None, *, uart=None):
        self.call = call
        self.cpu_ids = {v['qom-path']: v['cpu-index'] for v in call('query-cpus-fast')}
        self.serial = serial
        self.uart = uart
        self.udp = None
        if serial is None:
            self.udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            self.udp.bind(('127.0.0.1', 18087))
            self.udp.setblocking(False)
        self.offset = 0
        self.current = None
        self.batches = {}

    def close(self):
        if self.udp:
            self.udp.close()

    def _lines(self):
        if self.udp:
            while True:
                try:
                    yield self.udp.recv(256).strip()
                except BlockingIOError:
                    return
        elif self.serial.exists():
            with self.serial.open('rb') as stream:
                stream.seek(self.offset)
                for line in iter(stream.readline, b''):
                    if not line.endswith(b'\n'):
                        break
                    self.offset = stream.tell()
                    yield line.strip()

    def _snapshot(self):
        start = time.monotonic_ns()
        counters = {}
        for item in self.call('query-stats', target='vcpu'):
            if item['provider'] != 'kvm':
                continue
            cpu = self.cpu_ids[item['qom-path']]
            counters[cpu] = {v['name']: v['value'] for v in item['stats']
                             if type(v['value']) is int and v['name'] != 'guest_mode'}
        activity = self.uart.snapshot() if self.uart else None
        end = time.monotonic_ns()
        if set(counters) != set(self.cpu_ids.values()) or any('exits' not in c for c in counters.values()):
            raise RuntimeError('missing KVM per-vCPU counters')
        if activity is not None:
            return start, end, counters, activity
        return start, end, counters

    def poll(self):
        for line in self._lines():
            match = re.fullmatch(rb'KVM-BATCH (begin|end) (\w+) (\d+) (\d+)', line)
            if not match:
                continue
            phase, key, value, guard = match.groups()
            key = key.decode()
            if phase == b'begin':
                if self.current or key in self.batches:
                    raise RuntimeError(f'unexpected batch start {key}')
                self.current = key
                self.batches[key] = dict(count=int(value), guard_ticks=int(guard),
                                         start_ns=time.monotonic_ns(), samples=[])
            else:
                if self.current != key or self.batches[key]['guard_ticks'] != int(guard):
                    raise RuntimeError(f'unexpected batch end {key}')
                self.batches[key].update(end_ns=time.monotonic_ns(), batch_ticks=int(value))
                self.current = None
        if self.current:
            self.batches[self.current]['samples'].append(self._snapshot())

    def save(self, path):
        if self.current or len(self.batches) != 32:
            raise RuntimeError(f'incomplete KVM batches: {len(self.batches)}')
        path.write_text(json.dumps(self.batches) + '\n')


def summarize(batches, capture, *, rejected=None):
    """Measure the counters and the background exit rate in adjacent quiet windows."""
    samples = capture['samples']
    if set(batches) != set(samples) | {'cpuid_control'}:
        raise ValueError('batch names do not match guest results')
    result = {}
    for key, batch in batches.items():
        frequency = capture['tsc_ticks_per_ns']
        guard = batch['guard_ticks'] / frequency
        start, end = batch['start_ns'], batch['end_ns']
        elapsed = batch['batch_ticks'] / frequency
        count = batch['count']
        expected = (samples[key]['n'] + capture['warmup_per_case']
                    if key != 'cpuid_control' else 2048)
        if count != expected:
            raise ValueError(f'unexpected iteration count for {key}')
        skew_ns = end - start - elapsed - 2 * guard
        if abs(skew_ns) >= guard / 4:
            if rejected is None:
                raise ValueError(f'inconsistent timing for {key}')
            rejected[key] = dict(reason='marker timing', skew_ns=round(skew_ns))
            continue

        def snapshot(center):
            candidates = [s for s in batch['samples']
                          if s[0] >= center - guard / 10 and s[1] <= center + guard / 10]
            if not candidates:
                raise ValueError(f'no guarded sample for {key}')
            return min(candidates, key=lambda s: abs((s[1] + s[0]) / 2 - center))

        # A delayed marker can consume up to a quarter of a guard. Keep
        # both inner snapshots near the midpoint, away from the workload.
        try:
            left, a = snapshot(start + guard / 6), snapshot(start + guard / 2)
            b, right = snapshot(end - guard / 2), snapshot(end - guard / 6)
        except ValueError:
            if rejected is None:
                raise
            rejected[key] = dict(reason='missing guarded sample')
            continue
        if a[2].keys() != b[2].keys():
            raise ValueError('vCPU set changed')
        delta = {}
        for cpu, current in b[2].items():
            changes = {name: v - a[2][cpu][name] for name, v in current.items()}
            if any(value < 0 for value in changes.values()):
                raise ValueError(f'counter decreased for {key} on {cpu}')
            delta[str(cpu)] = {name: v for name, v in changes.items() if v or name == 'exits'}
        target = str(capture['guest_apic_id'])
        exits = delta[target]['exits']

        if key == 'cpuid_control' and exits < count:
            raise ValueError('CPUID control missed exits, check marker alignment')

        def interval(x, y):
            return (y[0] + y[1] - x[0] - x[1]) // 2

        def count_exits(x, y):
            return y[2][target]['exits'] - x[2][target]['exits']

        quiet_ns = interval(left, a) + interval(b, right)
        quiet_exits = count_exits(left, a) + count_exits(b, right)
        if quiet_ns <= 0 or quiet_exits < 0:
            raise ValueError(f'invalid quiet interval for {key}')
        result[key] = dict(iterations=count, batch_ticks=batch['batch_ticks'], skew_ns=round(skew_ns),
                           snapshot_interval_ns=interval(a, b), quiet_ns=quiet_ns,
                           quiet_exits=quiet_exits,
                           counters_by_vcpu=delta, exits_per_iteration=round(exits / count, 5))
        if len(a) != len(b):
            raise ValueError(f'inconsistent serial observation for {key}')
        if len(a) == 4:
            if a[3].keys() != b[3].keys():
                raise ValueError(f'inconsistent serial counters for {key}')
            activity = {name: value - a[3][name] for name, value in b[3].items()}
            if any(value < 0 for value in activity.values()):
                raise ValueError(f'serial counter decreased for {key}')
            result[key]['uart_vm'] = activity
    return result


def main():
    import argparse
    from pathlib import Path
    from compare_syscalls import parse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('capture', type=Path, help='guest benchmark output')
    parser.add_argument('stats', type=Path, help='raw QMP batch file')
    args = parser.parse_args()
    capture = parse(args.capture)
    if capture['guest_apic_id'] is None:
        parser.error('guest CPU placement must be verified')
    rejected = {}
    valid = summarize(json.loads(args.stats.read_text()), capture, rejected=rejected)
    print(json.dumps(dict(guest_apic_id=capture['guest_apic_id'], valid=valid, rejected=rejected),
                     indent=2, allow_nan=False))


if __name__ == '__main__':
    main()
