# Each mutant: name, file, old, new, test args, text the run must show.
M = "crates/hearth-control/migrations/0042_loops.sql"
LOOPS = "crates/hearth-control/src/threads/loops.rs"
STORES = "crates/hearth-control/src/redaction/stores.rs"
T = ["--test", "loops"]


def failed(test):
    return f"test {test} ... FAILED"


MUTANTS = [
    ("iterations-as-successors", LOOPS,
     "            preamble: Some(preamble(l)),\n            ..Origin::default()\n",
     "            preamble: Some(preamble(l)),\n"
     "            predecessor: self.inner.pool.get().await?\n"
     "                .query_opt(\"SELECT id FROM threads WHERE loop_id = $1 AND loop_iteration = $2\",\n"
     "                           &[&l.id, &(number - 1)]).await?.map(|r| r.get(0)),\n"
     "            ..Origin::default()\n",
     T + ["every_iteration_starts_fresh_with_the_prompt_and_the_last_check"],
     failed("every_iteration_starts_fresh_with_the_prompt_and_the_last_check")),
    ("model-ends-the-loop", LOOPS,
     "let ending = if last.as_ref().is_some_and(|r| r.exit_status == Some(0)) {",
     "let ending = if last.is_some() {",
     T + ["saying_done_ends_nothing_and_the_check_ends_the_loop"],
     failed("saying_done_ends_nothing_and_the_check_ends_the_loop")),
    ("no-cap", LOOPS,
     "        } else if done >= l.max_iterations {",
     "        } else if done >= l.max_iterations + 100 {",
     T + ["the_cap_ends_a_loop_as_exhausted"],
     failed("the_cap_ends_a_loop_as_exhausted")),
    ("no-budget", LOOPS,
     "        } else if used >= l.token_budget {",
     "        } else if used >= l.token_budget * 1000 {",
     T + ["the_token_budget_ends_a_loop_as_exhausted"],
     failed("the_token_budget_ends_a_loop_as_exhausted")),
    ("never-stalls", LOOPS,
     "    Ok(digests.len() as i64 == i64::from(l.no_progress_after) + 1",
     "    Ok(false && digests.len() as i64 == i64::from(l.no_progress_after) + 1",
     T + ["iterations_that_change_nothing_stall_the_loop"],
     failed("iterations_that_change_nothing_stall_the_loop")),
    ("check-without-lease", LOOPS,
     "AND (checking_until IS NULL OR checking_until < clock_timestamp())",
     "AND (true OR checking_until < clock_timestamp())",
     T + ["two_runners_never_start_an_iteration_twice"],
     failed("two_runners_never_start_an_iteration_twice")),
    ("no-unique-iteration", M,
     "CREATE UNIQUE INDEX threads_loop_iteration ON threads (loop_id, loop_iteration)",
     "CREATE INDEX threads_loop_iteration ON threads (loop_id, loop_iteration)",
     T + ["two_runners_never_start_an_iteration_twice"],
     failed("two_runners_never_start_an_iteration_twice")),
    ("unreachable-check-fails", LOOPS,
     "                    \"stopped\"\n                } else {\n                    \"paused\"\n",
     "                    \"stopped\"\n                } else {\n                    \"failed\"\n",
     T + ["a_check_that_cannot_run_pauses_the_loop_and_resuming_goes_on"],
     failed("a_check_that_cannot_run_pauses_the_loop_and_resuming_goes_on")),
    ("anyone-resumes", LOOPS,
     "        if who.user_id() != Some(started_by) {",
     "        if who.user_id().is_none() && Some(started_by).is_none() {",
     T + ["a_check_that_cannot_run_pauses_the_loop_and_resuming_goes_on"],
     failed("a_check_that_cannot_run_pauses_the_loop_and_resuming_goes_on")),
    ("viewer-stops-loops", LOOPS,
     "        self.loop_on(control, who, team, machine, id, Action::CancelThread)\n"
     "            .await?;\n        self.move_loop(\n",
     "        self.loop_on(control, who, team, machine, id, Action::ViewThread)\n"
     "            .await?;\n        self.move_loop(\n",
     T + ["a_person_pauses_and_stops_a_loop"],
     failed("a_person_pauses_and_stops_a_loop")),
    ("stop-leaves-iteration", LOOPS,
     "            self.cancel(control, who, thread).await?;",
     "            let _ = thread;",
     T + ["a_person_pauses_and_stops_a_loop"],
     failed("a_person_pauses_and_stops_a_loop")),
    ("loop-changeable", M,
     "CREATE TRIGGER loops_rules BEFORE UPDATE ON loops FOR EACH ROW\n"
     "    WHEN (NOT redaction_permits('loops', to_jsonb(OLD), to_jsonb(NEW)))\n"
     "    EXECUTE FUNCTION loops_rules();",
     "",
     T + ["a_loop_keeps_its_prompt_and_checks"],
     failed("a_loop_keeps_its_prompt_and_checks")),
    ("no-carried-check", LOOPS,
     "    if l.carry_exit_output\n        && let Some(last) = last",
     "    if !l.carry_exit_output\n        && let Some(last) = last",
     T + ["every_iteration_starts_fresh_with_the_prompt_and_the_last_check"],
     failed("every_iteration_starts_fresh_with_the_prompt_and_the_last_check")),
    ("iterations-not-scanned", STORES,
     "    Store {\n        table: \"loop_iterations\",\n"
     "        key: &[(\"loop_id\", \"uuid\"), (\"number\", \"integer\")],\n"
     "        columns: &[text(\"output\", Some(2000))],\n        thread: Some(\"thread_id\"),\n    },\n",
     "",
     ["--test", "redaction_scan", "the_scanner_knows_the_stores_the_database_lets_it_redact"],
     failed("the_scanner_knows_the_stores_the_database_lets_it_redact")),
    ("recheck-recorded", LOOPS,
     "            Some((thread, number, state)) if number > recorded => {",
     "            Some((thread, number, state)) if number >= recorded => {",
     T + ["a_runner_that_stopped_after_recording_starts_the_next_iteration_once"],
     failed("a_runner_that_stopped_after_recording_starts_the_next_iteration_once")),
]
