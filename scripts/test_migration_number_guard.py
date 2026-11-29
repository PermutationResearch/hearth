"""Tests for scripts/migration_number_guard.py; plain files only, no database."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
GUARD = ROOT / "scripts" / "migration_number_guard.py"


def entry(version, name, path):
    return (
        "    Migration {\n"
        f"        version: {version},\n"
        f'        name: "{name}",\n'
        f'        sql: include_str!("../migrations/{path}"),\n'
        "    },\n"
    )


class MigrationNumberGuardTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="hearth-migration-guard-")
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        self.dir = root / "migrations"
        self.dir.mkdir()
        self.registry = root / "db.rs"

    def setup(self, files, entries):
        for f in files:
            (self.dir / f).write_text("SELECT 1;\n", encoding="utf-8")
        self.registry.write_text(
            "pub const MIGRATIONS: &[Migration] = &[\n" + "".join(entries) + "];\n",
            encoding="utf-8",
        )

    def run_guard(self):
        return subprocess.run(
            [sys.executable, str(GUARD), "--dir", str(self.dir), "--registry", str(self.registry)],
            capture_output=True,
            text=True,
            check=False,
        )

    def assertRefused(self, *needles):
        result = self.run_guard()
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        for needle in needles:
            self.assertIn(needle, result.stdout)

    def test_a_consistent_set_passes(self):
        self.setup(
            ["0001_registry.sql", "0002_sessions.sql"],
            [entry(1, "registry", "0001_registry.sql"), entry(2, "sessions", "0002_sessions.sql")],
        )
        result = self.run_guard()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_two_files_with_one_number_are_refused(self):
        self.setup(
            ["0001_registry.sql", "0002_sessions.sql", "0002_routines.sql"],
            [
                entry(1, "registry", "0001_registry.sql"),
                entry(2, "sessions", "0002_sessions.sql"),
                entry(2, "routines", "0002_routines.sql"),
            ],
        )
        self.assertRefused("number 0002 is used by 2 files", "2 entries with version 2")

    def test_an_unlisted_file_is_refused(self):
        self.setup(["0001_registry.sql", "0002_sessions.sql"], [entry(1, "registry", "0001_registry.sql")])
        self.assertRefused("0002_sessions.sql is not listed", "never applied")

    def test_a_listed_file_that_does_not_exist_is_refused(self):
        self.setup(
            ["0001_registry.sql"],
            [entry(1, "registry", "0001_registry.sql"), entry(2, "sessions", "0002_sessions.sql")],
        )
        self.assertRefused("lists 0002_sessions.sql, which does not exist")

    def test_a_version_or_name_mismatch_is_refused(self):
        self.setup(
            ["0001_registry.sql", "0002_sessions.sql"],
            [entry(1, "registry", "0001_registry.sql"), entry(3, "session", "0002_sessions.sql")],
        )
        self.assertRefused("registered as version 3", 'registered with name "session"')

    def test_a_badly_named_file_is_refused(self):
        self.setup(["0001_registry.sql", "2_extra.sql"], [entry(1, "registry", "0001_registry.sql")])
        self.assertRefused("2_extra.sql: name is not NNNN_lower_snake.sql")

    def test_an_unreadable_registry_format_is_refused(self):
        self.setup(["0001_registry.sql"], [])
        self.registry.write_text(
            'const M: &[&str] = &[include_str!("../migrations/0001_registry.sql")];\n', encoding="utf-8"
        )
        self.assertRefused("update this guard if the format changed")

    def test_a_registered_provisional_migration_is_refused(self):
        self.setup(
            ["0001_registry.sql", "0002_critic.sql"],
            [entry(1, "registry", "0001_registry.sql"), entry(2, "critic", "0002_critic.sql")],
        )
        (self.dir / "0002_critic.sql").write_text(
            "-- The self-improvement critic on parked Fleet proposals\n"
            "--\n"
            "-- PROVISIONAL NUMBER, not for a shared or production database. It follows\n"
            "-- the candidate's provisional 0085-0087.\n"
            "\n"
            "SELECT 1;\n",
            encoding="utf-8",
        )
        self.assertRefused("0002_critic.sql: header says PROVISIONAL NUMBER", "would be applied")

    def test_a_provisional_marker_below_the_header_is_ignored(self):
        self.setup(
            ["0001_registry.sql", "0002_critic.sql"],
            [entry(1, "registry", "0001_registry.sql"), entry(2, "critic", "0002_critic.sql")],
        )
        body = "".join(f"-- line {n}\n" for n in range(60))
        (self.dir / "0002_critic.sql").write_text(
            body + "-- a provisional number may still be discussed here\nSELECT 1;\n", encoding="utf-8"
        )
        result = self.run_guard()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_an_unregistered_provisional_migration_is_refused_for_being_unlisted(self):
        self.setup(
            ["0001_registry.sql", "0002_critic.sql"],
            [entry(1, "registry", "0001_registry.sql")],
        )
        (self.dir / "0002_critic.sql").write_text(
            "-- PROVISIONAL NUMBER, not for a shared or production database.\nSELECT 1;\n", encoding="utf-8"
        )
        result = self.run_guard()
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("0002_critic.sql is not listed", result.stdout)
        self.assertNotIn("would be applied", result.stdout)

    def test_the_repository_is_consistent(self):
        result = subprocess.run([sys.executable, str(GUARD)], capture_output=True, text=True, check=False)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
