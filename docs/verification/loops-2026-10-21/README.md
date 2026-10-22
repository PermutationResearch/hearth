# Loops, phase 1: storage, the runner and the API (2026-10-21)

**Plan:** [loops](../../plans/loops.md), phase 1, and its "As built"
section.

**Done when (the plan):** each item below holds, with the scripted model
and the test sshd, and each has a red proof:
- every iteration starts with no memory;
- the model cannot end a loop;
- `exit`, the cap, the budget and unchanged digests each end one;
- one iteration at a time;
- recovery after a runner stops;
- a check that cannot run pauses the loop.

## What was built

- **Migration 42 (`0042_loops.sql`).**
  - **`loops`.** Its prompt, checks, caps, mode, model, state and reason.
    - A trigger allows only the plan's moves and keeps the prompt and
      checks. A redaction may still change their text.
    - Rows are never deleted.
  - **`loop_iterations`.** One row per iteration: its thread, outcome,
    exit status, the end of the check's output, tokens and the workdir's
    digest. Append-only.
  - **`threads.loop_id` and `loop_iteration`.**
    - Fixed when the thread is created: the immutable-binding guard is
      replaced to say so.
    - An iteration has no parent and no predecessor.
    - A unique index allows one thread per iteration.
  - **Redaction.** Both new tables join `redaction_stores`.
- **`threads::loops`.**
  - **Starting.** `start_loop` checks the request and starts iteration 1.
  - **The runner.** `advance_loops` claims a loop whose iteration has
    ended (`checking_until`). As the starter, it runs `exit` and then the
    state script over SSH, records the iteration, and either ends the loop
    or starts the next iteration with the budget left.
  - **People's moves.** `pause_loop`, `resume_loop` (the starter only) and
    `stop_loop` (which cancels the running iteration). Every move is
    audited.
- **The routes.** `/api/v1/teams/{team}/machines/{machine}/loops`, plus
  `/{id}` and `/{id}/pause|resume|stop`.
- **`main.rs`.** A task of its own runs `advance_loops` on the routines'
  tick.

## Tests

**Where they ran.** In the Lima VM `fcnest`, through `scripts/lima-dev.sh`:
release builds with `hearth-control` at opt-level 0, against Postgres
16.15 in the VM.

| Run | Result |
|---|---|
| `cargo test -p hearth-control --no-fail-fast`, `-j2` | 96 suites: 524 passed, 0 failed, 5 ignored |
| The same as `hearth_app`, `-j1` | 96 suites: 525 passed, 0 failed, 5 ignored |
| `--test loops`, plain, `-j1` | 10 passed |

- **Why the counts differ by one.** The plain full run came before the
  last test, `a_runner_that_stopped_after_recording_...`, was added. The
  role run and `--test loops` ran after it.
- **The first attempt.** The plain run stopped on
  `migrations::legacy_root_threads_...`. That test compares whole thread
  rows, and the loop columns were new to it (fixed above).
- **The first role attempt** was killed for lack of memory (see
  Reproduce). It was run again in full.
- **Never executed.** No run printed a "never executed" line.

**`crates/hearth-control/tests/loops.rs` (10 tests).**
- **The setup.** A real thread runner, PostgreSQL and SSH tools, with a
  scripted model.
- **Moving loops on.** The test calls the runner itself, so each step is
  deterministic.

- **`saying_done_ends_nothing_and_the_check_ends_the_loop`.**
  - **Iteration 1** answers "I am done.", and `test -f done.txt` exits 1.
  - **Iteration 2** creates the file, and the loop is `passed`.
- **`every_iteration_starts_fresh_with_the_prompt_and_the_last_check`.**
  The second iteration's request is the system text and one message.
  - **The message** opens with an empty memory view, then
    `Loop iteration 2 of at most 2.`, then the last check's status
    (`exited 3`), the end of its output, and the prompt.
  - **The system text** says saying it is done does not end the loop.
  - **No predecessor.**
- **`the_cap_ends_a_loop_as_exhausted`.** Two iterations, then
  `exhausted`, with every scripted reply used.
- **`the_token_budget_ends_a_loop_as_exhausted`.** One iteration's usage
  passes a 2,000-token budget, and the loop ends after it.
- **`iterations_that_change_nothing_stall_the_loop`.**
  - **What happens.** Iteration 1 writes a file. Iterations 2 and 3
    change nothing.
  - **The result.** With `no_progress_after` 2, the loop is `stalled`
    after three iterations, with equal digests and one reply left over.
- **`two_runners_never_start_an_iteration_twice`.** Two runners at once:
  - iteration 2 starts once;
  - one row is recorded;
  - the exit check (which appends to `checks.log`) ran once;
  - a direct insert of a second thread for iteration 1 is refused.
- **`a_runner_that_stopped_after_recording_starts_the_next_iteration_once`.**
  - **The setup.** Iteration 1 is recorded by hand, as a runner that
    stopped after its record would leave it.
  - **The result.** Two runners then start iteration 2 once and do not
    check iteration 1 again.
- **`a_check_that_cannot_run_pauses_the_loop_and_resuming_goes_on`.**
  - **Losing access.** Bob starts the loop, then is made a viewer. The
    loop is `paused`, the reason says the check could not run, and nothing
    is recorded.
  - **Resuming.** Alice may not resume Bob's loop (403). After Bob is an
    editor again, he resumes it and it runs to `exhausted`.
- **`a_person_pauses_and_stops_a_loop`.**
  - **The setup.** An iteration waits for approval.
  - **The moves.** A viewer's stop gets 403. A pause, then a stop,
    cancels the iteration, and the loop is `stopped` with one recorded
    iteration.
  - **The audit:** `loop.start`, `loop.pause`, `loop.stop`, `loop.end`.
- **`a_loop_keeps_its_prompt_and_checks`.**
  - **Refused:** changing its prompt, exit or cap, deleting it, and
    renumbering its thread.
  - **After it ends,** it cannot be reopened.

**Also changed.** `migrations::legacy_root_threads_...` compares old
thread rows before and after migrating, without the columns later
migrations add. It now leaves out the two loop columns too, and checks
that no old thread became an iteration.

## Red proofs

`mutants.py` lists 15 mutants. `run_mutants.py` applies each one in the
VM's copy, runs the test that must catch it, and puts the file back.

All 15 were caught: the named test failed. They ran on the committed code,
with `-j1`. Results: `mutants.json`; logs: `mutant-logs/`.

| Mutant | What it breaks | Caught by |
|---|---|---|
| `iterations-as-successors` | an iteration names the one before as its predecessor | `every_iteration_starts_fresh_...` (see below) |
| `model-ends-the-loop` | any recorded iteration ends the loop as passed | `saying_done_ends_nothing_and_the_check_ends_the_loop` |
| `no-cap` | the iteration cap 100 higher | `the_cap_ends_a_loop_as_exhausted` |
| `no-budget` | the budget 1,000 times larger | `the_token_budget_ends_a_loop_as_exhausted` |
| `never-stalls` | equal digests never stall a loop | `iterations_that_change_nothing_stall_the_loop` |
| `check-without-lease` | runners ignore `checking_until` | `two_runners_never_start_an_iteration_twice` (two checks) |
| `no-unique-iteration` | the iteration index not unique | the same (the duplicate insert succeeds) |
| `unreachable-check-fails` | a check that cannot run fails the loop | `a_check_that_cannot_run_pauses_the_loop_and_resuming_goes_on` |
| `anyone-resumes` | anyone may resume a loop | the same (Alice's resume) |
| `viewer-stops-loops` | stopping needs only `ViewThread` | `a_person_pauses_and_stops_a_loop` |
| `stop-leaves-iteration` | a stop does not cancel the running iteration | the same |
| `loop-changeable` | drops the trigger that keeps a loop's prompt, checks and moves | `a_loop_keeps_its_prompt_and_checks` |
| `no-carried-check` | the next iteration is not shown the last check | `every_iteration_starts_fresh_...` |
| `iterations-not-scanned` | `loop_iterations` left out of the stores redaction scans | `redaction_scan::the_scanner_knows_the_stores_the_database_lets_it_redact` |
| `recheck-recorded` | an iteration already recorded is checked again | `a_runner_that_stopped_after_recording_...` |

**What `iterations-as-successors` shows.** The database refused the
successor thread (`threads_loop_shape`), so iteration 2 never started and
the test failed when it read the second request. The proof is that the
schema refuses a successor iteration, not that the test's memory checks
would catch one that got through. Those checks are an empty memory view
and no `predecessor_thread_id`.

## Reproduce

```sh
scripts/lima-dev.sh cargo test --release --locked --offline -j1 \
  --config profile.release.package.hearth-control.opt-level=0 -p hearth-control --test loops
scripts/lima-dev.sh sync
limactl shell fcnest -- bash -lc '. ~/.cargo/env && cd ~/hearth && \
  python3 docs/verification/loops-2026-10-21/run_mutants.py'
```

The VM has 2.4 GB of memory and no swap. With `-j2`, the linker was
killed for lack of memory once during a full run (`dmesg`: oom-kill of
`rustc`), so the runs here use `-j1`.
