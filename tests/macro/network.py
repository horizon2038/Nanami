"""An isolated HTTP origin for guest download measurements."""
from contextlib import contextmanager
import hashlib
import os
import socket
from threading import Event, Thread
import time

ENDPOINT = ('127.0.0.1',18093)
URL = f'http://10.0.2.2:{ENDPOINT[1]}/records'


@contextmanager
def origin(body, cpu=6, endpoint=ENDPOINT):
    """Serve one immutable in-memory object, without filesystem access or request logs."""
    stop,ready = Event(),Event()
    records = []
    info = dict(cpu=cpu,sha256=hashlib.sha256(body).hexdigest(),bytes=len(body),requests=records)
    response = (f'HTTP/1.1 200 OK\r\nContent-Length: {len(body)}\r\n'
                'Content-Type: application/octet-stream\r\nConnection: close\r\n\r\n').encode()
    def serve(listener):
        try:
            os.sched_setaffinity(0,{cpu})
            if os.sched_getaffinity(0)!={cpu}:
                raise RuntimeError('could not pin HTTP origin')
        except Exception as exc:
            info['error'] = repr(exc)
            ready.set()
            return
        ready.set()
        while not stop.is_set():
            try:
                conn,_ = listener.accept()
            except socket.timeout:
                continue
            start = time.monotonic_ns()
            task = time.thread_time_ns()
            result = dict(start_ns=start,bytes=0)
            try:
                with conn:
                    conn.settimeout(30)
                    data = bytearray()
                    while b'\r\n\r\n' not in data:
                        part = conn.recv(4096)
                        if not part or len(data)+len(part)>16384:
                            raise ValueError('invalid request header')
                        data.extend(part)
                    if data.split(b'\r\n',1)[0]!=b'GET /records HTTP/1.1':
                        raise ValueError('unexpected HTTP request')
                    conn.sendall(response)
                    conn.sendall(body)
                    result.update(bytes=len(body),status=200)
            except Exception as exc:
                result['error'] = repr(exc)
            result.update(elapsed_ns=time.monotonic_ns()-start,cpu_ns=time.thread_time_ns()-task)
            records.append(result)
    with socket.socket() as listener:
        listener.setsockopt(socket.SOL_SOCKET,socket.SO_REUSEADDR,1)
        listener.bind(endpoint)
        listener.settimeout(.25)
        listener.listen(1)
        info['endpoint'] = list(listener.getsockname())
        worker = Thread(target=serve,args=(listener,))
        worker.start()
        try:
            if not ready.wait(5) or 'error' in info:
                raise RuntimeError(info.get('error','origin startup timeout'))
            yield info
        finally:
            stop.set()
            worker.join(31)
            if worker.is_alive():
                raise RuntimeError('origin did not stop')


def complete(info, expected):
    return len(info['requests'])==expected and all(
        record.get('status')==200 and record['bytes']==info['bytes'] and 'error' not in record
        for record in info['requests'])
