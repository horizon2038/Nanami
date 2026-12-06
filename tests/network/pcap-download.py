#!/usr/bin/env python3
"""Inspect IPv4 TCP download headers, including snaplen-limited QEMU captures.

Receive-to-ACK spans include receiver processing and reordering, not Internet
RTT. Repeated sequence/length pairs do not by themselves establish packet loss.
Mid-connection captures cannot establish negotiated window scaling.
"""
import argparse
import collections
import json
import pathlib
import statistics
import struct


def packets(stream):
    formats = {b'\xd4\xc3\xb2\xa1': ('<', 1e6), b'\xa1\xb2\xc3\xd4': ('>', 1e6),
               b'\x4d\x3c\xb2\xa1': ('<', 1e9), b'\xa1\xb2\x3c\x4d': ('>', 1e9)}
    header = stream.read(24)
    if len(header) != 24 or header[:4] not in formats:
        raise ValueError('Unsupported/truncated pcap header')
    endian, scale = formats[header[:4]]
    if struct.unpack_from(endian + 'I', header, 20)[0] != 1:
        raise ValueError('Expected Ethernet pcap link type')
    while record := stream.read(16):
        if len(record) != 16:
            raise ValueError('Truncated pcap record')
        seconds, fraction, size, _ = struct.unpack(endian + 'IIII', record)
        if size > 1024 * 1024:
            raise ValueError('Invalid pcap captured frame size')
        frame = stream.read(size)
        if len(frame) != size:
            raise ValueError('Truncated pcap frame')
        if len(frame) < 54 or frame[12:14] != b'\x08\x00' or frame[23] != 6:
            continue
        ihl = (frame[14] & 15) * 4
        total = struct.unpack_from('!H', frame, 16)[0]
        tcp = 14 + ihl
        if frame[14] >> 4 != 4 or ihl < 20 or total < ihl + 20 or len(frame) < tcp + 20:
            continue
        if struct.unpack_from('!H', frame, 20)[0] & 0x3fff:
            continue
        length = (frame[tcp + 12] >> 4) * 4
        if length < 20 or ihl + length > total or len(frame) < tcp + length:
            continue
        source, destination, sequence, ack = struct.unpack_from('!HHII', frame, tcp)
        yield dict(time=seconds + fraction / scale, src=tuple(frame[26:30]),
                   dst=tuple(frame[30:34]), sport=source, dport=destination,
                   seq=sequence, ack=ack, flags=frame[tcp + 13],
                   window=struct.unpack_from('!H', frame, tcp + 14)[0],
                   payload=total - ihl - length, options=frame[tcp + 20:tcp + length])


def window_scale(options):
    offset = 0
    while offset < len(options):
        kind = options[offset]
        if kind == 0:
            break
        if kind == 1:
            offset += 1
            continue
        if offset + 2 > len(options):
            raise ValueError('Truncated TCP option')
        size = options[offset + 1]
        if size < 2 or offset + size > len(options):
            raise ValueError('Invalid TCP option length')
        if kind == 3:
            if size != 3:
                raise ValueError('Invalid TCP window-scale option')
            return min(options[offset + 2], 14)
        offset += size
    return None


def distance(end, start):
    return ((end - start + (1 << 31)) % (1 << 32)) - (1 << 31)


def distribution(values):
    if not values:
        return None
    values = sorted(values)
    return dict(samples=len(values), p50=statistics.median(values),
                p95=values[min(len(values) - 1, int(len(values) * 0.95))], max=values[-1])


def summarize(stream, ports=(80, 443)):
    flows = {}
    for packet in packets(stream):
        server = packet['sport'] in ports
        if not server and packet['dport'] not in ports:
            continue
        if server:
            key = (packet['dst'], packet['dport'], packet['src'], packet['sport'])
        else:
            key = (packet['src'], packet['sport'], packet['dst'], packet['dport'])
        syn = packet['flags'] & 2 != 0
        if not server and syn and (key not in flows or flows[key].get('isn') != packet['seq']):
            # A reused client tuple starts a new connection; retain the old one.
            if key in flows:
                flows[(*key, len(flows))] = flows.pop(key)
            flows[key] = dict(isn=packet['seq'])
        flow = flows.setdefault(key, {})
        flow.setdefault('address', key)
        flow.setdefault('pending', [])
        flow.setdefault('seen', set())
        flow.setdefault('ack_ms', [])
        flow.setdefault('windows', [])
        flow.setdefault('counts', collections.Counter())
        flow['counts']['server_frames' if server else 'client_frames'] += 1
        if syn:
            flow.setdefault('server_syn' if server else 'client_syn', packet['time'])
            flow['server_scale' if server else 'client_scale'] = window_scale(packet['options'])
        if server and packet['payload']:
            flow['counts']['server_payload_bytes_including_repeats'] += packet['payload']
            segment = (packet['seq'], packet['payload'])
            if segment in flow['seen']:
                flow['counts']['repeated_data_ranges'] += 1
            else:
                flow['seen'].add(segment)
                end = (packet['seq'] + packet['payload']) % (1 << 32)
                flow['pending'].append((end, packet['time']))
        if not server and packet['flags'] & 16:
            if not syn:
                flow['windows'].append(packet['window'])
            retained = []
            for end, received in flow['pending']:
                if distance(packet['ack'], end) >= 0:
                    flow['ack_ms'].append((packet['time'] - received) * 1000)
                else:
                    retained.append((end, received))
            flow['pending'] = retained
    rows = []
    for flow in flows.values():
        client, client_port, server, server_port = flow['address']
        windows = flow['windows']
        shift = None
        if 'client_scale' in flow and 'server_scale' in flow:
            shift = flow['client_scale'] or 0
            if flow['server_scale'] is None:
                shift = 0
        row = dict(client=f"{'.'.join(map(str, client))}:{client_port}",
                   server=f"{'.'.join(map(str, server))}:{server_port}",
                   counts=dict(flow['counts']), receive_to_cumulative_ack_ms=distribution(flow['ack_ms']),
                   data_ranges_not_acked_in_capture=len(flow['pending']), receive_window_shift=shift)
        if windows:
            row['receive_window_raw'] = dict(min=min(windows), max=max(windows),
                                             zero_samples=windows.count(0))
            if shift is not None:
                row['receive_window_bytes'] = dict(min=min(windows) << shift, max=max(windows) << shift)
        if 'client_syn' in flow and 'server_syn' in flow:
            row['syn_to_synack_ms'] = (flow['server_syn'] - flow['client_syn']) * 1000
        rows.append(row)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('pcap', type=pathlib.Path)
    parser.add_argument('--port', type=int, action='append', help='server port; defaults to 80 and 443')
    args = parser.parse_args()
    with args.pcap.open('rb') as stream:
        print(json.dumps(summarize(stream, args.port or (80, 443)), indent=2))


if __name__ == '__main__':
    main()
