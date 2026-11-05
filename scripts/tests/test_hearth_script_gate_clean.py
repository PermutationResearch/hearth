#!/usr/bin/env python3
"""The script gate must not dirty an otherwise clean checkout."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SOURCE = Path(__file__).resolve().parents[2]
FILES = (
    ".githooks/pre-push",
    "scripts/hearth_main_push_gate.py",
    "experiments/hearth-script/DECISIONS.md",
    "experiments/hearth-script/known-failures.json",
    "experiments/hearth-script/engineering_policy.py",
    "experiments/hearth-script/gate.sh",
    "experiments/hearth-script/tests/test_engineering_policy.py",
    "experiments/hearth-script/tests/test_main_push_gate.py",
    "crates/hearth-host/tests/real_zfs_snapshot_probe.py",
    "crates/hearth-host/tests/test_real_zfs_snapshot_probe.py",
)


class GateCleanlinessTest(unittest.TestCase):
    def test_gate_leaves_clean_checkout_clean(self):
        with tempfile.TemporaryDirectory(prefix="hearth-gate-clean-") as temporary:
            root = Path(temporary) / "repo"
            root.mkdir()
            fake_bin = Path(temporary) / "bin"
            fake_bin.mkdir()
            cargo = fake_bin / "cargo"
            cargo.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            cargo.chmod(0o755)
            env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
            env.pop("PYTHONDONTWRITEBYTECODE", None)
            env["GIT_CONFIG_GLOBAL"] = os.devnull
            env["PATH"] = str(fake_bin) + os.pathsep + env["PATH"]
            for name in FILES:
                destination = root / name
                destination.parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(SOURCE / name, destination)
            def git(*args):
                return subprocess.run(["git", *args], cwd=root, env=env, check=True,
                                      capture_output=True, text=True).stdout
            git("init", "-q")
            git("config", "user.name", "Test")
            git("config", "user.email", "test@example.invalid")
            git("add", ".")
            git("commit", "-qm", "baseline")
            result = subprocess.run(["bash", "experiments/hearth-script/gate.sh"], cwd=root,
                                    env=env, capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(git("status", "--porcelain", "--untracked-files=all"), "")


if __name__ == "__main__":
    unittest.main()
