"""Rank intervals between syscall faults by the preceding syscall number."""
import argparse
import json
from pathlib import Path
import re
from statistics import median

from profiles import intervals


def seek_stats(sample):
    rows = [line for line in sample['profile'] if re.match(r'\[\s*alter\.scope-seeks\]',line)]
    if not rows:
        return None
    fields = ('epoch','seen','eligible','attempted','accepted','release','restored','local','tracked')
    items = rows[0].split(']',1)[1].split()
    if len(rows)!=1 or [f.partition('=')[0] for f in items]!=list(fields):
        raise ValueError('invalid seek observation')
    values = [int(f.split('=')[1]) for f in items]
    epoch,seen,eligible,attempted,accepted,release,restored,local,tracked = values
    if (min(values)<0 or epoch!=sample['scope']['epoch'] or not seen>=eligible>=attempted>=accepted
            or release<restored or local>tracked or local>seen):
        raise ValueError('inconsistent seek decisions')
    return dict(zip(fields,values,strict=True))


def command(row):
    pairs = row['attribution']['gaps']['syscall_pairs']
    if pairs is None:
        raise ValueError('missing call pairs')
    result = {}
    for number in row['syscall'].keys() | pairs.keys():
        dispatch = row['syscall'].get(number,{})
        values = dict(dispatches=dispatch.get('calls',0),dispatch_ns=dispatch.get('elapsed_ns',0))
        for kind in ('same','other'):
            item = pairs.get(number,{}).get(kind+'-syscall',{})
            values[kind+'_calls'] = item.get('calls',0)
            values[kind+'_ns'] = item.get('elapsed_ns',0)
        result[number] = values
    return result


def aggregate(groups):
    # A syscall absent in an entire command contributes zero to that command.
    numbers = sorted({n for commands in groups.values() for c in commands for n in c},key=int)
    stats = {}
    for number in numbers:
        fields = next(c[number] for commands in groups.values() for c in commands if number in c)
        stats[number] = {field:median(median(c.get(number,{}).get(field,0) for c in commands)
                                      for commands in groups.values()) for field in fields}
    return stats


def summarize(doc):
    if doc['status']!='completed':
        raise ValueError('requires a complete diagnostic run')
    profiles = {b['pair']:b['samples'] for b in doc['boots'] if b['system']=='Alter/Linux'}
    groups,decisions = {},{}
    for row in intervals(doc):
        if row['system']!='Alter/Linux':
            continue
        name,pair = row['workload'],row['pair']
        groups.setdefault(name,{}).setdefault(pair,[]).append(command(row))
        stats = seek_stats(profiles[pair][row['index']])
        if stats is not None:
            decisions.setdefault(name,[]).append(dict(pair=pair,index=row['index'],**stats))
    for name,case in doc['workloads'].items():
        g = groups.get(name,{})
        if (len(g)!=case['boots'] or any(len(rows)!=case['iterations'] for rows in g.values())
                or (decisions and len(decisions.get(name,[]))!=case['boots']*case['iterations'])):
            raise ValueError('missing timed commands or placement reports')
    return dict(run=doc['metadata']['run_id'],commit=doc['metadata']['commit'],seek_decisions=decisions,
                workloads={name:aggregate(group) for name,group in groups.items()},
                method='Medians of boot medians on Alter/Linux, all timed commands. Dispatch and '
                       'subsequent receive intervals are separate. Same and other compare nonzero '
                       'identifiers when both endpoints are syscall faults. Gaps include guest '
                       'execution and scheduling. Missing numbers count as zero. 512 covers overflow.')


if __name__=='__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('profile',type=Path)
    p.add_argument('--output',type=Path,required=True)
    args = p.parse_args()
    result = summarize(json.loads(args.profile.read_bytes()))
    encoded = json.dumps(result,indent=2,allow_nan=False)
    if json.loads(encoded)!=result:
        raise ValueError('invalid syscall gap summary')
    with args.output.open('x') as f:
        f.write(encoded+'\n')
    for name,stats in result['workloads'].items():
        print(name,'number, same-caller ms, other-caller ms, dispatch ms')
        for number in sorted(stats,key=lambda n:-stats[n]['same_ns'])[:8]:
            print(number,*[round(stats[number][f]/1e6,2) for f in ('same_ns','other_ns','dispatch_ns')])
