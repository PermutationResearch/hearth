"""A qualification run fails on a missing input instead of skipping it.

The preflight runs against stub commands, and the smoke stops before its root
check, so no root, VM, ZFS or network is used.
"""
from pathlib import Path
import os
import subprocess
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parent
PREFLIGHT = SCRIPTS / "gate-host-preflight.sh"
SMOKE = SCRIPTS / "smoke-slice1.sh"


class PreflightQualify(unittest.TestCase):
    """`gate-host-preflight.sh --qualify` turns every warning into a failure."""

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

    def run_preflight(self, *args):
        return subprocess.run(
            ["bash", str(PREFLIGHT), *args],
            env=self.env,
            capture_output=True,
            text=True,
            timeout=120,
        ).stdout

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
