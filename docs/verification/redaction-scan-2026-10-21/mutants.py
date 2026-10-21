# Each mutant: name, file, old, new, test args, text the run must show.
M = "crates/hearth-control/migrations/0037_redaction_stores.sql"
T = "crates/hearth-control/src/threads/redaction.rs"
C = "crates/hearth-control/src/threads/memory_check.rs"
S = "crates/hearth-control/src/threads/successors.rs"
ST = "crates/hearth-control/src/redaction/stores.rs"
DB = "crates/hearth-control/src/db.rs"
RS = ["--test", "redaction_scan"]
ROLE = ["--test", "runtime_role"]


def failed(test):
    return f"test {test} ... FAILED"


MUTANTS = [
    ("permits-ignores-owner", M,
     "       AND current_user = (SELECT pg_get_userbyid(relowner) FROM pg_class\n"
     "                            WHERE oid = 'redaction_stores'::regclass)\n",
     "",
     ROLE + ["a_redaction_marker_the_serving_role_sets_opens_no_guard"],
     failed("a_redaction_marker_the_serving_role_sets_opens_no_guard")),
    ("permits-any-column", M,
     "                      AND p_old - s.text_columns = p_new - s.text_columns)",
     "                      AND true)",
     RS + ["the_marker_lets_only_a_stores_text_columns_change"],
     failed("the_marker_lets_only_a_stores_text_columns_change")),
    ("no-type-check", M,
     "    IF EXISTS (SELECT 1 FROM unnest(s.text_columns) c\n"
     "                WHERE jsonb_typeof(p_content -> c) IS DISTINCT FROM jsonb_typeof(current_content -> c)) THEN",
     "    IF false THEN",
     RS + ["redact_stored_changes_only_what_it_is_given_for_a_published_profile"],
     failed("redact_stored_changes_only_what_it_is_given_for_a_published_profile")),
    ("no-published-check", M,
     "    IF (SELECT status FROM redaction_profiles WHERE id = p_profile) IS DISTINCT FROM 'published' THEN",
     "    IF false THEN",
     RS + ["redact_stored_changes_only_what_it_is_given_for_a_published_profile"],
     failed("redact_stored_changes_only_what_it_is_given_for_a_published_profile")),
    ("no-stale-check", M,
     "    IF from_sha IS DISTINCT FROM p_expected THEN",
     "    IF false THEN",
     RS + ["redact_stored_changes_only_what_it_is_given_for_a_published_profile"],
     failed("redact_stored_changes_only_what_it_is_given_for_a_published_profile")),
    ("memory-not-remade", T,
     "        let target = if made {",
     "        let target = if false {",
     RS + ["a_secret_cut_off_at_the_memory_cap_leaves_no_piece_behind"],
     failed("a_secret_cut_off_at_the_memory_cap_leaves_no_piece_behind")),
    ("no-memory-only", T,
     "        let (text, found) = matcher.redact(&target);",
     "        let (text, found) = (target.clone(), scan::Counts::new());",
     RS + ["a_secret_only_memory_shows_is_redacted_there_and_memory_still_matches"],
     failed("a_secret_only_memory_shows_is_redacted_there_and_memory_still_matches")),
    ("summary-digest-kept", T,
     "            (Some((_, new)), true) => Some(memory::node_digest(\n"
     "                part,\n"
     "                [new[0].as_str(), new[1].as_str()],\n"
     "                &redacted,\n"
     "            )),",
     "            (Some((_, _new)), true) => digest.clone(),",
     RS + ["summaries_are_redacted_and_only_digests_that_held_are_made_again"],
     failed("summaries_are_redacted_and_only_digests_that_held_are_made_again")),
    ("chain-without-predecessor", T,
     "SELECT id FROM up ORDER BY depth DESC LIMIT 1",
     "SELECT id FROM up ORDER BY depth ASC LIMIT 1",
     RS + ["a_thread_and_its_successor_are_redacted_together"],
     failed("a_thread_and_its_successor_are_redacted_together")),
    ("busy-ignored", T,
     "AND state IN ('running', 'waiting_approval')",
     "AND false",
     RS + ["a_turn_waiting_for_an_approval_is_left_for_later"],
     failed("a_turn_waiting_for_an_approval_is_left_for_later")),
    ("check-ignores-redactions", C,
     "            if !matches(row, want, &redactions) {",
     "            if !same(row, want) {",
     RS + ["a_secret_only_memory_shows_is_redacted_there_and_memory_still_matches"],
     failed("a_secret_only_memory_shows_is_redacted_there_and_memory_still_matches")),
    ("successor-no-inheritance", C,
     "                Some(copied) => profiles.retain(|seq, _| *seq < copied),",
     "                Some(_) => profiles.clear(),",
     RS + ["a_successor_takes_over_redacted_memory_and_still_matches_its_journal"],
     failed("a_successor_takes_over_redacted_memory_and_still_matches_its_journal")),
    ("handover-ignores-redactions", S,
     "            .any(|(row, want)| !matches(row, want, &redactions))",
     "            .any(|(row, want)| !(row.kind == want.kind.tag()\n"
     "                && row.text == want.text.as_deref().unwrap_or_default()))",
     RS + ["a_successor_takes_over_redacted_memory_and_still_matches_its_journal"],
     failed("a_successor_takes_over_redacted_memory_and_still_matches_its_journal")),
    ("fingerprint-kept", ST,
     '    if store.table == "papercuts" && out["summary"] != content["summary"] {',
     "    if false {",
     RS + ["a_threads_secrets_become_exact_markers_wherever_they_were_copied"],
     failed("a_threads_secrets_become_exact_markers_wherever_they_were_copied")),
    ("no-cut", ST,
     "                && redacted.chars().count() > max",
     "                && redacted.chars().count() > max + 1_000_000",
     RS + ["redacted_text_is_cut_to_its_columns_limit"],
     failed("redacted_text_is_cut_to_its_columns_limit")),
    ("receipts-ignored", ST,
     "                coalesce(r.sha256 = sha256(convert_to(k.content::text, 'UTF8')), false)",
     "                false",
     RS + ["a_second_pass_reads_and_writes_nothing"],
     failed("a_second_pass_reads_and_writes_nothing")),
    ("serving-writes-records", DB,
     '"REVOKE INSERT ON redaction_stores, redaction_records FROM {role};',
     '"SELECT 1;',
     ROLE + ["the_runtime_role_works_but_cannot_rewrite_history"],
     failed("the_runtime_role_works_but_cannot_rewrite_history")),
]
