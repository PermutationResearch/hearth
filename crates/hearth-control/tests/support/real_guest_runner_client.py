#!/usr/bin/env python3
"""SSH fixture adapter to a disposable guest's actual sandbox runner."""
import ipaddress
import json
import socket
import sys


def main():
    host, port = sys.argv[1], int(sys.argv[2])
    if not ipaddress.ip_address(host).is_loopback:
        raise ValueError('runner relay must be on loopback')
    request = json.load(sys.stdin)
    payload = json.dumps({'op': 'runner', 'request': request}).encode()
    with socket.create_connection((host, port), timeout=30) as stream:
        stream.sendall(payload)
        stream.shutdown(socket.SHUT_WR)
        response = bytearray()
        while chunk := stream.recv(65536):
            response.extend(chunk)
            if len(response) > 16 * 1024 * 1024:
                raise ValueError('runner relay response exceeds limit')
    result = json.loads(response)
    if result.get('ok') is not True:
        raise RuntimeError(result.get('error', 'runner relay refused request'))
    json.dump(result['result'], sys.stdout, separators=(',', ':'))


try:
    main()
except Exception as error:
    print(f'real guest runner fixture failed: {error}', file=sys.stderr)
    sys.exit(1)
