# Each mutant: name, file, old, new, test args, text the run must show.
U = "crates/hearth-control/src/service/usage.rs"
RPC = "crates/hearth-host/src/rpc.rs"
TILES = "web/console/src/components/MachineResources.tsx"
MU = ["--test", "machine_usage"]
HOST = ["-p", "hearth-host", "--test", "usage"]
UI = "tests/machine-usage.test.tsx"


def failed(test):
    return f"test {test} ... FAILED"


def vitest_failed(test):
    return f"× {test}"


RATE = "a_rate_needs_two_readings_of_one_process_and_a_moving_clock"
FORTY = "a_machine_keeps_its_newest_forty_readings"
BUILDS = "builds_compare_as_same_different_or_unknown"
ONCE = "two_instances_ask_a_host_once_per_interval"
STALE = "an_old_sample_shows_no_figures_and_only_viewers_see_any"
FIELDS = "the_rpc_reports_usage_and_refuses_unknown_fields"

MUTANTS = [
    ("rate-from-one-reading", U,
     "    let before = before?;\n",
     "    let before = before.unwrap_or(Reading { cpu_ns: 0, started: after.started, host_ms: 0 });\n",
     MU + [RATE], failed(RATE)),
    ("restart-read-as-rate", U,
     "    if before.started != after.started || vcpus <= 0 {",
     "    if vcpus <= 0 {",
     MU + [RATE], failed(RATE)),
    ("history-unbounded", U,
     "    out.drain(..drop);",
     "    let _ = drop;",
     MU + [FORTY], failed(FORTY)),
    ("every-instance-samples", U,
     "                    AND (h.usage_sampled_at IS NULL",
     "                    AND (true",
     MU + [ONCE], failed(ONCE)),
    ("unknown-counted-as-same", U,
     '        Some(host) if host != "unknown" && control_plane != "unknown" => {',
     "        Some(host) => {",
     MU + [BUILDS], failed(BUILDS)),
    ("stale-figures-shown", U,
     "                let fresh = |v: Option<i64>| if stale { None } else { v };",
     "                let fresh = |v: Option<i64>| v;",
     MU + [STALE], failed(STALE)),
    ("usage-ignores-unknown-fields", RPC,
     "    Usage {},\n",
     "    Usage,\n",
     HOST + [FIELDS], failed(FIELDS)),
    ("console-shows-stale-figures", TILES,
     "  const live = usage && !usage.stale ? usage : undefined;",
     "  const live = usage;",
     ["vitest", UI], vitest_failed("never shows a stale figure")),
]
