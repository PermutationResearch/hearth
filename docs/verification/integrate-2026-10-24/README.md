# Integration candidate `integrate/2026-10-24` (2026-10-24)

**Asked:** put the repair (`fa365ce`) and the branches built on it into one
linear candidate, test it in fcnest, and push or deploy nothing until the
owner says so.

## What is in it

Each branch was cherry-picked in this order, on `fa365ce`:

| Branch | Tip | Commits |
| --- | --- | --- |
| `feat/approval-rules` | `64d0cd1` | 9 |
| `feat/ask-tool` | `63d492f` | 2 |
| `feat/todo-states` | `73aa7f1` | 2 |
| `fix/machine-card-unknown-label` | `4b73de1` | 1 |
| `feat/readonly-commands-on-repair` | `5be140c` | 1 |

Integration commits on top:
- `dee7e42` remakes three replays;
- `a3d30a3` fixes a clippy finding;
- `8c1028d` records the eval exemption;
- this note.

## Conflicts

- **`threads/calls.rs`, the approval notification.**
  - The title comes from the ask tool: "has a question for you" for `ask`.
  - The body is the question for `ask`. For any other tool it is approval
    rules' body, which starts with "Held by the team's rule #N" when a rule
    holds the call.
  - Both `pending["rule"]` and `waiting["rule"]` are kept for every tool.
- **`ThreadView.tsx`:** both imports are kept. The question card takes the
  composer's place for a waiting `ask`. Every other waiting call gets the
  approval card, with its rule line.
- **`tools.rs`:** both imports are kept (`approval_rules` and
  `pinned_group_script`).
  - `pinned` is decided after `tools::decide` has ruled out refuse and
    wait, so a read runs pinned only when nothing holds it.
- **The docs:**
  - the replay count in `ARCHITECTURE.md` is now one hundred and
    twenty-five;
  - the tables in `tests/mutations/README.md` are joined.

**Checked:**
- Every line each branch changed in the shared files is in the result,
  except the two notification lines combined above.
- All 125 `defect.patch` files apply.

## What the combined run found

- **Three replays had stopped applying** after `feat/approval-rules` moved
  their context:
  - `console-sidebar-icons-distinct`, where the icon table gained Rules;
  - `skills-manage-needs-a-team-admin`, where `authorize` gained
    `ManageApprovalRules`;
  - `tasks-updates-run-unasked-in-ask`, where `Admission` now follows
    `needs_approval`.

  Each defect was made again on this tree (`dee7e42`).
- **Strict clippy** refused a needless borrow in the read-only rebase's new
  test, `thread_tools.rs:406` (fixed in `a3d30a3`).
- **`eval_configuration` failed.**
  - The ask tool and the todo tool's `dropped` and `detail` changed the
    configuration digest from `sha256:3bf704f3…` to `sha256:73e19775…`, and
    neither branch updated the record.
  - The owner chose an exemption under their name (`8c1028d`), and
    `scripts/eval_verdict_guard.py --range fa365ce HEAD` passes.

## Owner decisions, 2026-10-24

- **An exemption, not a paid `improve` eval,** for the new tool and new
  parameters.
- **Commands an allow rule lets through keep the session's `PATH`.**
  - An earlier relayed decision said to pin them. The owner reversed it
    after seeing the consequence: with the pinned `PATH`, an allow rule for
    `cargo test` or `npm test` finds nothing outside
    `/run/current-system/sw/bin`, `/usr/bin` and `/bin`.
  - Only a call that runs unasked because it reads is pinned.

## Results

**Environment:**
- fcnest, with the tree synced by `scripts/lima-dev.sh`;
- `--release`, with `hearth-control` at `opt-level=0`;
- `-j 1`, `--no-fail-fast`, and `-p` for each crate.

**Commits:** the suites ran on `a3d30a3`. `8c1028d` changes only
`docs/verification/evals`, so on it `eval_configuration` ran again.

| Run | Targets | Passed | Failed | Ignored |
| --- | --- | --- | --- | --- |
| clippy `--workspace --all-targets --keep-going -D warnings` | | exit 0 | | |
| `hearth-cli` | 6 | 45 | 0 | 0 |
| `hearth-control` | 109 | 677 | 1 (`eval_configuration`) | 15 |
| `eval_configuration` on `8c1028d` | 1 | 1 | 0 | 0 |
| `hearth-control --features synthetic-provider`, the 10 gated targets | 10 | 103 | 0 | 1 |
| console `npm run typecheck` | | exit 0 | | |
| console Vitest | 36 files | 307 | 0 | |

**Red proofs, on `8c1028d`.** For each replay below:
- its `defect.patch` was applied and its `check` run;
- it counts as caught when the check failed and its output matched
  `expect`;
- the clean side of each check is the passing suites above.

| Replays | Run | Caught |
| --- | --- | --- |
| patching a file that two or more branches changed | 22 | 22 |
| patching any other file this candidate changed | 38 | 38 |
| the read-only rebase's mutants (`mutants.py`) | 4 | 4, red at the expected test |

**One proof ran in its in-VM form.** `unprivileged-roster-receipt-required`
is one of the repair's in-VM proofs, and its `check` refuses to start
outside Linux. Its command was therefore run in fcnest through
`scripts/lima-dev.sh cargo`, with the defect applied and the release flags
above. It failed at `people_accounts.rs:375` and matched `expect`.

**Harness note:** the first pass marked
`console-question-replaces-approval` as missed. That was the harness's own
pipe: `grep -q` stopped at its first match and `perl` died of SIGPIPE under
`pipefail`. The log showed the intended test failing with the expected
text. It was run again with the output written to a file first, and it was
caught.

## Not covered

- **65 of the 125 replays were not rerun.** They patch only files this
  candidate does not change. OMP fix ran the repair's 96 on the repair
  candidate.
- **The `hearth-host` suite was not run.** This candidate changes no
  `hearth-host` file.
- **No physical host or real guest:**
  - the tests ran in a nested Lima VM;
  - `hearth-control` ran at `opt-level=0`.
- **A known gap from approval rules:** a deny rule on `ask` added while a
  question waits does not stop the answer, because `Threads::answer` does
  not decide again.
- **omp's native-prompt work** (uncommitted in `~/hearth`) is not included.
- **Nothing is pushed or deployed.**
