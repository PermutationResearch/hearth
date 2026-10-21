# Thread search (2026-10-21)

**Plan:** [thread search](../../plans/thread-search.md).

**What was built:**

- **`thread_search`**, a control-plane tool. It reads only: class `Inside`,
  `changes: false`, `Replay::Safe`. It takes `query`, plus an optional
  `thread` and a `limit` of 1–20. It returns the best matches with excerpts,
  under a header that says they quote other threads.
  - **The query:** `threads/search.rs` (`run`, `viewable_machines`, `SEARCH`).
  - **Wiring:** the spec is in `tools.rs`, and the call is dispatched in
    `threads/calls.rs`.
- **Visibility.** For each machine of the thread's team, the tool asks
  `authz::authorize` with `Action::ViewThread`, for the thread's starter, and
  searches only the machines it allows. A thread carries no instance-admin
  power, so nothing outside its team is ever searched.
- **Migration 38:**
  - **`thread_event_search_text(kind, payload)`.** An `IMMUTABLE` function
    giving each event's searchable text, cut to its first 100,000 characters.
    It covers messages, answers with their tool calls, tool output, failed
    checks and turn errors. A search's own calls and results are left out.
  - **A partial GIN index** over `to_tsvector('simple', …)` of that text.
    There is no new column, so the journal's guard is unchanged, and a
    redaction re-indexes the event.
- **The review gates:** `tool_replay.rs`'s list of tools that may run again
  after a restart gains `thread_search`.

**Found while building.** A search's own tool call is journaled before the
tool runs. Indexed, every search found itself, and every earlier search for
the same words. Its calls and results are now left out of the index, and two
red proofs hold this (`search-finds-itself`, `results-searched`).

## Tests

These ran in the Lima VM `fcnest` through `scripts/lima-dev.sh`, against
PostgreSQL 16.15 in the VM.

| Run | Result |
|---|---|
| `tests/thread_search.rs` | 6 passed, 0 failed |
| `tests/tool_replay.rs` | 6 passed, 0 failed |
| `cargo test -p hearth-control --no-fail-fast` | 89 suites: 470 passed, 0 failed, 5 ignored |
| The same, as `hearth_app` | 89 suites: 470 passed, 0 failed, 5 ignored |

Neither full run printed a "never executed" line. The VM had 1,405 MB free
afterwards.

**`tests/thread_search.rs`:**

- **`a_search_finds_what_was_asked_answered_and_run_with_excerpts`.** It finds
  a user's message, an answer, a command and its output. A phrase, `or` and
  `-word` work. A thread that does not exist holds nothing, and earlier
  searches' results are not found.
- **`a_search_finds_only_threads_on_machines_its_starter_may_view`.** Without
  a grant, the thread is not found. With a viewer grant it is, and after the
  grant is revoked it is gone again on the next search.
- **`a_team_admin_finds_every_machine_but_never_another_team`.** The admin is
  also an admin of the other team.
- **`a_redacted_secret_is_not_found_and_its_marker_is`.** A real scan
  (`scan::scan_thread`) runs between the searches. Excerpts then show the
  marker, and the index no longer matches the key.
- **`text_past_the_first_100000_characters_is_not_searchable`.**
- **`a_search_without_a_query_or_with_a_bad_limit_is_refused`.**

## Red proofs

`mutants.py` holds 11 mutants, and `run_mutants.py` applies each in the VM
copy, runs its test and restores the file. All 11 were red at the expected
test, and none timed out. Results are in `mutants.json`, and the failing
lines are in `mutant-logs/`.

| Mutant | What it breaks | Red at |
|---|---|---|
| `view-ignores-grants` | every machine of the team is searched, whatever the grant | `a_search_finds_only_threads_on_machines_its_starter_may_view` |
| `any-team` | machines of every team are searched | `a_team_admin_finds_every_machine_but_never_another_team` |
| `machines-not-filtered` | the query ignores the machines allowed | `a_search_finds_only_threads_on_machines_its_starter_may_view` |
| `thread-filter-ignored` | `thread` does not narrow the search | `a_search_finds_what_was_asked_answered_and_run_with_excerpts` |
| `search-finds-itself` | a search's own call is indexed | the same |
| `results-searched` | a search's results are indexed | the same |
| `outputs-not-indexed` | tool output is not searchable | the same |
| `no-cut` | the searchable text is not cut | `text_past_the_first_100000_characters_is_not_searchable` |
| `query-unbounded` | a query of any length is taken | `a_search_without_a_query_or_with_a_bad_limit_is_refused` |
| `limit-unchecked` | a limit outside 1–20 is taken | the same |
| `search-not-safe` | the tool is declared `Replay::Never` | `tool_replay::only_the_reviewed_reading_tools_run_again_after_a_restart` |

## Not covered here

- **Cost is not measured.** No figures are claimed for index size, insert
  overhead or query time on a large journal. A word in nearly every event
  makes PostgreSQL fetch every match before the newest 200 are ranked.
- **The 1 MB limit is not driven.** A user's message is capped at 200,000
  bytes. I did not check every other kind's limit, so the cut, not a measured
  size, keeps an event's vector under 1 MB. The test checks the cut, not an
  append that would fail without it.
- **The `simple` configuration does no stemming.** "deploy" does not find
  "deployed".
- **Copies.** Excerpts are copied into the searching thread's journal and
  memory. A scan of that thread redacts them like any of its text.
- **Not in this tool:** reading a whole message of another thread
  (`thread_read`), and a console search box.
