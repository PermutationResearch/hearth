# Each mutant: name, file, old, new, test args, text the run must show.
CALLS = "crates/hearth-control/src/threads/calls.rs"
SSH = "crates/hearth-control/src/sshexec.rs"
PINNED = "a_read_that_runs_unasked_finds_only_the_systems_programs"
ARGS = ["--test", "thread_tools", PINNED]
FAILED = f"test {PINNED} ... FAILED"
DECISION = '            let pinned = state != "approved" && tools::reads_unasked(spec, &mode, arguments);'

MUTANTS = [
    ("reads-run-unpinned", CALLS, DECISION,
     "            let pinned = false;", ARGS, FAILED),
    ("approved-runs-pinned", CALLS, DECISION,
     '            let pinned = spec.name == "bash";', ARGS, FAILED),
    ("environment-kept", SSH,
     '"/usr/bin/env -i PATH={PINNED_PATH} ',
     '"/usr/bin/env PATH={PINNED_PATH} ', ARGS, FAILED),
    ("session-path-kept", SSH,
     '"/usr/bin/env -i PATH={PINNED_PATH} ',
     '"/usr/bin/env -i PATH=\\"$PATH\\" ', ARGS, FAILED),
]
