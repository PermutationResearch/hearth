#!/usr/bin/env python3
"""Exercise the local push hook in disposable Git repositories."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SOURCE = Path(__file__).resolve().parents[3]


class MainPushGateTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.repo = self.root / "repo"
        self.repo.mkdir()
        self.env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
        self.env["GIT_CONFIG_GLOBAL"] = os.devnull
        self.git("init", "-q")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.invalid")
        (self.repo / ".githooks").mkdir()
        (self.repo / "scripts").mkdir()
        (self.repo / "experiments/hearth-script").mkdir(parents=True)
        shutil.copy(SOURCE / ".githooks/pre-push", self.repo / ".githooks/pre-push")
        checker = SOURCE / "scripts/hearth_main_push_gate.py"
        if checker.exists():
            shutil.copy(checker, self.repo / "scripts/hearth_main_push_gate.py")
        (self.repo / "scripts/eval_verdict_guard.py").write_text(
            "import os, pathlib, sys\npathlib.Path(os.environ['EVAL_MARKER']).write_text(sys.stdin.read())\nsys.exit(int(os.environ.get('TEST_EVAL_EXIT', '0')))\n",
            encoding="utf-8")
        (self.repo / "experiments/hearth-script/gate.sh").write_text(
            "#!/bin/sh\nprintf '%s' \"$HEARTH_SCRIPT_POLICY_BASE\" > \"$GATE_MARKER\"\nexit \"${TEST_GATE_EXIT:-0}\"\n",
            encoding="utf-8")
        self.git("add", ".")
        self.git("commit", "-qm", "baseline")
        self.base = self.git("rev-parse", "HEAD")
        (self.repo / "change").write_text("new\n", encoding="utf-8")
        self.git("add", "change")
        self.git("commit", "-qm", "new revision")
        self.head = self.git("rev-parse", "HEAD")
        self.marker = self.root / "gate-marker"
        self.eval_marker = self.root / "eval-marker"

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.repo, check=True,
                              capture_output=True, text=True, env=self.env).stdout.strip()

    def push(self, local=None, remote="refs/heads/main", base=None, exit_code="0", eval_exit="0"):
        line = f"refs/heads/local {local or self.head} {remote} {base or self.base}\n"
        env = dict(self.env, GATE_MARKER=str(self.marker), EVAL_MARKER=str(self.eval_marker),
                   TEST_GATE_EXIT=exit_code, TEST_EVAL_EXIT=eval_exit)
        result = subprocess.run(["sh", ".githooks/pre-push", "origin", "unused"], cwd=self.repo,
                                input=line, capture_output=True, text=True, env=env)
        return result, line

    def test_main_runs_gate_against_remote_baseline_and_preserves_eval_input(self):
        result, line = self.push()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.marker.read_text(), self.base)
        self.assertEqual(self.eval_marker.read_text(), line)

    def test_other_branches_skip_script_gate_but_keep_eval_guard(self):
        result, line = self.push(remote="refs/heads/feature")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.marker.exists())
        self.assertEqual(self.eval_marker.read_text(), line)

    def test_dirty_or_different_commit_is_rejected_before_gate(self):
        (self.repo / "change").write_text("uncommitted\n", encoding="utf-8")
        result, _ = self.push()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("clean", result.stderr)
        self.assertFalse(self.marker.exists())
        self.git("checkout", "--", "change")
        result, _ = self.push(local=self.base)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("checked-out", result.stderr)

    def test_gate_failure_and_missing_baseline_block_main(self):
        result, _ = self.push(exit_code="7")
        self.assertNotEqual(result.returncode, 0)
        self.marker.unlink()
        result, _ = self.push(base="1" * 40)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("baseline", result.stderr)
        self.assertFalse(self.marker.exists())

    def test_eval_failure_still_blocks_before_script_gate(self):
        result, _ = self.push(eval_exit="5")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(self.marker.exists())

    def test_new_main_uses_current_commit_as_baseline_and_deletion_is_rejected(self):
        result, _ = self.push(base="0" * 40)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.marker.read_text(), self.head)
        self.marker.unlink()
        result, _ = self.push(local="0" * 40)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("deletion", result.stderr)
        self.assertFalse(self.marker.exists())


if __name__ == "__main__":
    unittest.main()
