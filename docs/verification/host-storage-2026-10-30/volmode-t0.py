#!/usr/bin/env python3
"""What catch_up_volume's wait sees: after `zfs set volmode=dev` returns, poll
/dev/zvol/<ds> every ~0.2 ms (as Path::exists does, following the link) and
log each change of (exists, rdev) for WINDOW seconds. Run as root; owns a fresh pool."""
import os, secrets, subprocess, sys, time

N = int(sys.argv[1]) if len(sys.argv) > 1 else 30
LOAD = len(sys.argv) > 2 and sys.argv[2] == "load"
WINDOW = float(sys.argv[3]) if len(sys.argv) > 3 else 1.0
tok = secrets.token_hex(4)
pool, img = f"vm0{tok}", f"/var/lib/vm0-{tok}.img"
ds, link = f"{pool}/vol", f"/dev/zvol/{pool}/vol"
sh = lambda *a: subprocess.run(a, check=True, capture_output=True)


def ident():
    try:
        st = os.stat(link)
        return (True, f"{os.major(st.st_rdev)}:{os.minor(st.st_rdev)}")
    except FileNotFoundError:
        return (False, "-")


def settle():
    last, since = None, time.monotonic()
    while True:
        now = ident()
        if now != last or not now[0]:
            last, since = now, time.monotonic()
        if time.monotonic() - since > 1:
            return now
        time.sleep(0.005)


loaders = []
try:
    with open(img, "wb") as f:
        f.truncate(2 << 30)
    sh("zpool", "create", pool, img)
    sh("zfs", "create", "-s", "-V", "256M", "-o", "volmode=default", ds)
    if LOAD:  # CPU and I/O pressure while measuring
        loaders = [subprocess.Popen(["sh", "-c", "while :; do :; done"]) for _ in range(4)]
        loaders.append(subprocess.Popen(["sh", "-c", f"while :; do dd if=/dev/zero of=/var/lib/vm0-{tok}.load bs=1M count=256 conv=fsync status=none; done"]))
    present_at_return = 0
    gaps, windows = [], []
    for i in range(N):
        sh("zfs", "set", "volmode=default", ds)
        settle()
        before = settle()
        sh("zfs", "set", "volmode=dev", "compression=lz4", ds)
        t0 = time.monotonic()
        events, last = [], None
        while time.monotonic() - t0 < WINDOW:
            now = ident()
            if now != last:
                events.append((round((time.monotonic() - t0) * 1000, 2), now))
                last = now
            time.sleep(0.0002)
        first = events[0][1]
        if first[0]:
            present_at_return += 1
        gone = [t for t, (e, _) in events if not e]
        back = [t for t, (e, _) in events if e and gone and t > gone[0]]
        if gone:
            windows.append((gone[0], back[0] if back else None))
        print(f"round {i+1}: before={before[1]} " + " ".join(f"{t}ms[{'yes' if e else 'no'} {m}]" for t, (e, m) in events))
    print(f"\nsummary: rounds={N} load={LOAD} exists_when_set_returned={present_at_return}")
    if windows:
        starts = [a for a, _ in windows]
        ends = [b for _, b in windows if b is not None]
        print(f"device vanished in {len(windows)} rounds; vanished at {min(starts)}..{max(starts)} ms, back at {min(ends) if ends else '-'}..{max(ends) if ends else '-'} ms")
finally:
    for p in loaders:
        p.kill()
    subprocess.run(["zpool", "destroy", pool], capture_output=True)
    for p in (img, f"/var/lib/vm0-{tok}.load"):
        try:
            os.remove(p)
        except FileNotFoundError:
            pass
    print("pool destroyed")
