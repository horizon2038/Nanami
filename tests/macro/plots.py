"""PGFPlots fragments. Include pgfplots and the patterns TikZ library."""
import argparse
import json
import math
from pathlib import Path
from statistics import median
from analyze import LINUX, ALTER, compatible, summary
from profiles import intervals


def bar_chart(path, names, series, label, errors=True):
    if not names:
        return
    styles = ('fill=white','fill=black!55','pattern=north east lines')
    ticks = ','.join(str(i) for i in range(len(names)))
    labels = ','.join('{'+name.replace('_',r'\_')+'}' for name in names)
    lines = [r'% Bars show boot medians. Whiskers span the minimum to maximum boot median.'
             if errors else r'% Descriptive aggregates. No error bars.',
             r'\begin{tikzpicture}',r'\begin{axis}[',
             r'width=\columnwidth,height=5.1cm,ybar=0.6pt,bar width=4pt,ymin=0,',
             r'axis lines*=left,axis on top,ymajorgrids,grid style={black!15},',
             r'tick label style={font=\scriptsize},label style={font=\scriptsize},',
             r'xticklabel style={rotate=27,anchor=east},',
             r'legend style={at={(0.5,1.05)},anchor=south,draw=none,font=\scriptsize},',
             f'legend columns={len(series)},xmin=-0.6,xmax={len(names)-0.4},',
             'xtick={'+ticks+'},xticklabels={'+labels+'},ylabel={'+label+'}]']
    for (title,values),style in zip(series.items(),styles,strict=False):
        error = ',error bars/.cd,y dir=both,y explicit' if errors else ''
        lines.append(r'\addplot+[draw=black,'+style+error+'] coordinates {')
        for i,key in enumerate(names):
            data = values[key]
            y = median(data)
            point = f'({i},{y:.7g})'
            if errors:
                point += f' += (0,{max(data)-y:.7g}) -= (0,{y-min(data):.7g})'
            lines.append(point)
        lines += ['};',r'\addlegendentry{'+title+'}']
    lines += [r'\end{axis}',r'\end{tikzpicture}']
    with path.open('x') as out:
        out.write('\n'.join(lines)+'\n')


def generate(after,out,before=None,profile=None):
    if before and not compatible(after,before):
        raise ValueError('incomparable plans')
    out.mkdir(exist_ok=False,parents=True)
    results = summary(after)
    orig = summary(before) if before else None
    names = [k for k,r in results.items() if r['eligible'] and (not orig or orig[k]['eligible'])]
    if not names:
        raise ValueError('no validated pairs')
    categories = {}
    time = {LINUX:{},ALTER:{}}
    relative = {LINUX:{},ALTER:{}}
    rates = {LINUX:{},ALTER:{}}
    versions = {'Before':{},'After':{}}
    for k in names:
        r = results[k]
        categories.setdefault(after['workloads'][k]['category'],[]).append(k)
        for os in time:
            time[os][k] = [v/1e6 for v in r[os]['elapsed_ns']['per_boot']]
        relative[LINUX][k] = rates[LINUX][k] = [1]
        relative[ALTER][k] = [r['relative']['execution_time']]
        rates[ALTER][k] = [r['relative']['throughput']]
        if before:
            versions['After'][k] = time[ALTER][k]
            versions['Before'][k] = [v/1e6 for v in orig[k][ALTER]['elapsed_ns']['per_boot']]
    panels = [('latency',time,'Time (ms, lower is better)',True),
              ('relative',relative,'Time / Linux (lower is better)',False),
              ('throughput',rates,'Rate / Linux (higher is better)',False)]
    if before:
        panels.append(('change',versions,'Alter/Linux time (ms, lower is better)',True))
    for prefix,values,label,errors in panels:
        # Separate orders of magnitude while retaining the same control for each workload.
        bands = {}
        for name in names:
            size = max(median(v[name]) for v in values.values())
            bands.setdefault(math.floor(math.log10(size)),[]).append(name)
        for band,keys in bands.items():
            for start in range(0,len(keys),4):
                path = out/f'{prefix}-{band}-{start//4}.tex'
                bar_chart(path,keys[start:start+4],values,label,errors)
    aggregate = {os:{k:[math.exp(sum(math.log(d[w][0]) for w in group)/len(group))]
                     for k,group in categories.items()} for os,d in relative.items()}
    bar_chart(out/'categories.tex',list(categories),aggregate,'Geomean time / Linux (lower is better)',False)
    if profile:
        if (after['metadata']['commit']!=profile['metadata']['commit'] or
            any(after['environment'][k]!=profile['environment'][k] for k in ('vcpus','accel'))):
            raise ValueError('profile mismatch')
        points = {}
        for r in intervals(profile):
            name = r['workload']
            if r['calls'] and name in names and (profile['workloads'][name]['command']
                                                    ==after['workloads'][name]['command']):
                points.setdefault(name,[]).append(r['calls'])
        with (out/'frequency.tex').open('x') as f:
            print(r'% Diagnostic count divided by matching uninstrumented median. One point per workload.',file=f)
            print(r'\begin{tikzpicture}\begin{axis}[width=\columnwidth,height=5.1cm,xmin=0,ymin=0,'
                  r'xlabel={Estimated calls/ms},ylabel={Time / Linux (lower is better)},font=\scriptsize]',file=f)
            for name,counts in points.items():
                x = median(counts)/median(time[ALTER][name])
                y = relative[ALTER][name][0]
                print(r'\addplot[only marks,black] coordinates {'+f'({x:.6g},{y:.6g})'+'}; % '+name,file=f)
            print(r'\end{axis}\end{tikzpicture}',file=f)


if __name__=='__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('run',type=Path)
    p.add_argument('output',type=Path)
    p.add_argument('--before',type=Path)
    p.add_argument('--profile',type=Path)
    args = p.parse_args()
    def read(path):
        return json.loads(path.read_bytes()) if path else None
    generate(read(args.run),args.output,read(args.before),read(args.profile))
