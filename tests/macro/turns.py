"""Reconcile fault endpoint times across a scoped four-vCPU placement study."""
import argparse
import json
from pathlib import Path

from activity import center
from placement import POLICIES, summarize_study
from profiles import intervals


def counters(row):
    data = row['attribution']
    events = data['phases']['event']
    total = events['fault-continue-receive']
    turns = data['gaps']['fault_endpoints']
    if not turns:
        raise ValueError('missing fault endpoint histogram')
    values = dict(scope_ns=data['scope_ns'],syscalls=row['calls'])
    for kind, group in events.items():
        values[kind+'_ns'] = group['elapsed_ns']
        values[kind+'_calls'] = group['calls']
    for name,field in [('ns','elapsed_ns'),('calls','calls')]:
        summed = 0
        for group in data['gaps']['histograms']['fault-continue-receive']:
            values['through_'+str(group['upper_ns'])+'_'+name] = 0
        for kind, bins in turns.items():
            amount = sum(b[field] for b in bins)
            summed += amount
            values['endpoint_'+kind+'_'+name] = amount
            for b in bins:
                key = 'through_'+str(b['upper_ns'])+'_'+name
                values[key] += b[field]
        if summed!=total[field]:
            raise ValueError('fault endpoints do not add up')
    return values


def report(records):
    placement = summarize_study(records)
    results = {}
    for policy, doc in zip(POLICIES,records,strict=True):
        ident = doc['metadata']['run_id']
        boots = {}
        for row in intervals(doc):
            if row['system']=='Alter/Linux':
                boots.setdefault((row['workload'],row['pair']),[]).append(counters(row))
        for (workload,pair),samples in boots.items():
            target = results.setdefault(workload,dict(default=[],local=[]))
            target[policy].append(dict(run=ident,pair=pair,median=center(samples)))
    for workload in records[0]['workloads']:
        group = results[workload]
        group['median'] = {policy:center([b['median'] for b in group[policy]])
                           for policy in ('default','local')}
        a,b = group['median']['default'],group['median']['local']
        group['reduction'] = {k:a[k]-b[k] for k in a}
    return dict(commit=placement['commit'],runs=placement['runs'],results=results,
        method='Alter/Linux medians of per-boot medians. Reduction is default minus local. '
               'Each through_N bin covers (previous bound, N] ns, starting at zero inclusive. '
               'Same and other compare nonzero endpoint identifiers. A fault group has at least '
               'one non-syscall fault. Unpaired covers remaining endpoints. Receive times include '
               'guest execution, other work and scheduling. Independent medians need not add up.')


if __name__=='__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('runs',nargs=4,type=Path)
    p.add_argument('--output',required=True,type=Path)
    args = p.parse_args()
    data = report([json.loads(f.read_bytes()) for f in args.runs])
    encoded = json.dumps(data,indent=2,allow_nan=False)+'\n'
    with args.output.open('x') as f:
        f.write(encoded)
