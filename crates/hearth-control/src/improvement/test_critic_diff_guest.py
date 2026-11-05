"""Black-box tests for the home-guest critic diff helper."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

HELPER = Path(__file__).with_name("critic_diff_guest.py")


class GitFixture:
    """A checkout holding the base, and a bundle holding one proposal on it
    whose objects are not in the checkout, as after a Fleet worker is gone."""

    def __init__(self, change=b"two\n"):
        self.tmp = tempfile.TemporaryDirectory(prefix="hearth-critic-git-")
        root = Path(self.tmp.name)
        self.path = root / "checkout"
        self.path.mkdir()
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.name", "Test")
        self.git("config", "user.email", "test@example.invalid")
        (self.path / "notes.md").write_bytes(b"one\n")
        self.git("add", "-A")
        self.git("commit", "-qm", "base")
        self.base = self.git("rev-parse", "HEAD")
        self.git("switch", "-q", "-c", "proposal")
        (self.path / "notes.md").write_bytes(b"one\n" + change)
        self.git("commit", "-qam", "proposal")
        self.proposal = self.git("rev-parse", "HEAD")
        self.bundle = root / "proposal.bundle"
        self.git("bundle", "create", "-q", str(self.bundle), f"{self.base}..proposal")
        self.git("switch", "-q", "main")
        self.git("branch", "-qD", "proposal")
        self.git("reflog", "expire", "--expire=now", "--all")
        self.git("gc", "-q", "--prune=now")
        assert not self.has(self.proposal), "the fixture must not hold the proposal"

    def git(self, *args):
        p = subprocess.run(["git", "-C", str(self.path), *args], capture_output=True, text=True)
        if p.returncode:
            raise AssertionError(f"git {args}: {p.stderr}")
        return p.stdout.strip()

    def has(self, commit):
        return subprocess.run(["git", "-C", str(self.path), "cat-file", "-e", commit + "^{commit}"],
                              capture_output=True).returncode == 0

    def request(self, **overrides):
        request = {
            "repository": str(self.path), "base": self.base, "proposal": self.proposal,
            "bundle_path": str(self.bundle),
            "bundle_sha256": hashlib.sha256(self.bundle.read_bytes()).hexdigest(),
        }
        request.update(overrides)
        return request


def run(request):
    raw = request if isinstance(request, bytes) else json.dumps(request).encode()
    p = subprocess.run([sys.executable, "-I", str(HELPER)], input=raw, capture_output=True, timeout=60)
    assert p.returncode == 0, p.stderr
    return json.loads(p.stdout)


class CriticDiffGuestTest(unittest.TestCase):
    def setUp(self):
        self.fixture = GitFixture()
        self.addCleanup(self.fixture.tmp.cleanup)

    def test_renders_the_proposal_diff_without_writing_to_the_checkout(self):
        result = run(self.fixture.request())
        self.assertEqual(result["status"], "available", result)
        self.assertEqual((result["base"], result["proposal"]), (self.fixture.base, self.fixture.proposal))
        self.assertIn("+two", result["diff"])
        self.assertIn("notes.md", result["diff"])
        self.assertFalse(self.fixture.has(self.fixture.proposal), "the checkout gained the proposal's objects")

    def test_a_bundle_that_does_not_match_its_receipt_is_refused(self):
        result = run(self.fixture.request(bundle_sha256="0" * 64))
        self.assertEqual(result, {"status": "unavailable", "reason": "bundle_digest_mismatch"})

    def test_a_proposal_not_in_the_bundle_is_refused(self):
        result = run(self.fixture.request(proposal="f" * 40))
        self.assertEqual(result, {"status": "unavailable", "reason": "commit_missing"})

    def test_a_base_that_is_not_the_proposals_ancestor_is_refused(self):
        result = run(self.fixture.request(base=self.fixture.proposal, proposal=self.fixture.base))
        self.assertEqual(result, {"status": "unavailable", "reason": "base_not_ancestor"})

    def test_relative_paths_and_bad_ids_are_refused_before_any_git(self):
        for overrides, reason in [
            ({"repository": "checkout"}, "invalid_repository"),
            ({"bundle_path": "proposal.bundle"}, "invalid_bundle_path"),
            ({"base": "HEAD"}, "invalid_commit_id"),
            ({"bundle_sha256": "abc"}, "invalid_bundle_digest"),
        ]:
            with self.subTest(overrides=overrides):
                self.assertEqual(run(self.fixture.request(**overrides)),
                                 {"status": "unavailable", "reason": reason})

    def test_malformed_input_is_unavailable(self):
        self.assertEqual(run(b"not json"), {"status": "unavailable", "reason": "invalid_input"})
        self.assertEqual(run(b"[]"), {"status": "unavailable", "reason": "invalid_input"})


class LargeDiffTest(unittest.TestCase):
    def test_a_diff_larger_than_the_critic_can_read_is_unavailable(self):
        fixture = GitFixture(change=b"".join(b"line %d\n" % n for n in range(40000)))
        self.addCleanup(fixture.tmp.cleanup)
        self.assertEqual(run(fixture.request()), {"status": "unavailable", "reason": "diff_too_large"})


if __name__ == "__main__":
    unittest.main()
