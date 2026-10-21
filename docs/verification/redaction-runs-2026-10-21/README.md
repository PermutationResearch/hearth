# Historical redaction, slices 4 and 5: runs, workers, the admin API and page (2026-10-21)

**Plan:** [historical-redaction](../../plans/historical-redaction.md),
"Runs, shards and workers (slice 4)" and "Admin API and console (slice 5)".

**Done when (the plan):**

- **Slice 4.** A crash at each step is recovered without a duplicate write.
  Fences hold. Active threads are deferred and swept later.
- **Slice 5.** Role checks. The UI is tested at desktop and phone widths.

## What was built

**Migration 39 (`0039_redaction_runs.sql`):**

- **`redaction_runs`.** A run's profile, state and pass (1, or 2 for the
  catch-up), its generation, the marks each pass covers up to, an error, who
  asked, when it started and finished, and where the WAL stood when it
  finished.
  - **Moves.** A trigger allows only the plan's moves, plus queued to failed
    (for a profile retired before its run started). A run keeps its profile
    and requester, and its generation and pass never go back.
  - **No delete, no TRUNCATE.**
  - **One unfinished run per profile** (a partial unique index).
- **`redaction_shards`.** The thread chains whose first thread's id falls in
  a range, or one store. Each shard has:
  - a cursor;
  - a lease, with the generation it was claimed in;
  - a failure count;
  - its counts.

  A trigger keeps a finished shard finished, and allows only queued to
  running, then back to queued, completed, failed or cancelled.
- **`redaction_deferred`.** Threads a run left for later, and what the sweep
  did with each.

**Rust (`redaction::runs`):**

- **`[redaction]` settings.** Typed and checked at load: workers, thread
  chains per shard, batch, lease, poll and sweep intervals, and failures
  allowed per shard.
- **Admin moves.** `start`, `pause`, `resume` and `cancel` are for an
  instance admin or the local admin, and are audited. Pausing, resuming and
  cancelling bump the generation. Publishing a profile queues its run in the
  same transaction.
- **Workers (`Runner`).** Each `tick` does one of these, in this order:
  - **Start the oldest queued run.** It sets the mark and cuts the first
    pass into shards in one transaction. A run whose profile was retired
    fails instead.
  - **Settle a run.** A cancelling run is cancelled. A running run whose
    profile was retired fails. A run whose pass has no open shard goes on
    to its catch-up, or finishes, recording where the WAL stood.
  - **Claim a shard and do one batch.** A worker claims a queued shard, one
    whose lease expired, or one claimed in an older generation. Each write
    passes the run's fence. The cursor moves only after the batch, and the
    shard goes back to the queue unless it is done.
- **`sweep`.** It scans deferred threads that are now idle, while their run
  is running or completed and its profile published.
- **`release`.** It hands this control plane's shards back at shutdown.
- **`serve`.** It runs the workers and the sweep loop.

**The fence (`scan::Fence`):**

- **Store writes.** Each one is a single statement,
  `WITH fence AS (SELECT ... FOR SHARE OF run, profile) SELECT
  redact_stored(...) FROM fence`. It writes nothing unless the run is in an
  allowed state at the claimed generation and the profile is published.
- **The chain transaction** takes the same fence at its start.
- **Effect.** A pause, cancel or retire waits for a write in progress, and
  stops every later one.

**Slice 5:**

- **The admin API (`redaction::admin`, `http.rs`):**
  - `GET /api/v1/redaction`: the rules, the profiles and the runs.
  - `POST /api/v1/redaction/profiles`: the default profile, or a name and
    rules.
  - `POST /api/v1/redaction/profiles/{id}/publish|retire`.
  - `POST /api/v1/redaction/runs`: run a published profile again.
  - `GET /api/v1/redaction/runs/{id}`: a run with its shards and deferred
    threads.
  - `POST /api/v1/redaction/runs/{id}/pause|resume|cancel`.
- **The console:**
  - `/redaction`: runs with progress and their moves, profiles with publish
    and retire (each asks first), a new-profile form (the default, or chosen
    rules; rules that match file paths only are never offered), and the "not
    reached" note.
  - `/redaction/runs/{id}`: state, findings per rule, items per table,
    threads left for later, shards, and where the WAL stood when the run
    finished.
  - The nav shows Redaction to instance admins only.
- **Metrics.** `hearth_redaction_runs{state}` and
  `hearth_redaction_threads_waiting`.

## Tests

**Where they ran.** In the Lima VM `fcnest`, through `scripts/lima-dev.sh`:
Rust in release with `hearth-control` at opt-level 0, against Postgres in
the VM; console tests with vitest and jsdom.

| Run | Result |
|---|---|
| `cargo test -p hearth-control --no-fail-fast` | 91 suites: 482 passed, 0 failed, 5 ignored |
| The same as `hearth_app` | 91 suites: 482 passed, 0 failed, 5 ignored |
| Console `npm run typecheck` | clean |
| Console `npm test` | 28 files, 214 tests passed |
| `scripts/smoke-redaction.sh` (Chromium, Playwright) | desktop 2/2, phone 2/2; axe and the no-sideways-scroll check on each page |

- **Ordering.** The last change to `tests/redaction_runs.rs`, a move that
  only the trigger refuses (see "Red proofs"), came after the full runs.
  `redaction_runs` 10/0 and `redaction_api` 2/0 were run again, both
  normally and as `hearth_app`.
- **Gaps in the full suites.** Neither printed a "never executed" line. The
  console's full suite and typecheck ran after the last console change. The
  console mutants restore each file they edit.

**`tests/redaction_runs.rs` (10 tests).** Real thread runner, PostgreSQL
and SSH tools, with two runners standing for two control planes.

- **`a_run_redacts_everything_then_what_was_written_during_it`.**
  - **The setup.** A thread said its secret before the run's mark; another
    after it.
  - **The result.** The run completes in pass 2, and both secrets are gone
    from every table. Pass 2's thread shard redacted journal events, and
    memory matches.
  - **The record.** The run reports where the WAL stood. The audit reads:
    requested, started, completed.
- **`a_crash_after_a_claim_is_recovered_by_another_worker`.** While A's
  lease is live, B does everything else but cannot finish. Once the lease
  expires, B finishes, and no item is redacted twice.
- **`a_crash_after_a_batchs_writes_writes_nothing_twice`.** A writes a
  batch and crashes before its cursor moves. B does the batch again, and
  the number of records is unchanged.
- **`a_pause_stops_a_batch_already_claimed_and_a_resume_finishes_it`.**
  - **Pause.** A batch claimed before a pause is fenced, and nothing is
    written.
  - **Pause and resume.** A batch claimed before both is fenced too: the
    run is running again, at a later generation.
  - **After that,** the run finishes.
- **`a_retired_profile_stops_its_run`.** The worker holds the profile as
  published, from its first batch. After the retire, the fence refuses its
  next batch. The run fails ("its profile was retired"), and the second
  chain keeps its text.
- **`a_cancelled_run_stops_and_is_settled`.** A claimed batch is fenced,
  and every shard ends up cancelled.
- **`a_busy_thread_is_deferred_and_swept_once_idle`.**
  - **The setup.** A deploy waits for approval while another thread is
    idle.
  - **The run** completes without waiting. One thread is deferred, and the
    idle one is redacted.
  - **The sweep** leaves the deferred thread while it is busy, and redacts
    it once it is approved and idle.
- **`runs_move_only_as_the_plan_says_and_only_for_an_admin`.**
  - **Refused:** a member's list or pause, a second unfinished run, pause
    or resume from queued, and a second cancel.
  - **Accepted:** cancel, then cancelled.
  - **The database refuses** a forbidden move, a generation going back and
    a delete.
  - **The audit rows are exact.**
- **`a_shutdown_hands_its_shards_back`.**
- **`settings_are_checked`.** The bounds, the defaults, and a typo refused.

**`tests/redaction_api.rs` (2 tests, through the HTTP router).**

- **Refused.** A member gets 403 on a read and on a create; no session
  gets 401.
- **The admin's flow:**
  - the rule list: 224 rules, 38 marked default, `pkcs12-file` unsupported;
  - a profile with a rule that cannot apply: 400;
  - a draft run: 409;
  - publish, which queues the run;
  - a second run: 409; pause from queued: 409; an unknown action: 404;
  - cancel, the run's page, retire;
  - the exact audit rows.

**`web/console/tests/redaction.test.tsx` (8 tests).**

- The nav shows Redaction to instance admins only, and a 403 is said
  plainly.
- The list shows a run's progress and counts.
- Publish asks first.
- Only allowed moves are offered, and cancel asks first. A finished run
  offers none.
- The forms send the default profile or the chosen rules, and never offer
  a rule that cannot apply.
- A run's page shows findings, the deferred threads (linked), the shards
  and the WAL position.

**`scripts/smoke-redaction.sh` + `web/console/e2e/redaction.spec.ts`.**

- **The stack.** Dex and the control plane with `console_dir` and
  `[redaction] poll_secs = 1`; no host.
- **On desktop,** alice:
  - sees no runs;
  - creates and publishes the default profile (the dialog is checked too);
  - watches the control plane's own workers complete the run;
  - opens the chooser and the run's page.
- **On phone,** alice reads the same pages.
- **Bob** sees no link and is refused the page.
- **Each view** passes `check()`: axe, WCAG 2.0 and 2.1 A and AA, and no
  sideways scroll.
- **Screenshots** are in `screens/`. They were taken before the run page
  said "Nothing found." for a finished run; they say "Nothing yet.".

## Red proofs

`mutants.py` lists 14 mutants: 10 against the control plane and 4 against
the console. `run_mutants.py` is slice 3's runner, with `NO_COLOR` so
vitest's verdicts can be read.

- **The first run (`mutants-first-run.json`).** 7 were red at their test.
  The other 7 were the proofs' own errors:
  - **4 console mutants were red,** but coloured output hid the verdict
    from the runner's match.
  - **`publish-queues-nothing`** did not compile.
  - **`any-user-moves-runs`** made its test fail by a signal, not a report.
    It now runs with `--nocapture` and looks for the panic.
  - **`runs-move-anywhere` survived.** The test's forbidden move was also
    refused by a column check. The test now makes a move that only the
    moves trigger forbids.
- **After those fixes,** all 14 are red (`mutants.json`), and the failing
  lines are in `mutant-logs/`.

| Mutant | What it breaks | Red at |
|---|---|---|
| `fence-ignores-generation` | a claim from an older generation passes the fence | `a_pause_stops_a_batch_already_claimed_and_a_resume_finishes_it` |
| `fence-ignores-retired` | a retired profile passes the fence | `a_retired_profile_stops_its_run` |
| `no-catch-up` | a run finishes after its first pass | `a_run_redacts_everything_then_what_was_written_during_it` |
| `expired-leases-kept` | a dead worker's shard is never taken over | `a_crash_after_a_claim_is_recovered_by_another_worker` |
| `busy-not-deferred` | busy threads are not recorded | `a_busy_thread_is_deferred_and_swept_once_idle` |
| `sweep-marks-busy` | the sweep marks a still-busy thread done | the same |
| `cancel-never-settled` | a cancelling run is never settled | `a_cancelled_run_stops_and_is_settled` |
| `any-user-moves-runs` | anyone may pause, resume or cancel | `runs_move_only_as_the_plan_says_and_only_for_an_admin` |
| `runs-move-anywhere` | the trigger allows any move | the same |
| `publish-queues-nothing` | publishing starts no run | `an_admin_runs_a_profile_from_draft_to_a_cancelled_run` (API) |
| `nav-shows-redaction-to-all` | everyone sees the link | `lists Redaction for an instance admin only` (console) |
| `publish-without-asking` | Publish publishes at once | `publishes a draft only once asked twice` |
| `cancel-offered-always` | a finished run offers Cancel | `shows no move for a finished run` |
| `unsupported-rules-offered` | rules that cannot apply are offered | `creates the default profile, or one of chosen rules` |

## What the tests found

- **A shard whose batch left more to do kept its lease.** The worker that
  held it could not claim it again, and nobody else could until the lease
  ran out, so the run stalled. A shard now goes back to the queue after
  each batch, with its cursor kept.
- **A profile retired before a worker loaded it** made the scan's own
  "published" check fail the batch, instead of fencing it. A worker now
  treats a profile that is no longer published as fenced.
- **`thread_search`'s test** called `scan_thread` with its old arguments.
  It now passes no fence.

## Not covered here

- **The fence's lock waits.** The tests prove that a pause or retire stops
  a claimed batch. They do not race a write in flight against a pause.
  That ordering rests on `FOR SHARE` against the pause's `UPDATE`.
- **A crash inside the chain transaction.** Dropping it rolls it back,
  which is PostgreSQL's guarantee; no test kills a worker mid-transaction.
- **Catch-up of stores.** It reads every store again: receipts make it
  write nothing new, but it is not incremental.
- **Concurrency on a real host.** Workers in two control planes were
  simulated by two runners in one process with leases, not two processes.
- **Local admin CLI.** There is no `hearth-control redaction` command; the
  local admin has the Rust API only.
