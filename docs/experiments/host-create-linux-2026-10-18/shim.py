#!/usr/bin/python3
"""Private PATH injection: real host tools except explicit failure cases."""
import json, os, subprocess, sys, time
from pathlib import Path
base = Path(os.environ['SMOKE_BASE'])
case = os.environ['SMOKE_CASE']
mode = os.environ.get('SMOKE_MODE', '')
name = os.environ['SMOKE_NAME']
program = Path(sys.argv[0]).name
args = sys.argv[1:]
config = json.loads((base / 'tools.json').read_text())
real = config[program]
dataset = 'hthcreate261018/machines/' + name
dev = Path('/dev/zvol') / dataset


def event(kind, **extra):
    row = {'kind': kind, 'case': case, 'time': time.monotonic(), 'pid': os.getpid(), **extra}
    fd = os.open(base / 'evidence/events.jsonl', os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
    try: os.write(fd, (json.dumps(row) + '\n').encode())
    finally: os.close(fd)


def helper(kind, target, *extra):
    proc = subprocess.Popen(['/usr/bin/python3', str(base / 'helper.py'), kind, str(target), *extra],
                            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL, close_fds=True, start_new_session=True)
    event('helper_spawned', child=proc.pid, mode=kind)
    if kind != 'alias':
        deadline = time.monotonic() + 5
        while not (base / 'signals' / (case + '.held')).exists():
            if proc.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError('bounded holder did not become ready')
            time.sleep(.01)


def inject_once():
    try: (base / 'signals' / (case + '.injected')).open('x').close(); return True
    except FileExistsError: return False

if program == 'e2fsck' and args[-1] == str(dev) and mode in ('growth-failure', 'busy-destroy') and inject_once():
    if mode == 'busy-destroy': helper('device', dev)
    event('injected_error', program=program, code=8, mode=mode)
    print('injected smoke filesystem-check failure', file=sys.stderr)
    sys.exit(8)
if program == 'ssh-keygen' and '-A' in args and mode == 'busy-unmount' and inject_once():
    helper('cwd', args[args.index('-f') + 1])
    event('injected_error', program=program, code=1, mode=mode)
    print('injected smoke host-key failure', file=sys.stderr)
    sys.exit(1)
if program == 'zfs' and args[:1] == ['clone'] and args[-1] == dataset and mode == 'collision' and inject_once():
    first = subprocess.run([real, *args], capture_output=True)
    assert first.returncode == 0, first.stderr
    event('external_clone_created', dataset=dataset)

started = time.monotonic()
out = subprocess.run([real, *args], capture_output=True)
event('command', program=program, args=args, start=started, code=out.returncode,
      stdout=out.stdout.decode(errors='replace'), stderr=out.stderr.decode(errors='replace'))
sys.stdout.buffer.write(out.stdout)
sys.stderr.buffer.write(out.stderr)
if program == 'zfs' and args[:1] == ['set'] and args[-1] == dataset and mode in ('delay', 'timeout') and out.returncode == 0:
    subprocess.run([config['udevadm'], 'settle', '--timeout=5'], check=True)
    assert dev.is_symlink() and dev.exists(), str(dev)
    target = os.readlink(dev)
    dev.unlink()
    event('alias_hidden', alias=str(dev), target=target)
    (base / 'signals' / (case + '.hidden')).write_text(str(dev))
    if mode == 'delay': helper('alias', dev, target)
sys.exit(out.returncode)
