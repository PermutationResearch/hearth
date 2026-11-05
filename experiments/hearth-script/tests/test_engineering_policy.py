#!/usr/bin/env python3
"""Exercise the policy against real Git trees, including a clean bootstrap."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

POLICY = Path(__file__).resolve().parents[1] / "engineering_policy.py"
ROOT = Path("experiments/hearth-script")


class EngineeringPolicyTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.repo = Path(self.temp.name)
        self.env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
        self.env["GIT_CONFIG_GLOBAL"] = os.devnull
        self.run_git("init", "-q")
        self.run_git("config", "user.name", "Test")
        self.run_git("config", "user.email", "test@example.invalid")
        self.files = self.repo / ROOT
        self.files.mkdir(parents=True)
        self.write("DECISIONS.md", "# Decisions\n\nFirst decision.\n")
        self.write("known-failures.json", '["failure-a", "failure-b"]\n')
        self.run_git("add", ".")
        self.run_git("commit", "-qm", "baseline")

    def write(self, name, content):
        (self.files / name).write_text(content, encoding="utf-8")

    def run_git(self, *args):
        subprocess.run(["git", *args], cwd=self.repo, check=True, capture_output=True, env=self.env)

    def check(self, *args):
        return subprocess.run(["python3", str(POLICY), *args], cwd=self.repo,
                              capture_output=True, text=True, env=self.env)

    def test_allows_appended_decisions_and_removed_failures(self):
        self.write("DECISIONS.md", "# Decisions\n\nFirst decision.\n\nSecond decision.\n")
        self.write("known-failures.json", '["failure-b"]\n')
        result = self.check()
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_rejects_rewritten_decisions_and_new_failures(self):
        self.write("DECISIONS.md", "# Decisions\n\nChanged decision.\n")
        self.write("known-failures.json", '["failure-a", "new-failure"]\n')
        result = self.check()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("append-only", result.stderr)
        self.assertIn("new-failure", result.stderr)

    def test_rejects_missing_or_invalid_baseline_and_invalid_failure_list(self):
        self.assertNotEqual(self.check("--base", "does-not-exist").returncode, 0)
        self.write("known-failures.json", json.dumps(["failure-a", "failure-a"]))
        result = self.check()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("duplicate", result.stderr)
        (self.files / "DECISIONS.md").unlink()
        self.assertNotEqual(self.check().returncode, 0)

    def test_clean_bootstrap_allows_only_empty_failure_list(self):
        self.run_git("checkout", "--orphan", "empty")
        self.run_git("rm", "-qrf", "--ignore-unmatch", ".")
        (self.repo / "anchor").write_text("anchor\n", encoding="utf-8")
        self.run_git("add", "anchor")
        self.run_git("commit", "-qm", "empty baseline")
        self.files.mkdir(parents=True, exist_ok=True)
        self.write("DECISIONS.md", "# Decisions\n")
        self.write("known-failures.json", "[]\n")
        self.assertEqual(self.check().returncode, 0)
        self.write("known-failures.json", '["new-failure"]\n')
        self.assertNotEqual(self.check().returncode, 0)

    def test_benchmark_summary_is_calculated_from_samples(self):
        path = self.repo / "measurement.json"
        path.write_text(json.dumps({"unit": "microseconds", "cases": {
            "return": {"samples": [1, 100, 3, 2], "median": 999}
        }}), encoding="utf-8")
        result = self.check("--benchmark", str(path))
        self.assertEqual(result.returncode, 0, result.stderr)
        summary = json.loads(result.stdout)
        self.assertEqual(summary["cases"]["return"]["median"], 2.5)
        self.assertEqual(summary["cases"]["return"]["p95"], 100)


if __name__ == "__main__":
    unittest.main()
