"""Recompute boot-level Debian statistics without modifying the recorded runs."""
import argparse
import json
import math
from pathlib import Path
from statistics import mean, median, stdev
from result_time import history, order_key, SUFFIX
from validation import replay

LINUX = 'Linux'
ALTER = 'Alter/Linux'


def percentile(values, q):
    data = sorted(values)
    rank = q * (len(data)-1)
    left = int(rank)
    return data[left] + (rank-left)*(data[math.ceil(rank)]-data[left])


def median_interval(values):
    """Conservative exact sign-test interval over independent boot medians."""
    n = len(values)
    ordered = sorted(values)
    tails = 0
    interval = None
    for rank in range(n//2):
        tails += 2 * math.comb(n,rank)
        if 20*tails > (1 << n):
            break
        interval = [ordered[rank], ordered[n-1-rank]]
    return interval


def describe(data):
    if not data:
        return None
    return dict(n=len(data), mean=mean(data), median=median(data), minimum=min(data),
                maximum=max(data), stdev=stdev(data) if len(data)>1 else None,
                p50=median(data), p95=percentile(data,.95) if len(data)>=20 else None,
                p99=percentile(data,.99) if len(data)>=100 else None)


def distribution(groups):
    medians = [median(row) for row in groups]
    return dict(samples=describe([x for group in groups for x in group]),
                per_boot=medians, boots=describe(medians),
                boot_median_ci95=median_interval(medians))


def unverified_jobserver(case):
    # Re-evaluate archived runs as well. The initial default -j4 plan did
    # not check that mknodat actually produced a FIFO. Its output check alone
    # could not rule out repeated EOF reads on a regular file.
    return (case.get('package')=='make' and case.get('threads',1)>1
            and '--jobserver-style=pipe' not in case.get('command',[])
            and not any(output=='fifo-ok\n' for _,output in case.get('prepare',[])))


def replayed_pair(doc):
    # A partial plan may still have independently valid workloads. Never
    # trust a saved trial index, success bit or duration that fails replay.
    if doc.get('schema_version') != 1 or doc['status'] not in ('completed','partial'):
        return False
    checked = replay(doc)
    return checked['paired'] and all(b['validation_matches'] for b in checked['boots'])


def summary(doc):
    if not doc['workloads']:
        return {}
    result = {}
    unknown = set()
    warned = set()
    paired = replayed_pair(doc)
    boots = doc['boots'] if paired else []
    for b in boots:
        for s in b['samples']:
            if s.get('unsupported'):
                target = doc['events'][s['index']]['workload']
                warned.add(doc['workloads'][target]['package'])
        if any('unsupported syscall' in line for line in b.get('diagnostics',[])):
            if not any(s.get('unsupported') for s in b['samples']):
                unknown.add(b['system'])
    for key,case in doc['workloads'].items():
        row = result[key] = {}
        for system in (LINUX,ALTER):
            batches, invalid, rate, skew, host = [], [], [], [], []
            for b in boots:
                if b['system'] != system:
                    continue
                samples = []
                for tr in b.get('trials',[]):
                    if tr['workload'] != key:
                        continue
                    if not tr['valid']:
                        invalid.append(dict(pair=b['pair'],iteration=tr['iteration'],errors=tr['errors']))
                        continue
                    if tr['warmup']:
                        continue
                    s = b['samples'][tr['index']]
                    ns = s['elapsed_ns']
                    samples.append(ns)
                    skew.append(s['monotonic_ns']/ns)
                    host.append(s['host_elapsed_ns']/ns)
                if samples:
                    batches.append(samples)
                    rate.append([case['amount']*1e9/x for x in samples])
            ok = (paired and not invalid and len(batches)==case['boots'] and
                  all(len(g)==case['iterations'] for g in batches))
            row[system] = dict(complete=ok, invalid=invalid, elapsed_ns=distribution(batches),
                               throughput=distribution(rate), throughput_unit=case['unit']+'/s',
                               monotonic_over_elapsed=describe(skew), host_over_elapsed=describe(host))
        # Normal builds log each unsupported Linux number once per boot.
        # Suppress repetitions and siblings in the same package as well.
        eligible = (all(v['complete'] for v in row.values()) and case.get('package') not in warned
                    and not unknown and doc['metadata']['phase'] in ('baseline','candidate','post-merge'))
        row['fallback_review'] = dict(unsupported_package=case.get('package') in warned,
                                      unattributed_unsupported=sorted(unknown))
        if unverified_jobserver(case):
            eligible = False
            row['exclusion'] = 'Named FIFO jobserver was not verified. Earlier mknodat created a regular file.'
        row['eligible'] = eligible
        if eligible:
            elapsed = [row[name]['elapsed_ns']['per_boot'] for name in (LINUX,ALTER)]
            ratio = median(elapsed[1])/median(elapsed[0])
            throughput = (row[ALTER]['throughput']['boots']['median'] /
                          row[LINUX]['throughput']['boots']['median'])
            ratios = [y/x for x,y in zip(*elapsed,strict=True)]
            row['relative'] = dict(linux=1.0, execution_time=ratio, command_latency=ratio,
                                   throughput=throughput, overhead_pct=100*(ratio-1),
                                   throughput_degradation_pct=100*(1-throughput),
                                   paired_time_ratios=ratios,paired_ci95=median_interval(ratios))
    return result


def matching_cases(a,b):
    # The host socket deadline cannot affect a completed guest command.
    # Keep the full timeout requirement if either arm lost any samples.
    if a['status']!='completed' or b['status']!='completed':
        return a['workloads']==b['workloads']
    def plan(doc):
        return {name:{k:v for k,v in case.items() if k!='timeout_s'}
                for name,case in doc['workloads'].items()}
    return plan(a)==plan(b)


def compatible(a,b):
    env = ('accel','vcpus','cpus','helper','ram_mib','qemu','kernel','disk','mode','env','cwd')
    db = ('archive_sha256','measure_sha256','input_sha256','config')
    left,right = a['metadata'],b['metadata']
    # QMP verifies host affinity. A boot-list override can still put the
    # controller and the workload on different guest CPUs between boots.
    # A study can replace a boot-list directive after preparing the
    # common disk. Its original build metadata then describes both arms.
    if (left.get('placement_boot_list') != right.get('placement_boot_list')
            or a['environment'].get('placement') != b['environment'].get('placement')):
        return False
    for section in ('build_bundle', 'profile'):
        if (left.get(section) or {}).get('placement') != (right.get(section) or {}).get('placement'):
            return False
    return (all(a['environment'][k]==b['environment'][k] for k in env)
            and all(left['debian'][k]==right['debian'][k] for k in db)
            and a['environment'].get('http_origin')==b['environment'].get('http_origin')
            and left.get('launcher')==right.get('launcher')
            and left['linux']==right['linux'] and left['plan_sha256']==right['plan_sha256']
            and matching_cases(a,b) and a['events']==b['events']
            and left['submodules']==right['submodules'] and a['method']==b['method'])


def compare(doc,old):
    if not compatible(doc,old):
        raise ValueError('incomparable guests, hardware or plans')
    start,end = summary(old),summary(doc)
    rows = {}
    for key,before in start.items():
        after = end[key]
        if not (before['eligible'] and after['eligible']):
            continue
        ratios = {}
        for name in (LINUX,ALTER):
            a,b = [r[name]['elapsed_ns']['boots'] for r in (before,after)]
            ratio = b['median']/a['median']
            ratios[name] = dict(time_ratio=ratio,time_delta_pct=100*(ratio-1),
                                speedup=1/ratio,
                                throughput_ratio=after[name]['throughput']['boots']['median'] /
                                                 before[name]['throughput']['boots']['median'],
                                ranges_disjoint=b['minimum']>a['maximum'] or a['minimum']>b['maximum'])
        effect = ratios[ALTER]['time_ratio']
        rows[key] = dict(systems=ratios, normalized_time_ratio=effect/ratios[LINUX]['time_ratio'],
                         review_regression=effect>1.10, review_control_drift=abs(ratios[LINUX]['time_ratio']-1)>.10)
    return dict(run_id=old['metadata']['run_id'],commit=old['metadata']['commit'], workloads=rows,
                deadlines_s=[sorted({c['timeout_s'] for c in d['workloads'].values()}) for d in (old,doc)])


def end_to_end(doc):
    # The guest sends DONE only after sync(). Older records have only the
    # later timestamp after QEMU termination. Never mix the two endpoints.
    stop = ('done_monotonic_ns' if all('done_monotonic_ns' in b for b in doc['boots'])
            else 'stop_monotonic_ns')
    result = dict(start='READY receipt', end=stop, includes='warmups, setup, checks, reporting and final sync',
                  device_scope='whole boot through DONE')
    for name in (LINUX,ALTER):
        samples = []
        for b in doc['boots']:
            if b['system']!=name or b['status']!='completed':
                continue
            stats = next(d['stats'] for d in b['blockstats'] if d['device']=='disk')
            samples.append(dict(elapsed_ns=b[stop]-b['ready_monotonic_ns'],flushes=stats['flush_operations'],
                                read_bytes=stats['rd_bytes'],written_bytes=stats['wr_bytes'],
                                flush_total_time_ns=stats['flush_total_time_ns']))
        result[name] = ({k:describe([s[k] for s in samples]) for k in samples[0]} if samples else {})
    return result


def analyze(doc, bench=None):
    output = dict(results=summary(doc),end_to_end=end_to_end(doc), directions={'elapsed_ns':'lower','command_latency':'lower',
                  'throughput':'higher','overhead_pct':'lower','throughput_degradation_pct':'lower'},
                  estimator='Median of per-boot medians, equal boot weights. Raw sample distributions include all valid timed trials. Suppress comparisons on any error including warmup.',
                  uncertainty='Distribution-free two-sided median interval at coverage >=95% over independent boots from n=6. Sample SD. Linear p95 from n=20 and p99 from n=100.',
                  regression_policy='Flag >10% increase in Alter/Linux median for review, and flag >10% Linux drift separately. Flags are not significance tests.',
                  baseline=None, previous=None)
    if bench and doc['metadata']['phase'] not in ('pilot','profile'):
        current = order_key(doc['metadata']['run_id'])
        for p in history(bench):
            if order_key(p.name.removesuffix(SUFFIX)) >= current:
                continue
            old = json.loads(p.read_bytes())
            if (old.get('schema_version')!=doc['schema_version'] or old.get('status')!='completed'
                    or old['metadata']['phase'] not in ('baseline','post-merge','candidate')
                    or not compatible(doc,old)):
                continue
            if not output['previous']:
                output['previous'] = compare(doc,old)
            if old['metadata']['phase'] in ('baseline','post-merge'):
                output['baseline'] = compare(doc,old)
    return output


if __name__=='__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('run',type=Path)
    p.add_argument('--before',type=Path)
    p.add_argument('--output',type=Path)
    opts = p.parse_args()
    current = json.loads(opts.run.read_bytes())
    analysis = analyze(current,opts.run.parent)
    if opts.before:
        analysis['baseline'] = compare(current,json.loads(opts.before.read_bytes()))
    if opts.output:
        with opts.output.open('x') as f:
            json.dump(analysis,f,allow_nan=False,indent=2)
    print('Workload               Linux ms   Alter/Linux ms   A/L   Change %')
    for key,r in analysis['results'].items():
        if not r['eligible']:
            print(key, r.get('exclusion','diagnostic or incomplete'))
            continue
        times = [r[name]['elapsed_ns']['boots']['median']/1e6 for name in (LINUX,ALTER)]
        delta = (analysis['baseline'] or {}).get('workloads',{}).get(key)
        change = f"{delta['systems'][ALTER]['time_delta_pct']:+7.1f}" if delta else ''
        print(f"{key:22s} {times[0]:9.2f} {times[1]:15.2f} {r['relative']['execution_time']:6.2f} {change}")
