"""A qualification run fails on a missing input instead of skipping it.

The preflight runs against stub commands, and the smoke stops before its root
check, so no root, VM, ZFS or network is used.
"""
from pathlib import Path
import json
import os
import subprocess
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parent
PREFLIGHT = SCRIPTS / "gate-host-preflight.sh"
SMOKE = SCRIPTS / "smoke-slice1.sh"


class PreflightStubs(unittest.TestCase):
    """Runs the preflight against stub commands. No tests of its own."""

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="hearth-preflight-qualify-")
        self.addCleanup(self.temporary.cleanup)
        self.commands = Path(self.temporary.name) / "commands"
        self.commands.mkdir()
        # Root for the script's own check; a nested-virtualization host; no
        # network; and a systemd-run that never reaches the real system.
        self.command("id", "#!/bin/sh\necho 0\n")
        self.command("systemd-detect-virt", "#!/bin/sh\necho kvm\n")
        self.command("curl", "#!/bin/sh\nexit 0\n")
        self.command("systemd-run", "#!/bin/sh\nexit 1\n")
        self.env = {
            **os.environ,
            "PATH": str(self.commands) + os.pathsep + os.environ["PATH"],
            "HEARTH_FILESYSTEM_SYSTEMD_RUN": str(self.commands / "systemd-run"),
        }

    def command(self, name, body):
        path = self.commands / name
        path.write_text(body)
        path.chmod(0o755)

    def run_full(self, *args, script=PREFLIGHT):
        return subprocess.run(
            ["bash", str(script), *args],
            env=self.env,
            capture_output=True,
            text=True,
            timeout=120,
        )

    def run_preflight(self, *args):
        return self.run_full(*args).stdout


class PreflightQualify(PreflightStubs):
    """`gate-host-preflight.sh --qualify` turns every warning into a failure."""

    def test_a_warning_fails_a_qualification_run(self):
        plain = self.run_preflight()
        self.assertIn(
            "WARN  running under kvm", plain, "without --qualify, nested virtualization is a warning"
        )
        qualify = self.run_preflight("--qualify")
        lines = qualify.splitlines()
        self.assertTrue(
            any(line.startswith("FAIL  running under kvm") for line in lines),
            f"with --qualify, nested virtualization must fail:\n{qualify}",
        )
        warnings = [line for line in lines if line.startswith("WARN")]
        self.assertEqual(warnings, [], f"--qualify must leave no warnings:\n{qualify}")


class PreflightVmType(PreflightStubs):
    """`--qualify --vm-type ID` accepts a nested VM only as a registered type
    (decision H-6). The repository's registry is empty, so a type passes here
    only as a `--candidate`; scripts/test_qualified_vm_types.py covers matching."""

    def lines(self, *args, **kwargs):
        return self.run_full(*args, **kwargs).stdout.splitlines()

    def test_a_nested_vm_needs_a_registered_type(self):
        lines = self.lines("--qualify", "--vm-type", "example-unregistered")
        self.assertTrue(
            any(line.startswith("FAIL  example-unregistered is not a qualified nested VM type")
                for line in lines),
            "an unregistered type must fail:\n" + "\n".join(lines),
        )
        self.assertFalse(
            any(line.startswith("PASS") and "example-unregistered" in line for line in lines),
            "an unregistered type must not pass:\n" + "\n".join(lines),
        )

    def test_a_candidate_run_passes_and_says_it_qualifies_nothing(self):
        lines = self.lines("--qualify", "--vm-type", "example-candidate", "--candidate")
        self.assertTrue(
            any(line.startswith("PASS  candidate nested VM type example-candidate under kvm")
                and "qualifies nothing" in line for line in lines),
            "a candidate run passes the virtualization check, labelled:\n" + "\n".join(lines),
        )
        self.assertTrue(
            any(line.startswith("INFO  identity: virt=kvm ") for line in lines),
            "a candidate run prints the identity its registry entry is built from",
        )

    def test_a_vm_type_needs_a_virtualized_host(self):
        for virt, needle in (
            ("none", "FAIL  --vm-type example names a nested VM type, but this host reports no virtualization"),
            ("", "FAIL  virtualization identity unavailable: cannot match nested VM type example"),
        ):
            with self.subTest(virt=virt):
                self.command("systemd-detect-virt", f"#!/bin/sh\necho {virt}\n" if virt else "#!/bin/sh\nexit 1\n")
                lines = self.lines("--qualify", "--vm-type", "example", "--candidate")
                self.assertIn(needle, lines, "\n".join(lines))

    def test_the_flags_name_a_qualification_run(self):
        for args, message in (
            (["--vm-type", "example"], "--vm-type names a qualification run: add --qualify"),
            (["--qualify", "--candidate"], "--candidate needs --vm-type ID"),
        ):
            with self.subTest(args=args):
                result = self.run_full(*args)
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn(message, result.stderr)

    def test_the_host_identity_reaches_the_registry_match(self):
        # A copy of the two scripts with a registry of its own: the entry's
        # virt matches the stub, its vendor cannot (DMI is the real host's), so
        # the failure must name the vendor and not the virtualization.
        tree = Path(self.temporary.name) / "tree"
        (tree / "scripts").mkdir(parents=True)
        for name in ("gate-host-preflight.sh", "qualified_vm_types.py"):
            (tree / "scripts" / name).write_text((SCRIPTS / name).read_text())
        evidence = "docs/verification/example-gate/README.md"
        (tree / evidence).parent.mkdir(parents=True)
        (tree / evidence).write_text("gate log\n")
        entry = {"provider": "Example Cloud", "vm_type": "e8-16", "location": "us-east",
                 "virt": "kvm", "sys_vendor": "Vendor that no test host reports",
                 "product_name": "Example VM", "vcpus": 8, "memory_mib_min": 1,
                 "evidence": evidence}
        (tree / "docs/verification/qualified-vm-types.json").write_text(
            json.dumps({"types": {"e8-16": entry}}))
        lines = self.lines("--qualify", "--vm-type", "e8-16",
                           script=tree / "scripts" / "gate-host-preflight.sh")
        failure = [line for line in lines if line.startswith("FAIL  this host does not match e8-16")]
        self.assertEqual(len(failure), 1, "\n".join(lines))
        self.assertIn("sys_vendor expected 'Vendor that no test host reports'", failure[0])
        self.assertNotIn("virt expected", failure[0], "the detected virtualization must be passed through")


class SmokeQualify(unittest.TestCase):
    """`smoke-slice1.sh --qualify` refuses to run without the NixOS pair."""

    def run_smoke(self, *args):
        # The real `id`: if the refusal were missing, a non-root run would stop
        # at the root check, before any pool or state directory is allocated.
        with tempfile.TemporaryDirectory(prefix="hearth-smoke-qualify-") as root:
            state = Path(root) / "state"
            env = {
                **os.environ,
                "HEARTH_SMOKE_ROOT": str(state),
                "HEARTH_SMOKE_POOL_FILE": str(Path(root) / "backing.img"),
            }
            result = subprocess.run(
                ["bash", str(SMOKE), "--hearth-host", "hh", "--kernel", "k",
                 "--rootfs-squashfs", "s", "--qualify", *args],
                env=env,
                capture_output=True,
                text=True,
                timeout=60,
            )
            self.assertFalse(state.exists(), "a refused run must not allocate state")
            return result

    def test_a_qualification_run_needs_the_nixos_pair(self):
        for extra in ([], ["--nixos-kernel", "kernel"], ["--nixos-rootfs-ext4", "rootfs"]):
            with self.subTest(extra=extra):
                result = self.run_smoke(*extra)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(
                    "--qualify needs --nixos-kernel and --nixos-rootfs-ext4",
                    result.stderr,
                    f"args {extra}: the NixOS machines must not be skippable",
                )


if __name__ == "__main__":
    unittest.main()
