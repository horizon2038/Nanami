"""Test-only Ethernet relay: lose one TLS packet on the second HTTPS flow.

The first flow belongs to curl; the second is apt in debian-tools.sh. All other
frames pass unchanged. QEMU's redirector reinjects after the same netfilter.
"""
import json
import socket
import struct
import threading


class DropOnce:
    def __init__(self):
        self.flows = {}
        self.lost = None
        self.recovered = False

    def drop(self, frame):
        if len(frame) < 54 or frame[12:14] != b"\x08\x00" or frame[23] != 6:
            return False
        ihl = (frame[14] & 15) * 4
        total = int.from_bytes(frame[16:18], "big")
        tcp = 14 + ihl
        if ihl < 20 or 14 + total > len(frame) or tcp + 20 > 14 + total:
            return False
        if int.from_bytes(frame[tcp + 2:tcp + 4], "big") != 443:
            return False
        header = (frame[tcp + 12] >> 4) * 4
        if header < 20 or tcp + header > 14 + total:
            return False
        key = (frame[26:34], frame[tcp:tcp + 4])
        if frame[tcp + 13] & 2 and key not in self.flows:
            self.flows[key] = len(self.flows) + 1
        data = frame[tcp + header:14 + total]
        seq = int.from_bytes(frame[tcp + 4:tcp + 8], "big")
        if self.flows.get(key) == 2 and data and self.lost is None:
            self.lost = (key, seq, data)
            return True
        if self.lost == (key, seq, data):
            self.recovered = True
        return False


class Relay:
    def __init__(self, forward=None):
        self.stop = threading.Event()
        self.dropper = DropOnce()
        self.forward = forward
        self.error = None
        self.listeners = []
        self.clients = []
        for _ in range(2):
            listener = socket.socket()
            listener.bind(("127.0.0.1", 0))
            listener.listen(1)
            listener.settimeout(0.5)
            self.listeners.append(listener)
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.thread.start()

    def arguments(self):
        arguments = []
        for name, listener in zip(["loss-out", "loss-in"], self.listeners):
            port = listener.getsockname()[1]
            arguments += ["-chardev", f"socket,id={name},host=127.0.0.1,port={port}"]
        # RX is relative to the user-net backend: frames from guest to SLIRP.
        return arguments + ["-object", "filter-redirector,id=loss,netdev=net0,queue=rx,outdev=loss-out,indev=loss-in"]

    def accept(self, listener):
        while not self.stop.is_set():
            try:
                client, _ = listener.accept()
                client.settimeout(0.5)
                self.clients.append(client)
                return client
            except socket.timeout:
                continue
        raise EOFError()

    def receive(self, client, length):
        data = bytearray()
        while len(data) < length and not self.stop.is_set():
            try:
                part = client.recv(length - len(data))
            except socket.timeout:
                continue
            if not part:
                raise EOFError()
            data.extend(part)
        if len(data) != length:
            raise EOFError()
        return bytes(data)

    def run(self):
        try:
            outgoing = self.accept(self.listeners[0])
            incoming = self.accept(self.listeners[1])
            while not self.stop.is_set():
                header = self.receive(outgoing, 4)
                length, = struct.unpack("!I", header)
                if not 1 <= length <= 65536:
                    raise ValueError(f"invalid Ethernet frame length: {length}")
                frame = self.receive(outgoing, length)
                if self.forward is not None:
                    for forwarded in self.forward(frame):
                        incoming.sendall(struct.pack("!I", len(forwarded)) + forwarded)
                elif not self.dropper.drop(frame):
                    incoming.sendall(header + frame)
        except EOFError:
            pass
        except (OSError, ValueError) as error:
            if not self.stop.is_set():
                self.error = str(error)

    def assert_recovered(self):
        if self.error or self.dropper.lost is None or not self.dropper.recovered:
            raise AssertionError(f"TLS loss was not recovered: {self.error}; lost={self.dropper.lost is not None}")

    def close(self, path):
        self.stop.set()
        for client in self.clients:
            try:
                client.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            client.close()
        for listener in self.listeners:
            listener.close()
        self.thread.join(timeout=2)
        path.write_text(json.dumps(dict(dropped=self.dropper.lost is not None,
                                        retransmitted=self.dropper.recovered, error=self.error), indent=2) + "\n")
