# The eval runner's lease and stored reasons (2026-10-22)

**Plan:** [eval harness](../../plans/eval-harness.md), "Phase 2 decisions",
the runner. Both defects were in phase 2's runner (`981b246`). They were
found while reviewing the skills session's load-then-grade change
(`10ac147`), which made both worse.

## The defects

- **A lease shorter than a call.**
  - A run's lease was 60 s, renewed only after each recorded result, while
    a model call's timeout defaults to 300 s.
  - A slow call could outlast the lease. Another control plane could then
    claim the run and ask the same call again, paying twice; only one
    result is kept (`ON CONFLICT DO NOTHING`).
  - Load-then-grade made it worse: one result can now take four calls
    (two attempts, before and after a load).
- **A reason too long to store.**
  - `eval_results.reason` is `CHECK (length(reason) <= 500)`, and nothing
    capped a reason.
  - A grader's reason can carry a tool name the model chose
    (`next_action.called:<name>`), of any length. Load-then-grade adds up to
    79 more characters (`skill.loaded:<name>; `).
  - Over 500, the result's `INSERT` failed and the tick returned the error.
    Every later tick retried the same call and never recorded it, so the
    run could not finish.

## What changed (`threads/evals.rs`)

- **Before each model call**, the lease is extended by the model's whole
  timeout plus the 60 s margin (`Threads::hold_eval_run`). That covers each
  attempt, each retry and the call after a skill load.
  - If this control plane no longer holds the run by then, because another
    took it over or it was settled, `eval_call` makes no call. The case is
    left unrecorded for the run's holder.
  - The renewal after each result is unchanged, now through the same
    function.
- **A stored reason** is cut to 500 characters (`stored_reason`), as whole
  characters ending in `…`, matching PostgreSQL's `length`.

## Tests

These ran in the Lima VM `fcnest` through `scripts/lima-dev.sh`, at one
compile job, against PostgreSQL 16.15.

- **`a_call_runs_under_a_lease_that_outlasts_its_timeout`**
  (`tests/eval_runs.rs`). The judge's timeout is 120 s, longer than the
  60 s lease. While its first call streams slowly, the run's lease must
  have more than 120 s left. All `eval_runs` tests now give the judge that
  120 s timeout.
- **`a_reason_longer_than_a_result_keeps_is_cut_to_fit`**
  (`tests/eval_runs.rs`). The candidate calls a tool with a 600-character
  name. All three results are recorded and the run settles. The stored
  reason is 500 characters, starting `next_action.called:` and ending `…`.
- **`no_call_follows_a_load_once_another_control_plane_holds_the_run`**
  (`tests/skills.rs`). While the candidate's loading reply streams slowly,
  another control plane takes the run. The follow-up call is never asked,
  and nothing is recorded for the candidate.

| Run | Result |
|---|---|
| `eval_runs`, `skills`, `notes_gate`, `eval_cases`, `eval_gate`, `eval_configuration`, `eval_graders` | 10, 7, 5, 5, 9, 1 and 12 passed |
| The same, as the application role (`HEARTH_TEST_DATABASE_ROLE=hearth_app`) | the same counts, all passed |
| `cargo clippy -p hearth-control --all-targets --keep-going -- -D warnings` | passed, with no allows |
| `cargo fmt -p hearth-control --check` | passed, after rustfmt rejoined lines in the new tests (layout only, after the runs above) |

The whole `hearth-control` suite was not run for this change. The runs above
cover every test that drives the eval runner except `eval_real_model`, whose
one test needs a model server.

## Red proofs

Each mutant was applied in the VM copy, the named test run, and the file put
back (`run_mutants.py`, `mutants.py`). Logs are in `mutant-logs/` and results
in `mutants.json`. All four were red at their test on the first run, at the
test's own assertion.

| Mutant | What it breaks | Caught by |
|---|---|---|
| `lease-only-between-results` | the lease before a call is 60 s, not the call's timeout plus 60 s | the lease test: 60.0 s left |
| `lease-not-renewed-before-a-call` | no renewal before a call | the lease test: 60.0 s left |
| `call-after-the-run-was-taken` | the call is made after the renewal fails | the taken-run test: 4 calls, not 3 |
| `reason-not-cut` | reasons are stored whole | the reason test: the tick fails with a database error, the run wedged |

## Not proven

- **Stopping before a retry.** A scripted error is answered at once, so no
  test can take the run between a failed attempt and its retry. The same
  check runs before every attempt, and the taken-run test proves it before
  the call after a load.
- **A call that outlasts its own timeout.** The lease assumes a call ends
  within the model's `timeout_secs`. That is reqwest's request timeout
  (`provider-http/src/native.rs`). For reqwest 0.13.5, the version
  `Cargo.lock` pins, its documentation says that timeout runs from
  connecting until the response body has finished. The control plane's own
  work around a call is covered by the 60 s margin.
