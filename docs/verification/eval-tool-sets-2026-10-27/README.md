# Tool sets in evals, phases 1–3 (2026-10-27)

**Plan:** [tool sets in evals](../../plans/eval-tool-sets.md), and its
"As built" section for where the code differs from the plan.

**Source:** branch `feat/eval-tool-sets`, from `slice-2/control-plane`
`8be32c3`. The implementation is commit `5653c9f`; the red proofs and this
record are the commit after it.

**Where it ran:** macOS (aarch64). The worktree was outside `$HOME`, built
with plain `rustc` (no ra-jit wrapper or build queue), a debug profile,
`CARGO_INCREMENTAL=0` and `-j 3`. The database was a throwaway PostgreSQL
16.14 cluster (UTF8, `fsync=off`) on a private socket. Nothing ran in
`fcnest`, and the committed `check` scripts, which go through
`scripts/lima-dev.sh`, were not replayed there.

## Checks

| Check | Result |
| --- | --- |
| `cargo clippy -p hearth-control -p hearth-cli --all-targets --keep-going --locked --offline -- -D warnings` | clean |
| `rustfmt --edition 2024 --check` on every changed Rust file | clean |
| `scripts/check-before-commit.sh` on the implementation commit | all hooks passed or skipped; the configuration-digest hook passed |
| `hearth-control` `eval_tool_sets` (new) | 6 passed |
| `eval_gate` | 13 passed (4 new) |
| `eval_runs` | 14 passed (4 new) |
| `eval_graders`, `eval_cases`, `eval_configuration` | 12, 5, 1 passed |
| `skills`, `notes`, `migrations`, `evaluation_funding` | 8, 9, 9, 24 passed |
| `hearth-cli` (unit and integration) | 9 + 7 + 10 + 12 + 9 + 9 + 8 + 6 + 6 passed |
| `python3 -m unittest scripts/test_eval_verdict_guard.py` | 12 passed (1 new) |
| `hearth-control eval candidate` | prints `system`, `view_doc` and a 39-tool `tool_set`, about 23,900 characters serialized |
| `hearth-control eval digest` | `sha256:c6371df7…`, equal to `CONFIGURATION`: no prompt or tool text changed, so no verdict record was needed |

**Not run:**
- `eval_real_model`, which needs a real model, is ignored.
- `tests/heartbox_migration.rs` and `tests/heartbox_sessions_migration.rs`
  fail here, one test each. They expect migration lists from before 64
  (`[61, 62, 63]`), so by inspection they also fail on `8be32c3`.
  `feat/upstream-sync` fixes them. This branch fixes only
  `evaluation_funding_upgrade_preserves_existing_people_and_migration_receipts`,
  which had the same fault and now expects every migration from 63 on.
- The rest of the `hearth-control` suite was not run.

## Red proofs

Each is in `tests/mutations/<name>/`. Every defect was applied to `5653c9f`
and the guarding test was run on the Mac, as the table under "Where it ran"
describes. Each failed with output matching its `expect`, and was reversed
afterwards with `git apply -R`.

| Mutation | Guard | Result |
| --- | --- | --- |
| `eval-tool-set-keeps-thread-selection` | a tool set offers a configured tool only where the thread was offered it | caught |
| `eval-candidate-digest-is-portable` | `code_candidate` sends tools as the code does (`portable_schema`), so it digests to `CONFIGURATION` | caught |
| `eval-grade-as-candidate-only` | `grade_as` translates the candidate's calls only | caught (`within_noise`: the baseline's call passed) |
| `eval-verdict-reuse-keys-grading` | a verdict is reused only for its grading | caught |
| `eval-trim-needs-smaller` | `trim` refuses an equal tool block | caught |
| `eval-recheck-once` | a stale verdict is rechecked once | caught |
| `eval-guard-trim-needs-smaller` | the verdict guard refuses a `trim` record without a smaller tool block | caught (host Python) |

The first replay of `eval-grade-as-candidate-only` failed at an earlier
assertion than its first `expect` named: the run itself failed
(`within_noise`). That is the defect's real effect, so `expect` now names
it, and a second replay matched.

## Environment notes

- A cluster made by `initdb` under `LC_ALL=C` is `SQL_ASCII`. There,
  `length()` counts bytes, and `a_reason_longer_than_a_result_keeps_is_cut_to_fit`
  fails on the 3-byte `…`. Create test clusters with
  `-E UTF8 --locale=C`.
- A Unix socket path longer than 103 bytes is refused, so the cluster's
  socket directory sits under `/tmp`, not in the scratchpad.

## What this does not establish

- **The tool sets' effect on any model.** Every model here was scripted.
  Measuring real tool use needs the hand-written suite and a hosted model
  (plan, "Blocked or open").
- **Migration 65 in a shared database.** It ran in fresh test databases
  only. The unmerged `feat/upstream-sync` also numbers a migration 65.
