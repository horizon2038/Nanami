"""Show the first guest command separately from the usual timed samples."""
import argparse
import json
from pathlib import Path

from analyze import ALTER, LINUX, distribution
from plots import pooled_views


def first_commands(view):
    if len(view['workloads']) != 1:
        raise ValueError('run exactly one workload per boot')
    name, case = next(iter(view['workloads'].items()))
    event = view['events'][0]
    if (case['warmups'] != 1 or case['prepare'] or event['phase'] != 'timed'
            or event['workload'] != name or not event['warmup']
            or event['argv'] != case['command']):
        raise ValueError('expected a single warmup without setup')
    first = {LINUX: [], ALTER: []}
    for boot in view['boots']:
        trial = boot['trials'][0]
        if (not trial['valid'] or not trial['warmup'] or trial['index'] != 0
                or trial['workload'] != name):
            raise ValueError('invalid first command')
        first[boot['system']].append([boot['samples'][0]['elapsed_ns']])
    if any(len(blocks) != case['boots'] for blocks in first.values()):
        raise ValueError('incomplete first commands')
    result = {system: distribution(blocks) for system, blocks in first.items()}
    result['ratio'] = result[ALTER]['boots']['median'] / result[LINUX]['boots']['median']
    return result


def summarize(record, directory):
    # Rebuild the balanced aggregate from the original captures before using
    # the saved indices. The warm aggregate excludes these first commands.
    before, after = pooled_views(record, directory)
    initial = [first_commands(view) for view in (before, after)]
    name = next(iter(before['workloads']))
    return dict(workload=name, runs=record['runs'], revisions=record['revisions'],
                method='Elapsed ns, lower is better. The first command per guest includes '
                       'startup and input access. Host cache residency is uncontrolled. '
                       'Subsequent commands exclude the first invocation.',
                first=dict(before=initial[0], after=initial[1]),
                subsequent=record['workloads'][name])


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('pool', type=Path)
    parser.add_argument('--bench', type=Path, default=Path('bench'))
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    result = summarize(json.loads(args.pool.read_bytes()), args.bench)
    payload = json.dumps(result, allow_nan=False, indent=2)
    with args.output.open('x') as stream:
        print(payload, file=stream)
