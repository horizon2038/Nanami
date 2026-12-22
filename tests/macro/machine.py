"""Two guest boot paths with identical disk, networking and CPU pinning."""
import base64
import json
import os
from pathlib import Path
import shutil
import socket
import struct
import subprocess as sp
import sys
import tempfile
import time

from reference import ROOT, HERE, sha
import host_cpu
import pressure
sys.path.insert(0, str(HERE.parent/'native-performance'))
from syscall_latency import pinned_vm, kvm_tsc_hz

FIELDS = ('index','wait_status','start_ticks','end_ticks','start_ns','end_ns',
          'apic_start','apic_end','user_us','system_us','maxrss_kib','minor_faults',
          'major_faults','voluntary_switches','involuntary_switches','in_blocks','out_blocks')


def header(stream):
    line = stream.readline(1024)
    if not line.endswith(b'\n'):
        raise ValueError(f'Incomplete guest message {line[:120]!r}')
    return line.decode('ascii').rstrip().split()


def disk_snapshot(call):
    return next(entry['stats'] for entry in call('query-blockstats') if entry['device']=='disk')


def scope_packet(stream, hz=None, bounds=None):
    tag, size = header(stream)
    if tag!='SCOPE' or size not in ('0','8272'):
        raise ValueError('unexpected scope size')
    if size=='0':
        return None
    packet = stream.read(8272)
    if len(packet)!=8272:
        raise EOFError('truncated scope')
    magic,epoch,mode,start,stop,valid,slots,clock,*data = struct.unpack('<1034Q',packet)
    if (magic!=0x00315043534e414e or not epoch or mode!=1 or stop<start or
            valid!=1 or slots!=513):
        raise ValueError('invalid scope or timing source')
    if clock!=2:
        if not hz or clock!=(hz<<8 | 3) or bounds is None:
            raise ValueError('unverified scope TSC frequency')
        first,last = (tick*1_000_000_000//hz for tick in bounds)
        if not start <= first < last <= stop:
            raise ValueError('scope does not enclose guest TSC interval')
    totals = {}
    for i,(calls,ns) in enumerate(zip(data[::2],data[1::2])):
        if (not calls and ns) or ns>stop-start:
            raise ValueError('inconsistent scope totals')
        if calls:
            totals[str(i)] = dict(calls=calls,elapsed_ns=ns)
    return dict(epoch=epoch,clock=clock,start_ns=start,stop_ns=stop,syscalls=totals,
                packet=base64.b64encode(packet).decode('ascii'))


def receive(stream, system, hz, record, limit, timeout, conn, serial, profile_call, threads=None):
    ready = header(stream)
    if ready not in (['READY','1'],['READY','2']):
        raise ValueError('wrong agent version')
    record['agent_protocol'] = int(ready[1])
    record['ready_monotonic_ns'] = time.monotonic_ns()
    samples = record['samples']
    # The first command can reach the guest kernel before the host reads
    # READY. Retain the boot prefix so a one-shot ENOSYS log cannot be lost.
    previous = 0
    for index in range(limit):
        if header(stream) != ['BEGIN',str(index)]:
            raise ValueError(f'expected launch {index}')
        start = time.monotonic_ns()
        if profile_call:
            first_cpu = host_cpu.snapshot(threads) if threads else None
            initial = disk_snapshot(profile_call)
        conn.settimeout(timeout)
        mark, *numbers = header(stream)
        stop = time.monotonic_ns()
        if profile_call and threads:
            last_cpu = host_cpu.snapshot(threads)
        row = dict(zip(FIELDS, map(int,numbers),strict=True))
        if mark != 'END' or row['index'] != index:
            raise ValueError('lost timing interval')
        if profile_call:
            final = disk_snapshot(profile_call)
            if threads:
                row['host_threads'] = host_cpu.interval(first_cpu,last_cpu)
            row['disk'] = {key:final[key]-value for key,value in initial.items()
                           if key.endswith(('_operations','_total_time_ns','_bytes')) and type(value)==int}
        offset = serial.stat().st_size
        row['serial_bytes'] = [previous,offset]
        previous = offset
        row['host_elapsed_ns'] = stop-start
        row['monotonic_ns'] = row['end_ns']-row['start_ns']
        ticks = row['end_ticks'] - row['start_ticks']
        row['elapsed_ns'] = round(ticks*1e9/hz) if hz else row['monotonic_ns']
        status = row['wait_status']
        row['exit_code'] = os.waitstatus_to_exitcode(status) if status >= 0 else None
        if system == 'Alter/Linux':
            # wait4 deliberately returns an all-zero rusage on this implementation.
            for key in FIELDS[8:]:
                row[key] = None
        samples.append(row)
        for name in ('stdout','stderr'):
            tag,total,used = header(stream)
            if tag!='FILE' or not 0 <= int(used) <= min(4096,int(total)):
                raise ValueError('invalid output lengths')
            payload = stream.read(int(used))
            if len(payload) != int(used):
                raise EOFError('short guest output')
            row[name] = dict(size=int(total),truncated=int(used)!=int(total),
                             base64=base64.b64encode(payload).decode('ascii'))
        if ready[1]=='2':
            row['scope'] = scope_packet(stream,hz,(row['start_ticks'],row['end_ticks']))
    if header(stream) != ['DONE']:
        raise ValueError('guest did not finish')
    record['done_monotonic_ns'] = time.monotonic_ns()


def boot(system, inputs, image, path, *, accel, cpus, count, timeout=120, helper=2, profile=False):
    if system not in ('Linux','Alter/Linux') or accel not in ('kvm','tcg'):
        raise ValueError('unsupported guest')
    if not cpus or helper in cpus or len(set(cpus))!=len(cpus):
        raise ValueError('invalid CPU assignment')
    path.mkdir(parents=True)
    overlay = path/'disk.qcow2'
    serial = path/'serial.log'
    firmware = ROOT/'spencer/a9nloader-rs/tools'
    variables = path/'vars.fd'
    result = dict(system=system,accel=accel,vcpu_host_affinity=cpus,helper=helper,
                  samples=[],status='error',timeout_s=timeout,memory_mib=4096)
    sp.run(['qemu-img','create','-q','-f','qcow2','-F','raw','-b',image,overlay],check=True)
    with tempfile.TemporaryDirectory(prefix='macro-') as tmp, socket.socket() as listener:
        sock = Path(tmp)/'qmp'
        listener.setsockopt(socket.SOL_SOCKET,socket.SO_REUSEADDR,1)
        listener.bind(('127.0.0.1',18092))
        listener.listen(1)
        command = ['qemu-system-x86_64','-machine','hpet=on,i8042=off',
                   '-cpu','host' if accel=='kvm' else 'max','-accel',accel,
                   '-smp',f'{len(cpus)},sockets=1,cores={len(cpus)},threads=1',
                   '-m','4G','-display','none','-no-reboot','-S',
                   '-qmp',f'unix:{sock},server=on,wait=off','-serial',f'file:{serial}',
                   '-netdev','user,id=net0',
                   '-device','virtio-net-pci,netdev=net0,addr=5,disable-legacy=off,disable-modern=on',
                   '-drive',f'if=none,id=disk,format=qcow2,file={overlay},cache=writeback',
                   '-device','ich9-ahci,id=ahci,addr=3',
                   '-device','ide-hd,drive=disk,bus=ahci.0,bootindex=1']
        if system=='Linux':
            command += ['-kernel',str(inputs/'vmlinuz'),'-initrd',str(inputs/'initrd'),
                        '-append','quiet console=ttyS0,115200 rdinit=/init net.ifnames=0 panic=-1']
        else:
            shutil.copyfile(firmware/'OVMF_VARS.fd',variables)
            command += ['-fw_cfg','name=opt/ovmf/X-PciMmio64Mb,string=0',
                        '-drive',f'if=pflash,format=raw,readonly=on,file={firmware}/OVMF_CODE.fd',
                        '-drive',f'if=pflash,format=raw,file={variables}']
        result['command'] = command
        result['host_pressure'] = dict(before=pressure.snapshot())
        vm = None
        try:
            with (path/'qemu.log').open('wb') as log:
                vm = sp.Popen(['taskset','-c',str(helper),*command],stderr=log,
                              stdout=log,stdin=sp.DEVNULL)
                deadline = time.monotonic()+30
                while not sock.exists() and time.monotonic()<deadline and vm.poll() is None:
                    time.sleep(.02)
                with pinned_vm(sock,cpus,accel) as call:
                    result['cache'] = next(b['inserted']['cache'] for b in call('query-block')
                                           if b['device']=='disk')
                    if not result['cache']['writeback'] or result['cache']['no-flush']:
                        raise RuntimeError('unexpected disk writeback')
                    hz = kvm_tsc_hz(call) if accel=='kvm' else None
                    if accel=='kvm' and not hz:
                        raise RuntimeError('no KVM TSC frequency')
                    result['tsc_hz'] = hz
                    threads = host_cpu.qemu_threads(vm.pid,call) if profile else None
                    result['boot_monotonic_ns'] = time.monotonic_ns()
                    call('cont')
                    deadline = time.monotonic()+timeout
                    listener.settimeout(.5)
                    while True:
                        if vm.poll() is not None:
                            raise RuntimeError(f'QEMU exited with status {vm.returncode}')
                        if time.monotonic()>deadline:
                            raise TimeoutError('boot or agent connection')
                        try:
                            conn,_ = listener.accept()
                            break
                        except socket.timeout:
                            if serial.exists():
                                with serial.open('rb') as log:
                                    log.seek(max(0,serial.stat().st_size-4096))
                                    if b'[Nanami][ PANIC]' in log.read():
                                        raise RuntimeError('Nanami panic before agent connection')
                    with conn,conn.makefile('rb') as stream:
                        conn.settimeout(timeout)
                        receive(stream,system,hz,result,count,timeout,conn,serial,call if profile else None,threads)
                    if os.sched_getaffinity(vm.pid)!={helper}:
                        raise RuntimeError('helper affinity lost')
                    result['blockstats'] = call('query-blockstats')
                result['affinity_verified'] = True
                result['status'] = 'completed'
        except Exception as exc:
            result['error'] = repr(exc)
            result['timeout'] = isinstance(exc,TimeoutError)
        finally:
            if vm and vm.poll() is None:
                vm.terminate()
                try:
                    vm.wait(timeout=30)
                except sp.TimeoutExpired:
                    vm.kill()
                    vm.wait()
            result['stop_monotonic_ns'] = time.monotonic_ns()
            result['host_pressure']['after'] = pressure.snapshot()
            if serial.exists():
                result['serial_sha256'] = sha(serial)
                payload = serial.read_bytes()
                lines = payload.decode(errors='replace').splitlines()
                if profile and b'[ext2.pressure]' in payload:
                    # A serial line can cross a command boundary. Keep the
                    # complete records, including startup and final sync.
                    result['ext2_pressure'] = [s for s in lines if '[ext2.pressure]' in s]
                for event in result['samples']:
                    start,end = event['serial_bytes']
                    if profile:
                        event['profile'] = [s for s in payload[start:end].decode(errors='replace').splitlines()
                                            if any(tag in s for tag in ('alter.', '[fork.profile]', '[exec.profile]', '[exec.drop.profile]', '[reap.profile]'))]
                    event['unsupported'] = [s[:400] for s in payload[start:end].decode(errors='replace').splitlines()
                                            if 'unsupported syscall' in s or 'ENOSYS' in s]
                result['diagnostics'] = [s[:480] for s in lines if any(w in s.lower() for w in
                    ('unimplemented','unsupported syscall','syscall fallback','fatal fault','panic','fatal signal=',
                     'first alpha construction:', 'receiver setup failed','enosys','kernel: a9n','[alter.profile]'))]
            (path/'boot.json').write_text(json.dumps(result,allow_nan=False,indent=2)+'\n')
            variables.unlink(missing_ok=True)
            overlay.unlink()
    return result
