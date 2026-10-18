#!/usr/bin/python3
"""Owned, bounded helpers for actual device disappearance/busy conditions."""
import json, os, sys, time
from pathlib import Path
base = Path(os.environ['SMOKE_BASE'])
case = os.environ['SMOKE_CASE']

def event(kind, **extra):
    row = {'kind': kind, 'case': case, 'time': time.monotonic(), 'pid': os.getpid(), **extra}
    fd = os.open(base / 'evidence/events.jsonl', os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
    try: os.write(fd, (json.dumps(row) + '\n').encode())
    finally: os.close(fd)

mode, target = sys.argv[1:3]
fd = None
try:
    if mode == 'alias':
        time.sleep(2)
        alias = Path(target)
        event('alias_restore_started')
        alias.symlink_to(sys.argv[3])
        event('alias_restored', alias=str(alias))
    else:
        if mode == 'device': fd = os.open(target, os.O_RDONLY)
        elif mode == 'cwd': os.chdir(target)
        else: raise ValueError(mode)
        (base / 'signals' / (case + '.held')).write_text(str(os.getpid()))
        event('hold_started', mode=mode, target=target)
        time.sleep(2)
finally:
    if fd is not None: os.close(fd)
    if mode == 'cwd': os.chdir('/')
    event('helper_done', mode=mode)
    (base / 'signals' / (case + '.done')).write_text('done')
