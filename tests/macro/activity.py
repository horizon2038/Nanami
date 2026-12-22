"""Summarize pinned QEMU scheduling counters by boot for a single diagnostic run."""
import argparse
import json
from pathlib import Path
from statistics import median

from profiles import intervals


def metrics(sample,cpus):
    observation = sample['host_threads']
    if not observation:
        raise ValueError('no host scheduling counters')
    threads = observation['threads']
    names = [f'vcpu{i}' for i in range(cpus)]
    if set(threads)!=set(names+['main']):
        raise ValueError('inconsistent QEMU thread set')
    first,last = (observation[key] for key in ('first_read_ns','last_read_ns'))
    if not first[0]<=first[1]<last[0]<=last[1]:
        raise ValueError('invalid host timestamps')
    wall = (sum(last)-sum(first))/2
    runtime = {k:threads[k]['runtime_ns'] for k in names}
    total = sum(runtime.values())
    return dict(guest_ns=sample['elapsed_ns'],host_window_ns=wall,
                host_read_span_ns=last[1]-last[0]+first[1]-first[0],
                host_to_guest_ratio=wall/sample['elapsed_ns'],
                vcpu_runtime_ns=total,host_cores=total/wall,
                runnable_wait_ns=sum(threads[k]['runnable_wait_ns'] for k in names),
                timeslices=sum(threads[k]['timeslices'] for k in names),
                main_runtime_ns=threads['main']['runtime_ns'],**runtime)


def center(points):
    return {key:median(row[key] for row in points) for key in points[0]}


def summarize(doc):
    if doc['status']!='completed':
        raise ValueError('requires a complete run')
    meta = doc['metadata']
    cpus = doc['environment']['vcpus']
    groups = {}
    for row in intervals(doc):
        key = (row['system'],row['workload'])
        groups.setdefault(key,{}).setdefault(row['pair'],[]).append(metrics(row,cpus))
    series = []
    for (system,workload),boots in groups.items():
        values = [dict(pair=k,count=len(rows),median=center(rows)) for k,rows in boots.items()]
        series.append(dict(system=system,workload=workload,boots=values,
                           median=center([b['median'] for b in values])))
    if not series:
        raise ValueError('no valid timed commands')
    return dict(run=meta['run_id'],vcpus=cpus,profile=meta['profile'],series=series,
                method='Median of boot medians. All validated timed commands in complete profiles. '
                    'The host window uses midpoints of schedstat snapshots on receipt of BEGIN and END. '
                    'host_cores sums vCPU thread runtime divided by the host window. '
                    'Includes KVM and QEMU work, may include idle polling. '
                    'Runnable wait is reported by the Linux host scheduler. '
                    'These counters cannot measure guest application CPU time or Windows scheduling delays.')


if __name__=='__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('profile',type=Path)
    parser.add_argument('--output',type=Path,required=True)
    args = parser.parse_args()
    result = summarize(json.loads(args.profile.read_bytes()))
    encoded = json.dumps(result,indent=2,allow_nan=False)
    with args.output.open('x') as f:
        f.write(encoded+'\n')
    for item in result['series']:
        m = item['median']
        print(item['system'],item['workload'],round(m['guest_ns']/1e6,2),'ms',
              round(m['host_cores'],2),'cores',round(m['runnable_wait_ns']/1e6,2),'ms runnable',
              m['timeslices'],'slices')
