"""Tests for scripts/ledger_column_guard.py; plain files only, no database."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest

ROOT = Path(__file__).resolve().parent.parent
GUARD = ROOT / "scripts" / "ledger_column_guard.py"
REAL = ROOT / "crates" / "hearth-control" / "migrations"
BASELINE = ROOT / "scripts" / "ledger-column-guard.baseline"

FINISH_ONCE = """
CREATE TABLE calls (id bigserial PRIMARY KEY, model text NOT NULL, outcome text);
CREATE FUNCTION calls_finish_once() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    -- a comment with a ; inside the body
    IF OLD.outcome IS NOT NULL THEN
        RAISE EXCEPTION 'call % is already finished; never again', OLD.id;
    END IF;
    IF (NEW.id, NEW.model) IS DISTINCT FROM (OLD.id, OLD.model) THEN
        RAISE EXCEPTION 'frozen';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER calls_finish_once BEFORE UPDATE ON calls
    FOR EACH ROW EXECUTE FUNCTION calls_finish_once();
"""

REPLACED = """
CREATE OR REPLACE FUNCTION calls_finish_once() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.id, NEW.model, NEW.cost) IS DISTINCT FROM (OLD.id, OLD.model, OLD.cost) THEN
        RAISE EXCEPTION 'frozen';
    END IF;
    RETURN NEW;
END $$;
"""


def run(directory, *args, baseline=""):
    return subprocess.run(
        [sys.executable, str(GUARD), "--dir", str(directory), "--baseline", baseline, *args],
        capture_output=True,
        text=True,
        check=False,
    )


class LedgerColumnGuardTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="hearth-ledger-guard-")
        self.addCleanup(temporary.cleanup)
        self.dir = Path(temporary.name)

    def write(self, name, sql):
        (self.dir / name).write_text(textwrap.dedent(sql), encoding="utf-8")

    def assertRefused(self, result, *needles):
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        for needle in needles:
            self.assertIn(needle, result.stdout)

    def assertAccepted(self, result):
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotIn("REFUSED", result.stdout)

    def test_adding_a_column_to_a_finish_once_table_is_refused(self):
        self.write("0001_calls.sql", FINISH_ONCE)
        self.write("0002_cost.sql", "ALTER TABLE calls ADD COLUMN cost bigint;\n")
        self.assertRefused(run(self.dir), "0002_cost.sql", "calls.cost", "calls_finish_once")

    def test_replacing_the_guard_in_the_same_file_is_accepted(self):
        self.write("0001_calls.sql", FINISH_ONCE)
        self.write("0002_cost.sql", "ALTER TABLE calls ADD COLUMN cost bigint;\n" + REPLACED)
        self.assertAccepted(run(self.dir))

    def test_replacing_the_guard_in_a_later_file_is_still_refused(self):
        self.write("0001_calls.sql", FINISH_ONCE)
        self.write("0002_cost.sql", "ALTER TABLE calls ADD COLUMN cost bigint;\n")
        self.write("0003_fix.sql", REPLACED)
        self.assertRefused(run(self.dir), "0002_cost.sql")

    def test_a_declared_mutable_column_is_accepted(self):
        self.write("0001_calls.sql", FINISH_ONCE)
        self.write(
            "0002_note.sql",
            "-- hearth:mutable-column calls.note: operators annotate finished calls\n"
            "ALTER TABLE calls ADD COLUMN note text;\n",
        )
        self.assertAccepted(run(self.dir))

    def test_a_declaration_without_a_reason_is_refused(self):
        self.write("0001_calls.sql", FINISH_ONCE)
        self.write(
            "0002_note.sql",
            "-- hearth:mutable-column calls.note:\nALTER TABLE calls ADD COLUMN note text;\n",
        )
        self.assertRefused(run(self.dir), "gives no reason")

    def test_a_declaration_for_another_column_does_not_count(self):
        self.write("0001_calls.sql", FINISH_ONCE)
        self.write(
            "0002_two.sql",
            "-- hearth:mutable-column calls.note: annotations\n"
            "ALTER TABLE calls ADD COLUMN note text, ADD COLUMN cost bigint;\n",
        )
        self.assertRefused(run(self.dir), "calls.cost")

    def test_dropping_a_column_the_guard_reads_is_refused_even_when_declared(self):
        self.write("0001_calls.sql", FINISH_ONCE)
        self.write(
            "0002_drop.sql",
            "-- hearth:mutable-column calls.model: no longer used\n"
            "ALTER TABLE calls DROP COLUMN model;\n",
        )
        self.assertRefused(run(self.dir), "drops calls.model", "every UPDATE would fail")

    def test_renaming_a_column_the_guard_reads_is_refused(self):
        self.write("0001_calls.sql", FINISH_ONCE)
        self.write("0002_rename.sql", "ALTER TABLE calls RENAME COLUMN model TO model_id;\n")
        self.assertRefused(run(self.dir), "renames calls.model")

    def test_dropping_a_column_the_guard_does_not_read_is_accepted(self):
        self.write("0001_calls.sql", FINISH_ONCE + "ALTER TABLE calls ADD COLUMN scratch text;\n"
                   "-- hearth:mutable-column calls.scratch: scratch space\n")
        self.write("0002_drop.sql", "ALTER TABLE calls DROP COLUMN scratch;\n")
        self.assertAccepted(run(self.dir))

    def test_constraints_and_column_options_are_not_column_changes(self):
        self.write("0001_calls.sql", FINISH_ONCE)
        self.write(
            "0002_constraints.sql",
            """
            ALTER TABLE calls DROP CONSTRAINT calls_model_check;
            ALTER TABLE calls ADD CONSTRAINT calls_model_check CHECK (model IN ('a', 'b, c'));
            ALTER TABLE calls ALTER COLUMN model SET NOT NULL, ALTER COLUMN outcome DROP DEFAULT;
            ALTER TABLE calls DISABLE TRIGGER calls_finish_once;
            """,
        )
        self.assertAccepted(run(self.dir))

    def test_a_whole_row_guard_freezes_new_columns_by_itself(self):
        self.write(
            "0001_res.sql",
            """
            CREATE TABLE res (id uuid PRIMARY KEY, last_activity_at timestamptz);
            CREATE FUNCTION res_fixed() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN
                IF (to_jsonb(NEW)-'last_activity_at') IS DISTINCT FROM (to_jsonb(OLD)-'last_activity_at')
                   OR NEW.last_activity_at < OLD.last_activity_at THEN
                    RAISE EXCEPTION 'immutable';
                END IF;
                RETURN NEW;
            END $$;
            CREATE TRIGGER res_fixed BEFORE UPDATE ON res FOR EACH ROW EXECUTE FUNCTION res_fixed();
            """,
        )
        self.write("0002_add.sql", "ALTER TABLE res ADD COLUMN extra text;\n")
        self.assertAccepted(run(self.dir))

    def test_an_append_only_guard_is_not_affected(self):
        self.write(
            "0001_log.sql",
            """
            CREATE TABLE log (id bigserial PRIMARY KEY);
            CREATE FUNCTION log_append_only() RETURNS trigger LANGUAGE plpgsql AS $$
            BEGIN RAISE EXCEPTION '% is append-only', TG_TABLE_NAME; END $$;
            CREATE TRIGGER log_append_only BEFORE UPDATE OR DELETE ON log
                FOR EACH ROW EXECUTE FUNCTION log_append_only();
            """,
        )
        self.write("0002_add.sql", "ALTER TABLE log ADD COLUMN extra text;\n")
        self.assertAccepted(run(self.dir))

    def test_a_dropped_trigger_no_longer_guards(self):
        self.write("0001_calls.sql", FINISH_ONCE)
        self.write("0002_drop.sql", "DROP TRIGGER calls_finish_once ON calls;\n")
        self.write("0003_add.sql", "ALTER TABLE calls ADD COLUMN cost bigint;\n")
        self.assertAccepted(run(self.dir))

    def test_named_files_limit_what_is_reported(self):
        self.write("0001_calls.sql", FINISH_ONCE)
        self.write("0002_cost.sql", "ALTER TABLE calls ADD COLUMN cost bigint;\n")
        self.write("0003_other.sql", "CREATE TABLE other (id int);\n")
        self.assertAccepted(run(self.dir, str(self.dir / "0003_other.sql")))
        self.assertRefused(run(self.dir, str(self.dir / "0002_cost.sql")), "calls.cost")

    def test_a_baselined_finding_passes_and_a_stale_entry_fails(self):
        self.write("0001_calls.sql", FINISH_ONCE)
        self.write("0002_cost.sql", "ALTER TABLE calls ADD COLUMN cost bigint;\n")
        baseline = self.dir / "baseline"
        baseline.write_text("0002_cost.sql calls.cost add  # reviewed\n", encoding="utf-8")
        result = run(self.dir, baseline=str(baseline))
        self.assertAccepted(result)
        self.assertIn("baselined", result.stdout)
        baseline.write_text(
            "0002_cost.sql calls.cost add\n0009_gone.sql calls.gone add\n", encoding="utf-8"
        )
        self.assertRefused(run(self.dir, baseline=str(baseline)), "STALE", "0009_gone.sql")


class RealMigrationTests(unittest.TestCase):
    """The guard against Hearth's own migration history."""

    def test_the_repository_passes_with_its_baseline(self):
        result = run(REAL, baseline=str(BASELINE))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_it_sees_the_model_calls_finish_once_columns(self):
        result = run(REAL, "--explain", baseline=str(BASELINE))
        line = next(
            (l for l in result.stdout.splitlines() if l.startswith("model_calls: model_calls_finish_once")),
            "",
        )
        for column in ("outcome", "thread_id", "model", "purpose"):
            self.assertIn(column, line, result.stdout)

    def test_a_new_model_calls_column_is_refused_against_the_real_history(self):
        # The known positive: slice 3 must add request and latency columns to
        # model_calls, whose finish-once trigger names its frozen columns.
        with tempfile.TemporaryDirectory(prefix="hearth-ledger-real-") as tmp:
            copy = Path(tmp) / "migrations"
            shutil.copytree(REAL, copy)
            (copy / "9999_request_id.sql").write_text(
                "ALTER TABLE model_calls ADD COLUMN request_id text;\n", encoding="utf-8"
            )
            result = run(copy, str(copy / "9999_request_id.sql"), baseline=str(BASELINE))
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn("model_calls.request_id", result.stdout)
            self.assertIn("model_calls_finish_once", result.stdout)


if __name__ == "__main__":
    unittest.main()
