# Each mutant: name, file, old, new, test args, text the run must show.
M = "crates/hearth-control/migrations/0034_redactable_journal.sql"
I = "crates/hearth-control/src/integrity.rs"
DB = "crates/hearth-control/src/db.rs"
JR = ["--test", "journal_redaction"]
RR = ["--test", "runtime_role"]


def failed(test):
    return f"test {test} ... FAILED"


MUTANTS = [
    ("link-over-payload", M,
     "        encode(e.payload_sha256, 'hex')), 'UTF8')",
     "        e.payload::text), 'UTF8')",
     JR + ["a_recorded_redaction_replaces_the_text_and_the_chains_still_verify"],
     failed("a_recorded_redaction_replaces_the_text_and_the_chains_still_verify")),
    ("guard-allows-any-column", M,
     "           AND to_jsonb(NEW) - 'payload' = to_jsonb(OLD) - 'payload' THEN",
     "           THEN",
     JR + ["the_guard_lets_a_redaction_change_the_payload_and_nothing_else"],
     failed("the_guard_lets_a_redaction_change_the_payload_and_nothing_else")),
    ("no-stale-check", M,
     "    IF from_sha IS DISTINCT FROM p_expected THEN",
     "    IF false THEN",
     JR + ["a_redaction_of_a_payload_that_changed_since_its_scan_is_refused"],
     failed("a_redaction_of_a_payload_that_changed_since_its_scan_is_refused")),
    ("no-busy-check", M,
     "    IF thread_state = 'running' THEN",
     "    IF false THEN",
     JR + ["a_running_thread_is_not_redacted"],
     failed("a_running_thread_is_not_redacted")),
    ("no-shape-check", M,
     "    IF jsonb_typeof(p_payload) IS DISTINCT FROM jsonb_typeof(current_payload) THEN",
     "    IF false THEN",
     JR + ["a_redaction_keeps_the_payloads_shape"],
     failed("a_redaction_keeps_the_payloads_shape")),
    ("no-redaction-audit-row", M,
     "    INSERT INTO audit_events (actor_kind, action, team_id, machine_id, outcome, detail)\n    VALUES ('system', 'redaction.applied',",
     "    INSERT INTO audit_events (actor_kind, action, team_id, machine_id, outcome, detail)\n    VALUES ('system', 'redaction.unrecorded',",
     JR + ["a_recorded_redaction_replaces_the_text_and_the_chains_still_verify"],
     failed("a_recorded_redaction_replaces_the_text_and_the_chains_still_verify")),
    ("verifier-ignores-payload", I,
     "            if Some(payload) != stored(row, 14).or(stored(row, 12)) {",
     "            if false {",
     JR + ["a_redacted_payload_changed_again_by_the_owner_is_found"],
     failed("a_redacted_payload_changed_again_by_the_owner_is_found")),
    ("verifier-ignores-audit", I,
     "            if !row.get::<_, bool>(6) {",
     "            if false {",
     JR + ["a_redaction_record_without_its_audit_row_is_found"],
     failed("a_redaction_record_without_its_audit_row_is_found")),
    ("old-checkpoints-against-new-hashes", I,
     "                    Some((rechain, _)) if *checkpoint < rechain => v1_hash,",
     "                    Some((rechain, _)) if *checkpoint < rechain => Some(hash),",
     JR + ["an_upgraded_journal_is_rechained_over_digests_and_old_checkpoints_still_verify"],
     failed("an_upgraded_journal_is_rechained_over_digests_and_old_checkpoints_still_verify")),
    ("old-heads-unchecked", I,
     "        if *recorded != computed {",
     "        if false {",
     JR + ["an_upgraded_journal_is_rechained_over_digests_and_old_checkpoints_still_verify"],
     failed("an_upgraded_journal_is_rechained_over_digests_and_old_checkpoints_still_verify")),
    ("runtime-may-write-records", DB,
     '                "REVOKE INSERT ON thread_event_redactions FROM {role};\n',
     '                "\n',
     RR + ["the_runtime_role_works_but_cannot_rewrite_history"],
     failed("the_runtime_role_works_but_cannot_rewrite_history")),
]
