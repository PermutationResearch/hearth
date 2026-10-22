# Each mutant: name, file, old, new, test args, text the run must show.
EVALS = "crates/hearth-control/src/threads/evals.rs"
LEASE = "a_call_runs_under_a_lease_that_outlasts_its_timeout"
TAKEN = "no_call_follows_a_load_once_another_control_plane_holds_the_run"
REASON = "a_reason_longer_than_a_result_keeps_is_cut_to_fit"


def failed(test):
    return f"test {test} ... FAILED"


MUTANTS = [
    ("lease-only-between-results", EVALS,
     "        let cover = model.config.timeout_secs as f64 + LEASE_SECS;",
     "        let cover = LEASE_SECS;",
     ["--test", "eval_runs", LEASE], failed(LEASE)),
    ("lease-not-renewed-before-a-call", EVALS,
     "            if !self.hold_eval_run(run.id, owner, cover).await? {\n"
     "                return Ok(None);\n"
     "            }\n",
     "            let _ = cover;\n",
     ["--test", "eval_runs", LEASE], failed(LEASE)),
    ("call-after-the-run-was-taken", EVALS,
     "            if !self.hold_eval_run(run.id, owner, cover).await? {\n"
     "                return Ok(None);\n"
     "            }\n",
     "            let _ = self.hold_eval_run(run.id, owner, cover).await?;\n",
     ["--test", "skills", TAKEN], failed(TAKEN)),
    ("reason-not-cut", EVALS,
     "    if reason.chars().count() <= REASON_CHARS {",
     "    if reason.chars().count() <= usize::MAX {",
     ["--test", "eval_runs", REASON], failed(REASON)),
]
