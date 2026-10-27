#!/usr/bin/env python3
"""Protect a ra-jit store while stopping its daemon, using same-volume hard links."""
from __future__ import annotations

import fcntl
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

PREFIX = '.hearth-rajit-checkpoint-'
ENTRY = re.compile(r'(?:[0-9a-f]{64}\.pack|[0-9]+-[0-9]+\.open)\Z')


def store_from(env: dict[str, str]) -> Path | None:
    if 'RA_JIT_CACHE' in env:
        value = env['RA_JIT_CACHE']
        if value in ('', '0', 'off'):
            return None
        path = Path(value)
    else:
        cache_home = env.get('XDG_CACHE_HOME') or str(Path(env['HOME']) / '.cache')
        path = Path(cache_home) / 'ra-jit' / 'store'
    if not path.is_absolute():
        raise ValueError('cache path must be absolute for a protected stop')
    return path.resolve()


def daemon_home(env: dict[str, str]) -> Path:
    if env.get('RA_JIT_HOME'):
        return Path(env['RA_JIT_HOME'])
    if env.get('XDG_RUNTIME_DIR'):
        return Path(env['XDG_RUNTIME_DIR']) / 'ra-jit'
    return Path(env['HOME']) / '.cache' / 'ra-jit'


def daemon_store(pid: str) -> Path | None:
    # Capture the process environment privately: print only an error or the
    # selected store, never ps output, which can contain unrelated credentials.
    result = subprocess.run(['ps', 'eww', '-p', pid, '-o', 'command='],
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if result.returncode or not result.stdout.strip():
        raise ValueError('cannot inspect the running daemon; refusing to stop it')
    text = result.stdout.strip()
    env: dict[str, str] = {}
    for name in ('RA_JIT_CACHE', 'XDG_CACHE_HOME', 'HOME'):
        match = re.search(r'(?:^|\s)' + name + r'=(.*?)(?=\s+[A-Za-z_][A-Za-z0-9_]*=|$)', text)
        if match:
            env[name] = match.group(1)
    if 'RA_JIT_CACHE' not in env and 'HOME' not in env and not env.get('XDG_CACHE_HOME'):
        raise ValueError('daemon cache environment is not visible; refusing to stop it')
    return store_from(env)


def native(*args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(['ra-jit', *args], stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, text=True)


def stats(store: Path) -> tuple[bytes, int | None]:
    result = native('cache', 'stats')
    if result.returncode:
        raise ValueError('cannot read ra-jit cache statistics; refusing to stop')
    values = dict(line.split(': ', 1) for line in result.stdout.splitlines() if ': ' in line)
    fmt = values.get('format', '')
    if not fmt.isdigit():
        raise ValueError('store format is missing or incompatible; refusing to stop')
    version = (store / 'version').read_bytes()
    if version != f'ra-jit store {fmt}\n'.encode():
        raise ValueError('store version does not match the installed ra-jit')
    try:
        required = int(values['pack bytes']) + int(values['open bytes'])
        limit_text = values['limit bytes']
        if limit_text != 'off' and (int(limit_text) <= 0 or required > int(limit_text)):
            raise ValueError('cache budget is smaller than the current warm store; raise RA_JIT_CACHE_MAX before stopping')
    except (KeyError, ValueError) as error:
        if str(error).startswith('cache budget'):
            raise
        raise ValueError('unrecognized cache statistics; refusing to stop') from error
    return version, None if limit_text == 'off' else int(limit_text)


def restore(checkpoint: Path, store: Path, limit: int | None) -> tuple[int, int]:
    checkpoint = checkpoint.resolve()
    if checkpoint.parent != store or not checkpoint.name.startswith(PREFIX):
        raise ValueError('checkpoint must be a Hearth checkpoint inside the selected store')
    manifest = json.loads((checkpoint / 'manifest.json').read_text())
    # Keep native collection from removing entries while they are restored.
    with (store / 'lock').open('r+b') as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise ValueError('cache collection is in progress; checkpoint retained') from error
        if (store / 'version').read_text() != manifest['version']:
            raise ValueError('store format changed; checkpoint retained')
        restored = 0
        restored_bytes = 0
        for name in manifest['entries']:
            if not isinstance(name, str) or not ENTRY.fullmatch(name):
                raise ValueError('invalid checkpoint entry; checkpoint retained')
            source = checkpoint / name
            try:
                os.link(source, store / name)
            except FileExistsError:
                continue
            restored += 1
            restored_bytes += source.stat().st_size
        live = [item for item in store.iterdir()
                if ENTRY.fullmatch(item.name) and item.is_file() and not item.is_symlink()]
        if limit is not None and sum(item.stat().st_size for item in live) > limit:
            raise ValueError('restored and new entries exceed the budget; raise RA_JIT_CACHE_MAX; checkpoint retained')
        shutil.rmtree(checkpoint)
    return restored, restored_bytes


def check_build_queue() -> None:
    queue = Path(os.environ.get('HSM_BUILD_QUEUE_DIR') or f'/tmp/hsm-build-queue-{os.getuid()}')
    slot = queue / 'slot'
    if not slot.is_symlink():
        return
    ticket = os.readlink(slot)
    if not re.fullmatch(r'[0-9]{12}-[0-9]{10}', ticket):
        raise ValueError('build queue ownership is unclear; refusing to stop')
    if os.environ.get('HSM_BUILD_QUEUE_TICKET') == ticket:
        return
    try:
        pid = int((queue / 'tickets' / ticket).read_text().splitlines()[0])
        if pid <= 0:
            raise ValueError
        os.kill(pid, 0)
    except ProcessLookupError:
        return  # A dead owner cannot be interrupted; the queue will reap it.
    except PermissionError:
        pass  # An inaccessible owner may still be alive.
    except (OSError, ValueError, IndexError) as error:
        raise ValueError('build queue ownership is unclear; refusing to stop') from error
    raise ValueError('another build owns the machine queue; refusing to stop')


def stop() -> int:
    selected = store_from(dict(os.environ))
    check_build_queue()
    status = native('status')
    if status.returncode:
        raise ValueError('cannot read daemon status; refusing to stop')
    if re.search(r'^daemon: not running\s*$', status.stdout, re.MULTILINE):
        if (daemon_home(dict(os.environ)) / 'daemon.sock').exists():
            raise ValueError('daemon socket exists but status cannot reach it; refusing to stop')
        if selected is not None and selected.exists():
            stats(selected)
        print('Hearth ra-jit: daemon is not running')
        return 0
    match = re.search(r'^daemon: pid (\d+),', status.stdout, re.MULTILINE)
    if not match:
        raise ValueError('unrecognized daemon status; refusing to stop')
    if daemon_store(match.group(1)) != selected:
        raise ValueError('daemon and caller use different stores; refusing to stop')
    if selected is None:
        result = subprocess.run(['ra-jit', 'stop'])
        return result.returncode
    version, limit = stats(selected)
    # Native collection takes this same lock. Hold it only while linking the
    # snapshot; release it before stop, which may need to collect on shutdown.
    with (selected / 'lock').open('r+b') as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError as error:
            raise ValueError('cache collection is in progress; refusing to stop') from error
        if (selected / 'version').read_bytes() != version:
            raise ValueError('store format changed before the checkpoint')
        files = [item for item in selected.iterdir()
                 if ENTRY.fullmatch(item.name) and item.is_file() and not item.is_symlink()]
        if limit is not None and sum(item.stat().st_size for item in files) > limit:
            raise ValueError('cache budget is smaller than the current warm store; raise RA_JIT_CACHE_MAX before stopping')
        checkpoint = Path(tempfile.mkdtemp(prefix=PREFIX, dir=selected))
        entries: list[str] = []
        try:
            for item in files:
                os.link(item, checkpoint / item.name)
                entries.append(item.name)
            (checkpoint / 'manifest.json').write_text(json.dumps({'version': version.decode(), 'entries': entries}))
        except (OSError, UnicodeError):
            shutil.rmtree(checkpoint)
            raise
    print(f'Hearth ra-jit: checkpointed {len(entries)} store files at {checkpoint}', flush=True)
    try:
        result = subprocess.run(['ra-jit', 'stop'])
        stop_status = result.returncode
    except OSError as error:
        print(f'Hearth ra-jit: stop failed: {error}', file=sys.stderr)
        stop_status = 1
    try:
        count, size = restore(checkpoint, selected, limit)
    except (OSError, ValueError, KeyError, json.JSONDecodeError) as error:
        print(f'Hearth ra-jit: {error}; checkpoint retained at {checkpoint}', file=sys.stderr)
        print('Restore it with: bash scripts/ra-jit.sh restore-checkpoint <checkpoint-path>', file=sys.stderr)
        return 1
    print(f'Hearth ra-jit: restored {count} files ({size} bytes); checkpoint released')
    return stop_status


def main() -> int:
    try:
        if len(sys.argv) == 2 and sys.argv[1] == 'stop':
            return stop()
        if len(sys.argv) == 3 and sys.argv[1] == 'restore':
            store = store_from(dict(os.environ))
            if store is None:
                raise ValueError('select the checkpoint store with RA_JIT_CACHE')
            _, limit = stats(store)
            count, size = restore(Path(sys.argv[2]), store, limit)
            print(f'Hearth ra-jit: restored {count} files ({size} bytes); checkpoint released')
            return 0
        print('usage: ra-jit-safe-stop.py stop | restore CHECKPOINT', file=sys.stderr)
        return 64
    except (OSError, KeyError, ValueError, json.JSONDecodeError) as error:
        print(f'Hearth ra-jit: {error}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    raise SystemExit(main())
