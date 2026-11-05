#!/usr/bin/env python3
"""Disposable guest-only relay for exercising real ZFS host RPCs."""
import json
import os
from pathlib import Path
import re
import socketserver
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
    counts = {'finish': 0, 'read': 0, 'runner': 0, 'inventory': 0, 'remove': 0}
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
                    response = {'ok': True, 'result': self.server.counts.copy()}
            elif op == 'shutdown':
                self.request.sendall(b'{"ok":true,"result":{}}')
                threading.Thread(target=self.server.shutdown, daemon=True).start()
                return
            elif op == 'runner':
                proc = subprocess.run(
                    ['/mnt/seed/hearth-script', '134217728'],
                    input=json.dumps(request['request']), text=True, capture_output=True,
                    timeout=25, user='nobody', group='nogroup', extra_groups=(),
                    cwd='/', env={'PATH': '/usr/bin:/bin'},
                )
                if proc.returncode:
                    raise RuntimeError('sandbox runner failed: ' + proc.stderr)
                response = {'ok': True, 'result': json.loads(proc.stdout)}
                with self.server.lock:
                    self.server.counts['runner'] += 1
            elif op in ('script_snapshot_append', 'script_snapshot_finish', 'script_snapshot_read',
                        'script_snapshot_inventory', 'script_snapshot_remove_fenced'):
                proc = subprocess.run(['/mnt/seed/hhost', '--root', str(root), '--pool', pool,
                                       '--script-snapshots', '--script-snapshot-removal', 'rpc'], input=json.dumps(request),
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
                        elif op == 'script_snapshot_inventory':
                            self.server.counts['inventory'] += 1
                        elif op == 'script_snapshot_remove_fenced':
                            self.server.counts['remove'] += 1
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
    with Server(('0.0.0.0', 38888), Handler) as server:
        print('HEARTH_REAL_ZFS_RELAY_READY', flush=True)
        server.serve_forever()
    command('zpool', 'export', pool)
    print('HEARTH_REAL_ZFS_RELAY_EXPORTED', flush=True)
except BaseException:
    print('HEARTH_REAL_ZFS_RELAY_FAIL', flush=True)
    traceback.print_exc()
    sys.exit(1)
