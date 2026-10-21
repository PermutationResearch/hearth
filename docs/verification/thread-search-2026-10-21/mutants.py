# Each mutant: name, file, old, new, test args, text the run must show.
M = "crates/hearth-control/migrations/0038_thread_search.sql"
S = "crates/hearth-control/src/threads/search.rs"
TOOLS = "crates/hearth-control/src/tools.rs"
TS = ["--test", "thread_search"]


def failed(test):
    return f"test {test} ... FAILED"


FINDS = "a_search_finds_what_was_asked_answered_and_run_with_excerpts"
GRANTS = "a_search_finds_only_threads_on_machines_its_starter_may_view"
TEAMS = "a_team_admin_finds_every_machine_but_never_another_team"
CUT = "text_past_the_first_100000_characters_is_not_searchable"
REFUSED = "a_search_without_a_query_or_with_a_bad_limit_is_refused"
SAFE = "only_the_reviewed_reading_tools_run_again_after_a_restart"

MUTANTS = [
    ("view-ignores-grants", S,
     "            authz::authorize(&subject, Action::ViewThread) == Decision::Allow",
     "            authz::authorize(&subject, Action::ViewThread) == Decision::Allow || true",
     TS + [GRANTS], failed(GRANTS)),
    ("any-team", S,
     "              WHERE m.team_id = $1\",",
     "              WHERE m.team_id = $1 OR true\",",
     TS + [TEAMS], failed(TEAMS)),
    ("machines-not-filtered", S,
     "     WHERE t.machine_id = ANY($2)",
     "     WHERE (t.machine_id = ANY($2) OR true)",
     TS + [GRANTS], failed(GRANTS)),
    ("thread-filter-ignored", S,
     "       AND ($3::uuid IS NULL OR e.thread_id = $3)",
     "       AND ($3::uuid IS NULL OR true)",
     TS + [FINDS], failed(FINDS)),
    ("search-finds-itself", M,
     "             WHERE c ->> 'name' IS DISTINCT FROM 'thread_search'))",
     "))",
     TS + [FINDS], failed(FINDS)),
    ("results-searched", M,
     "        WHEN 'tool.result' THEN CASE WHEN p_payload ->> 'tool' = 'thread_search' THEN NULL",
     "        WHEN 'tool.result' THEN CASE WHEN false THEN NULL",
     TS + [FINDS], failed(FINDS)),
    ("outputs-not-indexed", M,
     "                                     ELSE p_payload ->> 'output' END",
     "                                     ELSE NULL END",
     TS + [FINDS], failed(FINDS)),
    ("no-cut", M,
     "    END, 100000);",
     "    END, 100000000);",
     TS + [CUT], failed(CUT)),
    ("query-unbounded", S,
     "    if query.chars().count() > MAX_QUERY_CHARS {",
     "    if false {",
     TS + [REFUSED], failed(REFUSED)),
    ("limit-unchecked", S,
     "        Some(n) => match n.as_i64().filter(|n| (1..=MAX_HITS).contains(n)) {",
     "        Some(n) => match n.as_i64() {",
     TS + [REFUSED], failed(REFUSED)),
    ("search-not-safe", TOOLS,
     "                \"required\": [\"query\"],\n"
     "                \"additionalProperties\": false\n"
     "            }),\n"
     "            class: Class::Inside,\n"
     "            changes: false,\n"
     "            machine: false,\n"
     "            replay: Replay::Safe,",
     "                \"required\": [\"query\"],\n"
     "                \"additionalProperties\": false\n"
     "            }),\n"
     "            class: Class::Inside,\n"
     "            changes: false,\n"
     "            machine: false,\n"
     "            replay: Replay::Never,",
     ["--test", "tool_replay", SAFE], failed(SAFE)),
]
