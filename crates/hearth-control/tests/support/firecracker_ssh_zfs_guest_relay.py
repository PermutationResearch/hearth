#!/usr/bin/env python3
"""Disposable guest-only relay for exercising real ZFS host RPCs."""
import json
import os
from pathlib import Path
import re
import socket
import time
import socketserver
import select
import subprocess
import sys
import threading
import traceback

suffix = sys.argv[1] if len(sys.argv) == 2 else ''
if not re.fullmatch(r'[a-f0-9]{12}', suffix):
    raise SystemExit('invalid disposable pool suffix')
if os.geteuid() != 0 or not Path('/run/hearth-disposable-zfs-probe').is_file():
    raise SystemExit('requires marked disposable root guest')
pool = 'hearthflow' + suffix
work = Path('/var/tmp') / ('hearth-flow-' + suffix)
root = work / 'state'
mount = root / 'script-snapshots'


def command(*args):
    result = subprocess.run(args, text=True, capture_output=True, timeout=30)
    if result.returncode:
        raise RuntimeError(f'{args[0]} failed: {result.stderr}')
    return result.stdout


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True
    counts = {'finish': 0, 'read': 0, 'runner': 0, 'guest_ssh': 0}
    lock = threading.Lock()


class Handler(socketserver.BaseRequestHandler):
    def handle(self):
        data = bytearray()
        while True:
            chunk = self.request.recv(65536)
            if not chunk:
                break
            data.extend(chunk)
            if len(data) > 16 * 1024 * 1024:
                raise ValueError('request too large')
        try:
            request = json.loads(data)
            op = request.get('op')
            if op == 'stats':
                with self.server.lock:
                    counts = self.server.counts.copy()
                counts['published'] = sum(
                    1 for path in mount.iterdir()
                    if path.is_file() and re.fullmatch(r'[a-f0-9]{64}', path.name)
                )
                response = {'ok': True, 'result': counts}
            elif op == 'diagnostics':
                response = {'ok': True, 'result': {'firecracker_log': (work / 'firecracker.log').read_text()[-16000:]}}
            elif op == 'provision_principal':
                principal = request.get('principal')
                if not isinstance(principal, str) or not re.fullmatch(r'[A-Za-z0-9._-]{1,200}', principal):
                    raise ValueError('invalid fixture principal')
                with socket.create_connection(('172.30.77.2', 38889), timeout=15) as stream:
                    stream.sendall((principal + '\n').encode())
                    stream.shutdown(socket.SHUT_WR)
                    reply = stream.recv(64)
                if reply != b'ok\n':
                    raise RuntimeError('guest principal provisioning failed')
                response = {'ok': True, 'result': {}}
            elif op in ('script_snapshot_append', 'script_snapshot_finish', 'script_snapshot_read'):
                proc = subprocess.run(['/mnt/seed/hhost', '--root', str(root), '--pool', pool,
                                       '--script-snapshots', 'rpc'], input=json.dumps(request),
                                      text=True, capture_output=True, timeout=30)
                if proc.returncode:
                    raise RuntimeError('host RPC failed: ' + proc.stderr)
                response = json.loads(proc.stdout)
                if response.get('ok') is True:
                    with self.server.lock:
                        if op == 'script_snapshot_finish':
                            self.server.counts['finish'] += 1
                        elif op == 'script_snapshot_read':
                            self.server.counts['read'] += 1
            else:
                response = {'ok': False, 'error': 'unsupported test operation'}
            self.request.sendall(json.dumps(response, separators=(',', ':')).encode())
        except Exception as error:
            self.request.sendall(json.dumps({'ok': False, 'error': str(error)}).encode())


try:
    command('modprobe', 'zfs')
    if pool in command('zpool', 'list', '-H', '-o', 'name').splitlines():
        raise RuntimeError('refusing existing pool')
    work.mkdir(mode=0o700)
    vdev = work / 'vdev'
    with vdev.open('xb') as file:
        file.truncate(128 * 1024 * 1024)
    mount.mkdir(parents=True)
    command('zpool', 'create', '-f', '-o', 'cachefile=none', '-O', 'mountpoint=none', pool, str(vdev))
    command('zfs', 'create', '-o', f'mountpoint={mount}', '-o', 'sync=standard', pool + '/script-snapshots')
    mount.chmod(0o700)
    if command('findmnt', '-n', '-T', str(mount), '-o', 'SOURCE,FSTYPE').split() != [pool + '/script-snapshots', 'zfs']:
        raise RuntimeError('snapshot dataset is not mounted on real ZFS')
    command('modprobe', 'tun')
    command('ip', 'tuntap', 'add', 'dev', 'hearthtap0', 'mode', 'tap')
    command('ip', 'addr', 'add', '172.30.77.1/30', 'dev', 'hearthtap0')
    command('ip', 'link', 'set', 'hearthtap0', 'up')
    command('python3', '/mnt/seed/build-ssh-initramfs.py', str(work/'initramfs.gz'))
    config = {'boot-source': {'kernel_image_path':'/mnt/seed/vmlinux', 'initrd_path':str(work/'initramfs.gz'), 'boot_args':'console=ttyS0 reboot=k panic=1'}, 'machine-config': {'vcpu_count':1, 'mem_size_mib':128}, 'drives': [], 'network-interfaces': [{'iface_id':'eth0', 'host_dev_name':'hearthtap0', 'guest_mac':'06:00:ac:10:00:02'}]}
    (work / 'config.json').write_text(json.dumps(config))
    log = (work / 'firecracker.log').open('w')
    firecracker = subprocess.Popen(['/mnt/seed/firecracker', '--no-api', '--config-file', str(work/'config.json')], stdout=log, stderr=subprocess.STDOUT)
    deadline = time.monotonic() + 180
    while True:
        if firecracker.poll() is not None:
            log.flush()
            raise RuntimeError('Firecracker exited: ' + (work/'firecracker.log').read_text())
        try:
            with socket.create_connection(('172.30.77.2', 2222), timeout=1):
                break
        except OSError:
            if time.monotonic() > deadline:
                log.flush()
                raise RuntimeError('Firecracker runner not ready: ' + (work/'firecracker.log').read_text())
            time.sleep(0.5)
    time.sleep(1)
    class SshProxy(socketserver.BaseRequestHandler):
        def handle(self):
            with socket.create_connection(('172.30.77.2', 2222), timeout=30) as guest:
                with Server.lock:
                    Server.counts['guest_ssh'] += 1
                inputs = [self.request, guest]
                while inputs:
                    ready, _, _ = select.select(inputs, [], [], 30)
                    if not ready:
                        break
                    for source in ready:
                        data = source.recv(65536)
                        dest = guest if source is self.request else self.request
                        if data:
                            dest.sendall(data)
                        else:
                            inputs.remove(source)
                            dest.shutdown(socket.SHUT_WR)
    ssh_proxy = Server(('0.0.0.0', 38890), SshProxy)
    threading.Thread(target=ssh_proxy.serve_forever, daemon=True).start()
    with Server(('0.0.0.0', 38888), Handler) as server:
        print('HEARTH_FIRECRACKER_SSH_ZFS_RELAY_READY', flush=True)
        server.serve_forever()
except BaseException:
    print('HEARTH_REAL_ZFS_RELAY_FAIL', flush=True)
    traceback.print_exc()
    sys.exit(1)
