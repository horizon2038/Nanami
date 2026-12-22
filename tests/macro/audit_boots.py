"""Audit stored boot coverage and replay validation without editing any run."""
import argparse
import base64
from collections import Counter
import io
import json
import os
from pathlib import Path

from analyze import compatible, summary
from machine import scope_packet
from paired import coverage, SYSTEMS
from result_time import history, SUFFIX
from run import validate


def raw_matches(boot,sample):
    """Check decoded results against the unmodified END and FILE fields."""
    start,end = sample['start_ns'],sample['end_ns']
    hz = boot['tsc_hz']
    if boot['accel']=='kvm':
        if not hz or hz<=0:
            return False
        elapsed = round((sample['end_ticks']-sample['start_ticks'])*1e9/hz)
    else:
        if hz is not None or boot['accel']!='tcg':
            return False
        elapsed = end-start
    status = sample['wait_status']
    code = os.waitstatus_to_exitcode(status) if status>=0 else None
    if (sample['exit_code']!=code or sample['elapsed_ns']!=elapsed or
            sample['monotonic_ns']!=end-start or sample['host_elapsed_ns']<=0):
        return False
    for name in ('stdout','stderr'):
        stream = sample[name]
        received = len(base64.b64decode(stream['base64'],validate=True))
        if (received>min(4096,stream['size']) or
                stream['truncated']!=(received!=stream['size'])):
            return False
    return True


def replay(doc):
    result = coverage(doc)
    profile = doc['metadata'].get('profile',{})
    for boot,item in zip(doc['boots'],result['boots'],strict=True):
        # validate writes sample errors and trials. Keep the archived lists
        # separate so a stale success flag cannot validate itself.
        copy = dict(boot,samples=[dict(s) for s in boot['samples']])
        item['raw_mismatches'] = [s['index'] for s in copy['samples']
                                  if item['complete'] and not raw_matches(boot,s)]
        item['scopes'] = 0
        for sample in copy['samples']:
            saved = sample.get('scope')
            if not saved:
                continue
            packet = base64.b64decode(saved['packet'],validate=True)
            raw = io.BytesIO(b'SCOPE 8272\n'+packet)
            parsed = scope_packet(raw,boot['tsc_hz'],(sample['start_ticks'],sample['end_ticks']))
            # Initial protocol v2 checked the clock in the wire packet but
            # omitted the decoded field from the JSON view.
            legacy = '86118fd3ea2e67d99dde6a67aba72a89d16c9f2ba038694888beb0597e22f684'
            if ('clock' not in saved and doc['metadata']['scripts']['machine.py']==legacy
                    and parsed['clock']==2):
                saved = dict(saved,clock=parsed['clock'])
            if raw.read() or saved!=parsed:
                raise ValueError('inconsistent scope packet')
            sample['scope'] = parsed
            item['scopes'] += 1
        validate(copy,doc['events'],profile.get('feature')=='syscall-scope',profile.get('scope_tsc_hz'))
        item['validation_matches'] = (
            not item['raw_mismatches'] and copy['trials']==boot.get('trials') and
            all(a['errors']==b.get('errors') for a,b in zip(copy['samples'],boot['samples'],strict=True)))
        if not item['validation_matches']:
            result['valid'] = False
    return result


def related(old,new):
    """Identify comparable reruns. Do not join measurements across runs."""
    a,b = old['metadata'],new['metadata']
    if (any(a[k]!=b[k] for k in ('commit','phase','plan_sha256'))
            or not compatible(old,new) or old['environment']!=new['environment']
            or a.get('firmware')!=b.get('firmware')):
        return None
    def observer(meta):
        return {k:v for k,v in meta.get('profile',{}).items() if k!='server_sha256'}
    if observer(a)!=observer(b):
        return None
    loaded = [m.get('alter_build',{}).get('loaded_sha256') for m in (a,b)]
    return dict(run_id=b['run_id'],same_binaries=a['binaries']==b['binaries'],
                same_alter_load=loaded[0]==loaded[1] if all(loaded) else None)


def inventory(runs):
    """Count guest boots and eligible measurements without pooling timings."""
    groups = {}
    for run in runs:
        key = run['accel'],run['vcpus']
        group = groups.setdefault(key,dict(accel=key[0],vcpus=key[1],status={},guests={
            os:dict(planned=0,recorded=0,ready=0,complete=0,absent=0) for os in SYSTEMS},
            workloads={}))
        status = group['status']
        status[run['status']] = status.get(run['status'],0)+1
        for system,counts in group['guests'].items():
            counts['planned'] += run['expected_pairs']
            counts['absent'] += sum(name==system for _,name in run['missing'])
            for boot in run['boots']:
                if boot['system']==system:
                    counts['recorded'] += 1
                    counts['ready'] += int(boot['ready'])
                    counts['complete'] += int(boot['complete'] and boot['validation_matches'])
        for name,iterations in run['timed_iterations'].items():
            item = group['workloads'].setdefault(name,dict(plans=0,eligible_runs=[],
                boot_pairs=0,timed_per_system=0))
            item['plans'] += 1
            if name in run['eligible_workloads']:
                item['eligible_runs'].append(run['run_id'])
                item['boot_pairs'] += run['expected_pairs']
                item['timed_per_system'] += iterations*run['expected_pairs']
    return [groups[key] for key in sorted(groups)]


def audit(paths):
    separate,active,runs,errors = [],[],[],[]
    checkpoints = []
    failed = []
    for path in paths:
        try:
            doc = json.loads(path.read_bytes())
            m = doc['metadata']
            ident = m['run_id']
            if path.name!=ident+SUFFIX:
                raise ValueError('ID does not match path')
            if doc['schema_version'] in ('desktop-live-1','desktop-live-2','desktop-exits-1'):
                separate.append(ident)
                continue
            if doc['status']=='running':
                # A process killed between boots can leave this status forever.
                # Report the actual checkpoint, including a saved but as yet
                # unvalidated guest, without declaring an in-flight run failed.
                progress = coverage(doc)
                checkpoints.append(dict(run_id=ident,**progress))
                active.append(ident)
                continue
            if doc['schema_version']!=1 or not m.get('finish'):
                raise ValueError('unrecognized schema or missing finish time')
            env = doc['environment']
            if env['vcpus']!=len(env['cpus']) or len(set(env['cpus']))!=env['vcpus']:
                raise ValueError('vCPU count differs from unique CPU pins')
            row = dict(run_id=ident,accel=env['accel'],vcpus=env['vcpus'],
                       timed_iterations={k:v['iterations'] for k,v in doc['workloads'].items()},
                       phase=m['phase'],status=doc['status'],commit=m['commit'],
                       error=doc.get('error'),**replay(doc))
            if row['valid'] and doc['status']=='completed':
                for previous,entry in failed:
                    match = related(previous,doc)
                    if match:
                        entry['later_runs'].append(match)
            if not row['paired'] or doc['status']=='failed':
                row['later_runs'] = []
                failed.append((doc,row))
            row['eligible_workloads'] = ([k for k,v in summary(doc).items() if v['eligible']]
                if row['valid'] and doc['status']=='completed' and m['phase'] in ('baseline','candidate','post-merge')
                else [])
            runs.append(row)
        except (OSError,EOFError,KeyError,ValueError,TypeError,IndexError) as exc:
            errors.append(dict(file=path.name,error=repr(exc)))
    return dict(method='Chronological snapshot. Paired requires every boot, verified affinity, READY, '
                'all indexed events and requested trials including warmups. Rebuild the plan SHA-256 '
                'and check the command, phase and output oracle for every event. Valid also requires '
                'error-free trials and replay of output, exit, clock, unsupported calls and scope validation. '
                'Older completed boots can lack a separate DONE timestamp. Later runs are independent '
                'with matching revision, plan, observer and environment. Inventory counts finished '
                'records by accelerator and vCPU count. Absent means no boot record. Complete '
                'includes boots with failed workloads. Eligible runs require full replay and '
                'a completed performance plan. Timed counts exclude warm-ups. Compare individual '
                'run IDs for revision, inputs and conditions. No timings are pooled.',
                inventory=inventory(runs),
                counts=dict(status=dict(Counter(r['status'] for r in runs)),
                    paired=sum(r['paired'] for r in runs),valid=sum(r['valid'] for r in runs),
                    plan_mismatches=sum(not r['plan_matches'] for r in runs),
                    completed_invalid=sum(r['status']=='completed' and not r['valid'] for r in runs),
                    validation_mismatches=sum(not b['validation_matches'] for r in runs for b in r['boots'])),
                runs=runs,desktop=separate,running=active,checkpoints=checkpoints,errors=errors)


if __name__=='__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--bench',required=True,type=Path)
    parser.add_argument('--output',required=True,type=Path)
    parser.add_argument('--require-finished',action='store_true',
                        help='fail on unfinished checkpoints when no measurements should be running')
    opts = parser.parse_args()
    result = audit(reversed(history(opts.bench)))
    raw = json.dumps(result,allow_nan=False,indent=1)
    if json.loads(raw)!=result:
        raise ValueError('invalid audit')
    with opts.output.open('x') as f:
        f.write(raw+'\n')
    print(result['counts'],'errors',len(result['errors']),'running',result['running'])
    for group in result['inventory']:
        print(group['accel'],group['vcpus'],'vCPUs',group['guests'],
              'workloads with eligible runs',sum(bool(w['eligible_runs']) for w in group['workloads'].values()))
    for r in result['checkpoints']:
        print(r['run_id'],'saved',[(b['pair'],b['system'],b['status'],b['samples'],b['trials'])
                                    for b in r['boots']],'awaiting',r['missing'])
    for r in result['runs']:
        if not r['paired']:
            print(r['run_id'],r['error'],r['missing'],r['later_runs'])
    if (result['errors'] or result['counts']['completed_invalid'] or result['counts']['validation_mismatches']
            or result['counts']['plan_mismatches']
            or (opts.require_finished and result['running'])):
        raise SystemExit(2)
