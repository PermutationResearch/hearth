#!/usr/bin/env python3
"""Real host RPC probe for a disposable Linux guest; never run on a shared host."""
import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import traceback
import uuid


def command(*args):
    result = subprocess.run(args, text=True, capture_output=True, timeout=30)
    if result.returncode:
        raise RuntimeError(f"{args[0]} failed ({result.returncode}): {result.stderr.strip()}")
    return result.stdout


def main():
    if os.geteuid() != 0 or not Path("/run/hearth-disposable-zfs-probe").is_file():
        raise RuntimeError("requires root inside the explicitly marked disposable guest")
    for tool in ("zpool", "zfs", "modprobe", "findmnt"):
        if not shutil.which(tool):
            print(f"HEARTH_REAL_ZFS_UNAVAILABLE missing={tool}", flush=True)
            return 77
    loaded = subprocess.run(["modprobe", "zfs"], text=True, capture_output=True, timeout=30)
    if loaded.returncode:
        print(f"HEARTH_REAL_ZFS_UNAVAILABLE module={loaded.stderr.strip()}", flush=True)
        return 77
    binary = Path("/mnt/seed/hhost")
    if not binary.is_file():
        raise RuntimeError("missing test host binary")
    work = Path(tempfile.mkdtemp(prefix="hearth-zfs-probe-", dir="/var/tmp"))
    pool = "hearthprobe" + uuid.uuid4().hex[:12]
    existing = command("zpool", "list", "-H", "-o", "name").splitlines()
    if pool in existing:
        raise RuntimeError("refusing an existing pool name")
    vdev = work / "vdev"
    with vdev.open("xb") as file:
        file.truncate(128 * 1024 * 1024)
    root = work / "state"
    root.mkdir()
    mount = root / "script-snapshots"
    mount.mkdir()
    command("zpool", "create", "-f", "-o", "cachefile=none", "-O", "mountpoint=none", pool, str(vdev))
    command("zfs", "create", "-o", f"mountpoint={mount}", "-o", "sync=standard", f"{pool}/script-snapshots")
    mount.chmod(0o700)

    def rpc(payload, removal=False):
        removal_flag = ["--script-snapshot-removal"] if removal else []
        result = subprocess.run(
            [str(binary), "--root", str(root), "--pool", pool, "--script-snapshots", *removal_flag, "rpc"],
            input=json.dumps(payload), text=True, capture_output=True, timeout=30,
        )
        if result.returncode:
            raise RuntimeError(f"host RPC exited {result.returncode}: {result.stderr}")
        return json.loads(result.stdout)

    data = bytes(range(256)) * 250
    digest = hashlib.sha256(data).hexdigest()
    for offset in range(0, len(data), 32768):
        request = {"op": "script_snapshot_append", "sha256": digest, "offset": offset,
                   "data": base64.b64encode(data[offset:offset + 32768]).decode()}
        assert rpc(request)["ok"]
        assert rpc(request)["ok"]
    assert rpc({"op": "script_snapshot_finish", "sha256": digest})["ok"]
    command("zpool", "export", pool)
    command("zpool", "import", "-d", str(work), "-o", "cachefile=none", pool)
    restored = bytearray()
    while len(restored) < len(data):
        result = rpc({"op": "script_snapshot_read", "sha256": digest,
                      "offset": len(restored), "limit": 32768})
        assert result["ok"], result
        restored.extend(base64.b64decode(result["result"]["data"], validate=True))
    assert restored == data and hashlib.sha256(restored).hexdigest() == digest
    with (mount / digest).open("r+b") as file:
        file.write(b"corruption")
        file.flush()
        os.fsync(file.fileno())
    assert not rpc({"op": "script_snapshot_finish", "sha256": digest})["ok"]
    collected_data = b"snapshot republished after a fenced deletion"
    collected_digest = hashlib.sha256(collected_data).hexdigest()
    append = {"op": "script_snapshot_append", "sha256": collected_digest, "offset": 0,
              "data": base64.b64encode(collected_data).decode()}
    finish = {"op": "script_snapshot_finish", "sha256": collected_digest}
    remove = {"op": "script_snapshot_remove_fenced", "sha256": collected_digest, "generation": 1}
    assert rpc(append)["ok"] and rpc(finish)["ok"]
    assert not rpc(remove)["ok"], "removal must default off"
    assert rpc(remove, removal=True)["ok"]
    assert rpc(append)["ok"] and rpc(finish)["ok"]
    command("zpool", "export", pool)
    command("zpool", "import", "-d", str(work), "-o", "cachefile=none", pool)
    assert rpc(remove, removal=True)["ok"], "a completed retry must be harmless"
    result = rpc({"op": "script_snapshot_read", "sha256": collected_digest, "offset": 0, "limit": 1024})
    assert result["ok"] and base64.b64decode(result["result"]["data"]) == collected_data
    partial = mount / f".{collected_digest}.partial"
    partial.symlink_to(mount / collected_digest)
    remove["generation"] = 2
    assert not rpc(remove, removal=True)["ok"], "invalid partial must stop removal"
    partial.unlink()
    command("zpool", "export", pool)
    command("zpool", "import", "-d", str(work), "-o", "cachefile=none", pool)
    assert rpc(remove, removal=True)["ok"], "the pending generation must recover"
    assert not rpc({"op": "script_snapshot_read", "sha256": collected_digest, "offset": 0, "limit": 1024})["ok"]
    assert not rpc({**remove, "generation": 1}, removal=True)["ok"], "stale generations must be refused"
    command("zpool", "export", pool)
    print("HEARTH_REAL_ZFS_PASS chunk_retry=ok export_import=ok digest_corruption=detected fenced_retry=ok pending_recovery=ok", flush=True)


if __name__ == "__main__":
    try:
        exit_code = main()
    except BaseException:
        print("HEARTH_REAL_ZFS_FAIL", flush=True)
        traceback.print_exc()
        sys.exit(1)
    sys.exit(exit_code)
