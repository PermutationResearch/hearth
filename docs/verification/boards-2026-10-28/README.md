# Boards and goal waves, phase 1: boards (2026-10-28)

**Plan:** [boards and goal waves](../../plans/boards-and-goal-waves.md), and
its "As built (phase 1)" section.

**Source:** branch `feat/boards`, from `slice-2/control-plane` `2d6498a`
(the plan, with decisions B-D1 to B-D5 approved). The implementation is
commit `ae424f3`; the red proofs and this record are the commit after it.

**Where it ran:** macOS (aarch64), plain `rustc` in a worktree outside
`$HOME`, a debug profile, `-j 3`. The database was a throwaway PostgreSQL
16.14 cluster (UTF8) with the `hearth_app` role created as
`tests/runtime_role.rs` asks. Nothing ran in `fcnest`.

## Checks

| Check | Result |
| --- | --- |
| `tests/boards.rs` (new) | 6 passed |
| `integrity`, `journal_redaction`, `migrations`, `redaction_runs` | 4, 10, 9 and 10 passed |
| `runtime_role` | 3 passed, after creating `hearth_app`. Its grants test covers the new tables' append-only guards |
| `redaction_scan` | 10 passed, 2 failed at `/usr/bin/setpriv`, which macOS lacks |
| `loops` | 1 passed, 9 failed at `/usr/bin/setpriv`; they fail the same way on the base commit |
| `cargo clippy -p hearth-control --all-targets --keep-going --locked --offline -- -D warnings` | clean |
| `scripts/check-before-commit.sh` on `ae424f3` | all hooks passed or skipped, including the migration-number and guarded-table hooks |

The first commit of the implementation went through with `threads/mod.rs`
unformatted. The check's exit status was hidden by a pipe, and no git hook
ran in this worktree. The file was formatted and the commit amended before
anything else built on it.

## Red proofs

Each is in `tests/mutations/<name>/`. Every defect was applied to `ae424f3`
and its guarding test in `tests/boards.rs` was run on the Mac with `cargo`.
Each failed with output matching its `expect`, and was reversed afterwards.

| Mutation | Guard | Result |
| --- | --- | --- |
| `board-post-takes-the-head-lock` | concurrent posts wait for the board's row lock | caught. Without the lock, posts read a stale number and the head guard refused them (`a board's head moves only with a post`), so some posts failed |
| `board-refuses-the-101st-post` | the database refuses a 101st post, whoever inserts | caught. Only a column check stopped it, with another message |
| `board-post-links-the-one-before` | each hash covers the hash before it | caught by `integrity::verify` |
| `board-head-moves-only-with-a-post` | the head moves only through the chain trigger | caught. The owner's direct update succeeded |
| `board-redaction-is-recorded` | a redaction is recorded, so verify tells it from tampering | caught. Verify reported the redacted post as changed |

## Not run

- **The Linux suites,** which need `setpriv`: `loops` and `redaction_scan`
  in `fcnest`.
- **The VM replay** of the committed `check` scripts.
- **The rest of the `hearth-control` suite.**
- **Phases 2–4** (goal runs, grants and the console), which are not built.
