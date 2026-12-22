"""Pool matched, order-balanced trials of one user-space service replacement."""
import argparse
import json
from pathlib import Path
from analyze import ALTER, LINUX, compatible, distribution, summary
from alpha_payload import LAUNCH_SYMBOLS
from result_time import order_key

BLOCK = ('flush_operations','flush_total_time_ns','wr_operations','wr_bytes',
         'wr_total_time_ns','rd_operations','rd_bytes','rd_total_time_ns')


def check_runs(arms, independent=False):
    if len(arms)!=2 or not arms[0] or len(arms[0])!=len(arms[1]):
        raise ValueError('unequal run counts')
    first = arms[0][0]
    base = first['metadata']
    profile = base['phase']=='profile'
    if independent and profile:
        raise ValueError('require complete diagnostic runs')
    omissions = {}
    ext2 = 'ext2_build' in arms[1][0]['metadata']
    alpha = 'alpha_build' in arms[1][0]['metadata']
    if alpha and (ext2 or 'alpha_build' not in base):
        raise ValueError('Alpha needs two matched payloads')
    service = 'alpha' if alpha else ('ext2-server' if ext2 else 'alter-linux')
    signatures = set()
    ids = set()
    order = []
    for index,runs in enumerate(arms):
        revision = runs[0]['metadata']['commit']
        signatures.add(revision)
        for doc in runs:
            meta = doc['metadata']
            if (meta['run_id'] in ids or meta['commit']!=revision or
                    not (doc['status']=='completed' or independent and doc['status']=='partial')):
                raise ValueError('duplicate, mixed or incomplete arm')
            ids.add(meta['run_id'])
            if profile:
                if (meta['phase']!='profile' or meta['profile']!=base['profile']
                        or 'server_sha256' in meta['profile']):
                    raise ValueError('expected a matching device-only diagnostic')
            elif meta['phase']!=('baseline','candidate')[index]:
                raise ValueError('expected a baseline followed by a candidate comparison')
            if not compatible(first,doc) or first['environment']!=doc['environment']:
                raise ValueError('environment, applications or plans differ')
            def fixed(m):
                return (m.get('base_commit',m['commit']),
                        [m[k] for k in ('firmware','runner_dependencies','build')],
                        m.get('alter_build',{}).get('receiver_sha256'),
                        {k:v for k,v in m['binaries'].items() if k!=service},
                        [m['scripts'][k] for k in ('machine.py','measure.c','run.py','images.py')],
                        m['scripts'].get('validation.py'))
            if fixed(base)!=fixed(meta):
                raise ValueError('unmatched guest or measurement code')
            if alpha:
                build = meta.get('alpha_build',{})
                if ('ext2_build' in meta or 'alter_build' in meta or base['base_commit']!=base['commit']
                        or build.get('commit')!=revision or build.get('sha256')!=meta['binaries'][service]
                        or build.get('base_sha256')!=base['alpha_build']['full_sha256']
                        or not build.get('loaded_sha256') or set(build.get('launch_symbols',{}))!=LAUNCH_SYMBOLS
                        or build!=runs[0]['metadata']['alpha_build']):
                    raise ValueError('unmatched Alpha payload')
            elif ext2 and index==0:
                if 'ext2_build' in meta or meta['binaries'][service]!=base['binaries'][service]:
                    raise ValueError('expected an unchanged filesystem control')
            else:
                build = meta['ext2_build' if ext2 else 'alter_build']
                if build['commit']!=revision or build['sha256']!=meta['binaries'][service]:
                    raise ValueError('service does not match selected build')
                if ext2 and build['base_sha256']!=base['binaries'][service]:
                    raise ValueError('unmatched original filesystem service')
            if not all(b['status']=='completed' and b['affinity_verified'] for b in doc['boots']):
                raise ValueError('incomplete boot')
            for name,case in summary(doc).items():
                if all(case[os]['complete'] for os in (LINUX,ALTER)) and (
                        profile or case['eligible'] or 'exclusion' in case):
                    continue
                if not independent or case['fallback_review']['unattributed_unsupported']:
                    raise ValueError('incomplete or unsupported workload')
                # Drop the entire workload in both arms for any bad boot or
                # warm-up. Preserve the package-wide fallback check in summary.
                omissions.setdefault(name,{})[meta['run_id']] = dict(
                    fallback_review=case['fallback_review'],
                    invalid={os:case[os]['invalid'] for os in (LINUX,ALTER)})
    if len(signatures)!=2:
        raise ValueError('expected two different revisions')
    previous = ''
    for a,b in zip(*arms,strict=True):
        x,y = (order_key(doc['metadata']['run_id']) for doc in (a,b))
        if x==y or min(x,y)<=previous:
            raise ValueError('pairs must be consecutive and supplied in acquisition order')
        order.append(x<y)
        previous = max(x,y)
    if sum(order)*2!=len(order):
        raise ValueError('expected equal numbers of baseline-first and candidate-first pairs')
    return profile,order,omissions


def measurements(docs,system,key,profile):
    groups = []
    for doc in docs:
        for b in doc['boots']:
            if b['system']==system:
                groups.append([b['samples'][t['index']] for t in b['trials']
                               if t['workload']==key and not t['warmup']])
    output = {k:distribution([[s[k] for s in g] for g in groups])
              for k in ('elapsed_ns','host_elapsed_ns')}
    if profile:
        for k in BLOCK:
            output[k] = distribution([[s['disk'][k] for s in g] for g in groups])
    return output


def pool(before,after,independent=False):
    arms = before,after
    profile,order,omissions = check_runs(arms,independent)
    provenance = {}
    if all('alter_build' in doc['metadata'] for arm in arms for doc in arm):
        linked = [[doc['metadata']['alter_build']['sha256'] for doc in arm] for arm in arms]
        if any(len(set(group))>1 for group in linked):
            # Keep the complete revision-level distribution. Distinct ELF hashes
            # require showing the separate build results before drawing conclusions.
            provenance['alter_rebuilds'] = dict(
                sha256=linked,
                loaded_sha256=[[doc['metadata']['alter_build'].get('loaded_sha256')
                                for doc in arm] for arm in arms],
                method='Same revision rebuilt. Entries match runs by arm and position. '
                       'Check individual builds for replication. Missing load hashes are unknown.')
    rows = {}
    excluded = {key:v['exclusion'] for key,v in summary(before[0]).items() if 'exclusion' in v}
    if independent:
        excluded.update({name:'Failed validation in one or more runs. Omitted from both arms.'
                         for name in omissions})
        provenance['independent'] = dict(
            invalid=omissions,run_status={d['metadata']['run_id']:d['status']
                                          for arm in arms for d in arm})
        if set(excluded)==set(before[0]['workloads']):
            raise ValueError('no complete independent workloads')
    for key in before[0]['workloads']:
        if key in excluded:
            continue
        row = rows[key] = {}
        for system in (LINUX,ALTER):
            a,b = [measurements(runs,system,key,profile) for runs in arms]
            item = row[system] = dict(before=a,after=b)
            if not profile:
                ratio = b['elapsed_ns']['boots']['median']/a['elapsed_ns']['boots']['median']
                item.update(time_ratio=ratio,time_delta_pct=100*(ratio-1))
        if not profile:
            row.update(review_regression=row[ALTER]['time_ratio']>1.10,
                       review_control_drift=abs(row[LINUX]['time_ratio']-1)>.10)
    return dict(runs=[[d['metadata']['run_id'] for d in arm] for arm in arms],
                revisions=[arm[0]['metadata']['commit'] for arm in arms],
                baseline_first=order,diagnostic=profile,
                method='Median of per-boot medians, equal boot weights. Independent boot median intervals require at least six boots. QMP counters may overlap and include concurrent device activity. Never subtract these times from guest elapsed time.',
                workloads=rows,excluded=excluded,**provenance)


if __name__=='__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--before',nargs='+',type=Path,required=True)
    parser.add_argument('--after',nargs='+',type=Path,required=True)
    parser.add_argument('--output',type=Path,required=True)
    parser.add_argument('--independent',action='store_true',
                        help='report valid workloads across completed boots, excluding all runs of any failed case')
    args = parser.parse_args()
    result = pool(*[[json.loads(p.read_bytes()) for p in files] for files in (args.before,args.after)],
                  independent=args.independent)
    payload = json.dumps(result,allow_nan=False,indent=2)+'\n'
    if json.loads(payload)!=result:
        raise ValueError('invalid pooled result')
    with args.output.open('x') as f:
        f.write(payload)
    for key,reason in result['excluded'].items():
        print(f"{key:20s} excluded. {reason}")
    for key,row in result['workloads'].items():
        def metrics(arm):
            item = row[ALTER][arm]
            ms = item['elapsed_ns']['boots']['median']/1e6
            text = f'{ms:8.2f} ms'
            if result['diagnostic']:
                text += f" ({item['flush_total_time_ns']['boots']['median']/1e6:7.2f} ms flush)"
            return text
        print(f"{key:20s} {metrics('before')} -> {metrics('after')}")
