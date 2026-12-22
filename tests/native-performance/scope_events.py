"""Join one stopped monotonic syscall packet with its event-loop serial rows.

Times include descheduling/service work. Reply/receive gaps are not idle time.
Syscall-fault intervals include dispatch and must not be double-counted.
"""
import argparse
import json
from pathlib import Path
import re
import struct

EVENTS = (
    'receive-without-reply', 'syscall-fault-inclusive', 'other-fault',
    'notification', 'service-request', 'post-dispatch',
    'fault-continue-receive', 'service-reply-receive', 'memory-fault',
    'mmap-continuation',
)
GAPS = ('fault-continue-receive', 'service-reply-receive', 'receive-without-reply')
LIMITS_NS = (10_000, 50_000, 100_000, 250_000, 1_000_000, 10_000_000,
             100_000_000, 1_000_000_000, 2**64 - 1)
MMAP_PHASES = (
    'file-stat', 'file-remap', 'file-reserve', 'file-source', 'file-snapshot', 'file-copy',
    'file-stream', 'hardware-protect', 'file-bookkeeping', 'anonymous-construct',
    'anonymous-reserve', 'source-fill', 'source-finish', 'view-maintenance',
    'memfd-reserve', 'memfd-metadata', 'shared-construct', 'memfd-private',
)
BASE_IO_PHASES = (
    'open-path', 'open-resolve', 'open-install', 'open-virtual', 'open-provider',
    'read-posix', 'read-posix-cursor', 'read-unix', 'read-pipe', 'read-network', 'read-virtual',
    'read-terminal', 'read-resource',
    'drm-clips', 'drm-surface', 'drm-copy', 'drm-publish',
)
IO_PHASES = BASE_IO_PHASES + (
    'write-copy', 'write-posix', 'exec-strings', 'exec-image', 'exec-interpreter',
    'exec-replace-shareable', 'exec-replace-private', 'exec-install', 'exec-track', 'exec-stack',
)
SHARED_PHASES = ('single-page', 'backing-pages', 'alias-pages', 'publish-rights')
CALLER_OUTCOMES = ('positive', 'zero', 'again', 'interrupted', 'error', 'park',
                   'resume', 'signal-return', 'exit', 'unsupported')


def decode_callers(serial, epoch, span, syscalls):
    if 'alter.scope-caller' not in serial:
        return None
    headers = re.findall(r'\[\s*alter.scope-callers\] epoch=(\d+) rows=(\d+) version=(\d+)(?:\r?\n|$)', serial)
    if len(headers) != 1 or headers[0][0] != str(epoch) or headers[0][2] != '1':
        raise ValueError('missing, stale or unsupported caller header')
    rows = re.findall(
        r'\[\s*alter.scope-caller\] epoch=(\d+) pid=(\d+) tgid=(\d+) comm=([0-9a-f]{32}) '
        r'image=([0-9a-f]{48}) number=(\d+) counts=([0-9,]+) ns=(\d+)(?:\r?\n|$)', serial)
    if (len(rows) != int(headers[0][1]) or serial.count('alter.scope-caller') != len(rows) + 1):
        raise ValueError('missing, malformed or interrupted caller row')
    rollup = [[0, 0] for _ in syscalls]
    result = []
    previous = None
    for row_epoch, pid, tgid, comm, image, number, counts, ns in rows:
        pid, tgid, number, ns = map(int, (pid, tgid, number, ns))
        counts = [int(value) for value in counts.split(',')]
        key = (pid, tgid, comm, image, number)
        if (row_epoch != str(epoch) or not 0 < pid < 2**64 or not 0 < tgid < 2**64
                or number >= 2**64 or ns > span or len(counts) != len(CALLER_OUTCOMES)
                or any(count >= 2**64 for count in counts) or not any(counts)
                or (previous is not None and previous >= key)):
            raise ValueError('invalid, duplicate or unordered caller attribution')
        previous = key
        bucket = min(number, 512)
        rollup[bucket][0] += sum(counts)
        rollup[bucket][1] += ns
        result.append({'pid': pid, 'tgid': tgid, 'comm_hex': comm, 'image_hex': image,
                       'comm': bytes.fromhex(comm).split(b'\0', 1)[0].decode(errors='replace'),
                       'image': bytes.fromhex(image).split(b'\0', 1)[0].decode(errors='replace'),
                       'number': number, 'calls': sum(counts), 'elapsed_ns': ns,
                       'outcomes': dict(zip(CALLER_OUTCOMES, counts))})
    if rollup != [[row['calls'], row['elapsed_ns']] for row in syscalls]:
        raise ValueError('caller counts or time do not reconstruct the dispatch packet')
    return {'rows': result, 'limits': 'Existing admitted Linux dispatch intervals, not extra clock '
            'samples or CPU time. Entry-time PID/TGID/names distinguish the observer from guests. '
            'Park is dispatch admission, not the final result or duration of its later completion. '
            'Positive results are not necessarily bytes. Counts alone do not prove busy waiting.'}


def decode_shared_phases(serial, epoch, span, mmap):
    if 'alter.scope-shared' not in serial:
        return None
    rows = re.findall(
        r'\[\s*alter.scope-shared\] epoch=(\d+) phase=([a-z-]+) calls=(\d+) ns=(\d+)', serial)
    if len(rows) != serial.count('alter.scope-shared'):
        raise ValueError('malformed or interrupted shared phase')
    phases = {}
    for row_epoch, name, calls, ns in rows:
        if row_epoch != str(epoch) or name not in SHARED_PHASES or name in phases:
            raise ValueError('stale, duplicate or unknown shared phase')
        calls, ns = int(calls), int(ns)
        if (calls == 0 and ns != 0) or ns > span:
            raise ValueError('impossible shared phase total')
        phases[name] = {'calls': calls, 'elapsed_ns': ns}
    total = sum(row['elapsed_ns'] for row in phases.values())
    if (set(phases) != set(SHARED_PHASES) or mmap is None
            or total > mmap['phases']['shared-construct']['elapsed_ns']):
        raise ValueError('missing, overlapping or unenclosed shared phases')
    return {'measured_leaf_ns': total, 'phases': phases,
            'limits': 'Inner shared-RAM constructor breakdown, not added to mmap or dispatch. '
                'Fresh monotonic timer RPCs add observer overhead. Remainder includes peer '
                'quiescence, view invalidation, control flow and observer boundaries; not CPU time.'}


def decode_io_phases(serial, epoch, span):
    if 'alter.scope-io' not in serial:
        return None
    rows = re.findall(
        r'\[\s*alter.scope-io\] epoch=(\d+) phase=([a-z-]+) calls=(\d+) ns=(\d+)', serial)
    if len(rows) != serial.count('alter.scope-io'):
        raise ValueError('malformed or interrupted IO phase')
    phases = {}
    for row_epoch, name, calls, ns in rows:
        if row_epoch != str(epoch) or name not in IO_PHASES or name in phases:
            raise ValueError('stale, duplicate or unknown IO phase')
        calls, ns = int(calls), int(ns)
        if (calls == 0 and ns != 0) or ns > span:
            raise ValueError('impossible IO phase total')
        phases[name] = {'calls': calls, 'elapsed_ns': ns}
    total = sum(row['elapsed_ns'] for row in phases.values())
    if set(phases) not in (set(BASE_IO_PHASES), set(IO_PHASES)) or total > span:
        raise ValueError('missing or overlapping IO phases')
    return {'measured_leaf_ns': total, 'phases': phases,
            'limits': 'Independent nested breakdown, not added to dispatch/event/mapping elapsed. '
                'Read rows cover valid-FD read-dispatch bodies after early argument checks; include '
                'provider waits and copyout, exclude parked time after return. Posix cursor means '
                'a negotiated descriptor flag, not successful direct transport. Open helpers also '
                'serve open/openat and io_uring. DRM rows separate clip import, surface attachment, '
                'source-page lookup/copy and damage publication; publication is not native '
                'composition or scanout. Unhooked work remains unclassified; not CPU time.'}


def decode_mmap_phases(serial, epoch, span):
    if 'alter.scope-mmap' not in serial:
        return None
    phases = {}
    for row_epoch, name, calls, ns in re.findall(
            r'\[\s*alter.scope-mmap\] epoch=(\d+) phase=([a-z-]+) calls=(\d+) ns=(\d+)', serial):
        if row_epoch != str(epoch) or name not in MMAP_PHASES or name in phases:
            raise ValueError('stale, duplicate or unknown mmap phase')
        calls, ns = int(calls), int(ns)
        if (calls == 0 and ns != 0) or ns > span:
            raise ValueError('impossible mmap phase total')
        phases[name] = {'calls': calls, 'elapsed_ns': ns}
    total = sum(row['elapsed_ns'] for row in phases.values())
    if set(phases) != set(MMAP_PHASES) or total > span:
        raise ValueError('missing or overlapping mmap phases')
    return {'measured_leaf_ns': total, 'phases': phases,
            'limits': 'Independent nested breakdown, not added to dispatch/event elapsed. '
                'Includes continuation work and VM helpers used by other syscalls. Recursive '
                'device outer maps and unhooked work remain unclassified; not CPU time.'}


def decode_graphics(serial, epoch):
    if 'alter.scope-graphics' not in serial:
        return None
    rows = re.findall(
        r'\[\s*alter.scope-graphics\] epoch=(\d+) regions=(\d+) full=(\d+) pixels=(\d+) '
        r'copied-bytes=(\d+) page-queries=(\d+) publishes=(\d+) publish-errors=(\d+) overflow=(true|false)', serial)
    if len(rows) != 1 or serial.count('alter.scope-graphics') != 1:
        raise ValueError('missing, malformed or duplicate graphics quantities')
    row_epoch, *values, overflow = rows[0]
    if row_epoch != str(epoch) or overflow != 'false':
        raise ValueError('stale or overflowing graphics quantities')
    regions, full, pixels, copied, queries, publishes, errors = map(int, values)
    if (any(value >= 2**64 for value in map(int, values))
            or full > regions or errors > publishes or publishes > regions
            or copied > pixels * 4 or copied % 4 != 0
            or (copied != 0 and queries == 0) or (regions == 0 and pixels != 0)):
        raise ValueError('impossible graphics quantities')
    return {'regions': regions, 'full_regions': full, 'requested_pixels': pixels,
            'copied_bytes': copied, 'source_page_queries': queries,
            'publishes': publishes, 'publish_errors': errors,
            'limits': 'Completed copy stores, not memory bandwidth or display/GPU transfer bytes. '
                'Requested regions include later failures; copies may complete only a prefix. '
                'All graphics clients of the scoped Alter are included, not one application.'}


def decode_turns(serial, epoch, totals):
    if 'alter.scope-turn' not in serial:
        return None
    heads = re.findall(r'\[\s*alter.scope-turns\] epoch=(\d+) rows=(\d+)',serial)
    rows = re.findall(r'\[\s*alter.scope-turn\] epoch=(\d+) kind=([a-z-]+) bucket=(\d+) calls=(\d+) ns=(\d+)',serial)
    if heads != [(str(epoch),str(len(rows)))]:
        raise ValueError('incomplete fault endpoint rows')
    groups = {k:{} for k in ('same-syscall','other-syscall','same-fault','other-fault','unpaired')}
    for stamp,kind,b,n,t in rows:
        index,calls,ns = map(int,(b,n,t))
        if (stamp!=str(epoch) or kind not in groups or index in groups[kind]
                or index>=len(LIMITS_NS) or not calls):
            raise ValueError('invalid fault endpoint bucket')
        low = 0 if index==0 else LIMITS_NS[index-1]+1
        if not low*calls<=ns<=LIMITS_NS[index]*calls:
            raise ValueError('fault endpoint time outside bucket')
        groups[kind][index] = dict(upper_ns=LIMITS_NS[index],calls=calls,elapsed_ns=ns)
    for index,total in totals.items():
        for key in ('calls','elapsed_ns'):
            if sum(row[index][key] for row in groups.values() if index in row)!=total[key]:
                raise ValueError('fault endpoint buckets do not reconstruct the receive intervals')
    return {kind:[rows[i] for i in sorted(rows)] for kind,rows in groups.items()}


def decode_pairs(serial, epoch, turns):
    """Group intervals between syscall faults by the preceding raw syscall number."""
    if 'alter.scope-pair' not in serial:
        return None
    heads = re.findall(r'\[\s*alter.scope-pairs\] epoch=(\d+) rows=(\d+)',serial)
    rows = re.findall(r'\[\s*alter.scope-pair\] epoch=(\d+) number=(\d+) same=(\d+)/(\d+) other=(\d+)/(\d+)',serial)
    if not turns or heads!=[(str(epoch),str(len(rows)))]:
        raise ValueError('missing syscall pair totals')
    pairs = {}
    for raw in rows:
        stamp,number,n,t,m,u = map(int,raw)
        if (stamp!=epoch or number>512 or str(number) in pairs or not (n or m)
                or (not n and t) or (not m and u)):
            raise ValueError('invalid syscall pair')
        pairs[str(number)] = {'same-syscall':dict(calls=n,elapsed_ns=t),
                              'other-syscall':dict(calls=m,elapsed_ns=u)}
    for kind in ('same-syscall','other-syscall'):
        for key in ('calls','elapsed_ns'):
            if sum(p[kind][key] for p in pairs.values())!=sum(b[key] for b in turns[kind]):
                raise ValueError('syscall pairs do not reconstruct endpoint totals')
    return pairs


def decode_gaps(serial, epoch, events):
    if 'alter.scope-gap' not in serial:
        if 'alter.scope-turn' in serial or 'alter.scope-pair' in serial:
            raise ValueError('fault endpoints without receive intervals')
        return None
    bins = {kind: {} for kind in GAPS}
    maxima = {}
    for row_epoch, kind, bucket, upper, calls, ns in re.findall(
            r'\[\s*alter.scope-gap-bin\] epoch=(\d+) kind=([a-z-]+) bucket=(\d+) upper=(\d+) calls=(\d+) ns=(\d+)', serial):
        bucket, upper, calls, ns = map(int, (bucket, upper, calls, ns))
        if (row_epoch != str(epoch) or kind not in GAPS or bucket >= len(LIMITS_NS)
                or upper != LIMITS_NS[bucket] or bucket in bins[kind]):
            raise ValueError('stale, duplicate or unknown gap bucket')
        lower = LIMITS_NS[bucket - 1] + 1 if bucket else 0
        if not lower * calls <= ns <= upper * calls:
            raise ValueError('gap bucket violates its time bounds')
        bins[kind][bucket] = {'upper_ns': upper, 'calls': calls, 'elapsed_ns': ns}
    for row_epoch, kind, ns in re.findall(
            r'\[\s*alter.scope-gap-max\] epoch=(\d+) kind=([a-z-]+) ns=(\d+)', serial):
        if row_epoch != str(epoch) or kind not in GAPS or kind in maxima:
            raise ValueError('stale, duplicate or unknown gap maximum')
        maxima[kind] = int(ns)
    for kind, rows in bins.items():
        if set(rows) != set(range(len(LIMITS_NS))) or kind not in maxima:
            raise ValueError('incomplete gap distribution')
        if (sum(row['calls'] for row in rows.values()) != events[kind]['calls']
                or sum(row['elapsed_ns'] for row in rows.values()) != events[kind]['elapsed_ns']):
            raise ValueError('gap histogram does not reconstruct its event ledger')
        occupied = [index for index, row in rows.items() if row['calls']]
        if not occupied:
            if maxima[kind] != 0:
                raise ValueError('maximum without a gap')
        else:
            if not maxima[kind] <= events[kind]['elapsed_ns'] <= events[kind]['calls'] * maxima[kind]:
                raise ValueError('maximum contradicts the aggregate duration')
            last = max(occupied)
            lower = LIMITS_NS[last - 1] + 1 if last else 0
            if not lower <= maxima[kind] <= LIMITS_NS[last]:
                raise ValueError('maximum outside the highest occupied bucket')
    largest = []
    for row in re.findall(r'\[\s*alter.scope-gap\] epoch=(\d+) rank=(\d+) kind=([a-z-]+) ns=(\d+) '
                          r'from=(\d+)/(\d+)/(\d+) to=(\d+)/(\d+)/(\d+)', serial):
        row_epoch, rank, kind, ns, *endpoints = row
        ns = int(ns)
        endpoints = list(map(int, endpoints))
        if (row_epoch != str(epoch) or int(rank) != len(largest) or kind not in GAPS
                or ns > maxima[kind] or (largest and ns > largest[-1]['elapsed_ns'])
                or endpoints[0] > 4 or endpoints[3] > 4):
            raise ValueError('invalid or unsorted longest gap')
        largest.append({'kind': kind, 'elapsed_ns': ns, 'from': endpoints[:3], 'to': endpoints[3:]})
    count = sum(events[kind]['calls'] for kind in GAPS)
    if (len(largest) != min(16, count)
            or (count and largest[0]['elapsed_ns'] != max(maxima.values()))):
        raise ValueError('missing longest gaps')
    turns = decode_turns(serial,epoch,bins[GAPS[0]])
    return {'fault_endpoints':turns, 'syscall_pairs':decode_pairs(serial,epoch,turns),
            'histograms': {kind: [rows[index] for index in range(len(LIMITS_NS))]
                           for kind, rows in bins.items()}, 'maximum_ns': maxima, 'largest': largest}


def decode(packet, serial):
    if len(packet) != 8272:
        raise ValueError('unexpected dispatch packet size')
    magic, epoch, mode, start, end, valid, count, clock = struct.unpack_from('<8Q', packet)
    if (magic != 0x00315043534E414E or epoch == 0 or mode != 1 or valid != 1
            or count != 513 or clock != 2 or end < start):
        raise ValueError('requires a valid monotonic time scope')
    headers = re.findall(r'\[\s*alter.scope-events\] epoch=(\d+) valid=(\w+) start=(\d+) end=(\d+) clock=(\d+)', serial)
    if headers != [(str(epoch), 'true', str(start), str(end), '2')]:
        raise ValueError('event header does not match the exact dispatch scope')
    events = {}
    for row_epoch, name, calls, ns in re.findall(
            r'\[\s*alter.scope-event\] epoch=(\d+) kind=([a-z-]+) calls=(\d+) ns=(\d+)', serial):
        if row_epoch != str(epoch) or name not in EVENTS or name in events:
            raise ValueError('unexpected, stale or duplicate event row')
        events[name] = {'calls': int(calls), 'elapsed_ns': int(ns)}
    if set(events) != set(EVENTS):
        raise ValueError('incomplete event rows')
    syscalls = [{'number': number, 'calls': calls, 'elapsed_ns': ns}
                for number, (calls, ns) in enumerate(struct.iter_unpack('<2Q', packet[64:]))]
    dispatch = sum(row['elapsed_ns'] for row in syscalls)
    inclusive = events['syscall-fault-inclusive']['elapsed_ns']
    span = end - start
    observed = sum(row['elapsed_ns'] for row in events.values())
    if dispatch > inclusive or observed > span:
        raise ValueError('negative remainder or overlapping/mismatched ledgers')
    mmap = syscalls[9]['elapsed_ns']
    exclusive = {
        'mmap-dispatch': mmap,
        'other-syscall-dispatch': dispatch - mmap,
        'syscall-fault-outside-dispatch': inclusive - dispatch,
        **{name: row['elapsed_ns'] for name, row in events.items() if name != 'syscall-fault-inclusive'},
        'unclassified-and-observer-boundaries': span - observed,
    }
    if sum(exclusive.values()) != span:
        raise ValueError('exclusive intervals do not reconstruct the scope')
    mmap_phases = decode_mmap_phases(serial, epoch, span)
    return {
        'epoch': epoch, 'scope_span_ns': span, 'dispatch_elapsed_ns': dispatch,
        'not_in_dispatch_ns': span - dispatch, 'events_inclusive': events,
        'exclusive_intervals': sorted([
            {'kind': kind, 'elapsed_ns': ns, 'fraction_of_scope': ns / span if span else None}
            for kind, ns in exclusive.items()], key=lambda row: row['elapsed_ns'], reverse=True),
        'syscalls': syscalls, 'is_cpu_accounting': False,
        'callers': decode_callers(serial, epoch, span, syscalls),
        'gap_distributions': decode_gaps(serial, epoch, events),
        'mmap_phases': mmap_phases,
        'shared_phases': decode_shared_phases(serial, epoch, span, mmap_phases),
        'io_phases': decode_io_phases(serial, epoch, span),
        'graphics': decode_graphics(serial, epoch),
        'limitations': 'Diagnostic elapsed intervals for all clients of one Alter; not exclusive CPU '
            'time, Kernel attribution, idle time or bare-metal timings. Receive gaps include guest '
            'execution, other tasks, transport and descheduling. Observer changes timing. Nested '
            'dispatch is subtracted only once. Residual boundaries remain explicitly unclassified.',
    }


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('packet', type=Path)
    parser.add_argument('serial', type=Path)
    args = parser.parse_args()
    print(json.dumps(decode(args.packet.read_bytes(), args.serial.read_text(errors='replace')), indent=2))
