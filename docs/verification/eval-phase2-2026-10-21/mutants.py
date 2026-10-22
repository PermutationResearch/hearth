# Each mutant: name, file, old, new, test args, text the run must show.
EVAL = "crates/hearth-control/src/eval.rs"
RUNS = "crates/hearth-control/src/threads/evals.rs"
CLI = "crates/hearth-cli/src/evals.rs"
GATE = ["--test", "eval_gate"]
DB = ["--test", "eval_runs"]
CLI_TESTS = ["-p", "hearth-cli", "--test", "evals"]


def failed(test):
    return f"test {test} ... FAILED"


SIDES = "a_case_lands_on_its_chains_side_and_held_out_cases_stay_hidden"
ARMS = "a_run_calls_each_arm_in_turn_and_reaches_the_gates_verdict"
REUSE = "a_verdict_is_reused_only_while_its_suite_model_and_graders_hold"
RESUME = "a_run_carries_on_from_what_another_control_plane_recorded"
ERRORS = "provider_errors_stop_a_run_as_incomplete_never_as_a_worse_candidate"
NEVER_STARTS = "a_run_over_its_budget_or_on_cases_its_starter_cannot_view_never_starts"
API = "the_api_runs_a_suite_end_to_end"
TURNS = "arms_take_turns_going_first"
FLOOR = "improve_must_beat_the_floor_the_baseline_and_its_replica_set"
MUST = "one_must_pass_failure_refuses_whatever_the_totals"
INCOMPLETE = "an_incomplete_run_or_one_without_held_out_cases_refuses"
ESCAPE = "a_verdict_query_escapes_its_digest_and_shows_the_counts"

MUTANTS = [
    ("split-by-case", RUNS,
     "        let split = eval::split_for(&row.salt, root);",
     "        let split = eval::split_for(&row.salt, case.thread);",
     DB + [SIDES], failed(SIDES)),
    ("held-out-listed", RUNS,
     "WHERE suite_id = $1 AND removed_at IS NULL AND split = 'dev' ORDER BY id\"",
     "WHERE suite_id = $1 AND removed_at IS NULL ORDER BY id\"",
     DB + [SIDES], failed(SIDES)),
    ("candidate-not-applied", RUNS,
     "    if arm != Arm::Candidate {",
     "    if true {",
     DB + [ARMS], failed(ARMS)),
    ("not-on-the-eval-ledger", RUNS,
     '                            purpose: "eval",',
     '                            purpose: "turn",',
     DB + [ARMS], failed(ARMS)),
    ("verdict-ignores-the-suite", RUNS,
     "AND suite_version = $2\n                    AND case_set = $3 AND",
     "AND $2::integer IS NOT NULL\n                    AND $3::text IS NOT NULL AND",
     DB + [REUSE], failed(REUSE)),
    ("verdict-ignores-the-model", RUNS,
     "AND candidate = $5 AND model = $6\n                    AND binding = $7 AND",
     "AND candidate = $5 AND $6::text IS NOT NULL\n                    AND $7::text IS NOT NULL AND",
     DB + [REUSE], failed(REUSE)),
    ("lapsed-lease-never-taken", RUNS,
     "                               WHERE state = 'queued'\n                                  OR (state = 'running'",
     "                               WHERE state = 'queued'\n                                  OR (false AND state = 'running'",
     DB + [RESUME], failed(RESUME)),
    ("recorded-results-called-again", RUNS,
     "                    let done = recorded\n                        .iter()",
     "                    let done = false && recorded\n                        .iter()",
     DB + [RESUME], failed(RESUME)),
    ("provider-error-as-failure", RUNS,
     "                            Some(&error.message),\n                        )\n                        .await?;\n"
     "                        verdict = Some((None, Some(\"provider.error\".into()), call));",
     "                            Some(&error.message),\n                        )\n                        .await?;\n"
     "                        verdict = Some((Some(false), Some(\"provider.error\".into()), call));",
     DB + [ERRORS], failed(ERRORS)),
    ("no-second-attempt", RUNS,
     "            for attempt in 0..2 {",
     "            for attempt in 0..1 {",
     DB + [ERRORS], failed(ERRORS)),
    ("budget-unchecked", RUNS,
     "        if estimate > new.budget_tokens as u64 {",
     "        if false && estimate > new.budget_tokens as u64 {",
     DB + [NEVER_STARTS], failed(NEVER_STARTS)),
    ("dev-results-unfiltered", RUNS,
     "        for case in dev {\n            if self\n                .authorized(control, who, case.thread, Action::ViewThread)",
     "        for case in dev {\n            if false && self\n                .authorized(control, who, case.thread, Action::ViewThread)",
     DB + [API], failed(API)),
    ("arms-never-rotate", EVAL,
     "    let k = (case + repeat) % 3;",
     "    let k = 0 * (case + repeat);",
     GATE + [TURNS], failed(TURNS)),
    ("no-noise-floor", EVAL,
     "    let floor = baseline.abs_diff(replica);",
     "    let floor = 0 * baseline.abs_diff(replica);",
     GATE + [FLOOR], failed(FLOOR)),
    ("must-pass-ignored", EVAL,
     "    if must_pass_failures > 0 {",
     "    if false {",
     GATE + [MUST], failed(MUST)),
    ("incomplete-judged", EVAL,
     "    if cases.iter().any(|c| c.unjudged > 0) {",
     "    if false {",
     GATE + [INCOMPLETE], failed(INCOMPLETE)),
    ("digest-unescaped", CLI,
     "                        seg(&candidate),",
     "                        candidate.clone(),",
     CLI_TESTS + [ESCAPE], failed(ESCAPE)),
]
