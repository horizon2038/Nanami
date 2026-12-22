import os
import socket
import unittest
from network import origin, complete


class Network(unittest.TestCase):
    def test_only_one_exact_download_counts(self):
        for path in ('/records','/unrelated'):
            body = b'abc'*32768
            with origin(body,min(os.sched_getaffinity(0)),('127.0.0.1',0)) as server:
                with socket.create_connection(tuple(server['endpoint']),timeout=2) as conn:
                    conn.sendall(f'GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n'.encode())
                    with conn.makefile('rb') as stream:
                        received = stream.read()
            self.assertEqual(complete(server,1),path=='/records')
            self.assertFalse(complete(server,2))
            if path=='/records':
                self.assertEqual(received.split(b'\r\n\r\n',1)[1],body)
            else:
                self.assertFalse(received)

    def test_guest_listener_and_readiness_precede_the_only_get(self):
        from applications import http_case
        from workloads import Case, digest, pipeline, plan
        import subprocess
        case = http_case(Case,pipeline,digest,b'example')
        _,events = plan({'http-transfer':case},0,1)
        self.assertEqual([e['phase'] for e in events],['setup','setup','timed','verify','verify'])
        self.assertIn('nginx -c',events[0]['argv'][-1])
        self.assertIn('http-check.log',events[1]['argv'][-1])
        self.assertEqual(events[2]['expected_stdout'],'200 7')
        self.assertEqual(events[3]['expected_stdout'],digest(b'example','download'))
        for event in events:
            if event['argv'][0]=='/usr/bin/bash':
                subprocess.run(['bash','-n','-c',event['argv'][-1]],check=True)
