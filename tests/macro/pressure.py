"""System-wide Linux PSI counters at VM boundaries, outside the command timer."""
import argparse
from datetime import datetime
import json
from pathlib import Path
import time


def snapshot(root=Path('/proc/pressure')):
    begin = time.monotonic_ns()
    rows = {}
    for name in ('cpu','io','memory'):
        try:
            rows[name] = (root/name).read_text(encoding='ascii')
        except (OSError,UnicodeError):
            continue
    return dict(start_ns=begin,end_ns=time.monotonic_ns(),raw=rows)


def totals(rows):
    values = {}
    for name,text in rows.items():
        for row in text.splitlines():
            fields = row.split()
            if not fields or fields[0] not in ('some','full'):
                continue
            key = name+'_'+fields[0]
            matches = [x[6:] for x in fields[1:] if x.startswith('total=')]
            if len(matches)!=1 or not matches[0].isdecimal() or key in values:
                raise ValueError('invalid PSI total')
            values[key] = int(matches[0])
    return values


def changes(first,last,duration_ns):
    if duration_ns<=0:
        return None
    try:
        a,b = totals(first),totals(last)
    except ValueError:
        return None
    us = {k:b[k]-v for k,v in a.items() if k in b and b[k]>=v}
    if not us:
        return None
    return dict(window_ns=duration_ns,stall_us=us,
                fractions={k:n*1000/duration_ns for k,n in us.items()})


def interval(first,last):
    if not first['start_ns']<=first['end_ns']<last['start_ns']<=last['end_ns']:
        return None
    duration = (last['start_ns']+last['end_ns']-first['start_ns']-first['end_ns'])//2
    return changes(first['raw'],last['raw'],duration)


def boot_pressure(boot):
    if 'host_pressure' in boot:
        p = boot['host_pressure']
        return interval(p['before'],p['after'])
    if all(k in boot for k in ('start','end','pressure_before','pressure_after')):
        # Live desktop trials recorded wall timestamps around each whole session.
        dt = datetime.fromisoformat(boot['end'])-datetime.fromisoformat(boot['start'])
        return changes(boot['pressure_before'],boot['pressure_after'],round(dt.total_seconds()*1e9))
    return None


def summarize(doc):
    rows = []
    for index,b in enumerate(doc['boots']):
        rows.append(dict(index=index,system=b.get('system'),arm=b.get('arm'),status=b['status'],
                         source='monotonic' if 'host_pressure' in b else (
                             'wall' if 'pressure_before' in b else None),
                         pressure=boot_pressure(b)))
    return dict(run=doc['metadata']['run_id'],status=doc['status'],boots=rows,
                method='System-wide Linux PSI total deltas in microseconds divided by the '
                       'whole session duration after unit conversion. Includes boot and setup. '
                       'Overlapping stalls cannot be added or attributed to a guest command. '
                       'Unavailable counters are omitted. No samples are filtered.')


if __name__=='__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('record',type=Path)
    p.add_argument('--output',type=Path,required=True)
    args = p.parse_args()
    data = summarize(json.loads(args.record.read_bytes()))
    encoded = json.dumps(data,indent=2,allow_nan=False)
    if json.loads(encoded)!=data:
        raise ValueError('invalid pressure summary')
    with args.output.open('x') as f:
        f.write(encoded+'\n')
    for row in data['boots']:
        pressure = row['pressure']
        print(row['index'],row['system'] or row['arm'],row['status'],
              {k:format(v,'.2%') for k,v in pressure['fractions'].items()} if pressure else 'unavailable')
