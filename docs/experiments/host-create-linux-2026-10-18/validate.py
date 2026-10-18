#!/usr/bin/env python3
"""Validate recorded Linux/ZFS outcomes; never starts the VM."""
import ast
import hashlib
import json
from pathlib import Path

BASE = Path(__file__).resolve().parent
DATA = BASE / 'evidence'
load = lambda path: json.loads(path.read_text())
rows = load(DATA / 'runs.json')
checks = load(DATA / 'checks.json')
summary = load(DATA / 'summary.json')
es = [json.loads(line) for line in (DATA / 'events.jsonl').read_text().splitlines()]
assert summary == {'passed': True, 'checks': 10, 'commands': 21, 'nested_boots': 0}
assert len(rows) == 21 and len(checks) == 10 and all(c['passed'] for c in checks)
assert all(row['exit'] == row['expected_exit'] for row in rows)
assert sum(row['exit'] == 0 for row in rows) == 15
assert sum(row['exit'] == 1 for row in rows) == 6
by_case = {row['case']: row for row in rows}
assert len(by_case) == len(rows)
for case in ('image-import', 'normal-create', 'normal-resize'):
    assert by_case[case]['shim'] is False
assert checks[0]['device_bytes'] == checks[0]['filesystem_bytes'] == 2 << 30
assert checks[1]['device_bytes'] == checks[1]['filesystem_bytes'] == 3 << 30
assert checks[2]['delay_until_fsck_s'] >= 1.8
negative = load(DATA / 'negative-fsck.json')
assert negative['exit'] == 8 and 'No such file' in negative['stderr']
timeout = by_case['device-timeout']
assert 'did not appear within 10s' in timeout['stderr'] and timeout['wall_s'] >= 9.5
assert not any(e['case'] == 'device-timeout' and e['kind'] == 'command' and e['program'] == 'e2fsck' for e in es)
for case, program, failure_code in [('busy-destroy', 'zfs', 1), ('busy-unmount', 'umount', 32)]:
    commands = [e for e in es if e['case'] == case and e['kind'] == 'command' and e['program'] == program
                and (program != 'zfs' or e['args'][0] == 'destroy')]
    assert len(commands) == 10
    assert all(e['code'] == failure_code and 'busy' in e['stderr'].lower() for e in commands[:-1])
    assert commands[-1]['code'] == 0
    assert 'rollback incomplete' not in by_case[case]['stderr']
    assert any(e['case'] == case and e['kind'] == 'helper_done' for e in es)
assert any(e['case'] == 'foreign-clone' and e['kind'] == 'external_clone_created' for e in es)
assert not any(e['case'] == 'foreign-clone' and e['kind'] == 'command' and e['program'] == 'zfs'
               and e['args'][0] == 'destroy' for e in es)
for case in ('timeout-name-reuse', 'growth-name-reuse', 'busy-destroy-name-reuse', 'busy-unmount-name-reuse'):
    assert by_case[case]['exit'] == 0
listing = by_case['final-list']['stdout'].splitlines()
assert len(listing) == 1 and listing[0].startswith('NAME ')
assert all(load(DATA / 'cleanup.json').values())
assert load(BASE / 'vm-final.json')['status'] == 'Stopped'
assert (BASE / 'smoke-exit.txt').read_text().strip() == '0'
first = BASE / 'attempt-1'
assert (first / 'smoke-exit.txt').read_text().strip() == '1'
assert 'JSONDecodeError' in load(first / 'evidence/failure.json')['traceback']
assert len(load(first / 'evidence/checks.json')) == 9
assert all(load(first / 'evidence/cleanup.json').values())
assert load(first / 'vm-final.json')['status'] == 'Stopped'
provenance = load(BASE / 'provenance.json')
assert load(DATA / 'environment.json')['binary_sha256'] == provenance['binary_sha256']
assert load(DATA / 'environment.json')['policy'] == '0'
repo = BASE.parents[2]
for name, digest in provenance['build_input_hashes'].items():
    assert hashlib.sha256((repo / name).read_bytes()).hexdigest() == digest, name
for name in ('run-smoke.py', 'shim.py', 'helper.py', 'drive.py', 'validate.py'):
    ast.parse((BASE / name).read_text(), filename=name)
print('PASS: 10 real Linux/ZFS checks, 21 expected command exits, readiness control, busy retries, ownership, cleanup, stopped VM, unchanged build inputs, Python syntax; first harness failure retained')
