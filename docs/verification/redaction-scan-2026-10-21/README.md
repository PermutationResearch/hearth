# Historical redaction, slice 3: scanner, receipts and every store (2026-10-21)

**Plan:** [historical-redaction](../../plans/historical-redaction.md),
"Scanning (slice 3)" and "Coverage".

**Done when (the plan):** known fixtures redact to the exact markers, a
second pass writes nothing, and `memory_check` still passes after a run.

## What was built

**Migration 37 (`0037_redaction_stores.sql`):**

- **`redaction_stores`.** The 19 stores besides the journal: each one's table,
  key columns, text columns, and the column naming the thread a row belongs
  to. It is written only by the migration, and is append-only.
- **`redaction_records`.** One row per redaction of one item: the table and
  key, the ordinal, the profile and run, `from_sha256` and `to_sha256`, and
  counts per rule. It is append-only, and the serving role cannot insert.
- **`redaction_receipts`.** Per item and profile, the digest of the item's
  content after the scan.
- **`redaction_permits(table, old, new)`.** True only for an update made by
  the table owner while `redact_stored` marks that table, that changes
  nothing but the store's text columns.
- **The guards, unchanged, skip only such an update.** Each guard's UPDATE
  trigger now has `WHEN (NOT redaction_permits(...))`. The guards are:
  - the append-only triggers of seven tables, split into a DELETE trigger
    and an UPDATE trigger, because `WHEN` cannot name `NEW` for DELETE;
  - frozen tool arguments;
  - finished model calls;
  - read notifications;
  - closed tasks;
  - removed routines and teammates;
  - settled firings;
  - frozen asks.
- **`redact_stored(table, key, expected, content, profile, run,
  findings)`.** It is `SECURITY DEFINER` and executable by the serving role.
  Under the row lock, it:
  - refuses a table that is not a store, a key or content naming other
    columns, a changed JSON type, and a profile that is not published;
  - returns `busy` (the row's thread runs or waits for an approval), `stale`
    or `unchanged`;
  - otherwise changes only the text columns, and writes the record, a
    `redaction.stored` audit row and the receipt.

**Rust:**

- **`redaction::stores`.** `STORES` (the same list, held to the database's by
  a test), item reads in key order with their receipts, per-column
  redaction with cuts to each column's limit, a papercut's fingerprint made
  again from its redacted summary, and `write` (through `redact_stored`).
- **`redaction::scan`.** `redact_json` (leaf by leaf), `scan_thread`,
  `scan_store` (a page at a time; memory refused) and the `Report`.
- **`threads::redaction::redact_chain`.** One transaction over every thread
  one memory passes through (first predecessor, every successor), holding
  their locks:
  - their journals (`redact_thread_event`);
  - each memory message that held what the journal implied, made again from
    the redacted journal and redacted once more;
  - summaries, with a digest made again only where it held.
- **`threads::memory_check`.**
  - **`Redactions`.** The profiles each memory message was redacted with,
    in order. A successor's copied messages keep its predecessor's.
  - **`matches`.** A message matches when it holds what the journal implies,
    redacted by those profiles in turn.
  - **Who uses it:** `check_memory`, memory restore and the successor
    handover. `MemoryCheck` gains `redacted`, the number of messages that
    match only through a recorded redaction.

## Tests

These ran in the Lima VM `fcnest` through `scripts/lima-dev.sh` (release
profile, `-j2`, `hearth-control` at opt-level 0), against Postgres in the VM.

| Run | Result |
|---|---|
| `cargo test -p hearth-control --no-fail-fast` | 88 suites: 464 passed, 0 failed, 5 ignored |
| The same as `hearth_app` (`HEARTH_TEST_DATABASE_ROLE=hearth_app`) | 88 suites: 464 passed, 0 failed, 5 ignored |

Neither run printed a "never executed" line, and the VM had 1,453 MB free
afterwards. The approval test was rewritten after these runs (see "Red
proofs"). `redaction_scan` then passed 12/0/0 again, both normally and as
`hearth_app`. In both runs, the suites this slice touches show (passed, failed,
ignored):
- `redaction_scan` 12/0/0
- `runtime_role` 3/0/0
- `optchat_journal` 14/0/2
- `thread_successors` 6/0/0
- `journal_redaction` 10/0/0
- `redaction_rules` 14/0/0
- `migrations` 8/0/0
- `integrity` 4/0/0

**`tests/redaction_scan.rs` (12 tests, real thread runner, PostgreSQL and
SSH tools).** Its secrets are generated at run time, and no assertion prints
one.

- **`the_scanner_knows_the_stores_the_database_lets_it_redact`.**
  `STORES` equals `redaction_stores`.
- **`a_threads_secrets_become_exact_markers_wherever_they_were_copied`.** A
  thread meets three secrets:
  - in the person's message;
  - in a command;
  - in the command's output;
  - in the model's reasoning summary and answer;
  - in a papercut;
  - in a task.

  After `scan_thread` and every store page by page:
  - no table holds any of the secrets, in any case;
  - the journal, the thread's title, the tool call, the reasoning item, the
    papercut, its fingerprint, its occurrence and the task hold the exact
    markers;
  - memory still matches its journal;
  - there is one audit row per record;
  - both chains verify.
- **`a_second_pass_reads_and_writes_nothing`.** On the second pass, nothing
  is scanned. Redactions, records, receipts and the audit log are
  unchanged, and so is the latest receipt time.
- **`a_secret_cut_off_at_the_memory_cap_leaves_no_piece_behind`.**
  - **Before:** memory keeps a piece of a key cut at the 2,000-character
    tool output cap. The test requires at least six characters of it.
  - **After:** no piece is left, a marker took its place, and memory still
    matches.
- **`a_secret_only_memory_shows_is_redacted_there_and_memory_still_matches`.**
  The key ends at character 300 of a call's arguments, which memory keeps,
  but runs on into four letters in the journal.
  - **Where it is found:** `memory_only` counts it, memory holds the marker,
    and only the journal and the tool call keep the key.
  - **The check:** `memory_check` passes, with `redacted` = 1.
- **`a_successor_takes_over_redacted_memory_and_still_matches_its_journal`.**
  The handover accepts a recorded redaction, and the successor's copied
  message matches through its predecessor's record.
- **`a_thread_and_its_successor_are_redacted_together`.** Scanning the
  successor redacts its predecessor's journal and both memories, and both
  match.
- **`a_turn_waiting_for_an_approval_is_left_for_later`.** A real paused
  turn: a deploy call waits for approval, and its text is in the journal
  only, since memory takes a turn when it ends.
  - **While it waits:** `busy` lists the thread and nothing is written.
  - **Once approved and idle:** the next scan redacts it, and memory
    matches.
- **`summaries_are_redacted_and_only_digests_that_held_are_made_again`.**
  - **The fixture:** two leaves with valid digests, and a parent with a
    wrong one.
  - **After the scan:** all three lines are redacted exactly, and two
    digests are made again. The parent keeps its wrong digest, so
    `memory_check` still reports it.
- **`the_marker_lets_only_a_stores_text_columns_change`.** With the owner
  setting the marker:
  - changing a tool call's `tool` is refused by its guard;
  - changing its `arguments` is allowed.
- **`redacted_text_is_cut_to_its_columns_limit`.** A 196-character task
  title becomes 200 characters, ending in a cut marker.
- **`redact_stored_changes_only_what_it_is_given_for_a_published_profile`.**
  - **Refused:** a draft profile, the journal as a table, an extra column
    and a changed type.
  - **Stale:** an old digest.
  - **Applied:** exactly one column changes, with one record.

**`tests/runtime_role.rs`:**
- **Three more cases:** the serving role cannot insert a store or a record,
  and it may call `redact_stored`.
- **`a_redaction_marker_the_serving_role_sets_opens_no_guard`.**
  - **Directly:** a closed task refuses the serving role's update even with
    the marker set.
  - **Through `redact_stored`:** the same change is applied.

## Red proofs

`mutants.py` lists 17 mutants; `run_mutants.py` (the same runner as slice 2)
applies each, runs only the test that should catch it, and restores the
file.

- **First run (`mutants-first-run.json`).** 16 of 17 were red at their
  test, none timed out.
- **`busy-ignored` survived.** The test it named set a finished thread's
  state by hand. That thread's secret was in memory, and `redact_stored`'s
  own busy check rolled the transaction back.
- **The gap it showed.** A real paused turn has its text in the journal
  only, and `redact_thread_event` (slice 1) defers only `running`, not
  `waiting_approval`. So the scanner's own check is the only guard for a
  turn waiting for an approval.
- **The fix.** The test now waits on a real approval, and the mutant is red
  at it.

`mutants.json` holds the final results, 17 of 17 red, with the failing lines
in `mutant-logs/`.

| Mutant | What it breaks | Red at |
|---|---|---|
| `permits-ignores-owner` | `redaction_permits` drops its owner check, so the serving role can open a guard by setting the marker | `a_redaction_marker_the_serving_role_sets_opens_no_guard` |
| `permits-any-column` | the marker lets any column change | `the_marker_lets_only_a_stores_text_columns_change` |
| `no-type-check` | `redact_stored` lets a column change its JSON type | `redact_stored_changes_only_what_it_is_given_for_a_published_profile` |
| `no-published-check` | a draft profile redacts | the same |
| `no-stale-check` | content changed since the scan is overwritten | the same |
| `memory-not-remade` | memory is scanned as stored, not made again from the redacted journal | `a_secret_cut_off_at_the_memory_cap_leaves_no_piece_behind` |
| `no-memory-only` | remade memory is not scanned again | `a_secret_only_memory_shows_is_redacted_there_and_memory_still_matches` |
| `summary-digest-kept` | a summary keeps its old digest over redacted sources | `summaries_are_redacted_and_only_digests_that_held_are_made_again` |
| `chain-without-predecessor` | a successor is scanned without its predecessor | `a_thread_and_its_successor_are_redacted_together` |
| `busy-ignored` | a turn waiting for an approval is scanned | `a_turn_waiting_for_an_approval_is_left_for_later` |
| `check-ignores-redactions` | `memory_check` ignores recorded redactions | `a_secret_only_memory_shows_is_redacted_there_and_memory_still_matches` |
| `successor-no-inheritance` | a successor's copied messages lose their predecessor's records | `a_successor_takes_over_redacted_memory_and_still_matches_its_journal` |
| `handover-ignores-redactions` | the successor handover ignores recorded redactions | the same |
| `fingerprint-kept` | a papercut's fingerprint keeps the plaintext | `a_threads_secrets_become_exact_markers_wherever_they_were_copied` |
| `no-cut` | redacted text is not cut to its column's limit | `redacted_text_is_cut_to_its_columns_limit` |
| `receipts-ignored` | receipts never spare a rescan | `a_second_pass_reads_and_writes_nothing` |
| `serving-writes-records` | the serving role can insert a store or a record | `the_runtime_role_works_but_cannot_rewrite_history` |

## What the tests found

- **A first page worked; the second failed.** `scan_store` paged with
  `$2 ->> 'id'`, a parameter PostgreSQL cannot type: `->>` exists for json
  and jsonb. It reported only "db error". The key is now `$2::jsonb`, and a
  failed read of a store names the table and PostgreSQL's message.
- **A paused turn needed the scanner's own check.** `redact_thread_event`
  (slice 1) defers only a `running` thread. The chain's own check, on both
  `running` and `waiting_approval`, is what keeps a scan away from a turn
  waiting for an approval (see "Red proofs").
- **Fixtures, not redaction:**
  - **The cap fixture.** The bash tool reports `exit 0` before the output.
    A key run into the padding is no secret to the AWS rule, which needs a
    word boundary on each side, so it was correctly left. The key now
    stands on a line of its own.
  - **Tests migrate the schema only.** `db::migrate` installs the rule set,
    so tests install it themselves.

## Not covered here

- **`audit_events` is not scanned.** It is hash-chained and anchored off the
  host; see the plan.
- **Secrets only memory shows stay in the journal.** A secret that the
  remade memory text shows, but no journal leaf does, is redacted in memory
  and counted in `memory_only`. The journal keeps it, in a form no rule
  matches: the test's key runs on into four letters.
- **Stale digests.** `provider_runtime_observations.payload_digest`,
  `provider_native_permissions.request_digest`, `threads.profile_digest` and
  a handover's `memory_sha256` are left as they are.
- **Uniqueness.** A marker is the same for every secret a rule finds, so a
  redaction can collide on a unique key (a routine's name, a papercut's
  fingerprint, a live durable ref's path). The database refuses it and the
  report counts it (`refused`); no test reaches one.
- **Summaries can grow.** A marker can make a summary longer than the 512
  bytes the compressor writes; nothing cuts it.
- **JSON numbers** pass through `serde_json`. Stored JSON is written by
  Hearth's `serde_json`, so they round-trip, but a number PostgreSQL holds in
  another form would change in a redacted item.
- **Runs, shards, workers, the reducer, catch-up and sweeps** are slice 4. A
  scan here is called directly, and the run id is opaque.
