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
- **The commit check.** `scripts/eval_verdict_guard.py` is a hook in
  `.pre-commit-config.yaml` on `docs/verification/evals/`, run by
  `scripts/check-before-commit.sh`. Hearth installs no git hooks, so it runs
  when someone runs that script. When the record changes, the new digest's
  `<hex>.json` must be one of:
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

## The push-time re-check (added 2026-10-22)

Hearth gained its private remote (`f04a220`) after the decision to check at
commit. Until this was added, nothing checked a push. The first version of
this README said a commit hook covered every push. That was wrong: Hearth
installs no git hooks, so the commit check runs only when someone runs
`scripts/check-before-commit.sh`.

**What was built:**

- **`scripts/eval_verdict_guard.py --range FROM TO`** checks every commit in
  `FROM..TO` that changes the record, each against its own tree:
  - its parent's record is the old digest;
  - the verdict file must be in that same commit, not added later.
- **`--pre-push REMOTE`** reads git's pre-push lines on stdin
  (githooks(5)). It checks what the remote's ref lacks or, for a new ref,
  what no ref of that remote holds. A deletion pushes nothing.
- **`.githooks/pre-push`** runs it. It is a plain git hook, not a pre-commit
  stage, because pre-commit's pre-push mode stashes unstaged edits.
  pre-commit 4.6.2's `commands/run.py` sets
  `stash = not args.all_files and not args.files`, and a push passes no
  files. Other sessions share this working tree.
- **Nothing installs it.** In a checkout, the owner runs
  `git config core.hooksPath .githooks`. Set in the repository's config, it
  applies to its worktrees too. A relative path is resolved from the
  directory where hooks run, the worktree's root (git-config(1)); this was
  not tried on a worktree.

**Tests** (`scripts/test_eval_verdict_guard.py`, `PushTests`):
- **Setup.** Scratch repositories hold copies of the guard and the hook.
  Git's own `GIT_*` variables and the global and system configuration are
  removed from the environment.
- **A change is judged by its own commit.** A verdict added in a later
  commit does not cover it.
- **Each step needs its own verdict.** Two changes in a range pass with one
  verdict each. A third, whose verdict names the range's start as its
  baseline, is refused.
- **A range leaves out what came before it.**
- **A push checks what the remote lacks:**
  - a known remote ref;
  - a deletion;
  - a new ref, judged against what the remote's other refs hold;
  - no remote refs at all.
- **A real `git push`** through `.githooks/pre-push` to a bare repository
  is refused with the guard's message, and the remote keeps its old tip. A
  push of the change together with its verdict goes through.

**Results:**
- All 11 tests passed, on Apple Python 3.9.6 and Homebrew 3.15.0.
- **Real history.** `--range 981b246 e1546c0` on Hearth's own history found
  nothing. A scratch clone of Hearth pushed its whole history, from the root
  commit, to an empty bare remote through the hook. It then refused a commit
  that changed `CONFIGURATION` with no verdict: push exit 1, remote tip
  unchanged.

**Red proofs.** Five mutants were run on the Mac in a scratch copy of
`scripts/` and `.githooks/`, so the shared tree was never mutated
(`run_mutants.py` with `MUTANT_ROOT`; Python 3.15.0). All five were red at
their test, at its own assertion.

| Mutant | What it breaks | Caught by |
|---|---|---|
| `push-reads-the-tip` | verdict files read from the tip, not the commit | `test_a_change_is_judged_by_its_own_commit` |
| `push-old-from-the-start` | every commit's old digest is the range's start | `test_each_step_needs_the_verdict_for_that_step` (and `test_a_push_checks_what_the_remote_lacks`) |
| `push-range-from-the-root` | `--range` checks all history up to `TO` | `test_a_range_leaves_out_what_came_before_it` |
| `push-new-ref-unchecked` | a new ref's commits are not checked | `test_a_push_checks_what_the_remote_lacks` |
| `push-hook-passes` | the hook exits 0 | `test_git_refuses_a_push_the_guard_refuses` |

## Open

- **The checks run only where they are installed or run.** Nothing installs
  `.githooks/pre-push`. `git push --no-verify` skips it, and so does a clone
  without it. Only a check on the remote, which Hearth does not have, would
  bind every push.
- **`scripts/check-before-commit.sh --range BASE`** runs the commit-time
  guard, which compares the index with `HEAD`; it does not judge the range.
  Use `scripts/eval_verdict_guard.py --range BASE HEAD` for that.
- **The guard trusts the saved file.** It checks that a record names the
  right digests and a passing `improve` verdict. Nothing ties the file to a
  run a control plane recorded; review is what catches a written-by-hand
  record.
