# Each mutant: name, file, old, new, test args, text the run must show.
EVALS = "crates/hearth-control/src/threads/evals.rs"
NOTES = "crates/hearth-control/src/notes.rs"
HTTP = "crates/hearth-control/src/http.rs"
CLI = "crates/hearth-cli/src/evals.rs"
GUARD = "scripts/eval_verdict_guard.py"
HOOK = ".githooks/pre-push"
PAGE = "web/console/src/pages/Notes.tsx"
RECORD = ["--test", "eval_configuration"]
GATE = ["--test", "notes_gate"]
CLI_TESTS = ["-p", "hearth-cli", "--test", "evals"]
GUARD_TESTS = ["python", "scripts/test_eval_verdict_guard.py"]
UI = ["vitest", "tests/notes.test.tsx"]


def failed(test):
    return f"test {test} ... FAILED"


def unittest_failed(test):
    return f"FAIL: {test}"


def vitest_failed(test):
    return f"× {test}"


RECORDED = "the_record_is_the_codes_configuration"
NEEDS_RUN = "a_team_with_a_suite_needs_a_passing_hold_run_for_that_very_text"
PROPOSAL = "accepting_an_agents_proposal_passes_the_same_gate"
PERSON = "person_notes_need_no_verdict"
SAVED = "a_verdict_is_saved_as_the_record_a_prompt_change_commits"

MUTANTS = [
    ("digest-without-tools", EVALS,
     "        &tools::definitions(&tools::builtin()),",
     "        &[],",
     RECORD + [RECORDED], failed(RECORDED)),
    ("gate-skipped", EVALS,
     "        if suites.is_empty() {",
     "        if true {",
     GATE + [NEEDS_RUN], failed(NEEDS_RUN)),
    ("any-mode-holds", EVALS,
     "WHERE suite_id = $1 AND state = 'passed' AND mode = 'hold'",
     "WHERE suite_id = $1 AND state = 'passed'",
     GATE + [NEEDS_RUN], failed(NEEDS_RUN)),
    ("stale-verdict-holds", EVALS,
     "AND suite_version = $2 AND case_set = $3 AND baseline = $4",
     "AND $2::integer IS NOT NULL AND $3::text IS NOT NULL AND baseline = $4",
     GATE + [NEEDS_RUN], failed(NEEDS_RUN)),
    ("note-not-sent", EVALS,
     "        Some(note) => Some(crate::notes::with_team_entry(thread.notes.as_deref(), note)),",
     "        Some(_) => thread.notes.clone(),",
     GATE + [NEEDS_RUN], failed(NEEDS_RUN)),
    ("proposal-ungated", HTTP,
     "            app.threads\n                .team_proposal_check(&app.control, &who, &team, id, edited.as_deref())\n                .await?",
     "            {\n                let _ = edited;\n                None\n            }",
     GATE + [PROPOSAL], failed(PROPOSAL)),
    ("person-notes-judged", NOTES,
     "        (Kind::Person, _) => (None, None),",
     "        (Kind::Person, _) => (Some(\"unevaluated\"), None),",
     GATE + [PERSON], failed(PERSON)),
    ("verdict-not-saved", CLI,
     '                std::fs::write(&path, text + "\\n")',
     '                std::fs::write(&path, String::from("{}") + &text[..0])',
     CLI_TESTS + [SAVED], failed(SAVED)),
    ("guard-ignores-baseline", GUARD,
     '    if record.get("baseline") != old:',
     "    if False:",
     GUARD_TESTS, unittest_failed("test_a_verdict_for_another_change_does_not_count")),
    ("guard-ignores-mode", GUARD,
     '    if record.get("mode") != "improve":',
     "    if False:",
     GUARD_TESTS, unittest_failed("test_only_a_passing_improve_run_counts")),
    ("guard-without-record", GUARD,
     "    if text is None:",
     "    if text is None and False:",
     GUARD_TESTS, unittest_failed("test_a_changed_record_needs_its_verdict")),
    ("exemption-unsigned", GUARD,
     "        if not isinstance(by, str) or not by.strip():",
     "        if False:",
     GUARD_TESTS, unittest_failed("test_an_exemption_names_why_and_who")),
    ("unevaluated-unmarked", PAGE,
     '{n.evaluated === "unevaluated" && (',
     '{n.evaluated === "nothing" && (',
     UI, vitest_failed("marks how each team note passed the eval gate")),
    # The push-time re-check, added after phase 3 (README, "The push-time
    # re-check"). Run on the Mac in a scratch copy: Python only.
    ("push-reads-the-tip", GUARD,
     '            return git_show("{}:{}/{}.json".format(commit, RECORDS, hex_digest))',
     '            return git_show("HEAD:{}/{}.json".format(RECORDS, hex_digest))',
     GUARD_TESTS, unittest_failed("test_a_change_is_judged_by_its_own_commit")),
    ("push-old-from-the-start", GUARD,
     '        found = check(git_show(commit + "^:" + RECORD),',
     '        found = check(git_show(commits[0] + "^:" + RECORD),',
     GUARD_TESTS, unittest_failed("test_each_step_needs_the_verdict_for_that_step")),
    ("push-range-from-the-root", GUARD,
     '                ranges = [["{}..{}".format(*args.range)]]',
     '                ranges = [[args.range[1]]]',
     GUARD_TESTS, unittest_failed("test_a_range_leaves_out_what_came_before_it")),
    ("push-new-ref-unchecked", GUARD,
     '            ranges.append([local, "--not", "--remotes=" + remote])',
     '            pass',
     GUARD_TESTS, unittest_failed("test_a_push_checks_what_the_remote_lacks")),
    ("push-hook-passes", HOOK,
     'exec python3 scripts/eval_verdict_guard.py --pre-push "$1"',
     'exit 0',
     GUARD_TESTS, unittest_failed("test_git_refuses_a_push_the_guard_refuses")),
]
