#!/usr/bin/env python3
"""Two-boot crash probe; run only inside a marked disposable guest."""
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import traceback

SUFFIX = sys.argv[2] if len(sys.argv) == 3 else ''
if not re.fullmatch(r'[a-f0-9]{12}', SUFFIX):
    raise SystemExit('invalid disposable pool suffix')
WORK = Path('/var/tmp') / ('hearth-cut-' + SUFFIX)
POOL = 'hearthcut' + SUFFIX
ROOT = WORK / 'state'
MOUNT = ROOT / 'script-snapshots'
DATA = bytes(range(256)) * 257
DIGEST = hashlib.sha256(DATA).hexdigest()


def command(*args):
    result = subprocess.run(args, text=True, capture_output=True, timeout=30)
    if result.returncode:
        raise RuntimeError(f'{args[0]} failed: {result.stderr.strip()}')
    return result.stdout


def rpc(payload):
    result = subprocess.run(['/mnt/seed/hhost', '--root', str(ROOT), '--pool', POOL,
                             '--script-snapshots', 'rpc'], input=json.dumps(payload),
                            text=True, capture_output=True, timeout=30)
    if result.returncode:
        raise RuntimeError(f'host RPC failed: {result.stderr}')
    response = json.loads(result.stdout)
    if response.get('ok') is not True:
        raise RuntimeError(f'host RPC rejected request: {response}')
    return response['result']


def main():
    if os.geteuid() != 0 or not Path('/run/hearth-disposable-zfs-probe').is_file():
        raise RuntimeError('requires marked disposable root guest')
    command('modprobe', 'zfs')
    phase = sys.argv[1]
    if phase == 'write':
        if POOL in command('zpool', 'list', '-H', '-o', 'name').splitlines():
            raise RuntimeError('refusing existing pool name')
        WORK.mkdir(mode=0o700)
        vdev = WORK / 'vdev'
        with vdev.open('xb') as file:
            file.truncate(128 * 1024 * 1024)
            file.flush()
            os.fsync(file.fileno())
        descriptor = os.open(WORK, os.O_RDONLY | os.O_DIRECTORY)
        try:
            os.fsync(descriptor)
        finally:
            os.close(descriptor)
        MOUNT.mkdir(parents=True)
        command('zpool', 'create', '-f', '-o', 'cachefile=none', '-O', 'mountpoint=none', POOL, str(vdev))
        command('zfs', 'create', '-o', f'mountpoint={MOUNT}', '-o', 'sync=standard', f'{POOL}/script-snapshots')
        MOUNT.chmod(0o700)
        for offset in range(0, len(DATA), 32768):
            chunk = DATA[offset:offset + 32768]
            rpc({'op':'script_snapshot_append', 'sha256':DIGEST, 'offset':offset,
                 'data':base64.b64encode(chunk).decode()})
        finish = rpc({'op':'script_snapshot_finish', 'sha256':DIGEST})
        if finish.get('bytes') != len(DATA):
            raise RuntimeError(f'invalid finish response: {finish}')
        print(f'HEARTH_CRASH_READY pool={POOL} sha256={DIGEST} bytes={len(DATA)}', flush=True)
        time.sleep(600)
        raise RuntimeError('guest was not stopped after the acknowledged snapshot')
    if phase == 'verify':
        command('zpool', 'import', '-f', '-d', str(WORK), '-o', 'cachefile=none', POOL)
        data = bytearray()
        while len(data) < len(DATA):
            chunk = rpc({'op':'script_snapshot_read', 'sha256':DIGEST,
                         'offset':len(data), 'limit':32768})
            data.extend(base64.b64decode(chunk['data'], validate=True))
        if data != DATA or hashlib.sha256(data).hexdigest() != DIGEST:
            raise RuntimeError('recovered snapshot differs from acknowledged bytes')
        rpc({'op':'script_snapshot_finish', 'sha256':DIGEST})
        command('zpool', 'export', POOL)
        print(f'HEARTH_CRASH_RECOVERY_PASS sha256={DIGEST} bytes={len(data)}', flush=True)
        return
    raise RuntimeError('unknown phase')


try:
    main()
except BaseException:
    print('HEARTH_CRASH_PROBE_FAIL', flush=True)
    traceback.print_exc()
    sys.exit(1)
