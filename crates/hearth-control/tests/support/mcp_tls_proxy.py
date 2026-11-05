"""Loopback TLS proxy for the MCP HTTPS integration test."""
import select
import socket
import socketserver
import ssl
import sys

context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(sys.argv[1], sys.argv[2])
upstream_port = int(sys.argv[3])


class Handler(socketserver.BaseRequestHandler):
    def handle(self):
        try:
            with context.wrap_socket(self.request, server_side=True) as client:
                with socket.create_connection(("127.0.0.1", upstream_port), timeout=5) as server:
                    while True:
                        ready, _, _ = select.select([client, server], [], [], 10)
                        if not ready:
                            return
                        for source in ready:
                            data = source.recv(65536)
                            if not data:
                                return
                            (server if source is client else client).sendall(data)
        except (OSError, ssl.SSLError):
            return


class Server(socketserver.ThreadingTCPServer):
    daemon_threads = True
    allow_reuse_address = True


with Server(("127.0.0.1", 0), Handler) as listener:
    print(listener.server_address[1], flush=True)
    listener.serve_forever()
