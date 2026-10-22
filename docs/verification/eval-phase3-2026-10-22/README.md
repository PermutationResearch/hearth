# Eval harness phase 3 and the notes gate (2026-10-22)

**Plans:** [eval harness](../../plans/eval-harness.md), "Phase 3 and the notes
gate: decisions"; [notes](../../plans/notes.md), phase 3.

**What was built:**

- **The configuration record.** `docs/verification/evals/CONFIGURATION`
  holds the code's configuration digest: `SYSTEM`, `VIEW_DOC` and the
  built-in tools (`threads::code_configuration_digest`).
  - `hearth-control eval digest` prints it, with no config or database.
  - `tests/eval_configuration.rs` fails when the code and the record
    differ.
  - A real run's baseline is the recorded digest: `tests/eval_runs.rs`
    checks it on a control plane with no extra tools.
- **The commit check.** `scripts/eval_verdict_guard.py` is a pre-commit
  hook on `docs/verification/evals/`. When the record changes, the new
  digest's `<hex>.json` must be one of:
  - a passing `improve` run whose candidate is the new digest and whose
    baseline is the old;
  - an exemption naming who decided and why.

  It reads files only, and runs on Python 3.9 as well as 3.15.
- **Saving a verdict.** `hearth eval verdict … --save FILE` writes the run as
  the server reported it: the record a prompt change commits.
- **The notes gate.**
  - **A candidate may add one team note** to every case's notes block
    (`team_note`, inside the configuration digest).
  - **Adding a team note**, by an admin or by accepting an agent's proposal,
    runs `Threads::team_note_check`:
    - a team keeping no suite with cases adds it unevaluated;
    - otherwise it needs a passing `hold` run, of one of the team's
      suites, for that very text, whose verdict still holds.
  - **The note keeps the run** (migration 45: `evaluated`, `eval_run`,
    frozen by `notes_rules`).
  - **Only the gate makes a check, and only for its own text.**
    `notes::add` refuses a team entry without one.
  - **Person notes** are not judged.
  - **The Notes page** marks team notes "Not evaluated" or "Eval held".

## Tests

These ran in the Lima VM `fcnest` through `scripts/lima-dev.sh`, at one
compile job, against PostgreSQL 16.15.

| Run | Result |
|---|---|
| `tests/eval_configuration.rs` | 1 passed (it failed on the placeholder first, naming the real digest) |
| `tests/notes_gate.rs` | 5 passed |
| `tests/eval_runs.rs`, `eval_gate.rs`, `notes.rs`, `note_proposals.rs` | 8, 9, 9 and 8 passed |
| `hearth-cli` `tests/evals.rs` | 7 passed |
| `scripts/test_eval_verdict_guard.py` | 6 passed, on Apple Python 3.9.6 and Homebrew 3.15.0 |
| Console `npm run typecheck` | passed |
| Console `npm test` | 249 passed, in 31 files (below) |
| The whole `hearth-control` suite | 102 test binaries: 560 passed, 0 failed, 15 ignored |
| The same, as the application role (`HEARTH_TEST_DATABASE_ROLE=hearth_app`) | 560 passed, 0 failed, 15 ignored |

**The console run.** The first run gave 237 of 238. The failure was in
`tests/pages.test.tsx`, from another session's last-owner change, not from
this one. That session fixed the test in `fe388af`; the run after it passed
all 249.

**`tests/notes_gate.rs`** (real PostgreSQL, a scripted model, FakeRpc hosts):

- **A note joins the team part of a block**, whether the block has a team
  part, only a person part, or nothing.
- **A team with no suite** adds its note as unevaluated.
- **A team with a suite** refuses a note with no run, naming the `hold`
  run it needs. After a passing `hold` run of that text the note is
  accepted, and it keeps the run's id. Only the candidate's request carried
  the note. Then three more are refused:
  - another text, which has no run;
  - a text whose only passing run is `improve`;
  - the held text again, once the suite has gained a case.
- **Accepting an agent's proposal** passes the same gate. It is refused
  with no run, and accepted when edited to a text with a passing `hold`
  run, which the note keeps.
- **A person note** is added, with a suite in the team, and lists
  `evaluated` as null.

## Red proofs

Each mutant was applied in the VM copy, the named test run, and the file put
back (`run_mutants.py` at one compile job, `mutants.py`). The runner now also
runs Python and Vitest tests. Logs are in `mutant-logs/` and results in
`mutants.json`. All 13 were red at their test on the first run, and each
failed at its test's own assertion.

| Mutant | What it breaks | Caught by |
|---|---|---|
| `digest-without-tools` | the code's digest leaves out the built-in tools | the record no longer matches |
| `gate-skipped` | a team with suites adds a note unevaluated | a note with no run is refused |
| `any-mode-holds` | an `improve` run counts for a note | the `improve` run is refused |
| `stale-verdict-holds` | a run from an older suite version counts | the run before the new case is refused |
| `note-not-sent` | the candidate's request lacks the note | only the candidate carries the note |
| `proposal-ungated` | accepting a proposal skips the gate | the acceptance without a run is refused |
| `person-notes-judged` | person notes are marked unevaluated | `person_notes_need_no_verdict` |
| `verdict-not-saved` | `--save` writes something else | the saved file equals the run |
| `guard-ignores-baseline` | a verdict for another change counts | `test_a_verdict_for_another_change_does_not_count` |
| `guard-ignores-mode` | a `hold` run counts for a prompt change | `test_only_a_passing_improve_run_counts` |
| `guard-without-record` | a changed digest with no record passes | `test_a_changed_record_needs_its_verdict` |
| `exemption-unsigned` | an exemption need not say who | `test_an_exemption_names_why_and_who` |
| `unevaluated-unmarked` | the Notes page drops "Not evaluated" | `marks how each team note passed the eval gate` |

Two were caught by a second line of defence:
- **`proposal-ungated`.** The acceptance failed with a 500, because
  `notes::add` refuses a team entry with no check.
- **`person-notes-judged`.** The insert failed with a 409, because migration
  45's `notes_evaluated_team` constraint refuses it.

**Not proven red:**
- **The text binding in `notes::add`.** It refuses a check made for other
  text. Only the gate makes a check, and its fields are crate-private, so no
  test can hand `add` a check for different text. Removing the comparison
  would pass every test.
- **`notes_rules` freezing `evaluated` and `eval_run`.** No test updates
  those columns.

## Open

- **There is no push-time re-check.** Hearth gained its private remote
  (`f04a220`) after the decision to check at commit. The commit hook runs on
  everything a push carries, except a commit made with `--no-verify` or in a
  clone without the hooks installed.
- **The guard trusts the saved file.** It checks that a record names the
  right digests and a passing `improve` verdict. Nothing ties the file to a
  run a control plane recorded; review is what catches a written-by-hand
  record.
