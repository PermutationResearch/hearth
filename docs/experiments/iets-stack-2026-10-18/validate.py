#!/usr/bin/env python3
"""Validate the saved public outcomes without launching a VM."""
import ast
import hashlib
import json
from pathlib import Path

root = Path(__file__).resolve().parent
rows = json.loads((root / 'runs.json').read_text())
summary = json.loads((root / 'summary.json').read_text())
environment = json.loads((root / 'environment.json').read_text())
assert len(rows) == summary['runs'] == 31
assert len({r['label'] for r in rows}) == len(rows)
assert all(r['exit'] == r['expected_exit'] and r['guard'] is None for r in rows)
assert all(r['policy_before'] == r['policy_after'] == '0' for r in rows)
assert summary['all_expected_exits'] and summary['policy_always_zero_at_observations']
assert summary['source_hashes_unchanged'] and summary['binary_sha256_unchanged']
assert environment['policy_initial'] == summary['policy_final'] == '0'
assert environment['iets_sha256'] == '9b66d848a98d3d08825896b7771cb67174e023263581d134adc26e4f22b1959d'
by_label = {r['label']: r for r in rows}
for label in ('direct-original', 'observe-only', 'rust-min-stack-control', 'fiber-stack-control'):
    assert by_label[label]['exit'] == 134
    assert 'spawn evaluator thread' in by_label[label]['stderr']
assert 'STACK_MPROTECT result=-12 patched=0' in by_label['observe-only']['stderr']
assert by_label['wrapped-simple']['stdout'].strip() == '1'
paths = [r for r in rows if r['label'].startswith('path-')]
assert len(paths) == len(summary['path_checks']) == 18
for system in ('aarch64-linux', 'x86_64-linux'):
    for attr in ('rootfs', 'kernel', 'default'):
        rs = [by_label[f'path-{system}-{attr}-{client}'] for client in ('nix', 'iets-1', 'iets-4')]
        assert all(r['exit'] == 0 for r in rs)
        assert len({r['stdout'].strip() for r in rs}) == 1
        expected = [p['path'] for p in summary['path_checks'] if p['attribute'] == f'packages.{system}.{attr}.drvPath']
        assert len(expected) == 3 and set(expected) == {rs[0]['stdout'].strip()}


def error_codes(stderr):
    return {j['code'] for line in stderr.splitlines() if line.startswith('@nix ')
            for j in [json.loads(line[5:])] if 'code' in j}


for label, code in [('failure-missing', 'missing-attr'), ('failure-type', 'throw'), ('failure-syntax', 'parse')]:
    assert code in error_codes(by_label[label]['stderr'])
for workers in (1, 4):
    assert by_label[f'finite-recursion-{workers}']['stdout'].strip() == '512'
    assert 'infinite-recursion' in error_codes(by_label[f'failure-recursion-{workers}']['stderr'])
wrapped = [r for r in rows if r['command'][0].endswith('/stack-noreserve') and r['label'] != 'observe-only']
assert len(wrapped) == 21
for row in wrapped:
    stderr = row['stderr']
    assert stderr.count('STACK_MAP added=MAP_NORESERVE') == 1
    assert 'STACK_MPROTECT result=0 patched=1' in stderr
    assert 'guard_prefix_bytes=8192 writable_bytes=4294971392' in stderr
    assert '---p' in stderr and 'rw-p' in stderr and 'VmFlags: rd wr mr mw me nr' in stderr
    assert 'STACK_TRACE detached before evaluator thread creation' in stderr
for name, digest in environment['source_hashes'].items():
    assert hashlib.sha256((root.parent / 'iets-2026-10-18/flake' / name).read_bytes()).hexdigest() == digest
vm = json.loads((root / 'vm-final.json').read_text())
assert vm['status'] == 'Stopped' and vm['memory'] == 4294967296
cleanup = (root / 'cleanup.txt').read_text()
assert 'overcommit_after_cleanup=0' in cleanup and 'isolated directory and exact source removed' in cleanup
for name in ('run-probes.py', 'validate.py'):
    ast.parse((root / name).read_text(), filename=name)
print('PASS: 31 expected exits, 18 path checks, mapping/guard proof, failure codes, policy 0, hashes, cleanup and VM stopped; Python syntax valid')
