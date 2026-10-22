"""Tests for scripts/eval_verdict_guard.py; plain files only, no git, no model."""
from pathlib import Path
import json
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
GUARD = ROOT / "scripts" / "eval_verdict_guard.py"
OLD = "sha256:" + "a" * 64
NEW = "sha256:" + "b" * 64


def run(old, new, records):
    """Run the guard on these record texts (None: no file) and record files."""
    with tempfile.TemporaryDirectory(prefix="hearth-eval-guard-") as tmp:
        root = Path(tmp)
        if old is not None:
            (root / "old").write_text(old + "\n", encoding="utf-8")
        if new is not None:
            (root / "new").write_text(new + "\n", encoding="utf-8")
        for name, body in records.items():
            text = body if isinstance(body, str) else json.dumps(body)
            (root / name).write_text(text, encoding="utf-8")
        return subprocess.run(
            [sys.executable, str(GUARD), "--old", str(root / "old"),
             "--new", str(root / "new"), "--dir", str(root)],
            capture_output=True, text=True, check=False,
        )


def passing_run(**over):
    record = {"state": "passed", "mode": "improve", "candidate": NEW, "baseline": OLD,
              "verdict": {"pass": True, "mode": "improve", "reason": None}}
    record.update(over)
    return {"b" * 64 + ".json": record}


class EvalVerdictGuardTests(unittest.TestCase):
    def assertCovered(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def assertRefused(self, result, *needles):
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        for needle in needles:
            self.assertIn(needle, result.stdout)

    def test_a_first_or_unchanged_record_needs_nothing(self):
        self.assertCovered(run(None, NEW, {}))
        self.assertCovered(run(NEW, NEW, {}))

    def test_a_changed_record_needs_its_verdict(self):
        self.assertRefused(run(OLD, NEW, {}), "is missing")
        self.assertCovered(run(OLD, NEW, passing_run()))

    def test_a_verdict_for_another_change_does_not_count(self):
        self.assertRefused(run(OLD, NEW, passing_run(candidate=OLD)), "its candidate is")
        self.assertRefused(run(OLD, NEW, passing_run(baseline=NEW)), "its baseline is")

    def test_only_a_passing_improve_run_counts(self):
        self.assertRefused(run(OLD, NEW, passing_run(state="failed")), "did not pass")
        self.assertRefused(run(OLD, NEW, passing_run(mode="hold")), "needs an `improve` run")
        self.assertRefused(
            run(OLD, NEW, passing_run(verdict={"pass": False, "mode": "improve"})),
            "its verdict did not pass",
        )
        self.assertRefused(
            run(OLD, NEW, passing_run(verdict={"pass": True, "mode": "hold"})),
            "not an `improve` verdict",
        )

    def test_an_exemption_names_why_and_who(self):
        exempt = {"exempt": "adds the date tool: overrides cannot add a tool",
                  "by": "alice", "baseline": OLD, "candidate": NEW}
        self.assertCovered(run(OLD, NEW, {"b" * 64 + ".json": exempt}))
        self.assertRefused(
            run(OLD, NEW, {"b" * 64 + ".json": dict(exempt, by="")}), "names who decided"
        )
        self.assertRefused(
            run(OLD, NEW, {"b" * 64 + ".json": dict(exempt, exempt="because")}), "says why"
        )

    def test_a_malformed_record_or_verdict_file_is_refused(self):
        self.assertRefused(run(OLD, "sha256:short", {}), "is not one")
        self.assertRefused(run(OLD, NEW, {"b" * 64 + ".json": "{not json"}), "not JSON")


if __name__ == "__main__":
    unittest.main()
