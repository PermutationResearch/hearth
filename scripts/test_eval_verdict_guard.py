"""Tests for scripts/eval_verdict_guard.py. The record checks use plain files;
the push checks use scratch git repositories. No model is called."""
from pathlib import Path
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
GUARD = ROOT / "scripts" / "eval_verdict_guard.py"
HOOK = ROOT / ".githooks" / "pre-push"
APPROVAL_HOOK = ROOT / "scripts" / "approval-conform-pre-push.sh"
OLD = "sha256:" + "a" * 64
NEW = "sha256:" + "b" * 64
THIRD = "sha256:" + "c" * 64
FOURTH = "sha256:" + "d" * 64
RECORDS = "docs/verification/evals"
NOTHING = "0" * 40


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

    def test_only_a_passing_improve_or_trim_run_counts(self):
        self.assertRefused(run(OLD, NEW, passing_run(state="failed")), "did not pass")
        self.assertRefused(
            run(OLD, NEW, passing_run(mode="hold")), "needs an `improve` or `trim` run"
        )
        self.assertRefused(
            run(OLD, NEW, passing_run(verdict={"pass": False, "mode": "improve"})),
            "its verdict did not pass",
        )
        self.assertRefused(
            run(OLD, NEW, passing_run(verdict={"pass": True, "mode": "hold"})),
            "in `hold` mode, not `improve`",
        )

    def test_a_trim_run_counts_only_with_a_smaller_tool_block(self):
        def trim(before, after):
            return passing_run(mode="trim", verdict={
                "pass": True, "mode": "trim", "reason": None,
                "baseline_tool_tokens": before, "candidate_tool_tokens": after,
            })
        self.assertCovered(run(OLD, NEW, trim(2000, 1500)))
        self.assertRefused(run(OLD, NEW, trim(2000, 2000)), "smaller tool block")
        self.assertRefused(run(OLD, NEW, trim(2000, 2500)), "smaller tool block")
        self.assertRefused(run(OLD, NEW, trim(None, 1500)), "smaller tool block")
        # A trim run judged as improve, or the other way, does not count.
        self.assertRefused(
            run(OLD, NEW, passing_run(mode="trim")), "in `improve` mode, not `trim`"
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


def clean_env():
    """This environment without git's own variables, which a run inside a git
    hook would inherit and which would point every command at the hook's
    repository, with no global or system git configuration."""
    env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
    env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1",
               GIT_AUTHOR_NAME="test", GIT_AUTHOR_EMAIL="test@example.invalid",
               GIT_COMMITTER_NAME="test", GIT_COMMITTER_EMAIL="test@example.invalid")
    return env


def digest(value):
    return {RECORDS + "/CONFIGURATION": value + "\n"}


def verdict(old, new):
    """A passing `improve` run for the change from `old` to `new`."""
    record = {"state": "passed", "mode": "improve", "candidate": new, "baseline": old,
              "verdict": {"pass": True, "mode": "improve", "reason": None}}
    return {"{}/{}.json".format(RECORDS, new[len("sha256:"):]): json.dumps(record)}


class Repo:
    """A scratch repository holding copies of the guard and the pre-push hook."""

    def __init__(self, root):
        self.root = Path(root)
        self.root.mkdir()
        self.git("init", "-q", "-b", "main")
        (self.root / "scripts").mkdir()
        shutil.copy(GUARD, self.root / "scripts" / GUARD.name)
        shutil.copy(APPROVAL_HOOK, self.root / "scripts" / APPROVAL_HOOK.name)
        (self.root / ".githooks").mkdir()
        shutil.copy(HOOK, self.root / ".githooks" / HOOK.name)
        self.commit({})

    def run(self, command, stdin=""):
        return subprocess.run(command, cwd=self.root, env=clean_env(), input=stdin,
                              capture_output=True, text=True, check=False)

    def git(self, *args):
        result = self.run(["git", "-c", "commit.gpgsign=false"] + list(args))
        assert result.returncode == 0, result.stdout + result.stderr
        return result.stdout.strip()

    def commit(self, *changes):
        for files in changes:
            for name, text in files.items():
                path = self.root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text, encoding="utf-8")
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "change")
        return self.git("rev-parse", "HEAD")

    def guard(self, *args, stdin=""):
        return self.run([sys.executable, "scripts/eval_verdict_guard.py"] + list(args), stdin)


class PushTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="hearth-eval-push-")
        self.repo = Repo(os.path.join(self.tmp.name, "work"))

    def tearDown(self):
        self.tmp.cleanup()

    def assertCovered(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def assertRefused(self, result, *needles):
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        for needle in needles:
            self.assertIn(needle, result.stdout)

    def test_a_change_is_judged_by_its_own_commit(self):
        base = self.repo.commit(digest(OLD))
        late = self.repo.commit(digest(NEW))
        self.repo.commit(verdict(OLD, NEW))
        self.assertRefused(self.repo.guard("--range", base, "HEAD"), late[:12], "is missing")

    def test_each_step_needs_the_verdict_for_that_step(self):
        base = self.repo.commit(digest(OLD))
        self.repo.commit(digest(NEW), verdict(OLD, NEW))
        self.repo.commit(digest(THIRD), verdict(NEW, THIRD))
        self.assertCovered(self.repo.guard("--range", base, "HEAD"))
        skipped = self.repo.commit(digest(FOURTH), verdict(NEW, FOURTH))
        self.assertRefused(self.repo.guard("--range", base, "HEAD"), skipped[:12], "its baseline is")

    def test_a_range_leaves_out_what_came_before_it(self):
        first = self.repo.commit(digest(OLD))
        self.repo.commit(digest(NEW))
        start = self.repo.commit({"README": "unrelated\n"})
        self.assertCovered(self.repo.guard("--range", start, "HEAD"))
        self.assertRefused(self.repo.guard("--range", first, "HEAD"), "is missing")

    def test_a_push_checks_what_the_remote_lacks(self):
        self.repo.commit(digest(OLD))
        uncovered = self.repo.commit(digest(NEW))
        self.repo.git("update-ref", "refs/remotes/origin/main", uncovered)
        covered = self.repo.commit(digest(THIRD), verdict(NEW, THIRD))

        def push(local, theirs, ref="refs/heads/main"):
            line = "{} {} {} {}\n".format(ref, local, ref, theirs)
            return self.repo.guard("--pre-push", "origin", stdin=line)

        self.assertCovered(push(covered, uncovered))
        self.assertCovered(push(NOTHING, uncovered, "(delete)"))
        # A new ref: what no ref of origin holds. origin/main holds the
        # uncovered change, so only what came after it is judged.
        self.assertCovered(push(covered, NOTHING, "refs/heads/topic"))
        topic = self.repo.commit(digest(FOURTH))
        self.assertRefused(push(topic, NOTHING, "refs/heads/topic"), topic[:12], "is missing")
        self.repo.git("update-ref", "-d", "refs/remotes/origin/main")
        self.assertRefused(push(covered, NOTHING), uncovered[:12])

    def test_git_refuses_a_push_the_guard_refuses(self):
        remote = os.path.join(self.tmp.name, "remote.git")
        self.repo.git("init", "-q", "--bare", remote)
        self.repo.git("remote", "add", "origin", remote)

        def push():
            return self.repo.run(["git", "-c", "core.hooksPath=.githooks", "push", "-q",
                                  "origin", "main"])

        def theirs():
            return self.repo.git("--git-dir", remote, "rev-parse", "main")

        first = self.repo.commit(digest(OLD))
        self.assertEqual(push().returncode, 0)
        self.repo.commit(digest(NEW))
        refused = push()
        self.assertNotEqual(refused.returncode, 0, refused.stdout + refused.stderr)
        self.assertIn("is missing", refused.stdout + refused.stderr)
        self.assertEqual(theirs(), first, "the refused push sent nothing")
        self.repo.git("reset", "-q", "--hard", "HEAD~1")
        tip = self.repo.commit(digest(NEW), verdict(OLD, NEW))
        self.assertEqual(push().returncode, 0)
        self.assertEqual(theirs(), tip)


if __name__ == "__main__":
    unittest.main()
