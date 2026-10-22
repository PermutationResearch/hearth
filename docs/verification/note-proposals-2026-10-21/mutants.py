# Each mutant: name, file, old, new, test args, text the run must show.
M = "crates/hearth-control/migrations/0044_note_proposals.sql"
NOTES = "crates/hearth-control/src/notes.rs"
SVC = "crates/hearth-control/src/service/notes.rs"
TOOL = "crates/hearth-control/src/threads/note_tool.rs"
TOOLS = "crates/hearth-control/src/tools.rs"
STORES = "crates/hearth-control/src/redaction/stores.rs"
UI_PAGE = "web/console/src/pages/Notes.tsx"
INBOX = "web/console/src/pages/InboxPage.tsx"
T = ["--test", "note_proposals"]
UI = "tests/notes.test.tsx"


def failed(test):
    return f"test {test} ... FAILED"


def vitest_failed(test):
    return f"× {test}"


MUTANTS = [
    ("member-decides-team-proposals", SVC,
     "        self.require(who, Action::ManageNotes, scope(&team)).await?;\n        let op = verb(&decision);",
     "        self.require(who, Action::ViewTeam, scope(&team)).await?;\n        let op = verb(&decision);",
     T + ["an_agents_proposal_waits_for_an_admin_and_reaches_only_later_threads"],
     failed("an_agents_proposal_waits_for_an_admin_and_reaches_only_later_threads")),
    ("anyone-decides-person-proposals", NOTES,
     "WHERE id = $1 AND kind = $2 AND {column} = $3 FOR UPDATE",
     "WHERE id = $1 AND kind = $2 AND ({column} = $3 OR true) FOR UPDATE",
     T + ["a_persons_proposal_is_theirs_to_decide_and_may_be_edited"],
     failed("a_persons_proposal_is_theirs_to_decide_and_may_be_edited")),
    ("proposals-in-prompt", NOTES,
     "                \"SELECT id, text FROM notes\n"
     "                  WHERE kind = $1 AND {} = $2 AND removed_at IS NULL\n"
     "                  ORDER BY created_at, id\",",
     "                \"SELECT id, text FROM notes\n"
     "                  WHERE kind = $1 AND {} = $2 AND removed_at IS NULL\n"
     "                 UNION ALL SELECT id, text FROM note_proposals\n"
     "                  WHERE kind = $1 AND state = 'proposed' AND text IS NOT NULL\n"
     "                  ORDER BY 1\",",
     T + ["an_agents_proposal_waits_for_an_admin_and_reaches_only_later_threads"],
     failed("an_agents_proposal_waits_for_an_admin_and_reaches_only_later_threads")),
    ("replace-keeps-old", NOTES,
     "    if let Some(target) = target {\n        remove(",
     "    if let Some(target) = target.filter(|_| op == \"remove\") {\n        remove(",
     T + ["replace_and_remove_name_an_entry_by_its_text"],
     failed("replace_and_remove_name_an_entry_by_its_text")),
    ("edit-ignored", NOTES,
     "        (_, Some(edited)) => Some(check_entry(&edited)?),",
     "        (_, Some(_)) => proposed,",
     T + ["a_persons_proposal_is_theirs_to_decide_and_may_be_edited"],
     failed("a_persons_proposal_is_theirs_to_decide_and_may_be_edited")),
    ("decided-twice", NOTES,
     "    if state != \"proposed\" {",
     "    if state == \"never\" {",
     T + ["a_proposal_is_decided_once_and_never_changes"],
     failed("a_proposal_is_decided_once_and_never_changes")),
    ("proposals-changeable", M,
     "CREATE TRIGGER note_proposals_decide_once BEFORE UPDATE ON note_proposals FOR EACH ROW\n"
     "    WHEN (NOT redaction_permits('note_proposals', to_jsonb(OLD), to_jsonb(NEW)))\n"
     "    EXECUTE FUNCTION note_proposals_decide_once();",
     "",
     T + ["a_proposal_is_decided_once_and_never_changes"],
     failed("a_proposal_is_decided_once_and_never_changes")),
    ("every-member-told", TOOL,
     "WHERE team_id = $1 AND role IN ('admin', 'owner') ORDER BY user_id",
     "WHERE team_id = $1 ORDER BY user_id",
     T + ["an_agents_proposal_waits_for_an_admin_and_reaches_only_later_threads"],
     failed("an_agents_proposal_waits_for_an_admin_and_reaches_only_later_threads")),
    ("wrong-provenance", TOOL,
     "\"SELECT reply_seq FROM thread_tool_calls WHERE thread_id = $1 AND call_id = $2\",",
     "\"SELECT run_seq FROM thread_tool_calls WHERE thread_id = $1 AND call_id = $2\",",
     T + ["an_agents_proposal_waits_for_an_admin_and_reaches_only_later_threads"],
     failed("an_agents_proposal_waits_for_an_admin_and_reaches_only_later_threads")),
    ("unbounded-proposals", NOTES,
     "    if made >= PROPOSALS_PER_THREAD {",
     "    if made >= PROPOSALS_PER_THREAD * 100 {",
     T + ["a_thread_proposes_a_bounded_number_of_notes"],
     failed("a_thread_proposes_a_bounded_number_of_notes")),
    ("note-replayable", TOOLS,
     "            // A proposal changes nothing until a person accepts it.\n"
     "            changes: false,\n            machine: false,\n            replay: Replay::Never,",
     "            // A proposal changes nothing until a person accepts it.\n"
     "            changes: false,\n            machine: false,\n            replay: Replay::Safe,",
     ["--test", "tool_replay", "only_the_reviewed_reading_tools_run_again_after_a_restart"],
     failed("only_the_reviewed_reading_tools_run_again_after_a_restart")),
    ("proposals-not-scanned", STORES,
     "    Store {\n        table: \"note_proposals\",\n        key: &[(\"id\", \"bigint\")],\n"
     "        columns: &[text(\"text\", Some(300))],\n        thread: Some(\"thread_id\"),\n    },\n",
     "",
     T + ["a_scan_redacts_a_proposal_and_its_notification"],
     failed("a_scan_redacts_a_proposal_and_its_notification")),
    ("members-see-proposals", UI_PAGE,
     "      {canWrite && listing && <Proposals team={team} listing={listing} what={what} />}",
     "      {listing && <Proposals team={team} listing={listing} what={what} />}",
     ["vitest", UI],
     vitest_failed("shows a member the notes and the cap used, with nothing to change")),
    ("proposal-notice-to-thread", INBOX,
     "  if (n.kind === \"team_note_proposal\") return `/notes/${team}`;\n",
     "",
     ["vitest", UI],
     vitest_failed("sends a proposal's notification to where it is decided")),
]
