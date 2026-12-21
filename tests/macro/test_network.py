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
