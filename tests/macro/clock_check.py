"""Check sensitivity to host message timing for an order-balanced comparison."""
import argparse
import json
from pathlib import Path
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


def check(record,bench):
    # Only inspect the retained workloads below. The render path continues
    # to require complete runs before plotting the entire original plan.
    arms = pooled_views(record,bench,independent='independent' in record)
    return dict(runs=record['runs'],revisions=record['revisions'],
                method='Compare the median of independent boot medians on each clock. '
                       'Review individual deviations above 5% without dropping any observations. '
                       'Pair numbers span all runs of each arm in order. Host time measures '
                       'message arrival, which includes transport and scheduling jitter.',
                workloads={k:{system:compare(arms,system,k) for system in (LINUX,ALTER)}
                           for k in record['workloads']})


if __name__=='__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('comparison',type=Path)
    parser.add_argument('--bench',type=Path,required=True)
    parser.add_argument('--output',type=Path,required=True)
    args = parser.parse_args()
    record = json.loads(args.comparison.read_bytes())
    result = check(record,args.bench)
    output = json.dumps(result,allow_nan=False,indent=2)+'\n'
    with args.output.open('x') as f:
        f.write(output)
    for key,row in result['workloads'].items():
        for system,values in row.items():
            print(key,system,*(f'{100*(ratio-1):+.2f}%' for ratio in values['time_ratio'].values()),
                  'review',sum(len(values[arm]['review']) for arm in ('before','after')))
