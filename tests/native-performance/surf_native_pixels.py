"""Diagnostic only: USB-root stock Surf, X11 paints versus native display pixels.

Screenshot acknowledgement includes observation/network overhead. Not a normal
timing sample, physical-input measurement, or a hardware scanout timestamp.
"""
from pathlib import Path
import http.server
import json
import os
import select
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse

repo = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(repo / 'tests/native-performance'))
from host_display import find_marker

if len(sys.argv) != 2:
    raise SystemExit('usage: surf_native_pixels.py OWNED_PREPARED_IMAGE')
disk = Path(sys.argv[1]).resolve(strict=True)
reader = subprocess.run(['lsof', str(disk)], capture_output=True)
if reader.returncode != 1 or reader.stdout or reader.stderr:
    raise RuntimeError('image already open or reader state unknown')
logs = Path(tempfile.mkdtemp(prefix='native-pixels-', dir=repo / 'out'))
print('Logs: ' + str(logs), flush=True)
page = (repo / 'tests/alter-linux/surf-interactive.html').read_bytes()
expected = [('first-paint', 0x1256a1), ('focus', 0x237ca3), ('input', 0x3a9c57),
    ('click', 0xb53f6a), ('scroll', 0xbe8c19), ('top', 0x1256a1), ('navigation', 0x6d46a5)]
stage_index = 0
stage_lock = threading.Lock()
monitor_lock = threading.Lock()
event_lock = threading.Lock()
ready = threading.Event()
release = threading.Event()
finished = threading.Event()
closing = threading.Event()
observations = []
serial = logs / 'serial.log'
process = None

def event(value):
    with event_lock:
        with (logs / 'events.jsonl').open('a') as output:
            output.write(json.dumps(dict(host_ns=time.monotonic_ns(), **value)) + '\n')

def monitor(command=None):
    with monitor_lock:
        if command is not None:
            process.stdin.write(command.encode() + b'\n')
            process.stdin.flush()
        reply = b''
        deadline = time.monotonic() + 10
        while b'(qemu)' not in reply:
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not select.select([process.stdout], [], [], remaining)[0]:
                raise RuntimeError('monitor timeout')
            data = os.read(process.stdout.fileno(), 65536)
            if not data:
                raise RuntimeError('monitor closed')
            reply += data
        return reply

def screenshot(name):
    path = logs / name
    reply = monitor('screendump ' + str(path))
    if not path.is_file():
        raise RuntimeError('screenshot absent: ' + repr(reply))
    return path

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, message, *args):
        event(dict(request=self.path, status=message % args))

    def body(self, body, status=200, kind='text/plain'):
        self.send_response(status)
        self.send_header('Content-Length', str(len(body)))
        self.send_header('Content-Type', kind)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        global stage_index
        parsed = urllib.parse.urlsplit(self.path)
        if parsed.path == '/probe-ready':
            ready.set()
            if not release.wait(120) or closing.is_set():
                self.body(b'profile setup failed', 504)
                return
            self.body(b'profile-ready\n')
        elif parsed.path in ('/page', '/page2'):
            self.body(page, kind='text/html')
        elif parsed.path == '/paint':
            query = urllib.parse.parse_qs(parsed.query)
            try:
                stage = query['stage'][0]
                rgb = int(query['rgb'][0], 16)
            except (KeyError, ValueError):
                self.body(b'invalid stage', 400)
                return
            with stage_lock:
                if stage_index >= len(expected) or (stage, rgb) != expected[stage_index]:
                    self.body(b'out of order', 409)
                    return
                begin = time.monotonic_ns()
                stop = time.monotonic() + 30
                count = 0
                match = None
                first = None
                path = logs / ('paint-' + stage + '-working.ppm')
                try:
                    while time.monotonic() < stop and not closing.is_set():
                        path = screenshot(path.name)
                        count += 1
                        raw = path.read_bytes()
                        if first is None:
                            first = raw
                        match = find_marker(raw, rgb)
                        if match is not None:
                            break
                        closing.wait(0.025)
                    end = time.monotonic_ns()
                    if first is not None:
                        (logs / ('paint-' + stage + '-first.ppm')).write_bytes(first)
                    if match is not None:
                        path.rename(logs / ('paint-' + stage + '-visible.ppm'))
                    elif path.exists():
                        path.rename(logs / ('paint-' + stage + '-failed.ppm'))
                    entry = dict(stage=stage, rgb=rgb, captures=count, anchor=match,
                        request_ns=begin, observed_ns=end, observation_ns=end-begin)
                    observations.append(entry)
                    event(dict(paint=entry))
                    print('Native stage ' + stage + ': ' + json.dumps(entry), flush=True)
                    if match is None:
                        self.body(b'native pixels not observed', 504)
                        return
                    stage_index += 1
                    self.body(b'native-visible\n')
                except (OSError, RuntimeError, ValueError) as error:
                    event(dict(paint_error=str(error), stage=stage))
                    self.body(b'observation failed', 500)
        else:
            self.body(b'ok')

    def do_POST(self):
        size = int(self.headers.get('Content-Length', '0'))
        if self.path != '/report' or not 0 < size < 1024*1024:
            self.body(b'invalid report', 400)
            return
        body = self.rfile.read(size)
        if len(body) != size:
            self.body(b'incomplete report', 400)
            return
        (logs / 'guest.log').write_bytes(body)
        self.body(b'')
        finished.set()

def wait_for(predicate, seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError('QEMU exited')
        text = serial.read_text(errors='replace') if serial.exists() else ''
        if '[Nanami][ PANIC]' in text or 'FATAL FAULT' in text:
            raise RuntimeError('native fault')
        if predicate(text):
            return
        closing.wait(0.25)
    raise RuntimeError('guest timeout')

def type_command(command):
    keys = {' ': 'spc', '-': 'minus', '/': 'slash', '.': 'dot'}
    for char in command:
        monitor('sendkey ' + keys.get(char, char) + ' 40')
        closing.wait(0.15)
    monitor('sendkey ret 40')

def pointer(x, y, button=0):
    for _ in range(20):
        monitor('mouse_move -100 -100')
        closing.wait(0.03)
    while x or y:
        dx, dy = min(x, 100), min(y, 100)
        monitor(f'mouse_move {dx} {dy}')
        x -= dx
        y -= dy
        closing.wait(0.03)
    closing.wait(0.1)
    monitor(f'mouse_button {button}')
    closing.wait(0.1)

firmware = repo / 'spencer/a9nloader-rs/tools'
shutil.copyfile(firmware / 'OVMF_VARS.fd', logs / 'OVMF_VARS.fd')
command = ['qemu-system-x86_64', '-machine', 'hpet=on', '-cpu', 'max', '-smp', '4', '-m', '4G',
    '-display', 'none', '-serial', f'file:{serial}', '-monitor', 'stdio',
    '-monitor', f'unix:{logs / "monitor.sock"},server=on,wait=off',
    '-netdev', 'user,id=net0', '-device', 'virtio-net-pci,netdev=net0,addr=5,disable-legacy=off,disable-modern=on',
    '-drive', f'if=pflash,format=raw,readonly=on,file={firmware / "OVMF_CODE.fd"}',
    '-drive', f'if=pflash,format=raw,file={logs / "OVMF_VARS.fd"}',
    '-fw_cfg', 'name=opt/ovmf/X-PciMmio64Mb,string=0',
    '-device', 'qemu-xhci,id=xhci,addr=7,msi=off,msix=off',
    '-device', 'usb-kbd,bus=xhci.0,port=1',
    '-device', 'usb-mouse,bus=xhci.0,port=2',
    '-drive', f'if=none,id=disk,format=raw,snapshot=on,file={disk}',
    '-device', 'usb-storage,id=usb-root,drive=disk,bus=xhci.0,port=3,bootindex=1',
    '-no-reboot', '-no-shutdown']
server = http.server.ThreadingHTTPServer(('127.0.0.1', 18086), Handler)
thread = threading.Thread(target=server.serve_forever, daemon=True)
thread.start()
try:
    with (logs / 'qemu.log').open('w') as output:
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=output)
        try:
            monitor()
            wait_for(lambda text: 'initial render done' in text, 120)
            closing.wait(3)
            screenshot('boot.ppm')
            type_command('nanami-info display')
            closing.wait(1)
            screenshot('keyboard-setup.ppm')
            # Move the native Shell clear of the fb0 top-left marker, then keep
            # its title reachable while the (80,80) Linux window is raised.
            pointer(300, 90, 1)
            monitor('mouse_move -70 -58')
            closing.wait(0.2)
            monitor('mouse_button 0')
            closing.wait(0.5)
            screenshot('shell-position.ppm')
            print('Native keyboard/mouse setup completed', flush=True)
            type_command('negoto create --bundle /alter/linux/debian-desktop pixel-probe')
            closing.wait(2)
            pointer(100, 30, 1)
            monitor('mouse_button 0')
            type_command('negoto start pixel-probe')
            wait_for(lambda _: ready.is_set(), 180)
            print('Guest ready gate reached', flush=True)
            screenshot('ready.ppm')
            pointer(100, 30, 1)
            monitor('mouse_button 0')
            type_command('nanami-info display --profile start')
            closing.wait(1)
            screenshot('profile-start.ppm')
            print('Native profile start captured', flush=True)
            # The title's right edge contains maximize/close controls. Raise
            # using the unobscured body, keeping mode and viewport unchanged.
            pointer(850, 400, 1)
            monitor('mouse_button 0')
            closing.wait(0.5)
            release.set()
            print('Interactive fixture released; no further host input until report', flush=True)
            wait_for(lambda _: finished.is_set(), 300)
            print((logs / 'guest.log').read_text(), flush=True)
            screenshot('browser-finished.ppm')
            pointer(100, 30, 1)
            monitor('mouse_button 0')
            type_command('nanami-info display --profile stop')
            closing.wait(2)
            screenshot('profile-stop.ppm')
            (logs / 'observations.json').write_text(json.dumps(observations, indent=2))
            if stage_index != len(expected) or 'SURF-INTERACTIVE-STATUS=0' not in (logs / 'guest.log').read_text():
                raise RuntimeError('not all native display stages passed')
            print('NATIVE-PIXEL-GATE-PASS; review profile screenshots separately', flush=True)
        finally:
            closing.set()
            release.set()
            if process.poll() is None:
                try:
                    monitor('quit')
                except (OSError, RuntimeError):
                    pass
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    if process.poll() is None:
                        process.kill()
                    process.wait()
            print('Collected QEMU status=' + str(process.returncode), flush=True)
finally:
    closing.set()
    release.set()
    server.shutdown()
    server.server_close()
    thread.join()
