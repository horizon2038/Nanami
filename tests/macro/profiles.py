"""Attribute sampled Alter intervals and QEMU block requests without summing nested waits."""
import argparse
import json
from pathlib import Path
import re
from statistics import median
import sys
import exec_profile
import utd
sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'native-performance'))
from scope_events import decode_gaps

COUNTERS = re.compile(r'(syscall|stage)=(\S+) calls=(\d+) ticks=(\d+)')
SCOPE = re.compile(r'\[\s*alter\.scope-(events|event|callers|caller|tails|tail|io|mmap|shared|waits|wait)\] (.*)')
OUTCOMES = ('positive','zero','again','interrupted','error','park','resume','signal-return','exit','unsupported')
# Micro comparisons are scale estimates. File sizes, flags and cache state can differ.
MICRO = {'0':'read_file_832', '3':'close', '5':'fstat', '11':'munmap_4096',
         '17':'pread64_file_4096', '39':'getpid', '63':'uname', '102':'getuid',
         '186':'gettid', '228':'clock_gettime_raw','257':'openat','262':'newfstatat','332':'statx'}


PLACEMENT_HEADER = re.compile(r'\[\s*alter\.scope-moves\] epoch=(\d+) rows=(\d+)')
PLACEMENT_ROW = re.compile(
    r'\[\s*alter\.scope-move\] epoch=(\d+) number=(\d+) startup=(true|false) '
    r'local=(true|false) accepted=(\d+) declined=(\d+) failed=(\d+)')


def placement_replies(lines, epoch):
    """Old scopes have no header. A recorded zero means no placement requests."""
    expected = None
    rows = {}
    for line in lines:
        # The native serial formatter clips tags to twenty characters.
        # The first pilot used longer tags for both rows and headers.
        if 'alter.scope-placemen]' in line:
            tag = 'moves' if ' rows=' in line else 'move'
            line = line.replace('alter.scope-placemen]', f'alter.scope-{tag}]')
        if 'alter.scope-move' not in line:
            continue
        header = PLACEMENT_HEADER.fullmatch(line)
        if header:
            if expected is not None or int(header[1]) != epoch:
                raise ValueError('invalid placement header')
            expected = int(header[2])
            continue
        m = PLACEMENT_ROW.fullmatch(line)
        if not m or expected is None or int(m[1]) != epoch:
            raise ValueError('invalid placement observation')
        number = int(m[2])
        key = number, m[3] == 'true', m[4] == 'true'
        totals = [int(n) for n in m.groups()[4:]]
        if key in rows or number > 512 or not sum(totals) or max(totals) >= 1 << 64:
            raise ValueError('invalid placement totals')
        rows[key] = dict(number=number, startup=key[1], local=key[2],
                         accepted=totals[0], declined=totals[1], failed=totals[2])
    if expected is None:
        return None
    if len(rows) != expected:
        raise ValueError('incomplete placement observations')
    return list(rows.values())


def breakdown(sample):
    """Match the serial side record to the packet and reconcile every syscall."""
    scope = sample['scope']
    duration = scope['stop_ns']-scope['start_ns']
    phases,images,totals = {},{},{}
    waits = None
    callers,tails = [],None
    expected,seen,headers = None,0,0
    for line in sample['profile']:
        m = SCOPE.fullmatch(line)
        if not m:
            continue
        tag,body = m.groups()
        f = dict(pair.split('=',1) for pair in body.split())
        if int(f['epoch'])!=scope['epoch']:
            raise ValueError('misattributed diagnostic row')
        if tag=='events':
            if (f['valid']!='true' or int(f['clock'])!=scope.get('clock',2) or int(f['start'])!=scope['start_ns']
                    or int(f['end'])!=scope['stop_ns']):
                raise ValueError('inconsistent diagnostic interval')
            headers += 1
        elif tag=='waits':
            if waits is not None or f['truncated'] not in ('true','false'):
                raise ValueError('invalid receive snapshot header')
            waits = dict(min_ns=int(f['min_ns']),count=int(f['rows']),
                         truncated=f['truncated']=='true',observations=[],
                         method='State at end of a long receive interval. Up to four inline FD interests per task. Durations overlap across tasks and descriptors.')
        elif tag=='wait':
            if waits is None or f['deadline'] not in ('true','false'):
                raise ValueError('invalid receive snapshot')
            row = {k:int(v) for k,v in f.items() if k not in ('epoch','deadline')}
            if row['samples']<1 or row['ns']<row['samples']*waits['min_ns']:
                raise ValueError('impossible receive duration')
            row['deadline'] = f['deadline']=='true'
            waits['observations'].append(row)
        elif tag=='tails':
            if tails is not None or seen!=expected or not 0<=int(f['rows'])<=seen or int(f['min_ns'])<1:
                raise ValueError('invalid dispatch tail header')
            tails = dict(min_ns=int(f['min_ns']), count=int(f['rows']), observations=[])
        elif tag=='tail':
            i,n,ns,maximum = (int(f[k]) for k in ('index','calls','ns','max_ns'))
            if tails is None or not 0<=i<len(callers) or (
                    tails['observations'] and tails['observations'][-1]['index']>=i):
                raise ValueError('invalid dispatch tail index')
            caller = callers[i]
            threshold = tails['min_ns']
            rest = caller['elapsed_ns']-ns
            if (not 1<=n<=caller['calls'] or maximum<threshold
                    or not maximum+(n-1)*threshold<=ns<=maximum*n
                    or not 0<=rest<=(caller['calls']-n)*(threshold-1)):
                raise ValueError('inconsistent dispatch tail')
            tails['observations'].append(dict(caller,index=i,slow_calls=n,slow_ns=ns,max_ns=maximum))
        elif tag=='callers':
            if f['version']!='1' or expected is not None:
                raise ValueError('unexpected caller header')
            expected = int(f['rows'])
        elif tag=='caller':
            seen += 1
            image = bytes.fromhex(f['image']).rstrip(b'\0').decode(errors='backslashreplace')
            key = str(min(int(f['number']),512))
            counts = dict(zip(OUTCOMES,map(int,f['counts'].split(',')),strict=True))
            callers.append(dict(pid=int(f['pid']),image=image,number=int(f['number']),
                                calls=sum(counts.values()),elapsed_ns=int(f['ns'])))
            item = images.setdefault(image,dict(calls=0,elapsed_ns=0,syscalls={}))
            call = item['syscalls'].setdefault(key,dict(calls=0,elapsed_ns=0,outcomes={}))
            total = totals.setdefault(key,dict(calls=0,elapsed_ns=0))
            for target in (total,item,call):
                target['calls'] += sum(counts.values())
                target['elapsed_ns'] += int(f['ns'])
            for outcome,value in counts.items():
                if value:
                    bucket = call['outcomes']
                    bucket[outcome] = bucket.get(outcome,0)+value
        else:
            name = f['kind'] if tag=='event' else f['phase']
            group = phases.setdefault(tag,{})
            if name in group or not duration:
                raise ValueError('invalid diagnostic phase')
            group[name] = dict(calls=int(f['calls']),elapsed_ns=int(f['ns']),
                               scope_fraction=int(f['ns'])/duration)
    if (headers!=1 or len(phases.get('event',{}))!=10 or seen!=expected
            or scope['syscalls']!=totals):
        raise ValueError('incomplete diagnostic attribution')
    if waits and (len(waits['observations'])!=waits['count'] or waits['min_ns']<1):
        raise ValueError('incomplete receive snapshots')
    if tails is not None:
        included = {row['index'] for row in tails['observations']}
        if len(included)!=tails['count'] or any(
                i not in included and row['elapsed_ns']>row['calls']*(tails['min_ns']-1)
                for i,row in enumerate(callers)):
            raise ValueError('incomplete dispatch tails')
    gaps = decode_gaps('\n'.join(sample['profile']),scope['epoch'],phases['event'])
    return dict(scope_ns=duration,by_image=images,phases=phases,receive_snapshots=waits,gaps=gaps,
                peer=utd.peer(sample['profile'],scope['epoch']),utd_routes=utd.routes(sample['profile'],scope['epoch']),
                dispatch_tails=tails,placements=placement_replies(sample['profile'],scope['epoch']))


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
            if doc['metadata'].get('profile',{}).get('env',{}).get('NANAMI_EXEC_PROFILE')=='1' and b['system']=='Alter/Linux':
                groups['alpha'] = exec_profile.decode(s['profile'],b['tsc_hz'])
            dispatch_span = ns
            if s.get('scope'):
                groups['attribution'] = breakdown(s)
                if 'alpha' in groups:
                    groups['exec_requests'] = exec_profile.reconcile(groups['alpha'],groups['attribution'])
                dispatch_span = groups['attribution']['scope_ns']
                groups['syscall'] = {}
                for key,item in s['scope']['syscalls'].items():
                    totals = dict(**item,elapsed_fraction=item['elapsed_ns']/dispatch_span)
                    if MICRO.get(key) in costs:
                        cost = costs[MICRO[key]]['median_ns']
                        totals.update(micro=MICRO[key],
                                      estimated_delta_ns=(cost['utd']-cost['linux'])*item['calls'])
                    groups['syscall'][key] = totals
            calls = sum(g['calls'] for g in groups['syscall'].values()) if 'syscall' in groups else None
            yield dict(system=b['system'],pair=b['pair'],index=t['index'],workload=t['workload'],
                       elapsed_ns=ns,block=io,host_elapsed_ns=s.get('host_elapsed_ns'),
                       host_threads=s.get('host_threads'),
                       flush_fraction=None if s.get('scope') else io['flush_total_time_ns']/ns,
                       dispatch_span_ns=dispatch_span if calls else None,
                       calls=calls,calls_per_s=calls*1e9/dispatch_span if calls else None,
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
                note='Inclusive diagnostic intervals. Only event phases are disjoint. I/O, mmap and dispatch can nest. Images are grouped by the recorded executable name at entry. Micro estimates use different arguments. QEMU aggregates overlap handlers. QMP covers host BEGIN through END including the post-command serial report for scoped guests. Scoped dispatch rates and fractions use the controller duration.',
                samples=rows),f,indent=2,allow_nan=False)
    for key in doc['workloads']:
        for system in ('Linux','Alter/Linux'):
            series = [r for r in rows if r['workload']==key and r['system']==system]
            if not series:
                continue
            count = median(r['block']['flush_operations'] for r in series)
            ratios = [r['flush_fraction'] for r in series]
            share = 'incl. report' if None in ratios else f'{median(ratios):7.1%}'
            calls = [r['calls'] for r in series if r['calls'] is not None]
            print(f"{key:20s} {system:12s} {count:4g} flushes  {share}  calls {median(calls) if calls else '-'}")
