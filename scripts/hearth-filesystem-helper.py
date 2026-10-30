#!/usr/bin/python3
"""Fixed libguestfs controller, invoked only by the host's isolated transient unit.

This program never mounts a guest filesystem on the host or runs a guest binary
there. The static worker runs through guestfs.command inside the appliance.
All failures intentionally have one generic response; request/key data is private.
"""

import json
import os
import re
import sys

VERSION = 1
MAX_REQUEST_BYTES = 262144
MAX_REPLY_BYTES = 65536
REQUEST = "/hearth-request.json"
WORKER = "/hearth-worker"
APPLIANCE = "/appliance"
DISK = "/dev/hearth-disk"
SOURCE = "/hearth-source"
SENTINEL = "/.hearth-fs-appliance-worker"


def strict_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate field")
        result[key] = value
    return result


def decode(data, limit):
    if len(data) > limit:
        raise ValueError("message too large")
    return json.loads(data, object_pairs_hook=strict_object)


def read_request(path=REQUEST):
    with open(path, "rb") as stream:
        request = decode(stream.read(MAX_REQUEST_BYTES + 1), MAX_REQUEST_BYTES)
    if not isinstance(request, dict) or set(request) != {
        "version", "token", "device", "operation"
    }:
        raise ValueError("invalid request")
    if type(request["version"]) is not int or request["version"] != VERSION:
        raise ValueError("invalid version")
    if not isinstance(request["token"], str) or not re.fullmatch(
        "[0-9a-f]{32}", request["token"]
    ):
        raise ValueError("invalid token")
    operation = request["operation"]
    if not isinstance(operation, dict):
        raise ValueError("invalid operation")
    keys = {
        "grow": {"action"},
        "import_squashfs": {"action", "source"},
        "personalize": {
            "action", "machine", "os", "operator", "machine_id", "private_key", "public_key"
        },
        "accounts": {"action", "machine", "os", "operator", "accounts"},
        "personalize_accounts": {"action", "identity", "accounts"},
    }
    action = operation.get("action")
    if not isinstance(action, str) or action not in keys or set(operation) != keys[action]:
        raise ValueError("invalid operation")
    return request


def checked_reply(data, token):
    reply = decode(data.encode("utf-8"), MAX_REPLY_BYTES)
    if not isinstance(reply, dict) or set(reply) != {"version", "token", "result"}:
        raise ValueError("invalid response")
    if type(reply["version"]) is not int or reply["version"] != VERSION:
        raise ValueError("invalid response version")
    if reply["token"] != token or reply["result"] is None:
        raise ValueError("invalid response token/result")
    result = reply["result"]
    if not isinstance(result, dict) or result.get("status") not in {"done", "accounts"}:
        raise ValueError("invalid response result")
    return result


def fixed_environment(hypervisor):
    os.environ.clear()
    os.environ.update({
        "PATH": os.path.dirname(hypervisor) + ":/usr/sbin:/usr/bin:/sbin:/bin",
        "LANG": "C", "HOME": "/work", "TMPDIR": "/work",
        "LIBGUESTFS_BACKEND": "direct",
        "LIBGUESTFS_BACKEND_SETTINGS": "force_kvm",
        "LIBGUESTFS_PATH": APPLIANCE,
        "LIBGUESTFS_TMPDIR": "/work", "LIBGUESTFS_CACHEDIR": "/work",
    })


def apply(request, factory, hypervisor, request_path=REQUEST):
    # An isolated Python interpreter ignores caller Python search paths. Explicit
    # libguestfs settings also prevent environment-selected backends/appliances.
    fixed_environment(hypervisor)
    guest = factory(python_return_dict=True)
    try:
        guest.set_backend("direct")
        guest.set_backend_settings(["force_kvm"])
        guest.set_path(APPLIANCE)
        guest.set_hv(hypervisor)
        guest.set_network(False)
        guest.set_memsize(512)
        guest.set_verbose(False)
        guest.set_trace(False)
        guest.add_drive_opts(DISK, format="raw", readonly=False, protocol="file")
        action = request["operation"]["action"]
        if action == "import_squashfs":
            guest.add_drive_opts(SOURCE, format="raw", readonly=True, protocol="file")
        guest.launch()
        if action == "grow":
            guest.e2fsck("/dev/sda", correct=True)
            guest.resize2fs("/dev/sda")
            result = {"status": "done"}
        elif action == "import_squashfs":
            # Both filesystem parsers and cp run in the appliance, never in the
            # host kernel. The source is a raw, read-only drive with fixed type.
            guest.mkfs("ext4", "/dev/sda")
            guest.mount_vfs("", "ext4", "/dev/sda", "/")
            source_dir = "/.hearth-source-" + request["token"]
            guest.mkdir(source_dir)
            guest.mount_vfs("ro", "squashfs", "/dev/sdb", source_dir)
            guest.cp_a(source_dir + "/.", "/")
            guest.umount(source_dir)
            guest.rmdir(source_dir)
            result = {"status": "done"}
        else:
            guest.mount_vfs("", "ext4", "/dev/sda", "/")
            work = "/.hearth-worker-" + request["token"]
            # mkdir is exclusive: never upload through a pre-existing symlink.
            guest.mkdir(work)
            guest.chmod(0o700, work)
            # Remove a previous failed operation's marker or symlink without
            # following it. An unexpected directory fails closed in rm_f.
            guest.rm_f(SENTINEL)
            guest.write(SENTINEL, "hearth-fs-appliance-v1\n")
            guest.chmod(0o600, SENTINEL)
            guest.chown(0, 0, SENTINEL)
            guest.upload(WORKER, work + "/worker")
            guest.chmod(0o500, work + "/worker")
            guest.upload(request_path, work + "/request.json")
            guest.chmod(0o400, work + "/request.json")
            # Only the validated static worker is executed in the guest chroot;
            # it consumes a file because guestfs.command has no request stdin.
            response = guest.command([work + "/worker", work + "/request.json"])
            result = checked_reply(response, request["token"])
            expected = "accounts" if action in ("accounts", "personalize_accounts") else "done"
            if result["status"] != expected:
                raise ValueError("unexpected worker result")
            guest.rm(work + "/worker")
            guest.rm(work + "/request.json")
            guest.rmdir(work)
            guest.rm(SENTINEL)
        guest.sync()
        guest.umount_all()
        guest.shutdown()
        # Success is emitted only after qemu/appliance shutdown and handle close.
        guest.close()
        guest = None
        return {"version": VERSION, "token": request["token"], "result": result}
    finally:
        if guest is not None:
            # Outer transient unit supplies a hard wall deadline even if library
            # error cleanup blocks. The host retains its writer intent on error.
            guest.close()


def main():
    request = None
    try:
        if len(sys.argv) != 2 or not os.path.isabs(sys.argv[1]):
            raise ValueError("fixed hypervisor path required")
        request = read_request()
        fixed_environment(sys.argv[1])
        import guestfs  # official installed binding, never an optional fallback

        response = apply(request, guestfs.GuestFS, sys.argv[1])
        encoded = json.dumps(response, separators=(",", ":")).encode("utf-8")
        if len(encoded) > MAX_REPLY_BYTES:
            raise ValueError("response too large")
        sys.stdout.buffer.write(encoded + b"\n")
        sys.stdout.buffer.flush()
        return 0
    except Exception:
        # No exception text, filenames, account data, or key material is logged.
        if request is not None:
            response = {"version": VERSION, "token": request["token"], "result": None}
            sys.stdout.write(json.dumps(response, separators=(",", ":")) + "\n")
            sys.stdout.flush()
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
