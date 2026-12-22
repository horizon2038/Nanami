"""Check live desktop crossover runs and preserve whole-session host observations."""
import argparse
import json
from pathlib import Path
import sys

from alpha_payload import loaded_elf
from analyze import describe
from pressure import boot_pressure
from reference import check

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/'native-performance'))
from desktop_latency import _browser_capture,fastfetch

PEERS = ('utd-syscalls','debian-performance','utd-fault-peer','copyout-peers',
         'fork-cow-write','deferred-protection','sysv-shm-constructor','memfd-page-spans',
         'shared-ram-inherit')


def verify_trial(boot,payload):
    if boot['status']!='completed' or boot['exit']!=0:
        raise ValueError('incomplete live navigation')
    data = {k:v['text'] for k,v in boot['artifacts'].items()}
    key,times = _browser_capture(data['browser'])
    if (key!='google-home-to-images-en' or {k:v[0] for k,v in times.items()}!=boot['elapsed_ns']
            or data['suite'].splitlines()[-2:]!=['fastfetch 0','browser 0']
            or data['peer-suite'].splitlines()!=['started',*(k+' 0' for k in PEERS),'finished']):
        raise ValueError('unexpected browser or guest output')
    fastfetch(data['ff.log'])
    mode = json.loads(data['mode.json'])
    if (json.loads(data['pin.json'])!={str(i):8+2*i for i in range(4)}
            or mode['accel'].get('enabled') is not True or mode['cache']['no-flush'] or not mode['cache']['writeback']
            or json.loads(data['manifest.json'])['image_sha256']!=payload['image_sha256']):
        raise ValueError('unexpected VM settings or image')


def signatures(meta,dirs):
    result = {}
    for arm,directory in zip('ab',dirs,strict=True):
        payload = meta['paired_payloads'][arm]
        check(directory/'esp',payload['esp'])
        result[arm] = {}
        for name in ('kernel.elf','alpha','ext2_server','posix_server','negoto','alter','alter-linux'):
            path = directory/name
            check(path,payload['files'][name])
            result[arm][name] = loaded_elf(path.read_bytes())
    if result['a']['kernel.elf']!=result['b']['kernel.elf']:
        raise ValueError('kernel load image differs')
    return result


def summarize(records,dirs,*,outcomes_only=False):
    if not records:
        raise ValueError('missing records')
    base = records[0]
    meta = base['metadata']
    ids,boots,seen = [],[],set()
    loaded = signatures(meta,dirs)
    for doc in records:
        current = doc['metadata']
        ident = current['run_id']
        order = current['order']
        allowed = ('completed','partial') if outcomes_only else ('completed',)
        if (ident in ids or doc['status'] not in allowed or doc['schema_version']!='desktop-live-2'
                or order not in ('abba','baab') or doc['environment']!=base['environment']
                or doc['workload']!=base['workload'] or any(current[k]!=meta[k] for k in
                    ('control','commit','production_main','builds','fixture'))):
            raise ValueError('incomplete or incompatible crossover')
        ids.append(ident)
        failed = 0
        for index,(arm,trial) in enumerate(zip(order,doc['boots'],strict=True)):
            payload = current['paired_payloads'][arm]
            if (arm!=trial['arm'] or trial['folder'] in seen
                    or any(payload[k]!=meta['paired_payloads'][arm][k] for k in ('files','esp'))):
                raise ValueError('out of order, repeated or changed guest')
            seen.add(trial['folder'])
            if outcomes_only:
                if trial['status'] not in ('completed','failed'):
                    raise ValueError('expected a terminal trial status')
                if trial['status']=='completed':
                    verify_trial(trial,payload)
                else:
                    failed += 1
                boots.append(dict(run=ident,index=index,arm=arm,status=trial['status'],
                                  exit=trial.get('exit'),error=trial.get('error'),
                                  pressure=boot_pressure(trial)))
                continue
            verify_trial(trial,payload)
            boots.append(dict(run=ident,index=index,arm=arm,elapsed_ns=trial['elapsed_ns'],
                              pressure=boot_pressure(trial)))
        if outcomes_only and (doc['status']=='partial')!=bool(failed):
            raise ValueError('inconsistent completion status')
    if outcomes_only:
        counts = {arm:{status:sum(b['arm']==arm and b['status']==status for b in boots)
                       for status in ('completed','failed')} for arm in 'ab'}
        return dict(runs=ids,boots=boots,loaded_sha256=loaded,counts=counts,
                    revisions=dict(a=meta['control'],b=meta['commit']),environment=base['environment'],
                    method='Include every attempted session. Check guest outputs for completed '
                           'sessions. Do not compute time ratios from incomplete crossovers.')
    stats = {}
    for stage in boots[0]['elapsed_ns']:
        group = {arm:describe([b['elapsed_ns'][stage] for b in boots if b['arm']==arm]) for arm in 'ab'}
        stats[stage] = dict(**group,ratio=group['b']['median']/group['a']['median'])
    return dict(runs=ids,boots=boots,loaded_sha256=loaded,summary=stats,
                revisions=dict(a=meta['control'],b=meta['commit']),environment=base['environment'],
                method='Alter/Linux only. One fresh session per boot, all included. Lower is better. '
                       'Time in ns from browser launch except navigation from click. Ratio B / A. '
                       'Live content and network delays can change. PSI covers the whole VM session.')


if __name__=='__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('records',nargs='+',type=Path)
    p.add_argument('--payloads',nargs=2,required=True,type=Path)
    p.add_argument('--outcomes-only',action='store_true',help='count failed sessions without comparing times')
    p.add_argument('--output',type=Path,required=True)
    args = p.parse_args()
    data = summarize([json.loads(f.read_bytes()) for f in args.records],args.payloads,
                     outcomes_only=args.outcomes_only)
    result = json.dumps(data,indent=2,allow_nan=False)
    if json.loads(result)!=data:
        raise ValueError('invalid live comparison')
    with args.output.open('x') as f:
        f.write(result+'\n')
    if args.outcomes_only:
        print(data['counts'])
    for key,values in data.get('summary',{}).items():
        print(key,*[round(values[arm]['median']/1e9,3) for arm in 'ab'])
