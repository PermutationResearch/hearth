#!/usr/bin/python3
"""Targeted real Linux/ZFS smoke; no VM boot, global install or policy change."""
import hashlib, json, os, re, shutil, signal, subprocess, time, traceback
from pathlib import Path

BASE = Path('/home/cno.guest/hearth-create-smoke-20261018')
POOL = 'hthcreate261018'
STATE = BASE / 'state'
EVIDENCE = BASE / 'evidence'
EVIDENCE.mkdir(exist_ok=True)
(BASE / 'signals').mkdir(exist_ok=True)
HH = BASE / 'hearth-host'
TOOLS = {name: shutil.which(name) for name in (
    'zfs', 'zpool', 'mkfs.ext4', 'e2fsck', 'resize2fs', 'dumpe2fs', 'blockdev',
    'mount', 'umount', 'ssh-keygen', 'udevadm')}
assert all(TOOLS.values()), TOOLS
(BASE / 'tools.json').write_text(json.dumps(TOOLS, indent=2) + '\n')
BIN = BASE / 'bin'
BIN.mkdir(exist_ok=True)
for program in ('zfs', 'e2fsck', 'resize2fs', 'mount', 'umount', 'ssh-keygen'):
    (BIN / program).symlink_to(BASE / 'shim.py')
assert hashlib.sha256(HH.read_bytes()).hexdigest() == json.loads((BASE / 'provenance.json').read_text())['binary_sha256']
assert os.geteuid() == 0
assert not STATE.exists()
rows, checks = [], []
created_pool = False
original_policy = Path('/proc/sys/vm/overcommit_memory').read_text().strip()


def save(name, value):
    (EVIDENCE / name).write_text(json.dumps(value, indent=2) + '\n')


def raw(args, check=True):
    result = subprocess.run(list(map(str, args)), capture_output=True, text=True, timeout=30)
    if check and result.returncode:
        raise RuntimeError(f'{args}: exit {result.returncode}: {result.stderr}')
    return result


def events(case=None):
    path = EVIDENCE / 'events.jsonl'
    es = [json.loads(line) for line in path.read_text().splitlines()] if path.exists() else []
    return [e for e in es if case is None or e['case'] == case]


def helpers_done(case):
    spawned = [e['child'] for e in events(case) if e['kind'] == 'helper_spawned']
    if not spawned:
        return
    def alive(pid):
        try: return bool(Path(f'/proc/{pid}/cmdline').read_bytes())
        except (FileNotFoundError, ProcessLookupError): return False
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        if not any(alive(pid) for pid in spawned):
            assert any(e['kind'] == 'helper_done' for e in events(case))
            return
        time.sleep(.03)
    raise RuntimeError(f'owned helpers did not finish: {spawned}')


def hh(args, case, name='normal', mode='', expected=0, shim=True, negative_probe=False):
    env = os.environ.copy()
    env.update({'HEARTH_ROOT': str(STATE), 'HEARTH_POOL': POOL,
                'SMOKE_BASE': str(BASE), 'SMOKE_CASE': case, 'SMOKE_NAME': name, 'SMOKE_MODE': mode})
    if shim:
        env['PATH'] = str(BIN) + ':' + env['PATH']
    command = [str(HH), *args]
    start = time.monotonic()
    proc = subprocess.Popen(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                            start_new_session=True)
    try:
        if negative_probe:
            deadline = time.monotonic() + 15
            while not (BASE / 'signals' / (case + '.hidden')).exists():
                if proc.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError('controlled alias disappearance was not reached')
                time.sleep(.01)
            dev = Path('/dev/zvol') / POOL / 'machines' / name
            assert not dev.exists(), 'alias was restored before the negative probe'
            probe = raw([TOOLS['e2fsck'], '-f', '-n', dev], check=False)
            save('negative-fsck.json', {'exit': probe.returncode, 'stdout': probe.stdout, 'stderr': probe.stderr})
            assert probe.returncode == 8 and 'No such file' in probe.stderr, probe.stderr
        stdout, stderr = proc.communicate(timeout=45)
    except BaseException:
        try: os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError: pass
        proc.communicate()
        raise
    row = {'case': case, 'command': command, 'mode': mode, 'shim': shim,
           'expected_exit': expected, 'exit': proc.returncode,
           'wall_s': time.monotonic() - start, 'stdout': stdout, 'stderr': stderr}
    rows.append(row)
    save('runs.json', rows)
    print(json.dumps({k: row[k] for k in ('case', 'exit', 'wall_s')}), flush=True)
    helpers_done(case)
    assert proc.returncode == expected, row
    return row


def passed(label, **extra):
    checks.append({'check': label, 'passed': True, **extra})
    save('checks.json', checks)
    print('PASS ' + label, flush=True)


def create(name, case, mode='', expected=0, size=2, **kwargs):
    return hh(['machine', 'create', name, '--image', 'tiny', '--disk-gib', str(size),
               '--vcpus', '1', '--mem-mib', '128'], case, name, mode, expected, **kwargs)


def no_machine(name):
    dataset = POOL + '/machines/' + name
    result = raw([TOOLS['zfs'], 'list', '-H', '-o', 'name', dataset], check=False)
    assert result.returncode == 1, result.stdout
    assert not (STATE / 'machines' / name).exists()
    assert not (STATE / 'mnt' / name).exists()
    alias = Path('/dev/zvol') / dataset
    deadline = time.monotonic() + 5
    while os.path.lexists(alias) and time.monotonic() < deadline:
        time.sleep(.05)
    assert not os.path.lexists(alias), f'alias remained: {alias}'
    assert raw([TOOLS['zfs'], 'list', '-H', '-o', 'name', POOL + '/images/tiny']).returncode == 0


def filesystem_size(name, gib):
    dev = Path('/dev/zvol') / POOL / 'machines' / name
    actual = int(raw([TOOLS['blockdev'], '--getsize64', dev]).stdout.strip())
    meta = raw([TOOLS['dumpe2fs'], '-h', dev]).stdout
    count = int(re.search(r'^Block count:\s+(\d+)', meta, re.M)[1])
    block = int(re.search(r'^Block size:\s+(\d+)', meta, re.M)[1])
    assert actual == count * block == gib * (1 << 30), (actual, count, block)
    return {'device_bytes': actual, 'filesystem_bytes': count * block}


def delete(name, case):
    hh(['machine', 'delete', name], case, name)
    no_machine(name)


def cleanup():
    # Terminate only helpers created by this script before attempting unmount.
    for event in events():
        if event['kind'] != 'helper_spawned':
            continue
        pid = event['child']
        try:
            command = Path(f'/proc/{pid}/cmdline').read_bytes()
            if str(BASE / 'helper.py').encode() in command:
                os.kill(pid, signal.SIGTERM)
        except (FileNotFoundError, ProcessLookupError):
            pass
    time.sleep(.1)
    mount_root = STATE / 'mnt'
    if mount_root.exists():
        for path in mount_root.iterdir():
            mounted = any(str(path) == line.split()[1] for line in Path('/proc/mounts').read_text().splitlines())
            if mounted:
                raw([TOOLS['umount'], path])
    assert not any(str(mount_root) in line for line in Path('/proc/mounts').read_text().splitlines())
    if created_pool:
        raw([TOOLS['zpool'], 'destroy', POOL])
        assert raw([TOOLS['zpool'], 'list', '-H', POOL], check=False).returncode != 0
    for path in (STATE, BASE / 'tree'):
        if path.exists(): shutil.rmtree(path)
    for path in (BASE / 'pool.img', BASE / 'tiny.ext4', BASE / 'kernel'):
        path.unlink(missing_ok=True)
    assert Path('/proc/sys/vm/overcommit_memory').read_text().strip() == original_policy
    save('cleanup.json', {'pool_absent': not created_pool or raw([TOOLS['zpool'], 'list', '-H', POOL], check=False).returncode != 0,
                         'state_absent': not STATE.exists(), 'backing_file_absent': not (BASE / 'pool.img').exists(),
                         'owned_mounts_absent': True, 'policy_unchanged': True})
    print('PASS isolated pool, state, fixtures, backing file and mounts cleaned', flush=True)


try:
    assert raw([TOOLS['zpool'], 'list', '-H', POOL], check=False).returncode != 0, 'refuse existing pool'
    save('environment.json', {'uname': raw(['uname', '-a']).stdout.strip(),
         'zfs_version': raw([TOOLS['zfs'], '--version']).stdout.strip(),
         'policy': original_policy, 'meminfo': Path('/proc/meminfo').read_text(),
         'binary_sha256': hashlib.sha256(HH.read_bytes()).hexdigest(), 'tools': TOOLS,
         'method': 'Real ZFS/ext4/host binary; private PATH fault injection, no nested guest boots.'})
    with (BASE / 'pool.img').open('xb') as backing: backing.truncate(1 << 30)
    raw([TOOLS['zpool'], 'create', '-o', 'cachefile=none', '-O', 'compression=lz4', '-O', 'mountpoint=none', POOL, BASE / 'pool.img'])
    created_pool = True
    tree = BASE / 'tree'
    (tree / 'etc/ssh').mkdir(parents=True)
    (tree / 'root').mkdir()
    (BASE / 'kernel').write_text('create-only fixture, not booted\n')
    with (BASE / 'tiny.ext4').open('xb') as ext4: ext4.truncate(64 << 20)
    raw([TOOLS['mkfs.ext4'], '-q', '-F', '-b', '4096', '-d', tree, BASE / 'tiny.ext4'])
    hh(['image', 'import', 'tiny', '--kernel', str(BASE / 'kernel'), '--rootfs-ext4',
        str(BASE / 'tiny.ext4'), '--size-gib', '1'], 'image-import', shim=False)

    create('normal', 'normal-create', shim=False)
    passed('unshimmed create grows real ext4 to 2 GiB', **filesystem_size('normal', 2))
    hh(['machine', 'resize', 'normal', '--disk-gib', '3'], 'normal-resize', shim=False)
    passed('unshimmed stopped resize grows real ext4 to 3 GiB', **filesystem_size('normal', 3))
    delete('normal', 'normal-delete')

    create('waitdev', 'delayed-device', mode='delay', negative_probe=True)
    es = events('delayed-device')
    hidden = next(e for e in es if e['kind'] == 'alias_hidden')
    fsck = next(e for e in es if e['kind'] == 'command' and e['program'] == 'e2fsck')
    assert any(e['kind'] == 'alias_restored' for e in es)
    assert fsck['start'] - hidden['time'] >= 1.8, es
    passed('delayed device is awaited before real fsck; early raw fsck fails with exit 8',
           delay_until_fsck_s=fsck['start'] - hidden['time'], **filesystem_size('waitdev', 2))
    delete('waitdev', 'delayed-delete')

    row = create('timedev', 'device-timeout', mode='timeout', expected=1)
    assert 'did not appear within 10s' in row['stderr'] and row['wall_s'] >= 9.5, row
    assert not any(e['kind'] == 'command' and e['program'] == 'e2fsck' for e in events('device-timeout'))
    no_machine('timedev')
    create('timedev', 'timeout-name-reuse')
    delete('timedev', 'timeout-reuse-delete')
    passed('real readiness timeout rolls back dataset/state and releases name')

    row = create('growfail', 'growth-failure', mode='growth-failure', expected=1)
    assert 'injected smoke filesystem-check failure' in row['stderr']
    no_machine('growfail')
    create('growfail', 'growth-name-reuse')
    delete('growfail', 'growth-reuse-delete')
    passed('failed real create removes dataset/state and permits name reuse')

    row = create('busyvol', 'busy-destroy', mode='busy-destroy', expected=1)
    assert 'injected smoke filesystem-check failure' in row['stderr']
    destroy = [e for e in events('busy-destroy') if e['kind'] == 'command' and e['program'] == 'zfs' and e['args'][0] == 'destroy']
    assert any(e['code'] != 0 and 'busy' in e['stderr'].lower() for e in destroy), destroy
    assert destroy[-1]['code'] == 0
    no_machine('busyvol')
    create('busyvol', 'busy-destroy-name-reuse')
    delete('busyvol', 'busy-destroy-reuse-delete')
    passed('actual open zvol makes destroy busy; retry succeeds and name is reusable', attempts=len(destroy))

    row = create('busykey', 'busy-unmount', mode='busy-unmount', expected=1, size=1)
    assert 'injected smoke host-key failure' in row['stderr']
    unmounts = [e for e in events('busy-unmount') if e['kind'] == 'command' and e['program'] == 'umount']
    assert any(e['code'] != 0 and 'busy' in e['stderr'].lower() for e in unmounts), unmounts
    assert unmounts[-1]['code'] == 0
    no_machine('busykey')
    create('busykey', 'busy-unmount-name-reuse', size=1)
    delete('busykey', 'busy-unmount-reuse-delete')
    passed('actual held mount makes unmount busy; retry precedes zvol cleanup', attempts=len(unmounts))

    row = create('collision', 'foreign-clone', mode='collision', expected=1, size=1)
    assert 'already exists' in row['stderr'], row
    raw([TOOLS['zfs'], 'list', '-H', '-o', 'name', POOL + '/machines/collision'])
    assert not (STATE / 'machines/collision').exists()
    assert not any(e['kind'] == 'command' and e['program'] == 'zfs' and e['args'][0] == 'destroy' for e in events('foreign-clone'))
    raw([TOOLS['zfs'], 'destroy', POOL + '/machines/collision'])
    no_machine('collision')
    passed('failed clone preserves a real dataset it did not create')

    stale = STATE / 'machines/stale'
    stale.mkdir()
    (stale / 'keep').write_text('preserve existing state\n')
    create('stale', 'foreign-state', expected=1, size=1)
    assert (stale / 'keep').read_text() == 'preserve existing state\n'
    shutil.rmtree(stale)
    no_machine('stale')
    passed('existing state directory is refused and preserved')
    listing = hh(['machine', 'list'], 'final-list')['stdout'].splitlines()
    assert len(listing) == 1 and listing[0].startswith('NAME '), listing
    volumes = raw([TOOLS['zfs'], 'list', '-H', '-t', 'volume', '-o', 'name', '-r', POOL]).stdout.splitlines()
    assert volumes == [POOL + '/images/tiny'], volumes
    passed('all created machines removed; source image remains intact')
    save('summary.json', {'passed': True, 'checks': len(checks), 'commands': len(rows), 'nested_boots': 0})
except BaseException:
    save('failure.json', {'traceback': traceback.format_exc()})
    raise
finally:
    cleanup()
