"""Tests for scripts/subagent_limit_check.py; plain files only, no database."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
GUARD = ROOT / "scripts" / "subagent_limit_check.py"


def spec(description):
    return (
        "Spec {\n"
        '    name: "spawn_agent",\n'
        f'    description: "{description}",\n'
        "    class: Class::Inside,\n"
        "},\n"
    )


class SubagentLimitCheckTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="hearth-subagent-limit-")
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        self.agents = root / "agents.rs"
        self.tools = root / "tools.rs"

    def setup(self, depth, running, description):
        self.agents.write_text(
            f"pub(super) const MAX_DEPTH: i32 = {depth};\n"
            f"const MAX_RUNNING: i64 = {running};\n",
            encoding="utf-8",
        )
        self.tools.write_text(spec(description), encoding="utf-8")

    def run_guard(self):
        return subprocess.run(
            [sys.executable, str(GUARD), "--agents", str(self.agents), "--tools", str(self.tools)],
            capture_output=True,
            text=True,
            check=False,
        )

    def assertRefused(self, *needles):
        result = self.run_guard()
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        for needle in needles:
            self.assertIn(needle, result.stdout)

    def test_a_consistent_description_passes(self):
        self.setup(2, 4, "Start a subagent. At most four run at once, two levels deep.")
        result = self.run_guard()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_a_deeper_limit_than_the_description_says_is_refused(self):
        self.setup(3, 4, "Start a subagent. At most four run at once, two levels deep.")
        self.assertRefused("says 'two levels deep'", "MAX_DEPTH = 3")

    def test_a_larger_pool_than_the_description_says_is_refused(self):
        self.setup(2, 6, "Start a subagent. At most four run at once, two levels deep.")
        self.assertRefused("says 'four run at once'", "MAX_RUNNING = 6")

    def test_numerals_are_read_the_same_as_words(self):
        self.setup(2, 4, "At most 4 run at once, 2 levels deep.")
        result = self.run_guard()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_a_missing_sentence_is_refused(self):
        self.setup(2, 4, "Start a subagent that reports back.")
        self.assertRefused("no longer says", "update this guard")

    def test_a_moved_constant_is_refused(self):
        self.setup(2, 4, "At most four run at once, two levels deep.")
        self.agents.write_text("const DEPTH: i32 = 2;\n", encoding="utf-8")
        self.assertRefused("cannot find MAX_DEPTH")

    def test_the_repository_is_consistent(self):
        result = subprocess.run([sys.executable, str(GUARD)], capture_output=True, text=True, check=False)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
