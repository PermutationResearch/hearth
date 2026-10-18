#!/usr/bin/env python3
"""Bounded, isolated reproduction; never writes a sysctl or runs a build."""
import hashlib
import json
import os
from pathlib import Path
import resource
import shutil
import signal
import subprocess
import time

ROOT = Path('/home/cno.guest/hearth-iets-stack-spike-20261018')
OUT = ROOT / 'results'
OUT.mkdir(exist_ok=True)
IETS = ROOT / 'iets'
LAUNCHER = ROOT / 'stack-noreserve'
NIX = Path('/home/cno.guest/.nix-profile/bin/nix').resolve()
DIGEST = '9b66d848a98d3d08825896b7771cb67174e023263581d134adc26e4f22b1959d'
assert hashlib.sha256(IETS.read_bytes()).hexdigest() == DIGEST


def policy():
    return Path('/proc/sys/vm/overcommit_memory').read_text().strip()


def hashes(path):
    return {name: hashlib.sha256((path / name).read_bytes()).hexdigest()
            for name in ('flake.nix', 'flake.lock', 'guest.nix')}


def tree_rss(pid):
    pending, seen, total = [pid], set(), 0
    while pending:
        current = pending.pop()
        if current in seen:
            continue
        seen.add(current)
        try:
            status = Path(f'/proc/{current}/status').read_text()
            total += next((int(line.split()[1]) for line in status.splitlines()
                           if line.startswith('VmRSS:')), 0)
            pending.extend(map(int, Path(f'/proc/{current}/task/{current}/children').read_text().split()))
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            pass
    return total


def no_core():
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))


rows = []
original = hashes(ROOT / 'flake')
environment = {
    'policy_initial': policy(), 'uname': subprocess.check_output(['uname', '-a'], text=True).strip(),
    'meminfo_before': Path('/proc/meminfo').read_text(),
    'ptrace_scope': Path('/proc/sys/kernel/yama/ptrace_scope').read_text().strip(),
    'nix': subprocess.check_output([str(NIX), '--version'], text=True).strip(),
    'iets': subprocess.check_output([str(IETS), 'version'], text=True).strip(),
    'iets_sha256': DIGEST, 'source_hashes': original,
}
assert policy() == '0', 'This reproduction requires the original policy 0'
(OUT / 'environment.json').write_text(json.dumps(environment, indent=2) + '\n')


def run(label, command, expected=0, wrapped=False, extra_env=None):
    assert policy() == '0'
    env = os.environ.copy()
    env.update({'XDG_CACHE_HOME': str(ROOT / 'cache'), 'IETS_CACHE_DIR': str(ROOT / 'cache/iets'),
                'IETS_OFFLINE': '1', 'IETS_NO_FALLBACK': '1', 'IETS_NIX_BIN_DIR': str(NIX.parent),
                'NO_COLOR': '1', 'TERM': 'dumb'})
    env.update(extra_env or {})
    prefix = OUT / label
    started, peak, guard = time.monotonic(), 0, None
    with prefix.with_suffix('.stdout').open('w') as stdout, prefix.with_suffix('.stderr').open('w') as stderr:
        proc = subprocess.Popen(['/usr/bin/time', '-f',
            '{"wall_s":%e,"user_s":%U,"sys_s":%S,"max_rss_kib":%M,"exit":%x}',
            '-o', str(prefix.with_suffix('.time')), *map(str, command)],
            stdout=stdout, stderr=stderr, env=env, start_new_session=True, preexec_fn=no_core)
        while proc.poll() is None:
            peak = max(peak, tree_rss(proc.pid))
            if peak > 2 * 1024 * 1024:
                guard = 'process-tree RSS exceeded 2 GiB'
            elif time.monotonic() - started > 150:
                guard = '150 second timeout'
            if guard:
                os.killpg(proc.pid, signal.SIGKILL)
                break
            time.sleep(0.05)
        exit_status = proc.wait()
    timing = json.loads(prefix.with_suffix('.time').read_text().splitlines()[-1])
    stdout = prefix.with_suffix('.stdout').read_text()
    stderr = prefix.with_suffix('.stderr').read_text()
    row = {'label': label, 'command': list(map(str, command)), 'extra_env': extra_env or {},
           'expected_exit': expected, 'exit': exit_status, 'stdout': stdout, 'stderr': stderr,
           'policy_before': '0', 'policy_after': policy(), 'guard': guard,
           'sampled_tree_peak_kib': peak, **timing}
    # Keep the actual wrapper return code separate from GNU time's target exit.
    row['exit'] = exit_status
    rows.append(row)
    (OUT / 'runs.json').write_text(json.dumps(rows, indent=2) + '\n')
    print(json.dumps({key: row[key] for key in ('label', 'exit', 'wall_s', 'max_rss_kib', 'policy_after', 'guard')}), flush=True)
    assert not guard, guard
    assert exit_status == expected, label + ': unexpected exit'
    assert policy() == '0'
    if wrapped:
        assert stderr.count('STACK_MAP added=MAP_NORESERVE') == 1
        assert 'STACK_MPROTECT result=0 patched=1' in stderr
        assert 'guard_prefix_bytes=8192' in stderr
        assert 'STACK_TRACE detached before evaluator thread creation' in stderr
        assert '---p' in stderr and 'rw-p' in stderr and ' me nr ' in stderr
    return row


# Reproduce the failure and isolate the relevant mmap flag, with no policy writes.
for label, command, extra in (
    ('direct-original', [IETS, 'eval', '-E', '1'], {}),
    ('observe-only', [LAUNCHER, '--observe-only', IETS, 'eval', '-E', '1'], {}),
    ('rust-min-stack-control', [IETS, 'eval', '-E', '1'], {'RUST_MIN_STACK': '8388608'}),
    ('fiber-stack-control', [IETS, 'eval', '-E', '1'], {'IETS_FIBER_STACK_MB': '16'}),
):
    result = run(label, command, expected=134, extra_env=extra)
    assert 'spawn evaluator thread' in result['stderr']
assert 'STACK_MPROTECT result=-12 patched=0' in rows[1]['stderr']
assert run('wrapped-simple', [LAUNCHER, IETS, 'eval', '-E', '1'], wrapped=True)['stdout'].strip() == '1'
run('wrapped-help', [LAUNCHER, IETS, 'eval', '--help'], wrapped=True)

expected_paths = {
    'aarch64-linux': {'rootfs': '/nix/store/1yip2y6y1sqf2gcxmk9csb3lgjzsl0rl-ext4-fs.img.drv',
                     'kernel': '/nix/store/5rdm2aqyn6jc27yclyxcghzvgb3wvi2n-vmlinux-6.1.188.drv'},
    'x86_64-linux': {'rootfs': '/nix/store/wb7gzbwn72isvak6sz0lw0nz8x8j5llb-ext4-fs.img.drv',
                    'kernel': '/nix/store/v3f13dfl948xiw8sn7n7w8775vq0i194-vmlinux-6.1.188.drv'},
}
path_checks = []
for system, paths in expected_paths.items():
    paths['default'] = paths['rootfs']
    for attr in ('rootfs', 'kernel', 'default'):
        attribute = f'packages.{system}.{attr}.drvPath'
        commands = [('nix', [NIX, '--extra-experimental-features', 'nix-command flakes', 'eval',
                    '--offline', '--no-write-lock-file', '--option', 'eval-cache', 'false', '--raw',
                    f'path:{ROOT}/flake#{attribute}'])]
        commands.extend((f'iets-{workers}', [LAUNCHER, IETS, 'eval', '--workers', str(workers),
                         '--no-cache', '--raw', f'{ROOT}/flake#{attribute}']) for workers in (1, 4))
        for client, command in commands:
            row = run(f'path-{system}-{attr}-{client}', command, wrapped=client != 'nix')
            assert row['stdout'].strip() == paths[attr], (row['label'], row['stdout'])
            path_checks.append({'attribute': attribute, 'client': client, 'path': row['stdout'].strip()})

# Reuse the prior comparison's three public failure cases on disposable copies.
for case, old, new in (
    ('type', 'networking.firewall.enable = false;', 'networking.firewall.enable = "spike-invalid-boolean";'),
    ('syntax', 'imports = [ "${modulesPath}/profiles/minimal.nix" ];', 'imports = [ "${modulesPath}/profiles/minimal.nix" ]'),
):
    dest = ROOT / f'failure-{case}'
    shutil.copytree(ROOT / 'flake', dest, dirs_exist_ok=True)
    module = dest / 'guest.nix'
    text = module.read_text()
    assert old in text
    module.write_text(text.replace(old, new))

for case, path, attr, code in (
    ('missing', ROOT / 'flake', 'rootfss', 'missing-attr'),
    ('type', ROOT / 'failure-type', 'rootfs', 'throw'),
    ('syntax', ROOT / 'failure-syntax', 'rootfs', 'parse'),
):
    row = run('failure-' + case, [LAUNCHER, IETS, 'eval', '--workers', '4', '--no-cache',
              '--log-format', 'internal-json', '--show-trace', '--raw',
              f'{path}#packages.aarch64-linux.{attr}.drvPath'], expected=1, wrapped=True)
    assert f'"code":"{code}"' in row['stderr'] or f'"code": "{code}"' in row['stderr']

for workers in (1, 4):
    row = run(f'finite-recursion-{workers}', [LAUNCHER, IETS, 'eval', '--workers', str(workers),
              '--no-cache', '-E', 'let f = n: if n == 0 then 0 else 1 + f (n - 1); in f 512'], wrapped=True)
    assert row['stdout'].strip() == '512'
    run(f'failure-recursion-{workers}', [LAUNCHER, IETS, 'eval', '--workers', str(workers),
        '--no-cache', '--log-format', 'internal-json', '--show-trace', '-E', 'let x = x; in x'], expected=1, wrapped=True)

summary = {'runs': len(rows), 'all_expected_exits': all(r['exit'] == r['expected_exit'] for r in rows),
           'policy_always_zero_at_observations': all(r['policy_before'] == r['policy_after'] == '0' for r in rows),
           'path_checks': path_checks, 'source_hashes_unchanged': original == hashes(ROOT / 'flake'),
           'binary_sha256_unchanged': hashlib.sha256(IETS.read_bytes()).hexdigest() == DIGEST,
           'policy_final': policy(), 'meminfo_after': Path('/proc/meminfo').read_text(),
           'note': 'One sample per path; timings are smoke evidence, not a repeated benchmark.'}
assert summary['source_hashes_unchanged'] and summary['binary_sha256_unchanged']
(OUT / 'summary.json').write_text(json.dumps(summary, indent=2) + '\n')
print(json.dumps({k: v for k, v in summary.items() if k not in ('path_checks', 'meminfo_after')}), flush=True)
