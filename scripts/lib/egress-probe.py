#!/usr/bin/env python3
"""What scripts/smoke-egress.sh runs inside a guest. Standard library only,
because the image has nothing else. Each command prints one line.

  proxy METHOD TARGET   a raw request to the proxy; prints its status and body
  fetch URL             through the environment's proxy, as a program would
  tcp HOST PORT         open, refused or timeout, ignoring any proxy
  dns NAME              resolved, or failed
  hold NAME PORT        opens a tunnel, then waits for it to close
"""
import os
import socket
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

TIMEOUT = 15


def proxy_address():
    parsed = urllib.parse.urlparse(os.environ["https_proxy"])
    return parsed.hostname, parsed.port


def read_answer(sock):
    data = b""
    try:
        while True:
            chunk = sock.recv(4096)
            if not chunk:
                break
            data += chunk
            if b"\r\n\r\n" in data and data.startswith(b"HTTP/1.1 200 Connection"):
                break
    except OSError:
        pass
    return data.decode("utf-8", "replace")


def request(method, target):
    host = urllib.parse.urlparse(target).hostname if method != "CONNECT" else target.rsplit(":", 1)[0]
    head = f"{method} {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    return head.encode()


def proxy(method, target):
    with socket.create_connection(proxy_address(), timeout=TIMEOUT) as sock:
        sock.sendall(request(method, target))
        answer = read_answer(sock)
    head, _, body = answer.partition("\r\n\r\n")
    status = head.split(" ")[1] if " " in head else "none"
    print(f"{status} {' '.join(body.split())}".strip())


def fetch(url):
    try:
        with urllib.request.urlopen(url, timeout=TIMEOUT) as answer:
            print(answer.status)
    except urllib.error.HTTPError as err:
        print(err.code)
    except OSError as err:
        print(f"failed {err}")


def tcp(host, port):
    started = time.monotonic()
    try:
        socket.create_connection((host, int(port)), timeout=5).close()
        outcome = "open"
    except ConnectionRefusedError:
        outcome = "refused"
    except OSError as err:
        unreachable = "unreachable" in str(err).lower()
        outcome = "unreachable" if unreachable else "timeout"
    print(f"{outcome} {time.monotonic() - started:.1f}")


def dns(name):
    try:
        socket.getaddrinfo(name, 443, type=socket.SOCK_STREAM)
        print("resolved")
    except OSError as err:
        print(f"failed {err}")


def hold(name, port):
    with socket.create_connection(proxy_address(), timeout=TIMEOUT) as sock:
        sock.sendall(request("CONNECT", f"{name}:{port}"))
        answer = read_answer(sock)
        if not answer.startswith("HTTP/1.1 200"):
            print(f"not-established {answer[:40]!r}", flush=True)
            return
        print("established", flush=True)
        sock.settimeout(None)
        try:
            while sock.recv(4096):
                pass
        except OSError:
            pass
    print("closed", flush=True)


COMMANDS = {"proxy": proxy, "fetch": fetch, "tcp": tcp, "dns": dns, "hold": hold}

if __name__ == "__main__":
    if len(sys.argv) < 2 or sys.argv[1] not in COMMANDS:
        sys.exit(__doc__)
    COMMANDS[sys.argv[1]](*sys.argv[2:])
