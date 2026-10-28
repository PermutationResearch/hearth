# Boards and goal waves, phase 2: goal runs (2026-10-28)

**Plan:** [boards and goal waves](../../plans/boards-and-goal-waves.md), and
its "As built (phase 2)" section.

**Source:** branch `feat/goal-runs`, from `slice-2/control-plane`
`2c2f8c2`.
- `4b78b06` is the implementation.
- The commit after it holds the red proofs, a deterministic version of the
  concurrent-accept test, and this record.

**Where it ran:** macOS (aarch64), plain `rustc` in a worktree outside
`$HOME`, a debug profile, `-j 3`. The database was a throwaway PostgreSQL
16.14 cluster (UTF8) with the `hearth_app` role. Nothing ran in `fcnest`.

## Checks

| Check | Result |
| --- | --- |
| `tests/goal_runs.rs` (new) | 6 passed. 1 failed: `a_review_proposes_the_next_goal_and_the_run_waits_for_a_person` stops at `/usr/bin/setpriv`, which macOS lacks; it is a Linux test (below) |
| `boards`, `configuration_reload`, `eval_cases`, `eval_runs`, `integrity`, `migrations`, `redaction_runs`, `routines`, `runtime_role`, `skills`, `teammates`, `threads` | 6, 6, 5, 14, 4, 9, 10, 9, 3, 8, 11 and 21 passed |
| `approval_rules` | 16 passed, 4 failed at `setpriv` |
| `otel_traces` | 4 passed, 2 failed. One fails at `setpriv`. The other is `reaching_a_machine_stays_within_its_query_budget`: 34 queries, budget 33. None of the 34 queries reads a table this change adds; they are all on the machine-reach path. **Not compared with the base commit**, so this record does not say whether it fails there too |
| `cargo clippy -p hearth-control --all-targets --keep-going --locked --offline -- -D warnings` | clean |
| `scripts/check-before-commit.sh` on `4b78b06` | passed, including the migration-number and guarded-table hooks; the commit was gated on its exit status |

## Red proofs

Each is in `tests/mutations/<name>/`. Every defect was applied to `4b78b06`
and its guarding test in `tests/goal_runs.rs` was run on the Mac. Each
failed with output matching its `expect`, and was reversed afterwards.

| Mutation | Guard | Result |
| --- | --- | --- |
| `goal-wave-needs-a-decision` | no wave starts until a person accepts its goal. The defect makes starting a run accept its own goal and removes the database check | caught: the run was `running`/`wave` before any decision |
| `goal-thread-db-refuses-unaccepted-wave` | the database refuses a wave no person's decision accepted | caught |
| `goal-accept-locks-the-run` | two acceptances at once: one wins, one reservation | caught, after the test was made deterministic (below) |
| `goal-accept-needs-passed-checks` | a goal that failed a check is never accepted | caught |

The first replay of `goal-accept-locks-the-run` was **not** caught: the
test's two "concurrent" acceptances never overlapped. The test now holds
the board's row lock while both acceptances read the run, then releases
it. It passes with the run lock and fails without it ("one acceptance
wins").

## Not run

- **Linux:**
  - the review cycle in `goal_runs`: wave, exit check, report, review,
    proposal, and the run waiting for a person;
  - `loops`, `approval_rules` and `otel_traces` in `fcnest`;
  - the VM replay of the committed `check` scripts.
- **The base commit's `otel_traces` query budget,** for comparison.
- **The rest of the `hearth-control` suite.**
- **Phases 3 and 4** (goal grants and the console), which are not built.
