# Each mutant: name, file, old, new, test args, text the run must show.
MOD = "crates/hearth-control/src/threads/mod.rs"
HTTP = "crates/hearth-control/src/http.rs"
HOOK = "web/console/src/useThreadEvents.ts"
TH = ["--test", "threads"]
CONSOLE = ["vitest", "tests/thread-connection.test.tsx"]


def failed(test):
    return f"test {test} ... FAILED"


MUTANTS = [
    ("no-partial", HTTP,
     "    let partial = streaming.filter(|s| s.after.is_some_and(|a| a >= ended));",
     "    let partial = streaming.filter(|_| false);",
     TH + ["a_client_that_reconnects_mid_reply_gets_the_reply_so_far"],
     failed("a_client_that_reconnects_mid_reply_gets_the_reply_so_far")),
    ("reply-text-kept", MOD,
     "                if ends_reply(&e.kind) {\n                    reply.text.clear();",
     "                if false {\n                    reply.text.clear();",
     TH + ["the_reply_so_far_holds_only_the_reply_in_progress"],
     failed("the_reply_so_far_holds_only_the_reply_in_progress")),
    ("partial-appends", HOOK,
     "      return { ...state, live: setStreaming(state.live, change.text) };",
     "      return { ...state, live: addDelta(state.live, change.text) };",
     CONSOLE,
     "shows the whole reply after reconnecting mid-reply"),
    ("partial-ignored", HOOK,
     '      for (const type of ["delta", "partial"] as const) {',
     '      for (const type of ["delta"] as const) {',
     CONSOLE,
     "shows the whole reply after reconnecting mid-reply"),
]
