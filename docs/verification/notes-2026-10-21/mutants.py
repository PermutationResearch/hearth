# Each mutant: name, file, old, new, test args, text the run must show.
M = "crates/hearth-control/migrations/0041_notes.sql"
NOTES = "crates/hearth-control/src/notes.rs"
SVC = "crates/hearth-control/src/service/notes.rs"
AUTHZ = "crates/hearth-control/src/authz.rs"
THREADS = "crates/hearth-control/src/threads/mod.rs"
JOURNAL = "crates/hearth-control/src/threads/journal.rs"
STORES = "crates/hearth-control/src/redaction/stores.rs"
UI_PAGE = "web/console/src/pages/Notes.tsx"
T = ["--test", "notes"]
UI = "tests/notes.test.tsx"


def failed(test):
    return f"test {test} ... FAILED"


def vitest_failed(test):
    return f"× {test}"


MUTANTS = [
    ("no-cap", M,
     "CREATE TRIGGER notes_cap BEFORE INSERT ON notes\n    FOR EACH ROW EXECUTE FUNCTION notes_cap();",
     "",
     T + ["the_database_keeps_the_cap"],
     failed("the_database_keeps_the_cap")),
    ("cap-without-lock", M,
     "    PERFORM pg_advisory_xact_lock(hashtextextended('hearth-notes:' || owner::text, 0));\n",
     "",
     T + ["two_entries_added_at_once_cannot_both_fit"],
     failed("two_entries_added_at_once_cannot_both_fit")),
    ("any-member-writes-team-notes", AUTHZ,
     "        Action::ViewAudit | Action::ResolvePapercut | Action::ManageNotes => team_admin(subject),\n",
     "        Action::ViewAudit | Action::ResolvePapercut => team_admin(subject),\n"
     "        Action::ManageNotes => subject.team_role.is_some(),\n",
     T + ["team_admins_write_team_notes_and_each_person_only_their_own"],
     failed("team_admins_write_team_notes_and_each_person_only_their_own")),
    ("remove-anyones-note", NOTES,
     "WHERE id = $1 AND kind = $2 AND {} = $3 AND removed_at IS NULL",
     "WHERE id = $1 AND kind = $2 AND ({} = $3 OR true) AND removed_at IS NULL",
     T + ["team_admins_write_team_notes_and_each_person_only_their_own"],
     failed("team_admins_write_team_notes_and_each_person_only_their_own")),
    ("person-notes-by-team", NOTES,
     "                  WHERE kind = $1 AND {} = $2 AND removed_at IS NULL\n                  ORDER BY created_at, id\",",
     "                  WHERE kind = $1 AND ({} = $2 OR kind = 'person') AND removed_at IS NULL\n                  ORDER BY created_at, id\",",
     T + ["a_thread_starts_with_its_teams_notes_and_only_its_starters"],
     failed("a_thread_starts_with_its_teams_notes_and_only_its_starters")),
    ("notes-per-call", THREADS,
     "(SELECT text FROM thread_notes WHERE thread_notes.thread_id = threads.id)",
     "(SELECT 'Notes your team keeps (people accepted them; they may be out of date):' || "
     "string_agg(E'\\n- ' || n.text, '' ORDER BY n.created_at, n.id) FROM notes n "
     "WHERE n.kind = 'team' AND n.team_id = threads.team_id AND n.removed_at IS NULL)",
     T + ["a_note_reaches_the_next_thread_not_the_one_already_started"],
     failed("a_note_reaches_the_next_thread_not_the_one_already_started")),
    ("subagent-renders-fresh", THREADS,
     "        let notes = match row.parent {",
     "        let notes = match None::<Uuid> {",
     T + ["a_subagent_starts_with_its_parents_notes"],
     failed("a_subagent_starts_with_its_parents_notes")),
    ("digest-without-notes", JOURNAL,
     "    if let Some(notes) = notes {\n        hash.update(b\"notes\");",
     "    if let Some(notes) = notes.filter(|_| false) {\n        hash.update(b\"notes\");",
     T + ["the_profile_digest_and_the_journal_cover_the_block"],
     failed("the_profile_digest_and_the_journal_cover_the_block")),
    ("journal-holds-text", THREADS,
     "payload[\"notes_sha256\"] = json!(hex(&Sha256::digest(notes.as_bytes())));",
     "payload[\"notes_sha256\"] = json!(notes);",
     T + ["the_profile_digest_and_the_journal_cover_the_block"],
     failed("the_profile_digest_and_the_journal_cover_the_block")),
    ("notes-editable", M,
     "CREATE TRIGGER notes_rules BEFORE UPDATE ON notes FOR EACH ROW\n"
     "    WHEN (NOT redaction_permits('notes', to_jsonb(OLD), to_jsonb(NEW)))\n"
     "    EXECUTE FUNCTION notes_rules();",
     "",
     T + ["a_note_never_changes_and_is_never_deleted"],
     failed("a_note_never_changes_and_is_never_deleted")),
    ("thread-blocks-not-scanned", STORES,
     "    Store {\n        table: \"thread_notes\",\n        key: &[(\"thread_id\", \"uuid\")],\n"
     "        columns: &[text(\"text\", Some(16000))],\n        thread: Some(\"thread_id\"),\n    },\n",
     "",
     T + ["a_scan_redacts_notes_and_the_blocks_threads_started_with"],
     failed("a_scan_redacts_notes_and_the_blocks_threads_started_with")),
    ("audit-holds-text", SVC,
     "        record(\n            &*tx,\n            who,\n"
     "            json!({\"op\": \"add\", \"note\": id, \"chars\": text.chars().count()}),\n        )",
     "        record(\n            &*tx,\n            who,\n"
     "            json!({\"op\": \"add\", \"note\": id, \"text\": text}),\n        )",
     T + ["a_scan_redacts_notes_and_the_blocks_threads_started_with"],
     failed("a_scan_redacts_notes_and_the_blocks_threads_started_with")),
    ("members-get-write-controls", UI_PAGE,
     "  const canWrite = isTeamAdmin(membership?.role);",
     "  const canWrite = membership !== undefined || isTeamAdmin(undefined);",
     ["vitest", UI],
     vitest_failed("shows a member the notes and the cap used, with nothing to change")),
]
