"""Inspect diagnostic exits independently of the live browser timing comparison."""
import argparse
import json
from pathlib import Path
import re

from live_surf import verify_trial
from pressure import boot_pressure

TAG = re.compile(r'\[\s*exit\.(map|notify|fault|wait4|waitid|auto|pidfd|nochild)\]\s+(.+)')
OLD_REJECTION = "ValueError('no diagnostic trace from guest')"


def events(text):
    for index,line in enumerate(text.splitlines()):
        match = TAG.search(line)
        if match:
            kind,detail = match.groups()
            fields = {}
            for key,value in re.findall(r'(\w+)=([^ ]+)',detail):
                if key in fields:
                    raise ValueError('duplicate diagnostic field')
                fields[key] = int(value,0) if re.fullmatch(r'-?\d+|0x[\da-fA-F]+',value) else value
            yield dict(line=index+1,kind=kind,fields=fields)
        elif 'fatal signal=' in line:
            yield dict(line=index+1,kind='fatal',text=line)


def inspect(record):
    if record['schema_version']!='desktop-exits-1' or record['status'] not in ('partial','completed'):
        raise ValueError('requires a finished exit diagnostic')
    if len(record['boots'])!=record['workload']['boots']:
        raise ValueError('missing sessions')
    meta = record['metadata']
    boots = []
    for index,b in enumerate(record['boots']):
        if b['status'] not in ('failed','completed'):
            raise ValueError('unfinished session')
        text = b['artifacts'].get('serial.log',{}).get('text','')
        trace = list(events(text))
        present = any(e['kind']=='notify' for e in trace)
        # The original run captured all browser/peer checks successfully
        # before rejecting a space-padded serial tag. Only this exact error
        # is eligible for rechecking. Preserve the original outcome.
        old = b['status']=='failed' and b.get('error')==OLD_REJECTION and b.get('exit')==0
        passed = False
        if present and (old or b['status']=='completed'):
            verify_trial(dict(b,status='completed'),dict(image_sha256=meta['image_sha256']))
            passed = True
        if b['status']=='completed' and not passed:
            raise ValueError('missing diagnostic evidence')
        boots.append(dict(index=index,raw_status=b['status'],exit=b.get('exit'),error=b.get('error'),
                          padded_tag_rechecked=old and passed,guest_checks_passed=passed,
                          serial_sha256=b['artifacts'].get('serial.log',{}).get('sha256'),
                          pressure=boot_pressure(b),events=trace))
    return dict(run=meta['run_id'],commit=meta['commit'],boots=boots,
                method='Diagnostic only. Line order in the retained serial log. Preserve guest failures '
                       'and original statuses. No elapsed times or performance comparisons.')


if __name__=='__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('record',type=Path)
    p.add_argument('--output',type=Path,required=True)
    args = p.parse_args()
    data = inspect(json.loads(args.record.read_bytes()))
    encoded = json.dumps(data,allow_nan=False,indent=2)
    if json.loads(encoded)!=data:
        raise ValueError('invalid diagnostic output')
    with args.output.open('x') as f:
        f.write(encoded+'\n')
    for boot in data['boots']:
        print(boot['index'],boot['raw_status'],boot['guest_checks_passed'],len(boot['events']))
