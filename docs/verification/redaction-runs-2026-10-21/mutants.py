# Each mutant: name, file, old, new, test args, text the run must show.
SCAN = "crates/hearth-control/src/redaction/scan.rs"
RUNS = "crates/hearth-control/src/redaction/runs.rs"
PROFILES = "crates/hearth-control/src/redaction/profiles.rs"
M = "crates/hearth-control/migrations/0039_redaction_runs.sql"
RR = ["--test", "redaction_runs"]
API = ["--test", "redaction_api"]
UI = "tests/redaction.test.tsx"


def failed(test):
    return f"test {test} ... FAILED"


def vitest_failed(test):
    return f"× {test}"


MUTANTS = [
    ("fence-ignores-generation", SCAN,
     "WHERE r.id = ${first} AND r.generation = ${} AND r.state = ANY(${})",
     "WHERE r.id = ${first} AND r.generation >= ${} AND r.state = ANY(${})",
     RR + ["a_pause_stops_a_batch_already_claimed_and_a_resume_finishes_it"],
     failed("a_pause_stops_a_batch_already_claimed_and_a_resume_finishes_it")),
    ("fence-ignores-retired", SCAN,
     "                AND p.status = 'published'\n                FOR SHARE OF r, p",
     "                FOR SHARE OF r, p",
     RR + ["a_retired_profile_stops_its_run"],
     failed("a_retired_profile_stops_its_run")),
    ("no-catch-up", RUNS,
     "            } else if pass == 1 {",
     "            } else if pass == 0 {",
     RR + ["a_run_redacts_everything_then_what_was_written_during_it"],
     failed("a_run_redacts_everything_then_what_was_written_during_it")),
    ("expired-leases-kept", RUNS,
     "AND (s.lease_expires_at < clock_timestamp()",
     "AND (false",
     RR + ["a_crash_after_a_claim_is_recovered_by_another_worker"],
     failed("a_crash_after_a_claim_is_recovered_by_another_worker")),
    ("busy-not-deferred", RUNS,
     "        for thread in &report.busy {",
     "        for thread in report.busy.iter().take(0) {",
     RR + ["a_busy_thread_is_deferred_and_swept_once_idle"],
     failed("a_busy_thread_is_deferred_and_swept_once_idle")),
    ("sweep-marks-busy", RUNS,
     "            if done.fenced || !done.busy.is_empty() {",
     "            if done.fenced {",
     RR + ["a_busy_thread_is_deferred_and_swept_once_idle"],
     failed("a_busy_thread_is_deferred_and_swept_once_idle")),
    ("cancel-never-settled", RUNS,
     "                  WHERE r.state = 'cancelling'",
     "                  WHERE false",
     RR + ["a_cancelled_run_stops_and_is_settled"],
     failed("a_cancelled_run_stops_and_is_settled")),
    ("any-user-moves-runs", RUNS,
     "    profiles::may_manage(who)?;\n    let moved = client",
     "    let moved = client",
     RR + ["runs_move_only_as_the_plan_says_and_only_for_an_admin", "--", "--nocapture"],
     "thread 'runs_move_only_as_the_plan_says_and_only_for_an_admin'"),
    ("runs-move-anywhere", M,
     "    IF NEW.state IS DISTINCT FROM OLD.state AND NOT (\n        (OLD.state = 'queued' AND NEW.state IN ('running', 'cancelling', 'failed'))",
     "    IF false AND NOT (\n        (OLD.state = 'queued' AND NEW.state IN ('running', 'cancelling', 'failed'))",
     RR + ["runs_move_only_as_the_plan_says_and_only_for_an_admin"],
     failed("runs_move_only_as_the_plan_says_and_only_for_an_admin")),
    ("publish-queues-nothing", PROFILES,
     "    super::runs::enqueue(client, who, id).await?;",
     "    let _ = (&client, &who, id);",
     API + ["an_admin_runs_a_profile_from_draft_to_a_cancelled_run"],
     failed("an_admin_runs_a_profile_from_draft_to_a_cancelled_run")),
    ("nav-shows-redaction-to-all", "web/console/src/routes.tsx",
     'show: (c) => !!c.instanceAdmin },',
     'show: () => true },',
     ["vitest", UI],
     vitest_failed("lists Redaction for an instance admin only")),
    ("publish-without-asking", "web/console/src/pages/Redaction.tsx",
     'onClick={() => setAsking({ p, action: "publish" })}',
     'onClick={() => profile.mutate({ id: p.id, action: "publish" })}',
     ["vitest", UI],
     vitest_failed("publishes a draft only once asked twice")),
    ("cancel-offered-always", "web/console/src/components/RedactionParts.tsx",
     'const canCancel = run.state === "queued" || run.state === "running" || run.state === "paused";',
     'const canCancel = run.state !== "cancelling";',
     ["vitest", UI],
     vitest_failed("shows no move for a finished run")),
    ("unsupported-rules-offered", "web/console/src/pages/Redaction.tsx",
     "rules.filter((r) => r.unsupported === null)",
     "rules.filter(() => true)",
     ["vitest", UI],
     vitest_failed("creates the default profile, or one of chosen rules")),
]
