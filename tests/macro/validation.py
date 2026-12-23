"""Validate captured command results during recording and offline analysis."""
import base64
import io
import os

import network
import utd
from paired import coverage


def validate(boot_record,events,scoped=False,scope_tsc_hz=None,*,require_utd=False):
    epoch = 0
    rows = boot_record['samples']
    downloads = sum(e['workload']=='http-download' and e['phase']=='timed' for e in events)
    failed_origin = downloads and not network.complete(boot_record['http_origin'],downloads)
    for row, event in zip(rows,events):
        errors = []
        if failed_origin and event['workload']=='http-download' and event['phase']=='timed':
            errors.append('incomplete host response or request count mismatch')
        if scoped:
            packet = row.get('scope')
            expect = event['phase']=='timed' and boot_record['system']=='Alter/Linux'
            if boot_record.get('agent_protocol')!=2 or bool(packet)!=expect:
                errors.append('missing or unexpected scope')
            if packet:
                if packet['epoch']<=epoch or not packet['syscalls']:
                    errors.append('stale or empty scope')
                epoch = packet['epoch']
                if require_utd:
                    try:
                        utd.routes(row.get('profile',[]),epoch,required=True)
                    except ValueError as error:
                        errors.append(str(error))
                if packet['clock'] != (scope_tsc_hz<<8 | 3 if scope_tsc_hz else 2):
                    errors.append('unexpected scope clock')
        if row['exit_code']!=0:
            errors.append('exit')
        for stream,expected in [('stdout',event['expected_stdout']), ('stderr','')]:
            capture = row.get(stream)
            if (not capture or capture['truncated'] or
                    base64.b64decode(capture['base64'],validate=True)!=expected.encode()):
                errors.append(stream)
        if row.get('unsupported'):
            errors.append('unsupported syscall')
        if row['elapsed_ns']<=0 or row['monotonic_ns']<=0:
            errors.append('clock')
        row['errors'] = errors
    by_trial = {}
    for i,event in enumerate(events):
        key = (event['workload'],event['iteration'])
        t = by_trial.setdefault(key,dict(workload=key[0],iteration=key[1],
                                        warmup=key[1]<0,errors=[],events=[]))
        t['events'].append(i)
        if i>=len(rows):
            t['errors'].append(f'missing event {i}')
            continue
        t['errors'] += [f"{event['phase']} {reason}" for reason in rows[i]['errors']]
        if event['phase']=='timed':
            t.update(index=i,elapsed_ns=rows[i]['elapsed_ns'])
    for trial in by_trial.values():
        trial['valid'] = not trial['errors'] and boot_record['status']=='completed'
    boot_record['trials'] = list(by_trial.values())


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
            from machine import scope_packet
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
        validate(copy,doc['events'],profile.get('feature')=='syscall-scope',profile.get('scope_tsc_hz'),
                 require_utd=profile.get('env',{}).get('NANAMI_SCOPE_UTD')=='1')
        item['validation_matches'] = (
            not item['raw_mismatches'] and copy['trials']==boot.get('trials') and
            all(a['errors']==b.get('errors') for a,b in zip(copy['samples'],boot['samples'],strict=True)))
        if not item['validation_matches']:
            result['valid'] = False
    return result
