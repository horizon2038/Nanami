"""Verify the launch configuration separately from observed dispatch decisions."""
import hashlib
import re

SESSION = b'macro 16 /bin/negoto run --mode utd --bundle /alter/linux/debian bench\n'


def launch(body):
    if body != SESSION:
        raise ValueError('macro session must launch the Debian bundle under UtD')
    return dict(session=body.decode().strip(), session_sha256=hashlib.sha256(body).hexdigest())


def embedded(server, receiver):
    # Use the actual freestanding receiver produced alongside this server.
    # A launch argument alone cannot distinguish an empty UTD_IMAGE.
    if not receiver or server.count(receiver) != 1:
        raise ValueError('expected exactly one embedded UtD receiver')
    return dict(offset=server.index(receiver), size=len(receiver),
                sha256=hashlib.sha256(receiver).hexdigest())


def check_embedding(server, record):
    start, size = record['offset'], record['size']
    if start < 0 or size <= 0 or start + size > len(server):
        raise ValueError('invalid receiver range')
    if hashlib.sha256(server[start:start + size]).hexdigest() != record['sha256']:
        raise ValueError('embedded receiver mismatch')


ROUTES = re.compile(r'\[\s*alter\.scope-utd\] epoch=(\d+) other=(\d+) fast=(\d+) saved=(\d+) '
                    r'private=(\d+) shared=(\d+) declined=(\d+)')


def routes(lines, epoch, required=False):
    """Count supervisor observations. Installation does not imply a local reply."""
    rows = [line for line in lines if 'alter.scope-utd' in line]
    if not rows and not required:
        return None  # Historical records have no evidence of the dispatch mode.
    match = ROUTES.fullmatch(rows[0]) if len(rows) == 1 else None
    if not match or int(match[1]) != epoch:
        raise ValueError('missing or inconsistent UtD observation')
    counts = dict(zip(('other','fast','saved','private','shared','declined'),
                      map(int,match.groups()[1:]),strict=True))
    if max(counts.values()) >= 1 << 64 or sum(counts[k] for k in ('private','shared','declined')) > counts['fast']:
        raise ValueError('invalid UtD route counts')
    if required and (counts['other'] or not counts['fast'] + counts['saved']):
        raise ValueError('expected only UnderTheDesk syscall entries')
    return counts


def peer(lines, epoch):
    rows = [line for line in lines if 'alter.scope-peer' in line]
    if not rows:
        return None
    match = re.fullmatch(r'\[\s*alter\.scope-peer\] epoch=(\d+) eligible=(\d+) longest=(\d+) '
                         r'handbacks=(\d+) local=(\d+)', rows[0])
    if len(rows) != 1 or not match or int(match[1]) != epoch:
        raise ValueError('invalid receiver observation')
    result = dict(zip(('eligible','longest','handbacks','local'), map(int,match.groups()[1:]),strict=True))
    if (max(result.values()) >= 1 << 64 or result['longest'] > 8 or
            bool(result['eligible']) != bool(result['longest']) or
            (result['local'] and not result['handbacks'])):
        raise ValueError('inconsistent receiver observations')
    return result
