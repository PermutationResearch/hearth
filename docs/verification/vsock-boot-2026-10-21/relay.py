#!/usr/bin/env python3
"""An ssh ProxyCommand into a guest over Firecracker's vsock socket.

    relay.py <vsock socket> <port>

The host side of the handshake, as hearth-host's `vsock::connect` does it:
send `CONNECT <port>`, read one `OK <host port>` line byte by byte (anything
after it belongs to the guest), then carry stdin and stdout until the guest
closes.
"""
import os
import socket
import sys
import threading


def main():
    path, port = sys.argv[1], int(sys.argv[2])
    stream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    stream.connect(path)
    stream.sendall(f"CONNECT {port}\n".encode())
    line = b""
    while len(line) < 64:
        byte = stream.recv(1)
        if not byte:
            sys.exit(f"the guest is not listening on vsock port {port}")
        if byte == b"\n":
            break
        line += byte
    if not line.startswith(b"OK "):
        sys.exit(f"unexpected vsock reply {line!r}")

    def to_guest():
        while True:
            chunk = os.read(0, 32 * 1024)
            if not chunk:
                break
            stream.sendall(chunk)
        stream.shutdown(socket.SHUT_WR)

    threading.Thread(target=to_guest, daemon=True).start()
    while True:
        chunk = stream.recv(32 * 1024)
        if not chunk:
            break
        os.write(1, chunk)


main()
