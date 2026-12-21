"""PGFPlots fragments. Include pgfplots and the patterns TikZ library."""
import argparse
import json
import math
from pathlib import Path
import re
from statistics import median
from analyze import LINUX, ALTER, compatible, summary
from pool import pool
from profiles import intervals


def pooled_views(record, directory):
    """Reconcile the aggregate against the source runs before drawing whiskers."""
    def load(run_id):
        if not re.fullmatch(r'[0-9]{8}T[0-9]{6}Z',run_id):
            raise ValueError('expected a UTC run ID')
        doc = json.loads((directory/(run_id+'-macro-benchmark.json')).read_bytes())
        if doc['metadata']['run_id'] != run_id:
            raise ValueError('unexpected run ID')
        return doc
    arms = [[load(run_id) for run_id in ids] for ids in record['runs']]
    if record['diagnostic'] or len(arms)!=2 or pool(*arms)!=record:
        raise ValueError('expected a reproducible uninstrumented aggregate')
    def view(docs):
        # Render-only view. Preserve the exact run IDs and never write a
        # synthetic raw run. Re-index boot pairs once across the whole arm.
        first = docs[0]
        names = [doc['metadata']['run_id'] for doc in docs]
        cases = {k:dict(case,boots=case['boots']*len(docs)) for k,case in first['workloads'].items()}
        count = next(iter(first['workloads'].values()))['boots']
        boots = [dict(b,pair=b['pair']+i*count)
                 for i,doc in enumerate(docs) for b in doc['boots']]
        return dict(first,metadata=dict(first['metadata'],run_ids=names),
                    workloads=cases,boots=boots)
    return tuple(view(arm) for arm in arms)


def bar_chart(path, names, series, label, errors=True):
    if not names:
        return
    styles = ('fill=white','fill=black!55')
    width = min(15,24 // len(names))
    ticks = ','.join(str(i) for i in range(len(names)))
    labels = ','.join('{'+name.replace('_',r'\_')+'}' for name in names)
    lines = [r'% Bars show boot medians. Whiskers span the minimum to maximum boot median.'
             if errors else r'% Descriptive aggregates. No error bars.',
             r'\begin{tikzpicture}',r'\begin{axis}[',
             r'width=\columnwidth,height=5.1cm,ybar=1pt,ymin=0,',
             f'bar width={width}pt,',
             r'axis lines*=left,axis on top,ymajorgrids,grid style={black!15},',
             r'tick label style={font=\scriptsize},label style={font=\scriptsize},',
             r'xticklabel style={rotate=27,anchor=east},',
             r'legend style={at={(0.5,1.05)},anchor=south,draw=none,font=\scriptsize},',
             f'legend columns={len(series)},xmin=-0.6,xmax={len(names)-0.4},',
             'xtick={'+ticks+'},xticklabels={'+labels+'},ylabel={'+label+'}]']
    for (title,values),style in zip(series.items(),styles,strict=True):
        error = ',error bars/.cd,y dir=both,y explicit' if errors else ''
        lines.append(r'\addplot[color=black,draw=black,'+style+error+'] coordinates {')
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


def generate(after,out,before=None,profile=None,serial=None):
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
    if serial:
        if (serial['environment']['vcpus']!=1 or after['environment']['vcpus']<=1 or
            serial['environment']['accel']!=after['environment']['accel'] or
            serial['metadata']['commit']!=after['metadata']['commit'] or
            serial['metadata']['debian']!=after['metadata']['debian'] or
            serial['events']!=after['events']):
            raise ValueError('supply a matched single-vCPU run')
        reference = summary(serial)
        speed = {system:{k:[reference[k][system]['elapsed_ns']['boots']['median'] /
                            results[k][system]['elapsed_ns']['boots']['median']]
                         for k in names if reference[k]['eligible']} for system in time}
        if not all(k in speed[LINUX] for k in names):
            raise ValueError('missing single-vCPU trials')
        n = after['environment']['vcpus']
        panels.append(('vcpus',speed,f'Speedup, 1 to {n} vCPUs (higher is better)',False))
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
    for i in range(0,len(categories),4):
        bar_chart(out/f'categories-{i//4}.tex',list(categories)[i:i+4],aggregate,
                  'Geomean time / Linux (lower is better)',False)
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


    booklet(out,after,before,serial)


def booklet(out,after,before,serial):
    env,meta = after['environment'],after['metadata']
    header = f"Debian 13 / {env['accel'].upper()} / {env['vcpus']} vCPU"
    with (out/'report.tex').open('x') as f:
        print(r"""\documentclass[twocolumn]{article}
\usepackage{pgfplots}
\pgfplotsset{compat=1.18}
\usepackage[a4paper,margin=19mm,columnsep=7mm]{geometry}
\usepackage{fancyhdr}
\pagestyle{fancy}\fancyhf{}
\setlength{\headheight}{14pt}
\fancyfoot[C]{\thepage}
\fancyhead[L]{Linux and Alter/Linux}
\raggedbottom
\begin{document}""",file=f)
        print(r'\fancyhead[R]{'+header+'}',file=f)
        print(r'\section*{'+header+'}',file=f)
        print(r'\noindent\small Each bar represents the median of boot medians. '
              r'Whiskers show their range. Relative values divide the two medians. '
              r'Time includes process creation and exit. Buffered writes can defer work. '
              r'Both sync tests include the final data flush.\par\medskip',file=f)
        for label,doc in [('Before',before),('Measured',after),('Single vCPU',serial)]:
            if doc:
                record = doc['metadata']
                for run_id in record.get('run_ids',[record['run_id']]):
                    print(r'\noindent '+label+r' \texttt{'+run_id+' / '+record['commit'][:9]+r'}\par',file=f)
        print(r'\medskip',file=f)
        if before:
            print(r'\noindent\footnotesize\begin{tabular*}{\columnwidth}{@{\extracolsep{\fill}}lrrr@{}}'
                  r'\hline Time (ms) & Linux & Before & After \\ \hline',file=f)
            first,last = summary(before),summary(after)
            for key,r in last.items():
                if not (r['eligible'] and first[key]['eligible']):
                    continue
                v = [item[name]['elapsed_ns']['boots']['median']/1e6
                     for item,name in [(r,LINUX),(first[key],ALTER),(r,ALTER)]]
                print(key.replace('_',r'\_')+' & '+' & '.join(f'{x:.2f}' for x in v)+r' \\',file=f)
            print(r'\hline\end{tabular*}\par\medskip\small '
                  r'Linux is the control paired with After. Before and After refer to Alter/Linux. '
                  r'Read the two controls in the raw data when evaluating host variation.\par\medskip',file=f)
        for prefix,title in [('change','Alter/Linux before and after'),('latency','Execution time'),
                             ('relative','Time relative to Linux'),('throughput','Throughput relative to Linux'),
                             ('categories','Categories'),('vcpus','Scaling by guest CPU count')]:
            paths = sorted(out.glob(prefix+'-*.tex'))
            for i,path in enumerate(paths):
                print(r'\noindent\begin{minipage}{\columnwidth}',file=f)
                if i==0:
                    print(r'\textbf{'+title+r'}\par\bigskip',file=f)
                print(r'\input{'+path.name+r'}\end{minipage}\par\bigskip',file=f)
        print(r'\end{document}',file=f)


if __name__=='__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('run',type=Path)
    p.add_argument('output',type=Path)
    p.add_argument('--before',type=Path)
    p.add_argument('--pooled',type=Path,metavar='BENCH',
                   help='read a pool.py result as the run and verify its sources in BENCH')
    p.add_argument('--profile',type=Path)
    p.add_argument('--single-vcpu',type=Path)
    args = p.parse_args()
    def read(path):
        return json.loads(path.read_bytes()) if path else None
    before, after = read(args.before),read(args.run)
    if args.pooled:
        if before:
            p.error('a pooled input already contains its control')
        before, after = pooled_views(after,args.pooled)
    generate(after,args.output,before,read(args.profile),read(args.single_vcpu))
