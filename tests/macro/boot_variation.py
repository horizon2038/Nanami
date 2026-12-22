"""Compare host-observed guest startup and command times within each build."""
import argparse
import json
from pathlib import Path
import re
from statistics import correlation

from analyze import ALTER, LINUX
from plots import pooled_views


def readiness(boots,medians):
    """Describe boot variation without normalizing or filtering the timed commands."""
    if not any('boot_monotonic_ns' in b or 'ready_monotonic_ns' in b for b in boots):
        return None
    durations = []
    for boot in boots:
        start,ready = boot.get('boot_monotonic_ns'),boot.get('ready_monotonic_ns')
        if type(start) is not int or type(ready) is not int or not 0<=start<ready:
            raise ValueError('invalid or missing guest readiness interval')
        durations.append(ready-start)
    if len(medians)!=len(boots):
        raise ValueError('unmatched boot medians')
    varied = len(durations)>=4 and len(set(durations))>1 and len(set(medians))>1
    return dict(boot_to_ready_ns=durations,
                pearson_r=correlation(durations,medians) if varied else None,
                method='Host time from QMP resume request to READY receipt versus the corresponding '
                       'command median within this build and OS. Includes startup and host delays. '
                       'Descriptive only. No exclusion or adjustment. Require at least four boots and variation on both axes.')


def summarize(boots_by_arm, record):
    out = {}
    for system in (ALTER,LINUX):
        out[system] = {}
        for arm,docs in zip(('before','after'),boots_by_arm,strict=True):
            boots = [boot for doc in docs for boot in doc['boots'] if boot['system']==system]
            rows = out[system][arm] = {}
            for job,data in record['workloads'].items():
                medians = data[system][arm]['elapsed_ns']['per_boot']
                row = readiness(boots,medians)
                if row is None:
                    raise ValueError('missing readiness observations')
                rows[job] = dict(command_median_ns=medians,**row)
    return dict(runs=record['runs'],revisions=record['revisions'],systems=out)


def figures(result,directory):
    """Plot each boot separately, including the slow observations."""
    directory.mkdir(exist_ok=False,parents=True)
    for system,slug in [(ALTER,'alter-linux'),(LINUX,'linux')]:
        for job in result['systems'][system]['before']:
            if not re.fullmatch('[A-Za-z0-9_-]+',job):
                raise ValueError('invalid figure name')
            lines = [r'% One point per boot. No error bars or fitted line.',
                     r'\begin{tikzpicture}',r'\begin{axis}[',
                     r'width=\columnwidth,height=5.6cm,xmin=0,ymin=0,',
                     r'axis lines*=left,ymajorgrids,grid style={black!15},',
                     r'tick label style={font=\scriptsize},label style={font=\scriptsize},',
                     r'legend style={at={(0.5,1.05)},anchor=south,draw=none,font=\scriptsize},',
                     r'legend columns=2,xlabel={Time to agent readiness (s, lower is better)},',
                     r'ylabel={Command time (ms, lower is better)}]']
            for arm,mark in [('before','o'),('after','+')]:
                data = result['systems'][system][arm][job]
                lines.append(r'\addplot[black,only marks,mark='+mark+'] coordinates {')
                for start,elapsed in zip(data['boot_to_ready_ns'],data['command_median_ns'],strict=True):
                    lines.append(f'({start/1e9:.7g},{elapsed/1e6:.7g})')
                lines.extend(['};',r'\addlegendentry{'+system+' '+arm+'}'])
            lines.extend([r'\end{axis}',r'\end{tikzpicture}'])
            with (directory/(slug+'-'+job+'.tex')).open('x') as f:
                f.write('\n'.join(lines)+'\n')


if __name__=='__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('pool',type=Path)
    parser.add_argument('--bench',type=Path,default=Path('bench'))
    parser.add_argument('--output',type=Path,required=True)
    parser.add_argument('--figures',type=Path)
    args = parser.parse_args()
    record = json.loads(args.pool.read_bytes())
    views = pooled_views(record,args.bench,independent='independent' in record)
    result = summarize([[view] for view in views],record)
    payload = json.dumps(result,allow_nan=False,indent=2)
    with args.output.open('x') as out:
        out.write(payload+'\n')
    if args.figures:
        figures(result,args.figures)
