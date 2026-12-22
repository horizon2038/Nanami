"""Host-local syscall-style ISO 8601 IDs, with legacy UTC lookup."""
from datetime import datetime, timezone
import re

SUFFIX = '-macro-benchmark.json'
BASIC = re.compile(r'[0-9]{8}T[0-9]{6}Z')
LOCAL = re.compile(r'[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}[+-][0-9]{2}:[0-9]{2}')


def now():
    return datetime.now().astimezone()


def stamp(when):
    if when.utcoffset() is None:
        raise ValueError('missing timezone')
    return when.isoformat(timespec='seconds')


def instant(ident):
    if BASIC.fullmatch(ident):
        return datetime.strptime(ident,'%Y%m%dT%H%M%SZ').replace(tzinfo=timezone.utc)
    if LOCAL.fullmatch(ident):
        when = datetime.fromisoformat(ident)
        if stamp(when)==ident:
            return when
    raise ValueError('invalid macro run ID')


def valid(ident):
    try:
        instant(ident)
        return True
    except ValueError:
        return False


def order_key(ident):
    # Some imported plans have opaque identifiers. Never use those as paths.
    if not valid(ident):
        return ident
    return instant(ident).astimezone(timezone.utc).strftime('%Y%m%dT%H%M%SZ')


def history(bench):
    return sorted(bench.glob('*'+SUFFIX), reverse=True,
                  key=lambda path:order_key(path.name.removesuffix(SUFFIX)))


def result_path(bench,ident):
    instant(ident)
    path = bench/(ident+SUFFIX)
    if BASIC.fullmatch(ident) and not path.exists():
        return bench/'legacy-utc'/path.name
    return path
