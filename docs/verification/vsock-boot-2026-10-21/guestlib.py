"""Shared pieces of the fcnest vsock checks (2026-10-21): a Firecracker guest
driven over its serial console, Firecracker's host-side vsock handshake, and
an ssh test identity pinned to the image's host key."""
import hashlib
import json
import os
import re
import socket
import subprocess
import threading
import time

FIRECRACKER = "/usr/local/bin/firecracker"
KERNEL = "/home/cno.guest/fc/vmlinux"
ROOTFS = "/home/cno.guest/fc/rootfs.squashfs"
BOOT_ARGS = "console=ttyS0 reboot=k panic=1"  # hearth-host firecracker::BOOT_ARGS
GUEST_CID = 3  # hearth-host vsock::GUEST_CID
PROMPT = r"root@[^\r\n]*# "
HERE = os.path.dirname(os.path.abspath(__file__))
RELAY = os.path.join(HERE, "relay.py")

# The Ubuntu equivalent of images/nixos/guest.nix's sshd-vsock units, written
# to /run because the image is read-only here. RuntimeDirectory: OpenSSH's
# sshd needs its privilege separation directory /run/sshd, which Ubuntu's
# ssh.service makes (not tried without it).
SOCKET_UNIT = "[Unit]\\nDescription=SSH over vsock\\n[Socket]\\nListenStream=vsock::22\\nAccept=yes\\n"
SERVICE_UNIT = (
    "[Unit]\\nDescription=SSH over vsock (one connection)\\n[Service]\\n"
    "ExecStart=-/usr/sbin/sshd -i -f /etc/ssh/sshd_config\\n"
    "StandardInput=socket\\nStandardError=journal\\n"
    "RuntimeDirectory=sshd\\nRuntimeDirectoryPreserve=yes\\n"
)


class Report:
    def __init__(self):
        self.data = {"checks": [], "observations": []}

    def check(self, name, ok, **detail):
        self.data["checks"].append({"name": name, "ok": bool(ok), **detail})
        print(("PASS " if ok else "FAIL ") + name, "" if ok else detail, flush=True)
        return bool(ok)

    def observe(self, name, **detail):
        self.data["observations"].append({"name": name, **detail})
        print("SEEN " + name, detail, flush=True)

    def failed(self):
        return [c["name"] for c in self.data["checks"] if not c["ok"]]

    def save(self, path):
        with open(path, "w") as f:
            json.dump(self.data, f, indent=1)


def vm_config(vsock):
    # hearth-host firecracker::vm_config, less the network interface (this
    # guest is reached over vsock alone), with the image's read-only squashfs
    # as root instead of a machine's writable zvol, and a smaller machine.
    return {
        "boot-source": {"kernel_image_path": KERNEL, "boot_args": BOOT_ARGS},
        "drives": [{
            "drive_id": "rootfs",
            "path_on_host": ROOTFS,
            "is_root_device": True,
            "is_read_only": True,
        }],
        "machine-config": {"vcpu_count": 1, "mem_size_mib": 256},
        "vsock": {"guest_cid": GUEST_CID, "uds_path": vsock},
    }


class Guest:
    """One Firecracker process. With `api_socket`, started the way hearth-host's
    direct mode starts it (`--api-sock <api> --config-file <vm.json>`)."""

    def __init__(self, config, vsock, log, api_socket=None):
        with open(config, "w") as f:
            json.dump(vm_config(vsock), f, indent=1)
        api = ["--api-sock", api_socket] if api_socket else ["--no-api"]
        self.log = open(log, "wb")
        self.buf = bytearray()
        self.lock = threading.Lock()
        self.count = 0
        self.started = time.monotonic()
        self.proc = subprocess.Popen(
            [FIRECRACKER, *api, "--config-file", config],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        while True:
            chunk = self.proc.stdout.read1(65536)
            if not chunk:
                break
            with self.lock:
                self.buf += chunk
            self.log.write(chunk)
            self.log.flush()

    def text(self):
        with self.lock:
            return self.buf.decode(errors="replace")

    def wait_for(self, pattern, timeout, start=0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            found = re.compile(pattern).search(self.text(), start)
            if found:
                return found
            if self.proc.poll() is not None:
                return None
            time.sleep(0.1)
        return None

    def send(self, line):
        self.proc.stdin.write(line.encode() + b"\n")
        self.proc.stdin.flush()

    def run(self, command, timeout=30):
        """Run `command` in the serial shell: (exit status, output)."""
        self.count += 1
        mark = f"__RC{self.count}__"
        start = len(self.text())
        self.send(f"{command}; echo {mark}=$?")
        found = self.wait_for(rf"{mark}=(\d+)", timeout, start)
        if not found:
            raise RuntimeError(f"no answer to {command!r}")
        return int(found.group(1)), self.text()[start:found.start()].replace("\r", "").strip()

    def boot_shell(self):
        found = self.wait_for(PROMPT, 120)
        seconds = round(time.monotonic() - self.started, 2)
        if found:
            self.run("stty -echo; PS1=''; PS2=''; dmesg -n 1")
        return found, seconds

    def enable_vsock_sshd(self):
        self.run(f"printf '{SOCKET_UNIT}' > /run/systemd/system/sshd-vsock.socket")
        self.run(f"printf '{SERVICE_UNIT}' > /run/systemd/system/sshd-vsock@.service")
        rc, out = self.run("systemctl daemon-reload && systemctl start sshd-vsock.socket"
                           " && systemctl is-active sshd-vsock.socket")
        return rc == 0 and out.splitlines()[-1:] == ["active"], out

    def authorize(self, pub):
        return self.run(
            "mount -t tmpfs -o mode=0700 tmpfs /root/.ssh && "
            f"printf '%s\\n' '{pub}' > /root/.ssh/authorized_keys && chmod 600 /root/.ssh/authorized_keys")

    def poweroff(self, timeout=60):
        """Power off from inside; the Firecracker exit status, or None."""
        self.send("poweroff")
        try:
            return self.proc.wait(timeout)
        except subprocess.TimeoutExpired:
            return None

    def stop(self):
        if self.proc.poll() is None:
            self.proc.kill()
            self.proc.wait(10)
        self.log.close()


def vsock_connect(path, port, timeout=10):
    """Firecracker's host-initiated handshake: (stream, reply line) or (None, None)."""
    stream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    stream.settimeout(timeout)
    stream.connect(path)
    stream.sendall(f"CONNECT {port}\n".encode())
    line = b""
    while len(line) < 64:
        byte = stream.recv(1)
        if not byte:
            stream.close()
            return None, None
        if byte == b"\n":
            break
        line += byte
    return stream, line.decode(errors="replace")


def read_line(stream, limit=256):
    data = b""
    while not data.endswith(b"\n") and len(data) < limit:
        byte = stream.recv(1)
        if not byte:
            break
        data += byte
    return data.decode(errors="replace").strip()


def test_identity(work):
    """A throwaway ssh key, and a known_hosts that pins the image's ed25519
    host key under the alias `vsock-guest`."""
    key = os.path.join(work, "id_ed25519")
    known_hosts = os.path.join(work, "known_hosts")
    subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "vsock-check-2026-10-21",
                    "-f", key], check=True)
    host_key = subprocess.run(["unsquashfs", "-cat", ROOTFS, "etc/ssh/ssh_host_ed25519_key.pub"],
                              capture_output=True, text=True, check=True).stdout.split()
    with open(known_hosts, "w") as f:
        f.write(f"vsock-guest {host_key[0]} {host_key[1]}\n")
    return key, known_hosts


def ssh_argv(key, known_hosts, proxy, command):
    return ["ssh", "-F", "/dev/null", "-i", key, "-o", "IdentitiesOnly=yes", "-o", "BatchMode=yes",
            "-o", "StrictHostKeyChecking=yes", "-o", f"UserKnownHostsFile={known_hosts}",
            "-o", "HostKeyAlgorithms=ssh-ed25519", "-o", "HostKeyAlias=vsock-guest",
            "-o", f"ProxyCommand={proxy}", "root@vsock-guest", command]


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def available_mib():
    for line in open("/proc/meminfo"):
        if line.startswith("MemAvailable:"):
            return int(line.split()[1]) // 1024
    return 0


def free_mib(path):
    st = os.statvfs(path)
    return st.f_bavail * st.f_frsize // (1 << 20)


def firecracker_running():
    return subprocess.run(["pgrep", "-x", "firecracker"], capture_output=True).returncode == 0


def preflight(work):
    """Refuse to start without room, or beside another Firecracker."""
    version = subprocess.run([FIRECRACKER, "--version"], capture_output=True, text=True).stdout
    before = {
        "available_mib": available_mib(), "free_disk_mib": free_mib(work),
        "firecracker": version.split("\n")[0], "firecracker_sha256": sha256(FIRECRACKER),
        "kernel_sha256": sha256(KERNEL), "rootfs_sha256": sha256(ROOTFS),
        "host_kernel": os.uname().release,
    }
    if before["free_disk_mib"] < 1000 or before["available_mib"] < 700:
        raise SystemExit(f"not enough room: {before}")
    if firecracker_running():
        raise SystemExit("another Firecracker process is running")
    return before


def give_back(work):
    """Hand the work dir's files back to the person who ran sudo."""
    owner = int(os.environ.get("SUDO_UID", "0")), int(os.environ.get("SUDO_GID", "0"))
    for top, dirs, files in os.walk(work):
        for name in dirs + files:
            os.lchown(os.path.join(top, name), *owner)
