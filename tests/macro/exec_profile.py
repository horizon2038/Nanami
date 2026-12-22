"""Decode Alpha's opt-in serial records with QMP's verified KVM clock."""
from collections import defaultdict
import re


FIELDS = {
    'fork': ('pages','plan','collect','check','share','copy','rest'),
    'exec': ('image-pages','unmap','space','plan','image','stack'),
    'exec.drop': ('refs','reset','unmap','remove','ram','deferred'),
    'reap': ('refs','invalidate','revoke','remove','tables','ram','deferred','references','arena','entry'),
}
IMAGE_DETAIL = ('aliases','runs','private','alias-ticks','private-ticks')
STAGING = ('admission','stage','prepare','window-fills','window-bytes')
HEADER = re.compile(r'\[(fork|exec|exec\.drop|reap)\.profile\] (.*)')


def decode(lines,hz):
    if type(hz) is not int or hz<=0:
        raise ValueError('missing Alpha TSC rate')
    records = []
    totals = defaultdict(lambda: defaultdict(int))
    for line in lines:
        match = HEADER.search(line)
        if not match:
            if any(f'[{name}.profile]' in line for name in FIELDS):
                raise ValueError('malformed Alpha record')
            continue
        name,body = match.groups()
        fields = FIELDS[name]
        pairs = body.split()
        if not pairs or pairs[-1]!='counter-ticks=true':
            raise ValueError('truncated Alpha record')
        detail = name=='exec' and len(pairs)>len(fields)+2
        keys = fields + IMAGE_DETAIL if detail else fields
        if name=='fork':
            keys += ('aliases','devices','deferred')
        staged = detail and len(pairs)>len(keys)+2
        if staged:
            keys += STAGING
        values = {}
        for key,pair in zip(('pid',*keys),pairs[:-1],strict=True):
            label,number = pair.split('=')
            if key!=label or not re.fullmatch('[0-9]+',number) or int(number)>=2**64:
                raise ValueError('corrupt Alpha record')
            values[key] = int(number)
        if not values['pid'] or (name=='exec' and not values['image-pages']):
            raise ValueError('invalid Alpha identity or size')
        ns = {k:round(values[k]*1_000_000_000/hz) for k in fields[1:]}
        if staged:
            ns.update({k:round(values[k]*1_000_000_000/hz) for k in STAGING[:3]})
            if not values['window-fills'] <= values['window-bytes'] <= 4096*values['window-fills']:
                raise ValueError('impossible metadata window traffic')
        records.append(dict(event=name,pid=values['pid'],size=values[fields[0]],
                            unit=fields[0],elapsed_ns=ns))
        if name=='fork':
            copies = values['pages']-values['aliases']-values['devices']
            if copies<0 or values['deferred']>values['aliases']:
                raise ValueError('inconsistent fork components')
            records[-1]['fork'] = dict(copied=copies,shared=values['aliases'],
                                       devices=values['devices'],deferred=values['deferred'])
        if staged:
            records[-1]['window'] = dict(fills=values['window-fills'],bytes=values['window-bytes'])
        if detail:
            if (values['aliases']+values['private']>values['image-pages'] or
                    values['runs']>values['aliases'] or
                    bool(values['runs'])!=bool(values['aliases']) or
                    values['alias-ticks']+values['private-ticks']>values['image']):
                raise ValueError('inconsistent image components')
            records[-1]['image'] = dict(aliases=values['aliases'],ranges=values['runs'],
                private=values['private'],alias_ns=round(values['alias-ticks']*1e9/hz),
                private_ns=round(values['private-ticks']*1e9/hz))
        for k,v in ns.items():
            totals[name][k] += v
    return dict(records=records,totals_ns=totals,
                method='Local counter deltas including service waits. Drop can nest in exec. '
                       'Serial output perturbs execution and reap can fall outside the command.')


def reconcile(alpha,attribution):
    """Correlate the supervisor's synchronous RPCs with successful execs."""
    io = attribution['phases']['io']
    phases = [io[name] for name in ('exec-replace-shareable','exec-replace-private')]
    calls = sum(item['calls'] for item in phases)
    wall = sum(item['elapsed_ns'] for item in phases)
    records = [r for r in alpha['records'] if r['event']=='exec']
    if not calls or len(records)!=calls or any('window' not in r for r in records):
        raise ValueError('incomplete exec request coverage')
    # exec.drop is nested in unmap. Alias and page initialization are
    # nested in image. Reap is not part of a replacement request.
    disjoint = alpha['totals_ns']['exec']
    if sum(disjoint.values())>wall+len(disjoint)*calls:
        raise ValueError('Alpha intervals exceed enclosing request time')
    streamed = [r for r in records if r['window']['fills']]
    return dict(calls=calls,supervisor_ns=wall,service_ns=dict(disjoint),
                window=dict(images=len(streamed),fills=sum(r['window']['fills'] for r in streamed),
                            bytes=sum(r['window']['bytes'] for r in streamed),
                            stage_ns=sum(r['elapsed_ns']['stage'] for r in streamed)),
                method='Counts reconciled per timed command. Supervisor time includes serial logging '
                       'and scheduling. Service intervals can include waits. Never sum across levels.')
