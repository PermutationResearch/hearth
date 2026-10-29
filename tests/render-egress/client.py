"""Sends one page to the renderer socket and prints the reply (JSON).

The page's {{IP}}, {{PORT}} and {{PROBE}} are filled in first.
Usage: client.py SOCKET PAGE IP PORT PROBE SCHEME[,SCHEME]
"""
import json
import socket
import struct
import sys

sock_path, page, ip, port, probe, schemes = sys.argv[1:7]
html = open(page).read().replace("{{IP}}", ip).replace("{{PORT}}", port).replace("{{PROBE}}", probe)
body = json.dumps({"html": html, "width": 728, "schemes": schemes.split(",")}).encode()
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.settimeout(90)
s.connect(sock_path)
s.sendall(struct.pack(">I", len(body)) + body)


def exactly(n):
    buf = b""
    while len(buf) < n:
        chunk = s.recv(n - len(buf))
        if not chunk:
            raise SystemExit(f"the renderer closed the connection after {len(buf)} of {n} bytes")
        buf += chunk
    return buf


(n,) = struct.unpack(">I", exactly(4))
print(exactly(n).decode())
