#!/usr/bin/env python3
"""Boot a Firecracker guest in fcnest with the vsock device hearth-host
configures, and reach the guest's sshd over it (2026-10-21).

    sudo python3 run_boot.py <work dir>

Root, because Firecracker needs /dev/kvm. The guest is the Firecracker CI
Ubuntu image already in ~/fc, booted from its read-only squashfs in place,
so nothing is copied. Writes results-boot.json, the VM configs and the serial
console logs into the work dir. Never leaves Firecracker running.
"""
import hashlib
import os
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from guestlib import (RELAY, Guest, Report, firecracker_running, give_back, preflight,  # noqa: E402
                      read_line, ssh_argv, test_identity, vsock_connect)

work = os.path.abspath(sys.argv[1])
vsock = os.path.join(work, "vsock.sock")
report = Report()
PROXY = f"python3 {RELAY} {vsock} 22"


def guest(tag):
    return Guest(os.path.join(work, f"vm-{tag}.json"), vsock, os.path.join(work, f"console-{tag}.log"))


def first_boot(key, known_hosts):
    g = guest("boot1")
    try:
        found, seconds = g.boot_shell()
        if not report.check("the guest boots to a root shell on its serial console", found, seconds=seconds):
            return False
        _, boot_id = g.run("cat /proc/sys/kernel/random/boot_id")
        _, kernel = g.run("uname -r")
        _, lines = g.run("dmesg | grep -i vsock")
        report.observe("guest kernel", release=kernel, vsock_log=lines.splitlines())
        rc, out = g.run("ls -l /dev/vsock")
        report.check("the guest has /dev/vsock", rc == 0, output=out)
        report.check("Firecracker made the host-side socket", os.path.exists(vsock), path=vsock)

        stream, reply = vsock_connect(vsock, 22)
        report.check("CONNECT 22 is refused while nothing listens in the guest", stream is None, reply=reply)

        ok, out = g.enable_vsock_sshd()
        report.check("sshd-vsock.socket starts in the guest", ok, output=out)
        _, listening = g.run("ss -l -n --vsock")
        report.observe("guest vsock listeners (ss)", ss=listening.splitlines())

        stream, reply = vsock_connect(vsock, 22)
        banner = read_line(stream) if stream else ""
        if stream:
            stream.close()
        report.check("CONNECT 22 answers OK <port>, then the guest's sshd banner",
                     stream is not None and reply.startswith("OK ") and banner.startswith("SSH-2.0-"),
                     reply=reply, banner=banner)
        stream, reply = vsock_connect(vsock, 2222)
        report.check("CONNECT to a port nobody listens on is refused", stream is None, reply=reply)

        rc, out = g.authorize(open(key + ".pub").read().strip())
        report.check("a test key is authorized in the guest (tmpfs over /root/.ssh)", rc == 0, output=out)

        started = time.monotonic()
        r = subprocess.run(ssh_argv(key, known_hosts, PROXY, "cat /proc/sys/kernel/random/boot_id; uname -r"),
                           capture_output=True, text=True, timeout=60)
        words = r.stdout.split()
        report.check("ssh logs in over vsock: host key from the image, same boot id as the serial console",
                     r.returncode == 0 and words[:1] == [boot_id] and words[1:2] == [kernel],
                     seconds=round(time.monotonic() - started, 2), exit=r.returncode,
                     stdout=r.stdout, stderr=r.stderr[-500:])

        started = time.monotonic()
        both = [subprocess.Popen(ssh_argv(key, known_hosts, PROXY, "sleep 5; cat /proc/sys/kernel/random/boot_id"),
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) for _ in range(2)]
        outs = [p.communicate(timeout=60) for p in both]
        seconds = round(time.monotonic() - started, 2)
        # One after the other would take at least 10 s.
        report.check("two ssh sessions over vsock at once (one sshd per connection)",
                     all(p.returncode == 0 for p in both) and all(o[0].strip() == boot_id for o in outs)
                     and seconds < 9, seconds=seconds, exits=[p.returncode for p in both])

        data = os.urandom(8 << 20)
        r = subprocess.run(ssh_argv(key, known_hosts, PROXY, "sha256sum"), input=data,
                           capture_output=True, timeout=120)
        echoed = r.stdout.decode(errors="replace").split()[:1]
        report.check("8 MiB through ssh over vsock arrives intact",
                     r.returncode == 0 and echoed == [hashlib.sha256(data).hexdigest()], exit=r.returncode)

        started = time.monotonic()
        code = g.poweroff()
        report.check("poweroff in the guest ends the Firecracker process", code is not None,
                     exit=code, seconds=round(time.monotonic() - started, 2))
        return True
    finally:
        g.stop()


def later_boots():
    stale = os.path.exists(vsock)
    report.observe("the vsock socket file is left behind when Firecracker exits", left=stale)
    if stale:
        g = guest("boot2-stale-socket")
        try:
            code = g.proc.wait(15)
        except subprocess.TimeoutExpired:
            code = None
        errors = [line for line in g.text().splitlines() if "rror" in line][-3:]
        report.observe("booting again with the old socket file in place", exit=code, errors=errors)
        g.stop()
        os.remove(vsock)  # what hearth-host does before each boot (host.rs)

    g = guest("boot2")
    try:
        found, seconds = g.boot_shell()
        report.check("the guest boots again once the old socket is removed", found, seconds=seconds)
        if found:
            stream, reply = vsock_connect(vsock, 22)
            report.check("after a reboot nothing listens: units in /run do not survive, so the "
                         "listener has to be part of the image", stream is None, reply=reply)
            g.poweroff()
    finally:
        g.stop()


def main():
    os.makedirs(work, exist_ok=True)
    report.data["before"] = preflight(work)
    if os.path.exists(vsock):
        sys.exit(f"{vsock} already exists")
    key, known_hosts = test_identity(work)
    try:
        if first_boot(key, known_hosts):
            later_boots()
    finally:
        for path in (key, key + ".pub", vsock):
            if os.path.exists(path):
                os.remove(path)
        report.data["after"] = {"firecracker_running": firecracker_running(), "socket_left": os.path.exists(vsock)}
        report.save(os.path.join(work, "results-boot.json"))
        give_back(work)
    failed = report.failed()
    print(f"{len(report.data['checks']) - len(failed)}/{len(report.data['checks'])} checks passed")
    sys.exit(1 if failed or report.data["after"]["firecracker_running"] else 0)


main()
