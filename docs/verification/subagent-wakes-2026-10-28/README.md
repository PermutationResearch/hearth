# Subagents that wake their parent — 2026-10-28

Source: branch `feat/subagent-wake`, from `slice-2/control-plane` `c013de2`.
The design is in [thread orchestration](../../plans/thread-orchestration.md),
"As built (phase 1)".

## Checks

All test runs were in `fcnest`: Linux, toolroot rustc 1.93.1, private
PostgreSQL 18.6, debug profile, `--features synthetic-provider`, `-j 1`.
The source was the branch's tree, copied in with fresh file times.

| Check | Result |
| --- | --- |
| `cargo test -p hearth-control --test subagent_wakes` | 4 passed; five more repeats, 4 passed each |
| `--lib` and `--test` `subagents`, `fleet_wakeup`, `ahp`, `migrations`, `runtime_role` | all passed (59, 7, 8, 7, 9, 3) |
| `--test eval_configuration` | failed until `CONFIGURATION` recorded the new digest `sha256:41d41e49…`; then passed |
| `--test` `approval_rules`, `changes`, `configuration_reload`, `eval_runs`, `eval_tool_sets`, `goal_runs`, `hybrid_history`, `journal_redaction`, `loops`, `notes`, `optchat_journal`, `renders`, `teammates`, `thread_properties`, `thread_search`, `thread_successors`, `thread_tools`, `threads` | all passed (2 ignored in `optchat_journal`) |
| `--test otel_traces` | 5 passed, 1 failed: `reaching_a_machine_stays_within_its_query_budget`, 34 queries against a budget of 33 |
| `scripts/check-before-commit.sh` and `scripts/eval_verdict_guard.py` | passed |

The `otel_traces` failure predates this branch. The 34 queries it lists
include the `heartbox_sessions` lookup that `3d2606e` added to the reach
path, and none from `subagent_spawns`. The session that held `fcnest`
before this one reported the same count on its own branch.

## After merging `slice-2/control-plane` (`630cba8`)

The branch merged `630cba8` (turn checkpoints) as `2d6fe5f`; the only
conflict was this directory's README entry in `tests/mutations/README.md`.
Recovery's new line moved `fleet-coordinator-wakeup`'s context, so that
patch was regenerated with the same defect (`a361440`).

| Check | Where | Result |
| --- | --- | --- |
| `cargo clippy -p hearth-control --all-targets --keep-going --locked --offline -j 1 -- -D warnings` | macOS, a copy outside `$HOME` with a private `CARGO_HOME` (no ra-jit wrapper) | clean; the library and every test target were checked |
| `--lib` and `--test` `subagent_wakes`, `subagents`, `fleet_wakeup`, `eval_configuration`, `threads`, `turn_checkpoints`, `provider_native_turn_checkpoints`, `migrations`, `ahp`, `runtime_role` | `fcnest`, as above, fresh guest directory | all passed (62, 4, 7, 8, 1, 21, 5, 3, 9, 7, 3) |
| replays of the four proofs above and `fleet-coordinator-wakeup` | `fcnest` | all five caught |

Seven other committed patches do not apply on this tree, and did not apply
on `630cba8` either; another session is regenerating them.

**Not run:**
- the console's Vitest suite, including the new `agents.ready` timeline
  case: neither the Mac checkout nor `fcnest` has the console's
  `node_modules`, and `fcnest` has no Node;
- the full `hearth-control` suite, and any real model.

## Red proofs

Four defects, each replayed in `fcnest` with its test's exact selector: the
defect applied, the test run, the defect reversed. Every one failed with
output matching its `expect`.

| Mutation | Defect | Caught by |
| --- | --- | --- |
| `subagent-wake-waits-for-every-child` | wake whenever the parent is idle, even with a child still running | `waking_subagents_report_together_once_every_one_has_ended`: the wake reported one child as "still working" |
| `subagent-request-id-checked-before-worktree` | skip the `request_id` lookup before the worktree | `a_repeated_request_id_starts_no_second_subagent_or_worktree`: a second worktree appeared |
| `subagent-request-id-names-one-child` | drop `UNIQUE (parent_thread_id, request_id)` from migration 70 | `a_parent_names_each_spawn_request_once`: the second insert was accepted |
| `subagent-wake-recovery-scan` | drop the wake from `recover` | `recovery_wakes_a_parent_whose_control_plane_stopped_before_the_wake`: `recover` returned 0 |

The first replay failed the test at first, but at the reply-text assertion
rather than the one its `expect` named: the early wake listed both children,
one still working, so no second wake followed. The assertion now states the
guarantee ("woken only once every child has ended") and `expect` names it.
The replay was then run again and caught.

**Deviation:** the committed `check` scripts run through `scripts/lima-dev.sh`,
which needs Rust, cargo and PostgreSQL inside the VM. The current `fcnest`
disk has none of those, so the replays used the same selectors and `expect`
with the toolroot's cargo and a private PostgreSQL.
