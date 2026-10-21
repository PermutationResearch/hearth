# Regression replays remade (2026-10-21)

Two of the eight committed replays in [`tests/mutations/`](../../../tests/mutations/README.md)
had stopped applying, so `scripts/regression-mutation-check.sh` reported them
BROKEN. Their tests still existed and still guarded the rule; the code each
patch edits had moved.

| Replay | Why it stopped applying | Remade defect |
|---|---|---|
| `uncertain-call-never-rerun` | `b04988b` (the replay rule) rewrote the comment under the `"running"` arm in `threads/calls.rs` | The same: `"running" if false =>`, so a call cut short by a restart takes the normal path and runs again |
| `thread-budget-stops` | `7044d9e` moved the budget query into `budget_refuses`, which follows parents and predecessors and counts the next call's prompt | The same idea: `AND false` on its condition in `threads/run.rs`, so a spent budget never refuses |

Each patch was made by editing the file, saving `git diff -- <file>`, and
undoing it with `git apply -R`, as the replay README says. The check and
expect files are unchanged.

## Result

At `fc2631f` plus the two new patches, run in the Lima VM `fcnest` through
`scripts/lima-dev.sh`:

```text
$ bash scripts/regression-mutation-check.sh uncertain-call-never-rerun thread-budget-stops
CAUGHT    uncertain-call-never-rerun
CAUGHT    thread-budget-stops
regression-mutation-check: all 2 defects caught

$ bash scripts/regression-mutation-check.sh
CAUGHT    authz-owner-actions-need-owner
CAUGHT    gitleaks-test-key-allowlist-stays-narrow
CAUGHT    identity-writes-never-follow-symlinks
CAUGHT    ledger-guard-refuses-new-columns
CAUGHT    migration-guard-refuses-unlisted-files
CAUGHT    model-calls-finish-once
CAUGHT    thread-budget-stops
CAUGHT    uncertain-call-never-rerun
regression-mutation-check: all 8 defects caught
```

A replay counts as caught only when its check passes on the clean tree, then
fails with the patch applied and its output matches `expect`. The script
restored every patched file and, as it does on success, removed its logs; the
output above is what it printed.

**Not covered:** the four recorded mutants (outside `tests/mutations/`) whose
target text is gone are unchanged; they are dated evidence, listed in
[`ARCHITECTURE.md`](../../ARCHITECTURE.md#where-each-guarantee-is-enforced).
