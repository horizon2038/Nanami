"""Check paired guest coverage independently of workload success."""
from collections import Counter
import hashlib


SYSTEMS = ('Linux','Alter/Linux')

# These versions checked the DONE message in receive() but did not yet
# persist its timestamp. Never infer that a new or unidentified run is old
# merely because a guest's final timestamp is missing.
UNTIMED_DONE = frozenset((
    '20a5a9d5d0ee4cfa4a7ea26b7fe0074b88cf06e8c9041d9735abc4824e0fe328',
    '7d0bfd9bc1e16826afe35955e63819cb061c3bec78a7934f17195734f19a38a8',
    '3ad84e5e80c49dd3a2016fea9f293a041f48c2f16610c6d4f5730acb7b2de8f5',
    '9c8902f8cff7df2044cac0423c627f50d8d223f944ff7588ebff8284a02dd5ad',
    '3355ef0f10d778239be5ae36eb72acf28e3f66d870045d1506d5752cd3f10312',
))


def plan_matches(doc):
    """Reconstruct the guest command bytes from the saved workload definitions."""
    meta = doc['metadata']
    scoped = meta.get('profile',{}).get('feature') == 'syscall-scope'
    digest = hashlib.sha256()
    events = iter(doc['events'])
    # JSON object order can change on export. Use the recorded command
    # sequence to order the cases, and check that order against the hash.
    names = dict.fromkeys(e['workload'] for e in doc['events'])
    if names.keys() != doc['workloads'].keys():
        return False
    for name in names:
        case = doc['workloads'][name]
        steps = [('setup',*item) for item in case['prepare']]
        steps.append(('timed',case['command'],case['stdout']))
        steps.extend(('verify',*item) for item in case['verify'])
        for iteration in range(-case['warmups'],case['iterations']):
            for phase,argv,output in steps:
                event = next(events,None)
                if (event is None or event['workload'] != name or event['iteration'] != iteration
                        or event['phase'] != phase or event['argv'] != argv
                        or event['expected_stdout'] != output):
                    return False
                if not argv or any(any(c in arg for c in '\t\n\0') for arg in argv):
                    return False
                if scoped and phase == 'timed':
                    digest.update(b'@')
                digest.update(('\t'.join(argv)+'\n').encode())
    return next(events,None) is None and digest.hexdigest() == meta.get('plan_sha256')


def coverage(doc, *, require_done=False):
    machine = doc['metadata'].get('scripts',{}).get('machine.py')
    require_done = require_done or machine not in UNTIMED_DONE
    cases = doc['workloads']
    counts = {case['boots'] for case in cases.values()}
    if len(counts)!=1 or next(iter(counts))<1:
        raise ValueError('missing or inconsistent boot plan')
    count, = counts
    trials = {(key,i) for key,c in cases.items()
              for i in range(-c['warmups'],c['iterations'])}
    events = doc['events']
    timed = [(e['workload'],e['iteration']) for e in events if e['phase']=='timed']
    if (not trials or not timed or Counter(timed)!=Counter(trials)
            or any(c['iterations']<1 or c['warmups']<0 for c in cases.values())
            or any((e['workload'],e['iteration']) not in trials or
                   e['warmup']!=(e['iteration']<0) for e in events)):
        raise ValueError('trial plan does not match requested iterations')
    expected = [(i,name) for i in range(count) for name in SYSTEMS]
    seen = Counter((b['pair'],b['system']) for b in doc['boots'])
    missing = [list(k) for k in expected if k not in seen]
    unexpected = [list(k) for k in (seen-Counter(expected)).elements()]
    env = doc['environment']
    boots = []
    for b in doc['boots']:
        samples = b['samples']
        saved = b.get('trials',[])
        ready = bool(b.get('ready_monotonic_ns'))
        done = b.get('done_monotonic_ns')
        finished = (not require_done if done is None else
                    ready and b['ready_monotonic_ns']<done<=b['stop_monotonic_ns'])
        placement = (b['vcpu_host_affinity']==env['cpus'] and b['helper']==env['helper']
                     and b['accel']==env['accel'] and b['memory_mib']==env['ram_mib'])
        complete = (b['status']=='completed' and ready and finished and placement
                    and b.get('affinity_verified') is True
                    and len(samples)==len(events)
                    and all(s['index']==i for i,s in enumerate(samples))
                    and Counter((t['workload'],t['iteration']) for t in saved)==Counter(trials)
                    and all(t['warmup']==(t['iteration']<0) for t in saved))
        invalid = [t for t in saved if not t['valid'] or t['errors']]
        boots.append(dict(pair=b['pair'],system=b['system'],status=b['status'],
                          ready=ready,done_recorded=done is not None,placement_matches=placement,
                          affinity_verified=b.get('affinity_verified') is True,
                          samples=len(samples),trials=len(saved),warmups=sum(t['warmup'] for t in saved),
                          invalid_trials=len(invalid),error=b.get('error'),complete=complete))
    matches = plan_matches(doc)
    paired = matches and not (missing or unexpected) and all(b['complete'] for b in boots)
    valid = paired and not any(b['invalid_trials'] for b in boots)
    return dict(expected_pairs=count,events_per_boot=len(events),trials_per_boot=len(trials),
                plan_matches=matches,missing=missing,unexpected=unexpected,boots=boots,paired=paired,valid=valid)
