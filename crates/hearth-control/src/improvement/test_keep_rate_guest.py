"""Black-box tests for the home-guest Git keep-rate helper."""
import json
import os
from pathlib import Path
import shlex
import signal
import subprocess
import sys
import tempfile
import time
import unittest

HELPER = Path(__file__).with_name("keep_rate_guest.py")
WEEK = 7 * 24 * 60 * 60


class GitFixture:
    def __init__(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="hearth-keep-git-")
        self.path = Path(self.tmp.name)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.invalid")

    def git(self, *args):
        p = subprocess.run(["git", "-C", str(self.path), *args], capture_output=True, text=True)
        if p.returncode:
            raise AssertionError(f"git {args}: {p.stderr}")
        return p.stdout.strip()

    def write(self, name, data):
        path = self.path / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)

    def commit(self, label):
        self.git("add", "-A")
        self.git("commit", "-qm", label)
        return self.git("rev-parse", "HEAD")

    def helper(self, request, extra_env=None):
        env = dict(os.environ)
        if extra_env:
            env.update(extra_env)
        p = subprocess.run([sys.executable, str(HELPER)], input=json.dumps(request),
                           capture_output=True, text=True, env=env, timeout=90)
        if p.returncode:
            raise AssertionError(f"helper failed: {p.stderr}")
        return json.loads(p.stdout)

    def proposal(self):
        self.write("src/a.txt", b"old\nstay\n")
        self.write("vendor/old.txt", b"delete this\n")
        base = self.commit("base")
        self.git("checkout", "-qb", "agent")
        self.write("src/a.txt", b"new\nstay\nadded\n")
        (self.path / "vendor/old.txt").unlink()
        self.write("generated/out.txt", b"generated\n")
        self.write("src/image.bin", b"binary\0data\n")
        proposal = self.commit("agent")
        self.git("checkout", "-q", "main")
        self.git("merge", "--no-ff", "-qm", "integrate", "agent")
        candidate = self.git("rev-parse", "HEAD")
        return {"repository": str(self.path), "base": base, "proposal": proposal,
                "candidate": candidate, "target_ref": "refs/heads/main",
                "published_at": 1000, "observed_at": 1000 + WEEK}

    def close(self):
        self.tmp.cleanup()


class KeepRateGuestTests(unittest.TestCase):
    def setUp(self):
        self.r = GitFixture()
        self.addCleanup(self.r.close)

    def test_rename_modified_lines_and_excluded_deleted_generated_binary(self):
        request = self.r.proposal()
        self.r.git("mv", "src/a.txt", "src/renamed.txt")
        self.r.write("src/renamed.txt", b"new\nstay\n")
        observed = self.r.commit("rename and remove one")
        result = self.r.helper(request)
        self.assertEqual(result, {"status": "available", "origin_commit": request["proposal"],
                                  "observed_head": observed, "kept": 1, "eligible_lines": 2,
                                  "method": "git-blame-rename-v1"})

    def test_fails_closed_before_seven_days_or_if_candidate_unreachable(self):
        request = self.r.proposal()
        early = dict(request, observed_at=1000 + WEEK - 1)
        self.assertEqual(self.r.helper(early), {"status": "unavailable", "reason": "observation_too_early"})
        self.r.git("reset", "--hard", request["base"])
        self.assertEqual(self.r.helper(request), {"status": "unavailable", "reason": "candidate_not_reachable"})

    def test_rejects_nonmatching_parent_and_squashed_candidate(self):
        request = self.r.proposal()
        bad_base = dict(request, base=request["candidate"])
        self.assertEqual(self.r.helper(bad_base), {"status": "unavailable", "reason": "ambiguous_agent_commit"})
        squashed = dict(request, candidate=request["proposal"])
        self.assertEqual(self.r.helper(squashed), {"status": "unavailable", "reason": "unverified_integration_commit"})

    def test_excluded_and_binary_only_has_no_eligible_lines(self):
        self.r.write("generated/out.txt", b"before\n")
        base = self.r.commit("base")
        self.r.git("checkout", "-qb", "agent")
        self.r.write("generated/out.txt", b"after\n")
        self.r.write("src/binary", b"binary\0data")
        proposal = self.r.commit("agent")
        self.r.git("checkout", "-q", "main")
        self.r.git("merge", "--no-ff", "-qm", "integrate", "agent")
        candidate = self.r.git("rev-parse", "HEAD")
        request = {"repository": str(self.r.path), "base": base, "proposal": proposal,
                   "candidate": candidate, "target_ref": "refs/heads/main",
                   "published_at": 1, "observed_at": 1 + WEEK}
        self.assertEqual(self.r.helper(request), {"status": "unavailable", "reason": "no_eligible_lines"})

    def test_rename_out_of_excluded_source_is_not_eligible(self):
        self.r.write("vendor/source.txt", b"unchanged\nsecond line\n")
        base = self.r.commit("base")
        self.r.git("checkout", "-qb", "agent")
        (self.r.path / "src").mkdir()
        self.r.git("mv", "vendor/source.txt", "src/renamed.txt")
        self.r.write("src/renamed.txt", b"unchanged\nsecond line\nadded\n")
        proposal = self.r.commit("agent")
        self.r.git("checkout", "-q", "main")
        self.r.git("merge", "--no-ff", "-qm", "integrate", "agent")
        request = {"repository": str(self.r.path), "base": base, "proposal": proposal,
                   "candidate": self.r.git("rev-parse", "HEAD"), "target_ref": "refs/heads/main",
                   "published_at": 1, "observed_at": 1 + WEEK}
        self.assertEqual(self.r.helper(request), {"status": "unavailable", "reason": "no_eligible_lines"})

    def test_rename_into_excluded_destination_is_not_kept(self):
        request = self.r.proposal()
        (self.r.path / "vendor").mkdir(exist_ok=True)
        self.r.git("mv", "src/a.txt", "vendor/a.txt")
        self.r.commit("move into excluded vendor directory")
        result = self.r.helper(request)
        self.assertEqual(result["status"], "available", result)
        self.assertEqual((result["kept"], result["eligible_lines"]), (0, 2))

    def test_ignores_ambient_git_environment_and_global_config(self):
        request = self.r.proposal()
        result = self.r.helper(request, {"GIT_DIR": "/nonexistent", "GIT_WORK_TREE": "/nonexistent",
                                        "GIT_CONFIG_GLOBAL": "/nonexistent"})
        self.assertEqual(result["status"], "available", result)
        self.assertEqual((result["kept"], result["eligible_lines"]), (2, 2))

    def test_git_child_stays_in_executor_process_group(self):
        pidfile = self.r.path / "git-pid"
        fake = self.r.path / "slow-git"
        fake.write_text("#!/bin/sh\nprintf '%s' \"$$\" > " + shlex.quote(str(pidfile)) + "\nexec /bin/sleep 20\n")
        fake.chmod(0o755)
        program = (
            "import importlib.util,sys; "
            "s=importlib.util.spec_from_file_location('keep',sys.argv[1]); "
            "m=importlib.util.module_from_spec(s); s.loader.exec_module(m); "
            "m.GIT_EXECUTABLE=sys.argv[2]; m.git(['version'])"
        )
        env = dict(os.environ, PYTHONDONTWRITEBYTECODE="1")
        proc = subprocess.Popen([sys.executable, "-c", program, str(HELPER), str(fake)],
                                env=env, start_new_session=True, stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL)
        child = None
        try:
            deadline = time.monotonic() + 5
            while not pidfile.exists() and time.monotonic() < deadline:
                time.sleep(0.01)
            self.assertTrue(pidfile.exists(), "Git child did not start")
            child = int(pidfile.read_text())
            self.assertEqual(os.getpgid(child), proc.pid, "Git escaped the executor's process group")
        finally:
            try:
                os.killpg(proc.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            proc.wait(timeout=5)
            # Also clean up an escaped child when proving the old defect red.
            if child is not None:
                try:
                    os.kill(child, signal.SIGTERM)
                except ProcessLookupError:
                    pass

    def test_git_timeout_terminates_and_reaps_child(self):
        pidfile = self.r.path / "timed-pid"
        fake = self.r.path / "timed-git"
        fake.write_text("#!/bin/sh\nprintf '%s' \"$$\" > " + shlex.quote(str(pidfile)) + "\nexec /bin/sleep 20\n")
        fake.chmod(0o755)
        program = """import importlib.util,sys
s=importlib.util.spec_from_file_location('keep',sys.argv[1])
m=importlib.util.module_from_spec(s); s.loader.exec_module(m)
m.GIT_EXECUTABLE=sys.argv[2]; m.GIT_TIMEOUT=0.3
try: m.git(['version'])
except m.Unavailable as exc: print(exc)
"""
        env = dict(os.environ, PYTHONDONTWRITEBYTECODE="1")
        result = subprocess.run([sys.executable, "-c", program, str(HELPER), str(fake)],
                                env=env, capture_output=True, text=True, timeout=5, check=True)
        self.assertEqual(result.stdout.strip(), "git_timeout")
        child = int(pidfile.read_text())
        with self.assertRaises(ProcessLookupError):
            os.kill(child, 0)


if __name__ == "__main__":
    unittest.main()
