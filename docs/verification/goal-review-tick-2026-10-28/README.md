# Goal runs: the review starts with the report — 2026-10-28

Source: branch `fix/goal-review-same-tick`, from `slice-2/control-plane`
`642ed78`. The design is in [boards and goal waves](../../plans/boards-and-goal-waves.md),
"As built (phase 2)".

## The failure

`tests/goal_runs.rs` `a_review_proposes_the_next_goal_and_the_run_waits_for_a_person`
failed in `fcnest` on `e1550ab` (the goal-runs merge) and on `642ed78`. Its
assertion at line 418 found the run `running`/`review` where it expected
`waiting`/`decide`. The test was written with goal runs but never ran: macOS
has no `/usr/bin/setpriv`, and the [goal-runs record](../goal-runs-2026-10-28/README.md)
lists it under "Not run".

## Cause

The plan's runner step 3 "reserves the review's tokens and starts the
review". `check_wave` only reserved them and set the stage to `review`. The
review thread started on the runner's next tick. So the test's first
`advance` checked the wave and posted the report, and its second started
the review, which ran and ended. Nothing moved the run to `decide` after
that, and the run stayed `running`/`review`. A loop's `check_iteration`
already starts the next iteration in the tick that records the last, and
the test expected the same here.

## Fix

`check_wave` takes the control plane. After it commits the report and the
review's reservation, it reloads the run. If the run is still `running` in
stage `review`, it starts the review then. A run that a stop settled in
between is left alone. Starting it is the same `start_review` the next tick
used to call, so its refusals and its retry on a later tick are unchanged.
The unique `(run, wave, role)` still refuses a second review from another
runner. With the fix, one tick checks the wave, posts the report and starts
the review. The first tick after the review ends leaves the run waiting for
a person.

## Checks

| Check | Where | Result |
| --- | --- | --- |
| `cargo test -p hearth-control --test goal_runs -- --test-threads=1` | `fcnest`: Linux 7.0.0-38, toolroot rustc 1.93.1, private PostgreSQL 18.6, debug profile, `-j 2` | 7 passed, including the review test |
| `cargo clippy -p hearth-control --all-targets --keep-going --locked --offline -j 2 -- -D warnings` | macOS, rustc 1.99, a copy outside `$HOME` (no ra-jit wrapper) | clean |
| `git apply --check` of the four existing goal-runs defects | macOS | all four still apply |

## Red proof

`tests/mutations/goal-review-starts-with-the-report/`. The defect removes
the review's start from `check_wave`, which is the behaviour before the
fix. In `fcnest`, with the defect applied, the exact test failed (status
101) at `goal_runs.rs:418` with
`left: (Some("running"), Some("review"))`. That matches `expect`, and it is
the failure seen on `e1550ab`. The defect was reversed afterwards, and the
guest's `goals.rs` hashed the same as the fixed tree's.

**Deviation:** the committed `check` runs through `scripts/lima-dev.sh`,
which needs Rust, cargo and PostgreSQL inside the VM. The current `fcnest`
disk (the Ubuntu 26.04 candidate) has none of those. The replay used the
same test selector and `expect`, with the toolroot's cargo and a private
PostgreSQL, in a debug build. The `check` script itself has not run.

## Not run

- The committed `check` script through `scripts/lima-dev.sh`, for the
  reason above.
- The other four goal-runs replays in `fcnest`, and the rest of the
  `hearth-control` suite. Only `goals.rs` changed.
