# Each mutant: name, file, old, new, cargo test args, text the run must show.
H = "crates/hearth-control/src/tools/dap_helper.py"
MUTANTS = [
    ("no-group-kill", H,
     "os.killpg(os.getpgrp(), signal.SIGKILL)",
     "pass",
     ["--test", "debug_tool", "nothing_an_adapter_starts_outlives_the_call"],
     "a debug session outlived its call"),
    ("no-locals", H,
     "    if frames:\n        for scope in",
     "    if False:\n        for scope in",
     ["--test", "debug_tool", "a_session_stops_at_a_breakpoint_reports_locals_and_ends"],
     "test a_session_stops_at_a_breakpoint_reports_locals_and_ends ... FAILED"),
    ("attach-terminates", H,
     '{"terminateDebuggee": not ATTACHED}',
     '{"terminateDebuggee": True}',
     ["--test", "debug_tool", "an_attach_detaches_and_leaves_the_process_running"],
     "an attach must leave the process running"),
    ("no-time-limit", H,
     'DEADLINE = time.monotonic() + float(REQ.get("timeout", 60))',
     "DEADLINE = time.monotonic() + 3600.0",
     ["--test", "debug_tool", "a_hung_program_is_stopped_at_the_time_limit_and_nothing_is_left"],
     "test a_hung_program_is_stopped_at_the_time_limit_and_nothing_is_left ... FAILED"),
]
