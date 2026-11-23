"""Tests for scripts/approval_trace.py; plain files only, no TLC."""
from pathlib import Path
import json
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts" / "approval_trace.py"
FIXTURE = ROOT / "crates" / "hearth-control" / "tests" / "fixtures" / "approval_path_journal.json"

sys.path.insert(0, str(ROOT / "scripts"))
import approval_trace  # noqa: E402


def reply(*calls):
    return ["assistant.message", {"tool_calls": [{"id": i, "name": n} for i, n in calls]}]


def lines(found):
    return [[(line["k"], line["c"], line["st"], line["gated"], line["by"]) for line, _ in r.lines] for r in found]


class FixtureTests(unittest.TestCase):
    def setUp(self):
        self.found, self.turn_events = approval_trace.replies(json.loads(FIXTURE.read_text()))

    def test_each_reply_with_calls_is_a_trace(self):
        self.assertEqual([r.ids for r in self.found], [["c1"], ["c2"], ["c3"], ["c4"], ["c5"], ["a1"]])
        self.assertFalse(self.turn_events, "the recorded fixture keeps no turn events")

    def test_events_become_the_models_records(self):
        self.assertEqual(
            lines(self.found),
            [
                [("started", 1, "", False, ""), ("result", 1, "done", False, "")],
                [("started", 1, "", False, ""), ("result", 1, "done", False, "")],
                [("denied", 1, "", False, "rule"), ("result", 1, "denied", False, "")],
                [("pending", 1, "", False, ""), ("denied", 1, "", False, "person"), ("result", 1, "denied", False, "")],
                [
                    ("pending", 1, "", False, ""),
                    ("approved", 1, "", False, ""),
                    ("started", 1, "", True, ""),
                    ("result", 1, "done", False, ""),
                ],
                [("started", 1, "", False, ""), ("result", 1, "done", False, "")],
            ],
        )

    def test_kinds_narrow_by_what_the_events_say(self):
        self.assertEqual(
            [r.kinds for r in self.found],
            [[{"write"}], [{"read"}], [{"read", "write", "outside"}], [{"read", "write"}], [{"outside"}], [{"write"}]],
        )

    def test_a_held_line_keeps_its_mode(self):
        self.assertEqual([mode for _, mode in self.found[3].lines], ["ask", "", ""])


class TurnEventTests(unittest.TestCase):
    def test_turn_events_are_kept_when_the_export_has_them(self):
        found, known = approval_trace.replies([
            ["turn.started", {}],
            reply(("d1", "deploy")),
            ["tool.pending", {"call_id": "d1", "class": "outside", "mode": "ask"}],
            ["turn.cancel_requested", {}],
            ["tool.cancelled", {"call_id": "d1"}],
            ["turn.cancelled", {}],
        ])
        self.assertTrue(known)
        self.assertEqual(
            [line["k"] for line, _ in found[0].lines],
            ["pending", "turn.cancel_requested", "cancelled", "turn.cancelled"],
        )

    def test_a_failed_turn_says_whether_it_stopped_to_reconcile(self):
        self.assertEqual(approval_trace.turn_line("turn.failed", {"error": approval_trace.RECONCILIATION})["st"], "reconcile")
        self.assertEqual(approval_trace.turn_line("turn.failed", {"error": "the database went away"})["st"], "error")

    def test_reconciliation_text_is_the_control_planes(self):
        source = (ROOT / "crates" / "hearth-control" / "src" / "threads" / "mod.rs").read_text()
        found = re.search(r'const RECONCILIATION: &str = "([^"]*)";', source)
        self.assertIsNotNone(found, "threads/mod.rs no longer defines RECONCILIATION on one line")
        self.assertEqual(found.group(1), approval_trace.RECONCILIATION)


class RefusalTests(unittest.TestCase):
    def refused(self, journal, why):
        with self.assertRaisesRegex(approval_trace.Refused, why):
            approval_trace.replies(journal)

    def test_a_denial_by_a_rule_and_a_person_at_once(self):
        self.refused([reply(("c1", "bash")), ["tool.denied", {"call_id": "c1", "rule": {"id": 1}, "session": "web"}]], "rule and a person")

    def test_an_event_for_a_call_of_another_reply(self):
        self.refused([reply(("c1", "bash")), reply(("c2", "bash")), ["tool.started", {"call_id": "c1", "admitted_by": "auto"}]], "not a call of this reply")

    def test_an_event_the_model_does_not_know(self):
        self.refused([reply(("c1", "bash")), ["tool.teleported", {"call_id": "c1"}]], "not an event the model knows")

    def test_an_execution_blocked_thread(self):
        self.refused([reply(("c1", "bash")), ["turn.stopped", {"reason": "x", "requires_workspace_migration": True}]], "execution-blocked")

    def test_a_budget_stop(self):
        self.refused([reply(("c1", "bash")), ["turn.stopped", {"reason": approval_trace.BUDGET_STOP}]], "budget")

    def test_kinds_that_contradict_each_other(self):
        self.refused([
            reply(("c1", "bash")),
            ["tool.pending", {"call_id": "c1", "class": "outside"}],
            ["tool.approved", {"call_id": "c1"}],
            ["tool.started", {"call_id": "c1", "admitted_by": "person", "replay": "safe"}],
        ], "no kind allows")


class ContradictionTests(unittest.TestCase):
    def test_a_start_for_other_arguments_than_proposed(self):
        journal = [
            ["assistant.message", {"tool_calls": [{"id": "c1", "name": "deploy", "arguments": '{"env": "prod"}'}]}],
            ["tool.started", {"call_id": "c1", "tool": "deploy", "arguments": {"env": "staging"}, "admitted_by": "person"}],
        ]
        with self.assertRaisesRegex(approval_trace.Contradicts, "not for the call c1"):
            approval_trace.replies(journal)

    def test_a_start_of_another_tool_than_proposed(self):
        journal = [reply(("c1", "read_file")), ["tool.started", {"call_id": "c1", "tool": "bash", "admitted_by": "auto"}]]
        with self.assertRaisesRegex(approval_trace.Contradicts, "not for the call c1"):
            approval_trace.replies(journal)

    def test_a_start_names_its_class(self):
        found, _ = approval_trace.replies([
            reply(("c1", "deploy")),
            ["tool.started", {"call_id": "c1", "class": "outside", "replay": "never", "admitted_by": "auto"}],
        ])
        self.assertEqual(found[0].kinds, [{"outside"}], "outside and never replaying is only an outside call")


class ExportFormatTests(unittest.TestCase):
    def rows(self):
        return [
            {"seq": 3, "kind": "tool.started", "actor_kind": "system", "payload": {"call_id": "c1", "admitted_by": "auto"}},
            {"seq": 1, "kind": "turn.started", "actor_kind": "user", "payload": {}},
            {"seq": 2, "kind": "assistant.message", "actor_kind": "system", "payload": {"tool_calls": [{"id": "c1", "name": "bash"}]}},
        ]

    def test_rows_are_read_in_seq_order(self):
        found, known = approval_trace.replies(self.rows())
        self.assertTrue(known)
        self.assertEqual([line["k"] for line, _ in found[0].lines], ["started"])

    def test_a_repeated_seq_is_refused(self):
        rows = self.rows()
        rows[0]["seq"] = 2
        with self.assertRaisesRegex(approval_trace.Refused, "repeats a seq"):
            approval_trace.replies(rows)

    def test_a_file_of_threads_is_one_journal_per_thread(self):
        document = [{"thread": {"id": "aaaaaaaa-1"}, "events": self.rows()}, {"thread": {"id": "bbbbbbbb-2"}, "events": []}]
        self.assertEqual([label for label, _ in approval_trace.threads(document)], ["aaaaaaaa", "bbbbbbbb"])

    def test_a_persons_denial_written_by_the_system_contradicts(self):
        rows = [
            {"seq": 1, "kind": "assistant.message", "actor_kind": "system", "payload": {"tool_calls": [{"id": "c1", "name": "deploy"}]}},
            {"seq": 2, "kind": "tool.denied", "actor_kind": "system", "payload": {"call_id": "c1", "session": "web"}},
        ]
        with self.assertRaisesRegex(approval_trace.Contradicts, "denied by person, written by system"):
            approval_trace.replies(rows)

    def test_a_rules_refusal_written_by_a_person_contradicts(self):
        rows = [
            {"seq": 1, "kind": "assistant.message", "actor_kind": "system", "payload": {"tool_calls": [{"id": "c1", "name": "bash"}]}},
            {"seq": 2, "kind": "tool.denied", "actor_kind": "user", "payload": {"call_id": "c1", "rule": {"id": 1}}},
        ]
        with self.assertRaisesRegex(approval_trace.Contradicts, "denied by rule, written by user"):
            approval_trace.replies(rows)


class CommandTests(unittest.TestCase):
    def test_writes_a_module_and_a_configuration_per_reply(self):
        with tempfile.TemporaryDirectory(prefix="hearth-approval-trace-") as out:
            run = subprocess.run([sys.executable, str(SCRIPT), str(FIXTURE), out], capture_output=True, text=True)
            self.assertEqual(run.returncode, 0, run.stderr)
            dirs = sorted(p.name for p in Path(out).iterdir())
            self.assertEqual(dirs, [f"reply-{i:02d}" for i in range(1, 7)])
            data = (Path(out) / "reply-05" / "ApprovalTraceData.tla").read_text()
            self.assertIn('KindOK == << {"outside"} >>', data)
            self.assertIn("TurnEventsKnown == FALSE", data)
            cfg = (Path(out) / "reply-05" / "run.cfg").read_text()
            self.assertIn("MaxGens = 3", cfg, "one run, one decision, one unseen recovery")
            self.assertIn("MaxUnseen = 1", cfg)

    def test_a_refused_journal_exits_2(self):
        with tempfile.TemporaryDirectory(prefix="hearth-approval-trace-") as out:
            journal = Path(out) / "j.json"
            journal.write_text(json.dumps([reply(("c1", "bash")), ["tool.teleported", {"call_id": "c1"}]]))
            run = subprocess.run([sys.executable, str(SCRIPT), str(journal), str(Path(out) / "o")], capture_output=True, text=True)
            self.assertEqual(run.returncode, 2)
            self.assertIn("refused", run.stderr)


if __name__ == "__main__":
    unittest.main()
