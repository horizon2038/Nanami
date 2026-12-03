#!/usr/bin/env python3
"""Summarize first-request TCP timing from an Ethernet pcap (not an RPS test).

Packet repeats do not by themselves locate packet loss. Keep-Alive flows are
counted once: only their first GET/HEAD and first HTTP response are timed.
"""
import argparse
import collections
import pathlib
import statistics
import struct


def summarize(data, port=80):
    formats = {b'\xd4\xc3\xb2\xa1': ('<', 1e6), b'\xa1\xb2\xc3\xd4': ('>', 1e6),
               b'\x4d\x3c\xb2\xa1': ('<', 1e9), b'\xa1\xb2\x3c\x4d': ('>', 1e9)}
    if len(data) < 24 or data[:4] not in formats:
        raise ValueError('Unsupported/truncated pcap header')
    endian, scale = formats[data[:4]]
    if struct.unpack_from(endian + 'I', data, 20)[0] != 1:
        raise ValueError('Expected Ethernet pcap link type')
    cursor = 24
    flows = {}
    latest = {}
    counts = collections.Counter()
    while cursor < len(data):
        if cursor + 16 > len(data):
            raise ValueError('Truncated pcap record')
        sec, fraction, size, _ = struct.unpack_from(endian + 'IIII', data, cursor)
        cursor += 16
        frame = data[cursor:cursor + size]
        cursor += size
        if len(frame) != size:
            raise ValueError('Truncated pcap frame')
        if len(frame) < 54 or frame[12:14] != b'\x08\x00' or frame[23] != 6 or frame[14] >> 4 != 4:
            continue
        ihl = (frame[14] & 15) * 4
        total = struct.unpack_from('!H', frame, 16)[0]
        tcp = 14 + ihl
        if ihl < 20 or total < ihl + 20 or len(frame) < 14 + total:
            continue
        if struct.unpack_from('!H', frame, 20)[0] & 0x3fff:
            continue
        source, destination, sequence, _ = struct.unpack_from('!HHII', frame, tcp)
        header = (frame[tcp + 12] >> 4) * 4
        if header < 20 or ihl + header > total or port not in (source, destination):
            continue
        server = source == port
        client_ip = frame[30:34] if server else frame[26:30]
        server_ip = frame[26:30] if server else frame[30:34]
        client_port = destination if server else source
        address = (client_ip, client_port, server_ip)
        flags = frame[tcp + 13]
        payload = frame[tcp + header:14 + total]
        now = sec + fraction / scale
        counts['server_frames' if server else 'client_frames'] += 1
        if not server and flags & 2 and not flags & 16:
            key = (address, sequence)
            flow = flows.setdefault(key, {'client': '.'.join(map(str, client_ip)),
                'port': client_port, 'syn': now, 'syn_count': 0, 'request_count': 0})
            latest[address] = key
            flow['syn_count'] += 1
        if address not in latest:
            continue
        flow = flows[latest[address]]
        if server and flags & 2:
            flow.setdefault('syn_ack', now)
        if not server and payload.startswith((b'GET ', b'HEAD ')):
            flow.setdefault('request', now)
            flow.setdefault('request_seq', sequence)
            if sequence == flow['request_seq']:
                flow['request_count'] += 1
        if server and payload.startswith(b'HTTP/'):
            flow.setdefault('response', now)
    return list(flows.values()), counts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('pcap', type=pathlib.Path)
    parser.add_argument('--port', type=int, default=80)
    args = parser.parse_args()
    rows, counts = summarize(args.pcap.read_bytes(), args.port)
    print('frames:', dict(counts), 'flows:', len(rows))
    for start, end in [('syn', 'syn_ack'), ('request', 'response')]:
        values = sorted((r[end] - r[start]) * 1000 for r in rows if start in r and end in r)
        if values:
            print(f'{start}->{end} ms: count={len(values)} p50={statistics.median(values):.3f}'
                  f' p99={values[min(len(values)-1, int(len(values)*0.99))]:.3f} max={values[-1]:.3f}')
    print('repeated SYNs:', sum(max(0, r['syn_count'] - 1) for r in rows),
          'repeated first GET/HEAD:', sum(max(0, r['request_count'] - 1) for r in rows))
    slow = sorted((r for r in rows if 'syn_ack' in r), key=lambda r: r['syn_ack'] - r['syn'])[-5:]
    for row in slow:
        print(f"slow handshake: {row['client']}:{row['port']} syn_count={row['syn_count']}"
              f" syn_ack_ms={(row['syn_ack']-row['syn'])*1000:.3f}")


if __name__ == '__main__':
    main()
