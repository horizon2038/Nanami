"""Compare four-vCPU placement policies with fixed binaries and both orders."""
import argparse
import json
import os
from pathlib import Path
import tempfile

from activity import center, summarize
from analyze import compatible
from run import BENCH, M, build_alter, check, execute, lock_runner
from workloads import cases


POLICIES = ('default', 'local', 'local', 'default')


def summarize_study(records):
    if len(records)!=4:
        raise ValueError('need two matched orders')
    control = records[0]
    keys = ('commit','build_bundle','binaries','scripts','firmware','runner_dependencies')
    hashes,ids = {},[]
    groups = {}
    for policy,record in zip(POLICIES,records,strict=True):
        meta = record['metadata']
        if not compatible(record,control) or any(meta[k]!=control['metadata'][k] for k in keys):
            raise ValueError('build or workload changed')
        if (record['environment']['vcpus']!=4 or record['environment']['accel']!='kvm'
                or ('placement' in meta['profile'])!=(policy=='local')
                or ('placement' in record['environment'])!=(policy=='local')):
            raise ValueError('unexpected diagnostic placement')
        if meta['run_id'] in ids:
            raise ValueError('duplicate run')
        ids.append(meta['run_id'])
        if hashes.setdefault(policy,meta['boot_region_sha256'])!=meta['boot_region_sha256']:
            raise ValueError('boot region changed between orders')
        for series in summarize(record)['series']:
            row = groups.setdefault((series['system'],series['workload']),{})
            row.setdefault(policy,[]).extend(dict(run=meta['run_id'],**boot) for boot in series['boots'])
    if hashes['default']==hashes['local']:
        raise ValueError('no change to the boot policy')
    results = []
    for (system,workload),row in groups.items():
        case = control['workloads'][workload]
        if any(len(rows)!=2*case['boots'] or any(b['count']!=case['iterations'] for b in rows)
               for rows in row.values()) or set(row)!=set(POLICIES):
            raise ValueError('missing timed commands')
        medians = {k:center([b['median'] for b in rows]) for k,rows in row.items()}
        results.append(dict(system=system,workload=workload,boots=row,median=medians,
            guest_time_ratio=medians['local']['guest_ns']/medians['default']['guest_ns']))
    if len(results)!=2*len(control['workloads']):
        raise ValueError('missing system or workload')
    return dict(runs=ids,policies=POLICIES,commit=control['metadata']['commit'],boot_regions=hashes,
                method='Median of boot medians. The local arm places priority 4 on guest CPU 0. '
                    'Linux runs the unchanged control. Host counters include QEMU and idle polling. '
                    'Scope output extends the host window. Use separate uninstrumented runs for performance.',
                results=results)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--base',type=Path,required=True)
    parser.add_argument('--workloads',nargs='+',choices=list(cases()),required=True)
    parser.add_argument('--warmup',type=int,default=1)
    parser.add_argument('--boots',type=int,default=2)
    parser.add_argument('--iterations',type=int,default=3)
    parser.add_argument('--timeout',type=int,default=145)
    parser.add_argument('--wait-lock',action='store_true')
    parser.add_argument('--scope-rev',help='build the scoped server once for both policies')
    parser.add_argument('--scope-tsc-hz',type=int,help='KVM frequency verified by QMP at each boot')
    args = parser.parse_args()
    if (min(args.boots,args.iterations,args.timeout)<1 or args.warmup<0
            or len(args.workloads)!=len(set(args.workloads))):
        parser.error('invalid counts or duplicate workload')
    if bool(args.scope_rev)!=(args.scope_tsc_hz is not None) or (
            args.scope_rev and not 0<args.scope_tsc_hz<2**56):
        parser.error('scoped runs require both revision and frequency')
    args.base = args.base.resolve()
    BENCH.mkdir(exist_ok=True)
    with (BENCH/'.running').open('a') as lock, tempfile.TemporaryDirectory(prefix='macro-place-') as work:
        lock_runner(lock,args.wait_lock)
        manifest = json.loads((args.base/'build.json').read_bytes())
        if (manifest['owner']!='nanami-debian-macro-v1'
                or manifest['commit']!=(args.base/'revision').read_text().strip()):
            raise ValueError('invalid base')
        for name,digest in manifest['files'].items():
            check(args.base/name,digest)
        server = None
        if args.scope_rev:
            server = build_alter(args.base,args.scope_rev,Path(work),True,args.scope_tsc_hz)
        os.sched_setaffinity(0,{0,4})
        results = []
        for index,policy in enumerate(POLICIES):
            opts = argparse.Namespace(**vars(args),inputs=M/'inputs',accel='kvm',vcpus=4,
                phase='profile',place=policy=='local',blocks_only=not args.scope_rev,
                scope=bool(args.scope_rev),negoto=None,alter_only=server,ext2_from=None,
                label=f'Placement diagnostic, run {index+1} of 4, policy {policy}')
            results.append(execute(opts))
        if any(r['status']!='completed' for r in results):
            return 2
        summary = summarize_study(results)
        output = BENCH/'figures'/(summary['runs'][-1]+'-placement.json')
        output.parent.mkdir(exist_ok=True)
        with output.open('x') as f:
            json.dump(summary,f,indent=2,allow_nan=False)
        print(output)
    return 0


if __name__=='__main__':
    raise SystemExit(main())
