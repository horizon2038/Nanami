#!/usr/bin/env python3
"""Loopback peer for tests/alter-linux/epoll-tcp-reset.c."""
import socket
import struct
import sys


def serve(port):
    with socket.create_server(("127.0.0.1", port)) as listener:
        listener.settimeout(180)
        for _ in range(2):
            connection, _ = listener.accept()
            with connection:
                connection.settimeout(5)
                if connection.recv(1) != b"!":
                    raise ValueError("expected reset test marker")
                connection.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER,
                                      struct.pack("ii", 1, 0))


if __name__ == "__main__":
    serve(int(sys.argv[1]))
