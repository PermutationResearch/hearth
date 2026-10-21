# Each mutant: name, file, old, new, cargo test args, text the run must show.
T = "crates/hearth-control/src/tools.rs"
C = "crates/hearth-control/src/threads/calls.rs"
TT = ["--test", "thread_tools"]
TR = ["--test", "tool_replay"]
P0 = ["--test", "p0_ssh_limits"]


def failed(test):
    return f"test {test} ... FAILED"


MUTANTS = [
    ("never-run-again", T,
     "            Interrupted::RunAgain(replayed + 1)",
     "            Interrupted::Uncertain",
     TT + ["a_read_cut_short_by_a_restart_runs_again_and_the_turn_goes_on"],
     failed("a_read_cut_short_by_a_restart_runs_again_and_the_turn_goes_on")),
    ("run-anything-again", T,
     "    match (Replay::recorded(recorded), now) {",
     "    match (Replay::Safe, Some(Replay::Safe)) {",
     TT + ["a_call_cut_short_by_a_restart_is_uncertain_and_never_run_again"],
     failed("a_call_cut_short_by_a_restart_is_uncertain_and_never_run_again")),
    ("no-replay-limit", T,
     "        (Replay::Safe, Some(Replay::Safe)) if replayed < MAX_REPLAYS => {",
     "        (Replay::Safe, Some(Replay::Safe)) if true => {",
     TT + ["a_read_cut_short_every_time_is_given_up_without_reconciliation"],
     failed("a_read_cut_short_every_time_is_given_up_without_reconciliation")),
    ("replays-not-counted", C,
     "WHERE thread_id = $1 AND kind = 'tool.replayed' AND payload->>'call_id' = $2)",
     "WHERE thread_id = $1 AND kind = 'tool.replayed-not' AND payload->>'call_id' = $2)",
     TT + ["a_read_cut_short_every_time_is_given_up_without_reconciliation"],
     failed("a_read_cut_short_every_time_is_given_up_without_reconciliation")),
    ("class-not-recorded", C,
     "                    \"replay\": spec.replay_on_restart().as_str(),\n",
     "",
     TT + ["a_read_cut_short_by_a_restart_runs_again_and_the_turn_goes_on"],
     failed("a_read_cut_short_by_a_restart_runs_again_and_the_turn_goes_on")),
    ("unrecorded-counts-as-safe", T,
     "            Some(\"safe\") => Replay::Safe,",
     "            Some(\"safe\") | None => Replay::Safe,",
     TR + ["a_call_started_before_classes_were_recorded_never_runs_again"],
     failed("a_call_started_before_classes_were_recorded_never_runs_again")),
    ("declared-class-wins", T,
     "        if self.changes || self.class == Class::Outside {",
     "        if false {",
     TR + ["a_tool_that_changes_something_never_runs_again_whatever_it_declares"],
     failed("a_tool_that_changes_something_never_runs_again_whatever_it_declares")),
    ("bash-declared-safe", T,
     "            machine: true,\n            replay: Replay::Never,\n        },\n        Spec {\n            name: \"read_file\",",
     "            machine: true,\n            replay: Replay::Safe,\n        },\n        Spec {\n            name: \"read_file\",",
     TR + ["no_built_in_tool_declares_safe_while_it_changes_something"],
     failed("no_built_in_tool_declares_safe_while_it_changes_something")),
    ("lsp-find-not-safe", T,
     "            // call again runs them again, as any later lsp_find would.\n            replay: Replay::Safe,",
     "            // call again runs them again, as any later lsp_find would.\n            replay: Replay::Never,",
     TR + ["only_the_reviewed_reading_tools_run_again_after_a_restart"],
     failed("only_the_reviewed_reading_tools_run_again_after_a_restart")),
    ("pipes-read", T,
     "if [ -e {p} ] && [ ! -f {p} ]; then",
     "if false; then",
     P0 + ["read_file_refuses_a_pipe_instead_of_taking_its_data"],
     failed("read_file_refuses_a_pipe_instead_of_taking_its_data")),
]
