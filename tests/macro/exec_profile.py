"""Decode Alpha's opt-in serial records with QMP's verified KVM clock."""
from collections import defaultdict
import re


FIELDS = {
    'exec': ('image-pages','unmap','space','plan','image','stack'),
    'exec.drop': ('refs','reset','unmap','remove','ram','deferred'),
    'reap': ('refs','invalidate','revoke','remove','tables','ram','deferred','references','arena','entry'),
}
HEADER = re.compile(r'\[(exec|exec\.drop|reap)\.profile\] (.*)')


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
        values = {}
        for key,pair in zip(('pid',*fields),pairs[:-1],strict=True):
            label,number = pair.split('=')
            if key!=label or not re.fullmatch('[0-9]+',number) or int(number)>=2**64:
                raise ValueError('corrupt Alpha record')
            values[key] = int(number)
        if not values['pid'] or (name=='exec' and not values['image-pages']):
            raise ValueError('invalid Alpha identity or size')
        ns = {k:round(values[k]*1_000_000_000/hz) for k in fields[1:]}
        records.append(dict(event=name,pid=values['pid'],size=values[fields[0]],
                            unit=fields[0],elapsed_ns=ns))
        for k,v in ns.items():
            totals[name][k] += v
    return dict(records=records,totals_ns=totals,
                method='Local counter deltas including service waits. Drop can nest in exec. '
                       'Serial output perturbs execution and reap can fall outside the command.')
