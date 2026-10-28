"""Logs every TCP connection and UDP datagram that reaches ADDRESS:PORT.

A TCP peer gets a minimal HTTP 200, so a request that got through finishes.
Usage: listener.py ADDRESS PORT LOG
"""
import socket
import sys
import threading

address, port, path = sys.argv[1], int(sys.argv[2]), sys.argv[3]
lock = threading.Lock()


def record(line):
    with lock, open(path, "a") as f:
        f.write(line + "\n")


def tcp():
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind((address, port))
    s.listen(64)
    while True:
        conn, peer = s.accept()
        conn.settimeout(2)
        try:
            first = conn.recv(4096).split(b"\r\n", 1)[0].decode(errors="replace")
        except OSError:
            first = ""
        record(f"tcp {peer[0]} {first}")
        try:
            conn.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\nok")
        except OSError:
            pass
        conn.close()


def udp():
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind((address, port))
    while True:
        data, peer = s.recvfrom(65535)
        record(f"udp {peer[0]} {len(data)} bytes")


threading.Thread(target=tcp, daemon=True).start()
udp()
