"""Defensive controller tests; fake guestfs cannot qualify a real appliance."""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
import unittest.mock

spec = importlib.util.spec_from_file_location(
    "hearth_filesystem_helper", Path(__file__).with_name("hearth-filesystem-helper.py")
)
helper = importlib.util.module_from_spec(spec)
spec.loader.exec_module(helper)
TOKEN = "a" * 32


def request(action, **fields):
    return {"version": 1, "token": TOKEN, "device": "/dev/zvol/fixture", "operation": {"action": action, **fields}}


class Appliance:
    def __init__(self, **kwargs):
        self.calls = []
        self.closed = False
        self.output = json.dumps({"version": 1, "token": TOKEN, "result": {"status": "done"}})

    def __getattr__(self, name):
        def call(*args, **kwargs):
            self.calls.append((name, args, kwargs))
            if name == "exists":
                return False
            if name == "command":
                return self.output
            if name == "close":
                self.closed = True
        return call


class ControllerTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(unittest.mock.patch.dict("os.environ"))

    def apply(self, req, appliance=None):
        guest = appliance or Appliance()
        result = helper.apply(req, lambda **_: guest, "/nix/store/fixture-qemu/bin/qemu-system-x86_64")
        return guest, result

    def test_grow_uses_kvm_raw_drive_no_network_and_appliance_fsck(self):
        guest, result = self.apply(request("grow"))
        for entry in [
            ("set_backend", ("direct",), {}),
            ("set_backend_settings", (["force_kvm"],), {}),
            ("set_path", ("/appliance",), {}),
            ("set_hv", ("/nix/store/fixture-qemu/bin/qemu-system-x86_64",), {}),
            ("set_network", (False,), {}),
            ("add_drive_opts", ("/dev/hearth-disk",), {"format": "raw", "readonly": False, "protocol": "file"}),
            ("e2fsck", ("/dev/sda",), {"correct": True}),
            ("resize2fs", ("/dev/sda",), {}),
        ]:
            self.assertIn(entry, guest.calls)
        self.assertEqual({"status": "done"}, result["result"])
        self.assertEqual(["sync", "umount_all", "shutdown", "close"], [entry[0] for entry in guest.calls[-4:]])

    def test_import_uses_readonly_raw_source_and_explicit_filesystem_types(self):
        guest, _ = self.apply(request("import_squashfs", source="/untrusted.squashfs"))
        self.assertIn(("add_drive_opts", ("/hearth-source",), {"format": "raw", "readonly": True, "protocol": "file"}), guest.calls)
        self.assertIn(("mount_vfs", ("", "ext4", "/dev/sda", "/"), {}), guest.calls)
        source = "/.hearth-source-" + TOKEN
        self.assertIn(("mount_vfs", ("ro", "squashfs", "/dev/sdb", source), {}), guest.calls)
        self.assertIn(("cp_a", (source + "/.", "/"), {}), guest.calls)
        self.assertNotIn("command", [entry[0] for entry in guest.calls])

    def test_personalization_executes_only_uploaded_worker_inside_appliance(self):
        guest, _ = self.apply(request("personalize"))
        work = "/.hearth-worker-" + TOKEN
        self.assertIn(("upload", ("/hearth-worker", work + "/worker"), {}), guest.calls)
        self.assertIn(("command", ([work + "/worker", work + "/request.json"],), {}), guest.calls)
        self.assertLess([entry[0] for entry in guest.calls].index("mkdir"), [entry[0] for entry in guest.calls].index("upload"))

    def test_identity_and_accounts_run_in_one_appliance_and_need_an_accounts_reply(self):
        req = request("personalize_accounts", identity={}, accounts=[])
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "request.json"
            path.write_text(json.dumps(req))
            self.assertEqual(helper.read_request(path), req)
            for missing in ["identity", "accounts"]:
                partial = {**req, "operation": {k: v for k, v in req["operation"].items() if k != missing}}
                path.write_text(json.dumps(partial))
                with self.subTest(missing=missing), self.assertRaises(ValueError):
                    helper.read_request(path)
        guest = Appliance()
        guest.output = json.dumps({"version": 1, "token": TOKEN, "result": {"status": "accounts", "accounts": {}}})
        guest, result = self.apply(req, guest)
        self.assertEqual(1, [entry[0] for entry in guest.calls].count("launch"))
        self.assertEqual(1, [entry[0] for entry in guest.calls].count("command"))
        self.assertEqual("accounts", result["result"]["status"])
        done = Appliance()
        with self.assertRaises(ValueError):
            self.apply(req, done)
        self.assertTrue(done.closed)

    def test_worker_guard_matches_static_binary_and_replaces_stale_marker(self):
        guest, _ = self.apply(request("personalize"))
        sentinel = "/.hearth-fs-appliance-worker"
        for entry in [
            ("rm_f", (sentinel,), {}),
            ("write", (sentinel, "hearth-fs-appliance-v1\n"), {}),
            ("chmod", (0o600, sentinel), {}),
            ("chown", (0, 0, sentinel), {}),
        ]:
            self.assertIn(entry, guest.calls)

    def test_libguestfs_sees_only_fixed_environment(self):
        import os
        with unittest.mock.patch.dict(os.environ, {"LIBGUESTFS_HV": "/untrusted", "LIBGUESTFS_DEBUG": "1", "LD_PRELOAD": "/untrusted"}):
            self.apply(request("grow"))
            self.assertFalse("LIBGUESTFS_HV" in os.environ, "ambient hypervisor override survived")
            self.assertFalse("LIBGUESTFS_DEBUG" in os.environ, "ambient debug setting survived")
            self.assertFalse("LD_PRELOAD" in os.environ, "ambient loader setting survived")
            self.assertEqual("force_kvm", os.environ["LIBGUESTFS_BACKEND_SETTINGS"])
            self.assertTrue(os.environ["PATH"].startswith("/nix/store/fixture-qemu/bin:"))

    def test_wrong_worker_identity_is_failure_and_handle_is_closed(self):
        guest = Appliance()
        guest.output = json.dumps({"version": 1, "token": "b" * 32, "result": {"status": "done"}})
        with self.assertRaises(ValueError):
            helper.apply(request("personalize"), lambda **_: guest, "/usr/bin/qemu-system-x86_64")
        self.assertTrue(guest.closed)
        self.assertNotIn("shutdown", [entry[0] for entry in guest.calls])

    def test_oversized_worker_response_is_rejected(self):
        data = json.dumps({"version": 1, "token": TOKEN, "result": {"status": "done"}})
        with self.assertRaises(ValueError):
            helper.checked_reply(data + " " * helper.MAX_REPLY_BYTES, TOKEN)

    def test_oversized_and_duplicate_field_requests_are_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "request.json"
            valid = json.dumps(request("grow")).encode()
            for data in [valid + b" " * helper.MAX_REQUEST_BYTES, b'{"version":1,"version":1}']:
                path.write_bytes(data)
                with self.assertRaises(ValueError):
                    helper.read_request(path)

    def test_envelope_and_operation_unknown_fields_are_rejected(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "request.json"
            for req in [request("grow", unknown=True), {**request("grow"), "unknown": True}, {**request("grow"), "version": True}]:
                path.write_text(json.dumps(req))
                with self.assertRaises(ValueError):
                    helper.read_request(path)

    def test_account_policy_inputs_cannot_fall_back_to_the_legacy_shape(self):
        operations = [
            request("personalize", machine={}, os="ubuntu", operator="fixed-key",
                    machine_id="fixture", private_key="private", public_key="public"),
            request("accounts", machine="fixture", os="ubuntu", operator="fixed-key", accounts=[]),
        ]
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "request.json"
            for req in operations:
                path.write_text(json.dumps(req))
                self.assertEqual(helper.read_request(path), req)
                for field in ["os", "operator"]:
                    legacy = {**req, "operation": {k: v for k, v in req["operation"].items() if k != field}}
                    path.write_text(json.dumps(legacy))
                    with self.subTest(action=req["operation"]["action"], missing=field):
                        with self.assertRaises(ValueError):
                            helper.read_request(path)

    def test_library_failure_emits_no_success_and_closes_handle(self):
        guest = Appliance()
        def fail():
            raise RuntimeError("private diagnostic must not escape")
        guest.launch = fail
        with self.assertRaises(RuntimeError):
            helper.apply(request("grow"), lambda **_: guest, "/usr/bin/qemu-system-x86_64")
        self.assertTrue(guest.closed)


if __name__ == "__main__":
    unittest.main()
