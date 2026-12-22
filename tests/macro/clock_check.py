"""Check sensitivity to host message timing for an order-balanced comparison."""
import argparse
import json
from pathlib import Path
from statistics import median
from analyze import ALTER, LINUX, describe, distribution
from plots import pooled_views

CLOCKS = ('elapsed_ns','monotonic_ns','host_elapsed_ns')


def times(doc,system,workload):
    batches,flags = [],[]
    ratios = {k:[] for k in CLOCKS[1:]}
    for boot in doc['boots']:
        if boot['system']!=system:
            continue
        batch = []
        for trial in boot['trials']:
            if trial['workload']!=workload or trial['warmup']:
                continue
            row = boot['samples'][trial['index']]
            if not trial['valid'] or any(row[k]<=0 for k in CLOCKS):
                raise ValueError('incomplete clock comparison')
            batch.append(row)
            for key in ratios:
                ratios[key].append(row[key]/row['elapsed_ns'])
            if any(abs(series[-1]-1)>.05 for series in ratios.values()):
                flags.append(dict(pair=boot['pair'],index=trial['index'],
                                  **{k:row[k] for k in CLOCKS}))
        batches.append(batch)
    return dict(clocks={k:distribution([[s[k] for s in batch] for batch in batches]) for k in CLOCKS},
                relative_to_primary={k:describe(v) for k,v in ratios.items()},review=flags)


def compare(arms,system,workload):
    before,after = [times(d,system,workload) for d in arms]
    ratios = {k:after['clocks'][k]['boots']['median']/before['clocks'][k]['boots']['median']
              for k in CLOCKS}
    return dict(before=before,after=after,time_ratio=ratios)


def single(doc):
    """Measure sensitivity to command duration without comparing different builds."""
    from analyze import summary
    from audit_boots import replay
    meta = doc['metadata']
    if (doc['status']!='completed' or meta['phase'] not in ('baseline','candidate','post-merge')
            or not replay(doc)['valid']):
        raise ValueError('expected a complete uninstrumented paired run')
    result = {}
    for name,stats in summary(doc).items():
        if not stats['eligible']:
            raise ValueError(f'ineligible workload {name}')
        spec = doc['workloads'][name]
        guests = {s:times(doc,s,name) for s in (LINUX,ALTER)}
        normalized = {}
        for clock in CLOCKS:
            linux,alter = [guests[s]['clocks'][clock]['boots']['median'] for s in (LINUX,ALTER)]
            normalized[clock] = alter/linux
        result[name] = dict(amount=spec['amount'],unit=spec['unit'],systems=guests,
                            normalized_time=normalized)
    return dict(run_id=meta['run_id'],commit=meta['commit'],accel=doc['environment']['accel'],
                cpus=doc['environment']['cpus'],workloads=result,
                method='Durations in ns, lower is better. Divide the Alter/Linux median of boot '
                       'medians by Linux on each clock independently. Flag commands with either '
                       'secondary interval more than 5% away from the primary. Keep all timings. '
                       'Host receipt includes transport and scheduling. Exclude warm-ups.')


def by_order(record,guests):
    """Keep the individual before/after comparisons visible, in acquisition order."""
    orders = record['baseline_first']
    values = {(system,arm):guests[system][arm]['clocks']['elapsed_ns']['per_boot']
              for system in (LINUX,ALTER) for arm in ('before','after')}
    n = len(values[LINUX,'before'])
    if (not orders or not n or n%len(orders) or any(len(v)!=n for v in values.values())
            or any(len(ids)!=len(orders) for ids in record['runs'])):
        raise ValueError('inconsistent boot grouping')
    per_run = n//len(orders)
    blocks = []
    for i,first in enumerate(orders):
        group = slice(i*per_run,(i+1)*per_run)
        times = {}
        for system in (LINUX,ALTER):
            a,b = [values[system,arm][group] for arm in ('before','after')]
            times[system] = dict(before_ns=a,after_ns=b,ratio=median(b)/median(a))
        blocks.append(dict(before=record['runs'][0][i],after=record['runs'][1][i],
                           order='AB' if first else 'BA',systems=times,
                           normalized_ratio=times[ALTER]['ratio']/times[LINUX]['ratio']))
    return blocks


def check(record,bench):
    # Only inspect the retained workloads below. The render path continues
    # to require complete runs before plotting the entire original plan.
    arms = pooled_views(record,bench,independent='independent' in record)
    workloads = {}
    for name in record['workloads']:
        guests = {system:compare(arms,system,name) for system in (LINUX,ALTER)}
        workloads[name] = guests
    return dict(runs=record['runs'],revisions=record['revisions'],
                method='Compare the median of independent boot medians on each clock. '
                       'Review individual deviations above 5% without dropping any observations. '
                       'Pair numbers span all runs of each arm in order. Host time measures '
                       'message arrival, which includes transport and scheduling jitter. '
                       'AB and BA identify acquisition order. All block ratios are candidate B '
                       'over baseline A on the primary clock. The normalized ratio divides '
                       'the Alter/Linux ratio by Linux drift. Keep both raw ratios.',
                workloads=workloads,blocks={name:by_order(record,row) for name,row in workloads.items()})


if __name__=='__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('comparison',type=Path)
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument('--bench',type=Path,help='source directory for a pooled comparison')
    modes.add_argument('--single',action='store_true',help='read a single paired macro result')
    parser.add_argument('--output',type=Path,required=True)
    args = parser.parse_args()
    record = json.loads(args.comparison.read_bytes())
    result = single(record) if args.single else check(record,args.bench)
    output = json.dumps(result,allow_nan=False,indent=2)+'\n'
    with args.output.open('x') as f:
        f.write(output)
    for key,row in result['workloads'].items():
        if args.single:
            for system,values in row['systems'].items():
                print(key,system,*(f"{v['boots']['median']/1e6:.3f} ms"
                                   for v in values['clocks'].values()),
                      'review',len(values['review']))
            continue
        for system,values in row.items():
            print(key,system,*(f'{100*(ratio-1):+.2f}%' for ratio in values['time_ratio'].values()),
                  'review',sum(len(values[arm]['review']) for arm in ('before','after')))
