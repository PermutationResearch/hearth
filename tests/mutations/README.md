# Regression mutations

Each directory is a committed red proof: the test that guards an invariant fails
when the guard is removed. `scripts/regression-mutation-check.sh` (copied
unchanged from Company OS) replays them. The `check` must pass on the clean tree
and fail with `defect.patch` applied, with output matching `expect`. The patched
files are restored afterwards with `git apply -R`.

| File | Contents |
| --- | --- |
| `defect.patch` | One deliberate bug, as `git diff` output. Keep it to the line the test protects. |
| `check` | Shell commands, run from the repository root, that run only the guarding test. Rust checks go through `scripts/lima-dev.sh` (the Lima VM `fcnest`), never cargo on the Mac. Each check refuses a run that executed zero tests. |
| `expect` | Extended regex the failing output must match, so a compile error or crash is not counted as a catch. |

```sh
bash scripts/regression-mutation-check.sh --list
bash scripts/regression-mutation-check.sh NAME...   # selected mutations
bash scripts/regression-mutation-check.sh           # all; the Rust ones take one VM build each way
```

The script refuses to patch a file with uncommitted changes. While Hearth's work
is uncommitted, replay the mutations in a committed snapshot of the working tree
instead; `docs/verification/proof-tooling-2026-10-20/` records how.

| Mutation | Guard | Runs on |
| --- | --- | --- |
| `authz-owner-actions-need-owner` | `authorize()` keeps resize, clone, share, configure and delete owner-only | VM |
| `uncertain-call-never-rerun` | a call cut short by a control-plane restart becomes `uncertain` and never runs again | VM |
| `model-calls-finish-once` | the `model_calls` trigger refuses changes to a finished ledger row | VM |
| `identity-writes-never-follow-symlinks` | identity files written into a guest disk replace guest symlinks instead of following them | VM |
| `thread-budget-stops` | a thread that used its token budget stops before the next model call | VM |
| `ledger-guard-refuses-new-columns` | `scripts/ledger_column_guard.py` refuses a new column on a column-list guarded table | host |
| `migration-guard-refuses-unlisted-files` | `scripts/migration_number_guard.py` refuses a migration `db.rs` does not list | host |
| `gitleaks-test-key-allowlist-stays-narrow` | the test-key allowlist in `.gitleaks.toml` hides only private keys | host |

Add one when a fix's regression test proves itself red: make the defect, save
`git diff -- <file> > defect.patch`, undo it with `git apply -R defect.patch`, and
run `bash scripts/regression-mutation-check.sh <name>`. A mutation that stops
applying after a refactor is reported as BROKEN; regenerate it against the new code.
