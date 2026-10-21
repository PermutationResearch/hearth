# Curated notes, phase 1: storage, the cap, the frozen block, the API and the console (2026-10-21)

**Plan:** [notes](../../plans/notes.md), phase 1, and its "As built"
section.

**Done when (the plan):** caps refused at the database; only team admins
write team notes and only their owner writes person notes; a note reaches
the next thread, not a running one; one person's notes never reach another
person's threads; the digest covers the block; a scan redacts an entry and
a thread's block. Each with a red proof.

## What was built

- **Migration 41 (`0041_notes.sql`).**
  - **`notes`.**
    - An entry is one line of 1–300 characters, a team's or a person's.
    - The only change it allows is its removal, once. Rows are never
      deleted or truncated.
    - A trigger keeps the cap, 2,200 characters for a team and 1,375 for
      a person, under a per-owner advisory lock.
  - **`thread_notes`.**
    - It holds the block a thread was given as it started, written in the
      thread's creating transaction.
    - It is append-only, and only a redaction changes its text.
  - **Redaction.** Both tables join `redaction_stores`.
- **`hearth_control::notes`.** The caps, the entry check, the rendered block,
  the listing, add and remove. Over the cap, the database's refusal becomes
  a 409.
- **`Control` (`service/notes.rs`).**
  - **Team notes.** Members read them. `Action::ManageNotes` (team admins
    and owners) adds and removes them.
  - **Person notes.** Only their owner reads and writes them.
  - **The audit** records the entry's id and length, never its text.
- **Threads.**
  - **At creation.** `insert_thread` renders the block in the creating
    transaction, or, for a subagent, copies its parent's.
  - **The prompt.** `Thread::system` puts the block after the system text,
    before a teammate's preamble.
  - **The record.** `profile_digest` covers the block, and `thread.created`
    records `notes_sha256`, never the text.
- **The routes.** `/api/v1/teams/{team}/notes`, `/api/v1/me/notes`, and
  `DELETE` on each with `/{id}`.
- **Console.**
  - **The pages.** `notes/:team` (Notes in the team navigation) and
    `account/notes` (Your notes).
  - **The cap.** Each list shows a meter of the characters used.
  - **Adding.** The form refuses a second line, more than 300 characters,
    or an entry past the cap, before anything is sent.
  - **Write controls** show only to those who may write.

## Tests

**Where they ran.**
- **Rust:** in the Lima VM `fcnest`, through `scripts/lima-dev.sh`, in
  release with `hearth-control` at opt-level 0, against Postgres 16.15 in
  the VM.
- **Console:** with vitest and jsdom, also in `fcnest`.

| Run | Result |
|---|---|
| `cargo test -p hearth-control` | 93 suites: 498 passed, 0 failed, 5 ignored |
| The same as `hearth_app` | 93 suites: 498 passed, 0 failed, 5 ignored |
| Console `npm run typecheck` | clean |
| Console `npm test` | 30 files, 232 tests passed |

- **Never executed.** Neither full run printed a "never executed" line.
- **Formatting after the full runs.** rustfmt later re-wrapped lines in
  the three new Rust files. `--test notes` was run again after that: 9/9.
- **Not run:** a browser smoke of the pages (Playwright, desktop and
  phone).

**`crates/hearth-control/tests/notes.rs` (9 tests).** Real thread runner,
PostgreSQL and SSH tools, with a scripted model whose requests show each
thread's system text.

- **`a_thread_starts_with_its_teams_notes_and_only_its_starters`.**
  - **Alice's thread** has the team's note and her own, in the block's
    exact layout.
  - **Bob's thread** has the team's note and his own, and not Alice's.
- **`a_note_reaches_the_next_thread_not_the_one_already_started`.**
  - **The setup.** A note is added after a thread's first turn.
  - **The result.** Its second turn has the same system text as its
    first, and the next thread has the new note.
- **`the_database_keeps_the_cap`.**
  - **Through the API.** Seven full entries, then one 101 characters long,
    are refused with 409 and "remove one first". One of 100 fills the cap
    exactly.
  - **At the database.** A direct `INSERT` past the cap is refused with
    `check_violation`.
  - **After a removal,** an entry fits again.
- **`two_entries_added_at_once_cannot_both_fit`.**
  - **The setup.** 2,000 characters are used, and two connections each add
    200.
  - **The result.** The second waits for the first, then is refused. 2,200
    are used.
- **`team_admins_write_team_notes_and_each_person_only_their_own`.**
  - **Team notes.** A member's add and remove get 403; the member reads
    them. A non-member gets 403 for reading and for adding.
  - **Person notes.** Bob's removal of Alice's note gets 404, and Bob's
    list is empty.
  - **Bad entries.** Two lines, or 301 characters, get 400.
- **`a_subagent_starts_with_its_parents_notes`.** A note added while the
  parent waits for approval reaches neither the parent nor its subagent.
  The two `thread_notes` rows are equal.
- **`the_profile_digest_and_the_journal_cover_the_block`.**
  - **The digest.** Threads with and without notes differ, and two without
    notes are equal.
  - **The journal.** `notes_sha256` is the block's SHA-256 and the event
    does not hold the text. A thread without notes has no `notes_sha256`.
- **`a_note_never_changes_and_is_never_deleted`.** Changing the text or
  the creation time, deleting, and un-removing are all refused. A second
  removal gets 404.
- **`a_scan_redacts_notes_and_the_blocks_threads_started_with`.**
  - **The setup.** An AWS-shaped key, generated at run time, is in a
    person's note and in a thread's block.
  - **The scan** of the `notes` store and of the thread leaves no copy of
    it in either table. The block holds the exact marker.
  - **The audit** holds none of the note's text.

**`tests/authz_table.rs`.** It gains the `ManageNotes` column: Allow for
team admins and owners only.

**`web/console/tests/notes.test.tsx` (7 tests).**
- A member sees the notes and the cap used, with no write controls.
- An admin adds a note (trimmed, and the form clears) and removes one.
- The server's 409 is shown.
- Notes is in the team navigation.
- Your notes lists and adds, linked from Account.
- `entryProblem` covers a second line, an entry too long, and one over the
  cap, singular and plural.

## Red proofs

`mutants.py` lists 13 mutants. `run_mutants.py` applies each one in the
VM's copy, runs the test that must catch it, and puts the file back.

All 13 were caught: the named test failed, and the build was otherwise
fine. Results: `mutants.json`; logs: `mutant-logs/`.

| Mutant | What it breaks | Caught by |
|---|---|---|
| `no-cap` | drops the cap trigger | `the_database_keeps_the_cap` |
| `cap-without-lock` | the cap without its advisory lock | `two_entries_added_at_once_cannot_both_fit` |
| `any-member-writes-team-notes` | `ManageNotes` for any member | `team_admins_write_team_notes_and_each_person_only_their_own` |
| `remove-anyones-note` | removal ignores whose note it is | the same |
| `person-notes-by-team` | every person's notes in every thread | `a_thread_starts_with_its_teams_notes_and_only_its_starters` |
| `notes-per-call` | the team's notes read live, not from `thread_notes` | `a_note_reaches_the_next_thread_not_the_one_already_started` |
| `subagent-renders-fresh` | a subagent renders its own block | `a_subagent_starts_with_its_parents_notes` |
| `digest-without-notes` | the block left out of the profile digest | `the_profile_digest_and_the_journal_cover_the_block` |
| `journal-holds-text` | `thread.created` stores the block's text | the same |
| `notes-editable` | drops the rule that a note never changes | `a_note_never_changes_and_is_never_deleted` |
| `thread-blocks-not-scanned` | `thread_notes` left out of the scanned stores | `a_scan_redacts_notes_and_the_blocks_threads_started_with` |
| `audit-holds-text` | the audit records a person note's text | the same |
| `members-get-write-controls` | members see the add and remove controls | vitest `shows a member the notes and the cap used, with nothing to change` |

**How the record was made.**

- **The first run.** All 13 ran against the code before rustfmt reformatted
  the three new Rust files. `mutants-first-run.json` holds that run. Since
  then, only line breaks have changed.
- **What its runner missed.**
  - **`members-get-write-controls`** failed the right test (1 of 7).
    `mutants.py` expected the test's name with its `describe` prefix,
    which vitest's `×` line does not print, so the runner did not see the
    failure.
  - **`audit-holds-text`.** Its target text was a call that rustfmt split
    over several lines, so its text was updated.
- **Run again on the formatted code:** those two mutants, and
  `--test notes` (9/9). `mutants.json` takes their results from that run.
- **The rest.** Each target text matches the committed code exactly once.

## Reproduce

```sh
scripts/lima-dev.sh cargo test --release --locked --offline -j2 \
  --config profile.release.package.hearth-control.opt-level=0 -p hearth-control --test notes
scripts/lima-dev.sh sync
limactl shell fcnest -- bash -lc '. ~/.cargo/env && cd ~/hearth && \
  python3 docs/verification/notes-2026-10-21/run_mutants.py'
```
