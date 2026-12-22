"""Host-side scheduling of pinned QEMU threads, for diagnostic runs only."""
from pathlib import Path
import time


def snapshot(threads):
    # schedstat fields are cumulative per thread. The WSL host may not
    # expose run queue accounting. Missing data must not look like idle time.
    begin = time.monotonic_ns()
    rows = {}
    for name,path in threads.items():
        try:
            values = tuple(map(int,path.read_text().split()))
        except (OSError,ValueError):
            return None
        if len(values)!=3 or min(values)<0:
            return None
        rows[name] = values
    return begin,time.monotonic_ns(),rows


def qemu_threads(pid,call):
    tasks = Path('/proc',str(pid),'task')
    threads = {'main':tasks/str(pid)/'schedstat'}
    for cpu in call('query-cpus-fast'):
        threads[f"vcpu{cpu['cpu-index']}"] = tasks/str(cpu['thread-id'])/'schedstat'
    return threads


def interval(initial,final):
    if not initial or not final or initial[2].keys()!=final[2].keys():
        return None
    if not initial[0]<=initial[1]<final[0]<=final[1]:
        return None
    rows = {}
    for name,first in initial[2].items():
        elapsed,wait,slices = (b-a for a,b in zip(first,final[2][name],strict=True))
        if min(elapsed,wait,slices)<0:
            return None
        rows[name] = dict(runtime_ns=elapsed,runnable_wait_ns=wait,timeslices=slices)
    return dict(first_read_ns=list(initial[:2]),last_read_ns=list(final[:2]),threads=rows)
