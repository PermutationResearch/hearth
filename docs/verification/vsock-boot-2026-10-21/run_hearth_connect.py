#!/usr/bin/env python3
"""hearth-host's own vsock code against a real Firecracker guest in fcnest
(2026-10-21).

    sudo python3 run_hearth_connect.py <work dir> <hearth-host binary>

hearth-host cannot create a machine here: image import and machine creation
write guest filesystems only inside the libguestfs appliance, which fcnest
cannot run (systemd 255). So each machine record below is written by hand.

Direct mode (`--unsafe-direct-development`): Firecracker is started the way
hearth-host starts it (`--api-sock <machine dir>/api.sock --config-file
<machine dir>/vm.json`), so hearth-host's `refresh` finds it by its command
line and treats the machine as running. Then ssh goes through
`machine connect <name> 22` and through the control plane's forced command
(`rpc` with SSH_ORIGINAL_COMMAND="connect <name> 22").

Jailed layout: in a jail, the host reaches the guest's socket at
<jail base>/firecracker/<name>/root/<machine dir>/vsock.sock. Nothing is
booted. A stand-in process carries each name's API socket path in its
command line, so hearth-host treats the machine as running and tries the
connection. The state root is as long as the default /var/lib/hearth.
"""
import hashlib
import json
import os
import shutil
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from guestlib import (FIRECRACKER, Guest, Report, firecracker_running, give_back,  # noqa: E402
                      preflight, sha256, ssh_argv, test_identity)

work = os.path.abspath(sys.argv[1])
binary = os.path.abspath(sys.argv[2])
report = Report()
NAME = "vs1"
DIRECT_ROOT = os.path.join(work, "root")
JAIL_ROOT = "/tmp/hearth-vsk"  # as long as /var/lib/hearth
SHORT_JAIL_BASE = "/tmp/hearth-jail"  # as long as /srv/hearth-jail (docs/operations/real-stack-host.md)
SUN_PATH_MAX = 107  # sockaddr_un.sun_path is 108 bytes with its NUL

HEARTH = f"{binary} --root {DIRECT_ROOT} --firecracker {FIRECRACKER} --unsafe-direct-development"
CONNECT_PROXY = f"{HEARTH} machine connect {NAME} 22"
RPC_PROXY = f"env SSH_ORIGINAL_COMMAND='connect {NAME} 22' {HEARTH} rpc"


def record(root, name, slot):
    """A stopped machine record in hearth-host's format (model.rs Machine)."""
    machine_dir = os.path.join(root, "machines", name)
    os.makedirs(machine_dir)
    with open(os.path.join(machine_dir, "machine.json"), "w") as f:
        json.dump({
            "name": name, "image": "fc-ci-ubuntu-24.04", "vcpus": 1, "mem_mib": 256, "disk_gib": 1,
            "slot": slot, "power": {"state": "stopped", "last_stop": None}, "cloned_from": None,
            "created_at_unix": int(time.time()), "cert_access": None,
        }, f)
    return machine_dir


def hearth(root, *args, direct=True, command=None):
    argv = [binary, "--root", root, "--firecracker", FIRECRACKER]
    if direct:
        argv.append("--unsafe-direct-development")
    env = dict(os.environ)
    if command is not None:
        env["SSH_ORIGINAL_COMMAND"] = command
    return subprocess.run(argv + list(args), capture_output=True, text=True, env=env,
                          stdin=subprocess.DEVNULL, timeout=60)


def direct_mode(key, known_hosts):
    machine_dir = record(DIRECT_ROOT, NAME, 4001)
    vsock = os.path.join(machine_dir, "vsock.sock")
    api = os.path.join(machine_dir, "api.sock")
    r = hearth(DIRECT_ROOT, "machine", "connect", NAME, "22")
    report.check("before boot, machine connect refuses: not running",
                 r.returncode == 1 and f"machine {NAME} is not running" in r.stderr, stderr=r.stderr.strip())

    g = Guest(os.path.join(machine_dir, "vm.json"), vsock, os.path.join(work, "console-hearth.log"), api)
    try:
        found, seconds = g.boot_shell()
        if not report.check("the guest boots, Firecracker started with hearth-host's direct-mode arguments",
                            found, seconds=seconds):
            return
        _, boot_id = g.run("cat /proc/sys/kernel/random/boot_id")

        r = hearth(DIRECT_ROOT, "machine", "show", NAME)
        power = json.loads(r.stdout).get("power") if r.returncode == 0 else None
        report.check("machine show finds the VMM by its command line: running, with its pid",
                     power == {"state": "running", "pid": g.proc.pid}, power=power, stderr=r.stderr.strip())

        r = hearth(DIRECT_ROOT, "machine", "connect", NAME, "22")
        report.check("machine connect before the guest listens: not listening",
                     r.returncode == 1 and "not listening on vsock port 22" in r.stderr, stderr=r.stderr.strip())

        ok, out = g.enable_vsock_sshd()
        report.check("sshd-vsock.socket starts in the guest", ok, output=out)
        rc, out = g.authorize(open(key + ".pub").read().strip())
        report.check("a test key is authorized in the guest (tmpfs over /root/.ssh)", rc == 0, output=out)

        for label, proxy in (("machine connect <name> 22", CONNECT_PROXY),
                             ("the control plane's route, rpc with connect <name> 22", RPC_PROXY)):
            started = time.monotonic()
            r = subprocess.run(ssh_argv(key, known_hosts, proxy, "cat /proc/sys/kernel/random/boot_id"),
                               capture_output=True, text=True, timeout=60)
            report.check(f"ssh logs in through {label}: pinned host key, same boot id",
                         r.returncode == 0 and r.stdout.strip() == boot_id,
                         seconds=round(time.monotonic() - started, 2), exit=r.returncode,
                         stdout=r.stdout.strip(), stderr=r.stderr[-500:])

        for command, expected in ((f"connect {NAME} 2222", "vsock port 2222 is not open to the control plane"),
                                  (f"connect {NAME} 22; id", "unknown remote command"),
                                  ("connect ../vs1 22", "invalid machine name")):
            r = hearth(DIRECT_ROOT, "rpc", command=command)
            report.check(f"rpc refuses {command!r}", r.returncode == 1 and expected in r.stderr,
                         stderr=r.stderr.strip())
        r = hearth(DIRECT_ROOT, "machine", "connect", NAME, "2222")
        report.check("machine connect to a port nobody listens on: not listening",
                     r.returncode == 1 and "not listening on vsock port 2222" in r.stderr, stderr=r.stderr.strip())

        data = os.urandom(8 << 20)
        r = subprocess.run(ssh_argv(key, known_hosts, CONNECT_PROXY, "sha256sum"), input=data,
                           capture_output=True, timeout=120)
        echoed = r.stdout.decode(errors="replace").split()[:1]
        report.check("8 MiB through hearth-host's relay arrives intact",
                     r.returncode == 0 and echoed == [hashlib.sha256(data).hexdigest()], exit=r.returncode)

        started = time.monotonic()
        both = [subprocess.Popen(ssh_argv(key, known_hosts, RPC_PROXY, "sleep 5; cat /proc/sys/kernel/random/boot_id"),
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) for _ in range(2)]
        outs = [p.communicate(timeout=60) for p in both]
        seconds = round(time.monotonic() - started, 2)
        report.check("two ssh sessions at once through rpc (one sshd per connection)",
                     all(p.returncode == 0 for p in both) and all(o[0].strip() == boot_id for o in outs)
                     and seconds < 9, seconds=seconds, exits=[p.returncode for p in both])

        code = g.poweroff()
        report.check("poweroff in the guest ends the Firecracker process", code is not None, exit=code)
    finally:
        g.stop()
        shutil.copy(os.path.join(machine_dir, "machine.json"), os.path.join(work, "machine-final.json"))


def jailed_layout():
    cases = []
    for base, label, initial in ((None, "default (<root>/jails)", "d"),
                                 (SHORT_JAIL_BASE, "16 characters, like /srv/hearth-jail", "s")):
        jail_base = base or os.path.join(JAIL_ROOT, "jails")
        for length in (16, 17, 18, 19, 40):
            name = f"{initial}{length:02d}" + "x" * (length - 3)
            machine_dir = record(JAIL_ROOT, name, 4100 + len(cases))
            standin = subprocess.Popen(["python3", "-c", "import time; time.sleep(60)",
                                        os.path.join(machine_dir, "api.sock")])
            try:
                time.sleep(0.2)
                r = hearth(JAIL_ROOT, *(["--jail-base", base] if base else []), "machine", "connect", name, "22",
                           direct=False)
            finally:
                standin.kill()
                standin.wait()
            path = os.path.join(jail_base, "firecracker", name, "root", machine_dir.lstrip("/"), "vsock.sock")
            cases.append({"jail_base": label, "name_length": length, "socket_path_bytes": len(path.encode()),
                          "exit": r.returncode, "stderr": r.stderr.strip()})
    for case in cases:
        case["addressable"] = "SUN_LEN" not in case["stderr"]
    report.data["jailed_layout"] = cases
    for label in {c["jail_base"] for c in cases}:
        rows = [c for c in cases if c["jail_base"] == label]
        reachable = [c["name_length"] for c in rows if c["addressable"]]
        report.observe(f"jailed layout, jail base {label}: longest machine name whose vsock socket "
                       "the host can address", longest=max(reachable, default=None),
                       name_limit=40, paths={c["name_length"]: c["socket_path_bytes"] for c in rows})
    fits = [c for c in cases if c["socket_path_bytes"] <= SUN_PATH_MAX]
    report.check("in the jailed layout, every name whose socket path fits in 107 bytes gets past the "
                 "address (to 'No such file': nothing listens there)",
                 fits and all(c["addressable"] and "No such file" in c["stderr"] for c in fits))
    report.check("the stand-in made each machine count as running (no 'not running' refusal)",
                 all("is not running" not in c["stderr"] for c in cases))


def main():
    os.makedirs(work, exist_ok=True)
    report.data["before"] = preflight(work)
    report.data["before"]["hearth_host_sha256"] = sha256(binary)
    for path in (DIRECT_ROOT, JAIL_ROOT, SHORT_JAIL_BASE):
        if os.path.exists(path):
            sys.exit(f"{path} already exists")
    key, known_hosts = test_identity(work)
    try:
        direct_mode(key, known_hosts)
        jailed_layout()
    finally:
        for path in (key, key + ".pub"):
            if os.path.exists(path):
                os.remove(path)
        for path in (DIRECT_ROOT, JAIL_ROOT):
            shutil.rmtree(path, ignore_errors=True)
        report.data["after"] = {
            "firecracker_running": firecracker_running(),
            "left": [p for p in (DIRECT_ROOT, JAIL_ROOT, SHORT_JAIL_BASE) if os.path.exists(p)],
        }
        report.save(os.path.join(work, "results-hearth.json"))
        give_back(work)
    failed = report.failed()
    print(f"{len(report.data['checks']) - len(failed)}/{len(report.data['checks'])} checks passed")
    sys.exit(1 if failed or report.data["after"]["firecracker_running"] else 0)


main()
