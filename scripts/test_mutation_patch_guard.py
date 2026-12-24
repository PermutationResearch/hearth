#!/usr/bin/env python3
"""Tests for mutation_patch_guard.py, each in its own small repository."""

import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

GUARD = Path(__file__).with_name("mutation_patch_guard.py")
PATCH = """\
--- a/code.txt
+++ b/code.txt
@@ -1,3 +1,3 @@
 one
-two
+defect
 three
"""


class Guard(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.git("init", "-q")
        self.write("code.txt", "one\ntwo\nthree\n")
        self.write("other.txt", "other\n")
        self.write("tests/mutations/proof/defect.patch", PATCH)
        self.git("add", ".")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "base")

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, check=True, capture_output=True)

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def guard(self, *files):
        return subprocess.run(
            [sys.executable, str(GUARD), *files], cwd=self.root, capture_output=True, text=True
        )

    def test_a_patch_that_applies_passes(self):
        result = self.guard()
        self.assertEqual((result.returncode, result.stderr), (0, ""))

    def test_a_staged_change_that_kills_a_patch_is_refused_by_name(self):
        self.write("code.txt", "one\n2\nthree\n")
        self.git("add", "code.txt")
        for files in [(), ("code.txt",)]:
            result = self.guard(*files)
            self.assertEqual(result.returncode, 1)
            self.assertIn("proof: error: patch failed: code.txt:1", result.stderr)

    def test_a_deleted_target_is_refused_though_it_is_not_named(self):
        self.git("rm", "-q", "code.txt")
        self.assertEqual(self.guard("other.txt").returncode, 1)

    def test_an_unstaged_edit_is_not_this_commits_business(self):
        self.write("code.txt", "one\n2\nthree\n")
        self.assertEqual(self.guard("code.txt").returncode, 0)

    def test_a_broken_patch_is_refused_when_it_is_the_changed_file(self):
        self.write("tests/mutations/proof/defect.patch", PATCH.replace("-two", "-2"))
        self.git("add", "tests")
        self.assertEqual(self.guard("tests/mutations/proof/defect.patch").returncode, 1)

    def test_a_proof_already_dead_does_not_block_an_unrelated_change(self):
        self.write("code.txt", "one\n2\nthree\n")
        self.git("add", "code.txt")
        self.git("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "kill it")
        self.assertEqual(self.guard("other.txt").returncode, 0)
        self.assertEqual(self.guard().returncode, 1)


if __name__ == "__main__":
    unittest.main()
