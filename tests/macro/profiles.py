"""Attribute sampled Alter intervals and QEMU block requests without summing nested waits."""
import argparse
import json
from pathlib import Path
import re
from statistics import median

COUNTERS = re.compile(r'(syscall|stage)=(\S+) calls=(\d+) ticks=(\d+)')
# Micro comparisons are scale estimates. File sizes, flags and cache state can differ.
MICRO = {'0':'read_file_832', '3':'close', '5':'fstat', '11':'munmap_4096',
         '17':'pread64_file_4096', '39':'getpid', '63':'uname', '102':'getuid',
         '186':'gettid', '228':'clock_gettime_raw','257':'openat','262':'newfstatat','332':'statx'}


def intervals(doc,micro=None):
    env = doc['environment']
    if doc['metadata']['phase'] != 'profile':
        raise ValueError('requires a diagnostic run')
    costs = {}
    if micro:
        if micro['metadata']['guest_vcpus'] != env['vcpus']:
            raise ValueError('different vCPU count')
        costs = micro['comparisons'][env['accel']]
    for b in doc['boots']:
        for t in b['trials']:
            if not t['valid'] or t['warmup']:
                continue
            s = b['samples'][t['index']]
            ns = s['elapsed_ns']
            io = s['disk']
            groups = {}
            for line in s.get('profile',[]):
                m = COUNTERS.search(line)
                if m:
                    category,key,calls,ticks = m.groups()
                    item = groups.setdefault(category,{}).setdefault(key,dict(calls=0,ticks=0))
                    item['calls'] += int(calls)
                    item['ticks'] += int(ticks)
            for category,group in groups.items():
                for key,item in group.items():
                    if b['tsc_hz']:
                        item['elapsed_ns'] = item['ticks']*1e9/b['tsc_hz']
                        item['elapsed_fraction'] = item['elapsed_ns']/ns
                    if category=='syscall' and MICRO.get(key) in costs:
                        cost = costs[MICRO[key]]['median_ns']
                        item.update(micro=MICRO[key],
                                    estimated_delta_ns=(cost['utd']-cost['linux'])*item['calls'])
            if s.get('scope'):
                groups['syscall'] = {}
                for key,item in s['scope']['syscalls'].items():
                    totals = dict(**item,elapsed_fraction=item['elapsed_ns']/ns)
                    if MICRO.get(key) in costs:
                        cost = costs[MICRO[key]]['median_ns']
                        totals.update(micro=MICRO[key],
                                      estimated_delta_ns=(cost['utd']-cost['linux'])*item['calls'])
                    groups['syscall'][key] = totals
            calls = sum(g['calls'] for g in groups['syscall'].values()) if 'syscall' in groups else None
            yield dict(system=b['system'],pair=b['pair'],index=t['index'],workload=t['workload'],
                       elapsed_ns=ns,block=io,flush_fraction=io['flush_total_time_ns']/ns,
                       calls=calls,calls_per_s=calls*1e9/ns if calls else None,
                       calls_per_unit=calls/doc['workloads'][t['workload']]['amount'] if calls else None,
                       **groups)


if __name__=='__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('profile',type=Path)
    p.add_argument('--micro',type=Path)
    p.add_argument('--output',type=Path)
    args = p.parse_args()
    doc = json.loads(args.profile.read_bytes())
    micro = json.loads(args.micro.read_bytes()) if args.micro else None
    rows = list(intervals(doc,micro))
    if args.output:
        with args.output.open('x') as f:
            json.dump(dict(run=doc['metadata']['run_id'],micro=args.micro.name if args.micro else None,
                note='Inclusive diagnostic intervals. Global counters since last process exit can include the supervisor. Micro estimates use different arguments. QEMU aggregates overlap handlers.',
                samples=rows),f,indent=2,allow_nan=False)
    for key in doc['workloads']:
        for system in ('Linux','Alter/Linux'):
            series = [r for r in rows if r['workload']==key and r['system']==system]
            if not series:
                continue
            count = median(r['block']['flush_operations'] for r in series)
            share = median(r['flush_fraction'] for r in series)
            calls = [r['calls'] for r in series if r['calls'] is not None]
            print(f"{key:20s} {system:12s} {count:4g} flushes  {share:7.1%}  calls {median(calls) if calls else '-'}")
