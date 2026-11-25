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

## Read-only commands: shortened long options — 2026-11-07

`read-only-long-option-abbreviations` guards `read_only::program`: an argument
that is a prefix of a refused long option is refused like the full name,
because getopt_long accepts any unambiguous prefix. Before the fix,
`sort --out=F` wrote a file and `sort --compress=sh` ran a program in `ask` mode
with no approval (security review, 2026-11-07). The same change refuses a
refused short flag inside a group: `base64 -Do out` wrote `out` (checked on
macOS) and `rg -iz` ran a decompressor. `rg` 15.2 rejects shortened long flags,
so its prefix cases only make it more cautious. The defect removes the prefix
comparison. Tests ran natively on macOS against `96164af9`: without the fix,
3 of 12 failed (prefixes) and then 2 of 12 (groups); with it, 12 of 12 passed.
The defect was replayed natively on the committed tree with the check's test
selector and caught (one test ran, exit 101, `expect` matched). The VM `check`
has not been replayed. The grouped-flag change has no proof of its own here.
`read_only.rs` and `tests/read_only_commands.rs` are identical on `96164af9`
and on `5777d1dd`, where this was cherry-picked.

## Approval path — 2026-11-19

`tests/mutations/approval-path-*` patch `crates/hearth-approval`, the typed path a
tool call takes to a permit ([what is proved](../../docs/verification/approval-path.md)).
Each check runs one Kani harness through `scripts/gate-approval-path.sh --harness`,
so a catch is Kani failing the proof, not a test failing. They need Kani and no VM:
the crate has no dependencies. Replay them with `scripts/gate-approval-path.sh`.

`approval-path-trigger-and-typed-steps-agree`, `approval-path-auto-is-not-a-grant-in-ask`
and `approval-path-replay-refuses-a-start-without-approval` are ordinary Rust red proofs
for `crates/hearth-control/tests/approval_path.rs`, with checks through the Lima VM. On
2026-11-20 the VM was in use by another session, so all three were replayed natively on
the committed tree with the checks' test selectors and caught. The VM checks have not
been replayed.

`approval-path-turn-end-cancels-are-journaled` (2026-11-21) guards `Threads::finish`:
each call a turn's end cancels gets a `tool.cancelled` event before the turn's own end.
The defect keeps the cancel and drops the events, which is how it was before.

## Approval trace check — 2026-11-21

`tests/mutations/approval-conform-*` patch the trace check
(`scripts/approval_trace.py`) or the model, and each check runs one known journal
through `scripts/approval-conform.sh`: TLC on the Mac, no VM. The defects: a start's
arguments not compared with the proposal; its `class` ignored; a person's approval not
read as the model's gated start; the model's turn end not journaling cancels.
`scripts/gate-approval-conform.sh` replays them. On 2026-11-21 all four were caught
on the committed tree. The first version of the argument defect did nothing
(`if False and A or B` still raised on `B`) and survived; it was replaced.

## Approval-flow model — 2026-11-05

`tests/mutations/approval-flow-*` patch `docs/formal/ApprovalFlow.tla`, not Hearth's
code: they show that an invariant can fail, not that the Rust holds it. Replay them
with `scripts/gate-approval-flow.sh`, which needs Java and no VM.

`tests/mutations/turn-end-*` patch the Rust: they guard `Threads::finish` settling a call
left `running` ([decision log](../../docs/decisions/approval-flow-spec.md)). Both were
caught on fcnest.

## Published apps and anonymous visitors — 2026-11-04

`tests/mutations/hosting-visitor-*`, `hosting-connection-budget-is-taken` and
`mcp-link-follows-the-pages-rule` guard the fixes in
[the decision log](../../docs/decisions/github-actions-runner.md). All four were caught
natively with `HEARTH_ACTIONS_CARGO` naming a plain cargo. None has run through the
default Lima path.

## GitHub Actions runner, piece 0 — 2026-11-04

`tests/mutations/actions-*` guard the scale set client, its ledger and the job
gate ([plan](../../docs/plans/github-actions-runner.md)). Replay them with
`scripts/gate-actions.sh`, where `HEARTH_ACTIONS_CARGO` can name a plain cargo,
because neither crate has a Linux-only dependency.

## Console UX pass — 2026-10-31

The console's approval card now asks in words (`approvalQuestion`) and the
machine page shows one section per tab, so two console proofs were remade
with the same defects and replayed with Vitest in the test VM, each caught:
`console-rules-held-call-names-its-rule` (the rule line dropped from the
approval card) and `console-checkpoints-need-the-restore-right` (the
Checkpoints tab offered without the restore right; its test now asks for
`#checkpoints`).

## Port previews — 2026-10-31

Six proofs guard [`expose_port`](../../docs/plans/machine-aware-tools.md#slice-3-as-built-2026-10-31)
(control, with a test database and sshd; `tests/previews.rs`):

- `preview-never-forwards-hearth-cookies` (T9): the guest's server gets the
  page's own cookies, never `hearth_session` or the preview cookie.
- `preview-cookie-opens-only-its-preview` (T10): one preview's cookie opens
  no other preview's host.
- `preview-refused-after-expiry` (T10).
- `preview-refused-after-revocation` (T10).
- `preview-rechecks-access-per-request` (T11): someone removed from the team
  is refused at their next request.
- `preview-entry-code-works-once`.

[Record](../../docs/verification/expose-port-2026-10-31/README.md).

`expose_port` (d69785f) moved the context of two older proofs, which were
remade with the same defects after it merged and replayed in the test VM:
`console-checkpoints-need-the-restore-right` (Vitest) and
`trial-recovery-deletes-the-copy`. Each passed on the clean tree and was
caught with its defect. A third, `render-tool-offered-only-with-a-renderer`,
is remade on `feat/desktop-driver`, whose change edits the same lines.

## Remade replays — 2026-10-31

Two patches no longer applied on slice-2 (`658810e`, still true at `87fae29`)
because the code around their guards had changed. Both guards still exist, so
each patch was made again with `git diff` as the same defect against `87fae29`.
The checks and `expect` files are unchanged. All 287 patches apply on `87fae29`.

| Mutation | Defect | Why the old patch failed |
| --- | --- | --- |
| `restore-never-adopts-a-leftover-clone` | a leftover `.restoring` clone of any snapshot is adopted (`Some(_) => {}`) | the `None` arm above it now calls `clone_volume` instead of `zfs clone` |
| `todo-text-counts-characters` | the task text limit counts bytes (`len()`) | `412f3fc` made the length test share its `if` with the line-break test |

How each ran. Both ran on hearthtest (Ubuntu 26.04, aarch64) in a `git archive`
of `87fae29` with the new patches, without `scripts/lima-dev.sh` (its default
VM, `fcnest`, is retired): each check's own cargo arguments ran directly with
`--release` and the shared `~/hearth-target`, because the Mac was short of disk
for a cold debug build.

- **`restore-never-adopts-a-leftover-clone`, caught.** The baseline ran one test
  and passed. The defect failed with `restore … of alpha swapped in another
  checkpoint than …; inspect it`.
- **`todo-text-counts-characters`, caught** (`-j1`). The baseline ran one test
  and passed. The defect failed at `progress.rs:205` with `the limit counts
  characters, not bytes`.

These commits were rebased onto slice-2 `13c4955` before merging. Both guarded
files are unchanged between `87fae29` and `13c4955`, so the replays were not
repeated. On `13c4955`, 290 of 291 patches apply: `usage-keeps-last-pool-figure`
stopped applying when `f6a267c` rewrote `service/usage.rs`, and is not remade
here.

`usage-keeps-last-pool-figure` was remade afterwards on `c69d80e`: the same
defect (`pool_available_bytes = $3`, so a report without the figure erases the
last one), now inside the `UPDATE … RETURNING cpu_recent` that `f6a267c` added.
On hearthtest the baseline ran its one test and passed, and the defect was
caught (exit 101, `assertion \`left == right\` failed` in `machine_usage.rs`).
All 291 patches apply on `c69d80e` with it.

`render-tool-offered-only-with-a-renderer` was remade on `57d1212` when
`integration_run` became offered only with a factory: the new `if` right after
the renderer's broke the patch's trailing context. The defect is unchanged
(`renderer.is_some() || renderer.is_none()`). On hearthtest the baseline passed
and the defect was caught (exit 101, `no renderer is configured, so the tool is
not offered`). At that historical checkpoint, all 295 patches applied with it and the three new proofs. At `66e8730`, the inventory is 310 immediate replay directories; `console-question-replaces-approval` no longer applies. An applicability check of all 310 patches found this one stale; no replay was executed in this reconciliation.

## Remade replays — 2026-10-28

Seven patches no longer applied on slice-2 (`c013de2`) because the code around
their guards had changed. Every guard still exists, so each patch was made again
with `git diff` as the same defect against the current code. The checks are
unchanged and one `expect` changed. All 198 patches apply on slice-2 `d45572c`.

| Mutation | Defect | Why the old patch failed |
| --- | --- | --- |
| `authz-owner-actions-need-owner` | the owner-only arm of `authorize()` asks for `MachineRole::Editor` | `626fb16` added `Action::RestoreMachine` to that arm, which is now one line |
| `configuration-tools-stay-selected` | `specs_for` loses the whole `configuration["tools"]` filter, as before | a `thread.goal_run_id` block was inserted above it (the old patch also lacked its `diff --git` and `index` lines, which did not stop it applying) |
| `eval-loads-in-every-arm` | only the candidate arm loads a skill | same line; the lines around it changed |
| `library-refuses-uncached-queries` | `open_run` calls `query_opt` on the raw `tokio_postgres::Client` through `(**client)` | same line; the lines around it changed, and `cd85f93` changed its query again |
| `console-board-column-from-state` | the board places a card by `ready` and `status` instead of `state` | same line; the lines around it changed |
| `console-rules-only-admins-write` | any member may change rules | same line; the lines around it changed |
| `console-sidebar-icons-distinct` | Tasks, Notes and Skills fall back to `House`, Your notes to `Shield` | `ACCOUNT_ICON` gained `Wallet` |

`console-board-column-from-state` now expects
``Unable to find role="region" and name `/^In progress/` `` instead of
`#2 task 2`. Since `5bb444c` the board hides empty columns and calls the
Claimed column "In progress", so with the defect that column is empty, hidden,
and the test fails when it looks it up. The test for
`console-rules-only-admins-write` gained a suffix ("…, with nothing to
change"); its `-t` selector and `expect` still match, so both were kept.

How each ran. The console and Rust test replays ran as `c7d8a40`, on
`c013de2`. The clippy replay ran on `1e4176c`, on `d45572c`, after its patch
was made again:

- **Console (3), caught on macOS.** `scripts/regression-mutation-check.sh` with
  `REGRESSION_MUTATIONS_DIR` set to copies whose `check` runs
  `npm --prefix web/console test --` in place of
  `bash scripts/lima-dev.sh npm test --`, with a review copy's `node_modules`
  (Vitest 5.0.5). Selectors and `expect` are unchanged. Each baseline ran one
  test. The defects failed with: the `In progress` lookup above; ``Found
  multiple elements with the role "button" and name `/Remove rule/` `` at
  `tests/rules.test.tsx:185`; and `sidebar links that share an icon`, listing
  `Tasks`, `Notes` and `Skills` as `lucide-house`.
- **Rust tests (3), caught in `fcnest`.** The script ran in a committed
  snapshot. A shim stood in for `scripts/lima-dev.sh` and ran each check's own
  cargo arguments with the toolroot's rust 1.93 against a private
  PostgreSQL 18.
- **`library-refuses-uncached-queries`, caught on macOS.** The `fcnest`
  toolroot has no clippy, so the script ran on the Mac in a copy outside
  `$HOME`. A shim stood in for `scripts/lima-dev.sh` and ran the check's own
  cargo arguments with stable clippy 0.1.99, a private `CARGO_HOME` and the
  machine build queue.

Between `c013de2` and `d45572c`, slice-2 leaves `specs_for` and the other five
patched files unchanged; in `threads/mod.rs` it changes only other functions
and `open_run`'s query. The other six replays were not repeated on `d45572c`.

## Machine reach: one Heartbox probe — 2026-10-28

One proof guards the reach's query budget: `reach-reads-heartbox-bindings-once`
(VM cargo check). Its defect reads a machine's standalone Heartbox session and
its fleet environment in two statements again, and a wake makes 34 queries
(budget 33). It and `reach-stays-within-its-query-budget` were caught in
`fcnest` with the checks' selector and `expect`, through the toolroot's cargo
rather than `scripts/lima-dev.sh`
([record](../../docs/verification/reach-query-budget-2026-10-28/README.md)).

## Subagent wakes — 2026-10-28

Four proofs guard [thread orchestration](../../docs/plans/thread-orchestration.md),
phase 1: `subagent-wake-waits-for-every-child`,
`subagent-request-id-checked-before-worktree`,
`subagent-request-id-names-one-child` and `subagent-wake-recovery-scan`
(VM cargo checks). All four were caught in `fcnest` with each check's
selector and `expect`, through the toolroot's cargo rather than
`scripts/lima-dev.sh` ([record](../../docs/verification/subagent-wakes-2026-10-28/README.md)).

## Turn checkpoints — 2026-10-28

Nine proofs guard [turn checkpoints](../../docs/plans/turn-checkpoints.md):
`turn-checkpoint-precedes-the-gateway`,
`builtin-turn-checkpoints-before-the-model`, `turn-checkpoints-are-opt-in`,
`failed-checkpoint-is-journaled`, `retired-checkpoint-is-not-restored`,
`failed-release-is-retried` (cargo checks with a test database),
`retention-keeps-the-newest`, `retention-spares-young-orphans` (lib unit
tests of the retention planner) and `release-needs-the-published-guid`
(host, FakeSys). The same change moved the lines
`checkpoint-needs-a-live-lease-before-the-snapshot` and
`checkpoint-publication-needs-an-unmoved-journal-head` patch, so both were
regenerated. [Record](../../docs/verification/turn-checkpoints-2026-10-28/README.md).

## Undoable restore — 2026-10-28

Thirteen proofs guard [undoable restore](../../docs/plans/undoable-restore.md).

- Host (FakeSys):
  - `restore-keeps-the-replaced-disk`
  - `restore-retry-makes-no-second-swap`
  - `restore-never-adopts-a-leftover-clone`
  - `kept-disk-drop-needs-retired-checkpoints`
  - `kept-disk-drop-promotes-its-clone-first`
  - `machine-delete-drops-kept-disks`
- Control, lib unit tests:
  - `retention-spares-held-snapshots`
  - `retention-drops-only-spent-kept-disks`
  - `preview-lists-calls-that-reach-outside`
- Control, with a test database:
  - `restore-publishes-the-replaced-head`
  - `restore-preview-needs-the-restore-right`
- Console (Vitest):
  - `console-checkpoints-need-the-restore-right`
  - `console-restore-lists-what-it-cannot-undo`

The same change rewrote the code that seven earlier proofs patch, so they
were regenerated with the same defects:
- `checkpoint-of-a-running-disk-is-crash-consistent`
- `checkpoint-retry-returns-the-snapshot-taken`
- `failed-release-is-retried`
- `release-needs-the-published-guid`
- `restore-needs-the-published-guid`
- `restore-refuses-a-disk-resized-since`
- `retention-spares-young-orphans`

[Record](../../docs/verification/undoable-restore-2026-10-28/README.md).

## Render snapshots: the console frame — 2026-10-28

Three proofs guard step 4 of the [snapshot plan](../../docs/plans/html-render-static-snapshots.md):
`console-static-frame-grants-no-scripts`,
`console-static-frame-follows-the-scheme` and
`console-static-frame-fits-the-phone` (VM Vitest checks of
`tests/render-frame.test.tsx`). All three were caught on macOS, the first
two again after the phone drawing changed the frame (patches regenerated);
their VM `check` scripts have not been replayed
([record](../../docs/verification/render-snapshot-console-2026-10-28/README.md),
[phone](../../docs/verification/render-snapshot-phone-2026-10-28/README.md)).

## Render snapshots: publication and serving — 2026-10-28

Three proofs guard step 3 of the [snapshot plan](../../docs/plans/html-render-static-snapshots.md)
(P4, P5): `render-page-kept-only-after-it-is-drawn`,
`render-snapshot-rechecked-when-served` and
`render-tool-offered-only-with-a-renderer` (VM cargo checks of
`hearth-control --test renders`, with a test database). All three were
caught on macOS with a private PostgreSQL 16; their VM `check` scripts
have not been replayed
([record](../../docs/verification/render-snapshot-publication-2026-10-28/README.md)).

## Render snapshots: the renderer has no network — 2026-10-28

One proof guards the NixOS renderer unit: `render-unit-has-no-network`
(host nix evaluation; deletes `PrivateNetwork = true;`, and the eval check
names the renderer). Caught on macOS. The network itself is proved by
`tests/render-egress/proof.sh`, run in `fcnest`, not by a mutation
([record](../../docs/verification/render-egress-2026-10-28/README.md)).

## Render snapshots: the sanitizer — 2026-10-28

Five proofs guard the [snapshot sanitizer](../../docs/plans/html-render-static-snapshots.md)
(step 1, proof P2): `render-snapshot-check-catches-what-ammonia-keeps`,
`render-snapshot-urls-only-web-links-and-data-images`,
`render-snapshot-links-open-in-a-new-tab`,
`render-snapshot-cleaned-to-a-fixed-point` and
`render-snapshot-check-finds-elements` (VM cargo checks). All five were
caught on macOS against `fdcce0b`; their VM `check` scripts have not been
replayed in `fcnest` ([record](../../docs/verification/render-snapshot-sanitizer-2026-10-28/README.md)).

## Goal runs: the review starts with the report — 2026-10-28

One proof guards the runner's review step: `goal-review-starts-with-the-report`
(VM cargo check). The tick that posts a wave's report also starts its review,
so the next tick finds the review ended and the run waits for a person. It was
caught in `fcnest` with the check's selector and `expect`, through the toolroot's
cargo rather than `scripts/lima-dev.sh`
([record](../../docs/verification/goal-review-tick-2026-10-28/README.md)).

## Goal runs — 2026-10-28

Four proofs guard [goal runs](../../docs/plans/boards-and-goal-waves.md), phase
2: `goal-wave-needs-a-decision`, `goal-thread-db-refuses-unaccepted-wave`,
`goal-accept-locks-the-run` and `goal-accept-needs-passed-checks` (VM cargo
checks). All four were caught on macOS against `4b78b06`; their VM `check`
scripts have not been replayed in `fcnest`
([record](../../docs/verification/goal-runs-2026-10-28/README.md)).

## Boards — 2026-10-28

Five proofs guard [boards](../../docs/plans/boards-and-goal-waves.md), phase 1:
`board-post-takes-the-head-lock`, `board-refuses-the-101st-post`,
`board-post-links-the-one-before`, `board-head-moves-only-with-a-post` and
`board-redaction-is-recorded` (VM cargo checks). All five were caught on
macOS against `ae424f3`; their VM `check` scripts have not been replayed in
`fcnest` ([record](../../docs/verification/boards-2026-10-28/README.md)).

## Loops console — 2026-10-28

Six proofs guard [loops phase 2](../../docs/plans/loops.md):
`console-loop-resume-only-starter`, `console-loop-stop-asks-first`,
`console-loop-viewer-no-controls`, `console-loop-starts-from-template`,
`console-loop-budget-left-floor` (VM Vitest checks) and
`loop-json-names-its-starter` (VM cargo check). All six were caught on macOS
against `b97510e`; their VM `check` scripts have not been replayed in
`fcnest` ([record](../../docs/verification/loops-console-2026-10-28/README.md)).

## Eval tool sets — 2026-10-27

Seven proofs guard the [eval tool sets](../../docs/plans/eval-tool-sets.md):
`eval-tool-set-keeps-thread-selection`, `eval-candidate-digest-is-portable`,
`eval-grade-as-candidate-only`, `eval-verdict-reuse-keys-grading`,
`eval-trim-needs-smaller`, `eval-recheck-once` (VM checks) and
`eval-guard-trim-needs-smaller` (host). All seven were caught on macOS with
plain rustc against `5653c9f`; their VM `check` scripts have not been
replayed in `fcnest` ([record](../../docs/verification/eval-tool-sets-2026-10-27/README.md)).

## Repair replay status — 2026-10-23

All 96 replays were run on the repair candidate (tree `0f0bec93`, on `622f8a8`), and every one was caught: the 7 host proofs with `scripts/regression-mutation-check.sh` in a clean clone, the 89 VM proofs in `fcnest`. The [final candidate verification](../../docs/verification/repair-2026-10-23/README.md#final-candidate-verification--omp-fix-2026-10-24) records the harness and its deviations. This is nested-Lima evidence, not production qualification.

The [native prompt repair](../../docs/verification/repair-2026-10-23/README.md#native-prompt-boundary-repair) initially added three retained replays, exercised green/red against actual source in isolated macOS copies. The [combined Linux continuation](../../docs/verification/combined-native-2026-10-24/README.md) now records guarded Cargo-level catches for those three and the runner-persistence replay. The earlier 98-patch applicability check remains historical evidence, not 98 executed red proofs or production qualification.

| Mutation | Guard | Runs on |
| --- | --- | --- |
| `authz-owner-actions-need-owner` | `authorize()` keeps resize, clone, share, configure and delete owner-only | VM |
| `uncertain-call-never-rerun` | a call cut short by a control-plane restart becomes `uncertain` and never runs again | VM |
| `interrupted-call-replays-only-when-safe` | an interrupted call runs again only when its recorded and current replay classes are both safe (`tools::interrupted`) | VM |
| `uncertain-wake-start-not-resent` | a wake authorized before an uncertain start's quarantine never sends the start (deterministic: the test holds the machine lock) | VM |
| `lsp-start-waits-for-approval` | starting a language server is a change: in ask mode it waits for a person | VM |
| `gateway-recovery-spares-a-live-owner` | another instance recovers a reservation only when its owner's liveness lock is free (`--features synthetic-provider`) | VM |
| `model-calls-finish-once` | the `model_calls` trigger refuses changes to a finished ledger row | VM |
| `identity-writes-never-follow-symlinks` | identity files written into a guest disk replace guest symlinks instead of following them | VM |
| `thread-budget-stops` | a thread that used its token budget stops before the next model call | VM |
| `native-context-fits-the-prompt-frame` | restored native history is explicitly compacted before the bounded prompt is admitted | guarded Linux green/red; see combined receipt |
| `native-prompt-budget-counts-json-escaping` | context budget includes JSON escaping, fixed text and the complete human request | guarded Linux green/red; see combined receipt |
| `native-view-tightens-persisted-batches` | a tighter view budget also tightens the persisted active batch target | guarded Linux green/red; see combined receipt |
| `native-prompt-persists-constrained-view` | the native runner persists the constrained view under its current lease before compaction or transport | guarded Linux green/red; see combined receipt |
| `dirty-builds-do-not-prove-equality` | commit-plus-dirty labels cannot establish matching binary contents | VM |
| `lsp-start-waits-for-approval` | starting a language server waits for exact approval in ask mode | retained source; current-wrapper result pending from OMP fix |
| `interrupted-call-replays-only-when-safe` | an interrupted call replays only when both recorded and current policy permit it | retained source; current-wrapper result pending from OMP fix |
| `gateway-recovery-spares-a-live-owner` | a live owner's reservation is not recovered before its idle deadline | retained source; current-wrapper result pending from OMP fix |
| `uncertain-wake-start-not-resent` | a wake authorized before quarantine rechecks it before sending start | retained lock-synchronized regression; current-wrapper result pending from OMP fix |
| `ledger-guard-refuses-new-columns` | `scripts/ledger_column_guard.py` refuses a new column on a column-list guarded table | host |
| `migration-guard-refuses-unlisted-files` | `scripts/migration_number_guard.py` refuses a migration `db.rs` does not list | host |
| `gitleaks-test-key-allowlist-stays-narrow` | the test-key allowlist in `.gitleaks.toml` hides only private keys | host |
| `shared-smoke-owner-preserved` | changed ownership prevents shared-smoke resource deletion | host command fixtures |
| `shared-smoke-helper-intent-preserved` | helper uncertainty appearing during stop prevents pool destruction | host command fixtures |
| `shared-smoke-key-snapshot-preserved` | concurrent authorized_keys edits are preserved, not overwritten | host command fixtures |
| `admins-hold-no-machine-role` | `authorize()` gives a team admin or owner no machine role without a grant | VM |
| `my-roles-report-only-grants` | `my_roles` reports a person's grants only | VM |
| `team-admins-may-share` | a team admin with no role may still grant roles on the team's machines | VM |
| `console-share-follows-can-share` | the console offers Share from `can_share` | VM (Vitest) |
| `agent-certs-force-no-new-privs` | agent certificates force the agent launcher; human certificates allow interactive dispatch | VM |
| `agent-calls-cannot-gain-privileges` | an agent tool call through real sshd runs with `NoNewPrivs: 1` | VM |
| `gateway-grant-revocation-holds` | a revoked gateway grant is refused (built with `--features synthetic-provider`) | VM |
| `gateway-grant-expiry-after-lock` | a grant that expires while verification waits for its lock is refused | VM |
| `activity-lease-holds-the-machine` | the idle sweep never stops a machine another instance holds a lease on | VM |
| `activity-lease-lapses` | a lease nobody renews lapses, and then the sweep may stop the machine | VM |
| `skills-publish-needs-its-own-verdict` | migration 46 publishes a version only on a run whose candidate is that version | VM |
| `skills-publishing-retires-the-one-before` | publishing a version retires the published version of the same name | VM |
| `skills-index-holds-published-only` | a thread's index lists published versions only | VM |
| `skills-tool-returns-the-indexed-version` | the `skill` tool returns the version the thread's index named, not a newer one | VM |
| `skills-redaction-retires-a-published-version` | a redaction of a published skill version retires it | VM |
| `skills-manage-needs-a-team-admin` | publishing and retiring skills needs a team admin; any member drafts | VM |
| `eval-loads-then-grades` | an eval arm that loads a skill gets its body, and its next reply is graded | VM |
| `eval-loads-in-every-arm` | an arm whose own index lists a skill loads it too, not only the candidate | VM |
| `eval-estimate-counts-the-follow-up` | a run's estimate counts the call after a skill load | VM |
| `eval-estimate-counts-the-loading-reply` | the estimate counts the loading reply that the call after a load sends back | VM |
| `skills-heaviest-load-counts-names-without-a-body` | the estimate counts the call after loading a name with no body (a lib unit test) | VM |
| `eval-follow-up-uses-the-skill-tool` | the body an eval arm gets comes from the `skill` tool's own function | VM |
| `otel-query-owner-taken-at-checkout` | a new connection's queries are spans of the span that checked it out | VM |
| `otel-query-owner-follows-each-checkout` | a recycled connection's queries belong to its new owner, and none outside a span | VM |
| `otel-failed-prepare-is-a-query` | a statement that fails to prepare is a span with its SQLSTATE (a lib unit test) | VM |
| `otel-simple-query-text-not-kept` | a simple query's text, which can hold literal values, is not recorded | VM |
| `otel-large-row-not-buffered` | a row's body is skipped as it passes, not buffered (a lib unit test) | VM |
| `otel-run-is-a-trace-of-its-own` | an agent run is the root of its own trace, linked to the request that started it | VM |
| `otel-chat-span-records-usage` | a model call's span records its tokens and how the reply ended | VM |
| `otel-tool-span-records-outcome` | a tool call's span records its outcome | VM |
| `otel-request-continues-callers-trace` | a request with a `traceparent` continues its caller's trace | VM |
| `otel-request-path-never-recorded` | a request's span names its route, never its path | VM |
| `otel-grpc-is-refused` | an OTLP gRPC protocol is refused at startup (a lib unit test) | VM |
| `otel-export-is-protobuf-by-default` | spans leave as OTLP protobuf over HTTP when no protocol is named | VM |
| `reach-stays-within-its-query-budget` | reaching a machine makes at most 33 queries when it wakes it and 27 when it runs | VM |
| `reach-reads-heartbox-bindings-once` | a reach reads whether its machine is a standalone or fleet Heartbox in one query, so a wake stays within 33 | VM |
| `machine-route-outsider-denial-reads-the-same` | on a machine route an outsider cannot tell a missing team from a forbidden one | VM |
| `human-logins-deny-privilege-gains` | human startup and interactive/login shells already have `no_new_privs`; refuses an already-restricted parent as mutation evidence | fcnest initial-tree catch reported |
| `legacy-guest-sudo-is-scrubbed` | account reconciliation removes old grant files without following guest links | current wrapper: macOS file-policy green/red; older script: fcnest initial-tree catch |
| `operator-key-is-fixed-poweroff-only` | the only root key is forced to the pinned poweroff helper | current wrapper: macOS file-policy green/red; older script: fcnest initial-tree catch |
| `appliance-policy-inputs-required` | legacy helper requests cannot omit the OS or fixed operator key needed for the policy rewrite | local Python; red/green exercised |
| `legacy-written-rosters-require-owner-cutover` | migration quarantines written legacy accounts even without sudo history | fcnest initial-tree catch reported |
| `unprivileged-roster-receipt-required` | missing, wrong, partial, duplicate or lost receipts cannot release quarantine | survived on initial tree; caught on fixed fcnest tree |
| `person-threads-start-in-ask` | a thread a person starts without a mode starts in ask, so a write waits and is not made | VM |
| `console-machine-form-asks-first` | the machine page's "Start a thread" form starts in ask (Vitest) | VM |
| `console-home-form-asks-first` | the home page's "Start a thread" form starts in ask (Vitest) | VM |
| `tasks-person-add-needs-editor` | adding a task needs editor on the machine: a viewer cannot | VM |
| `tasks-person-cannot-close-held` | a person cannot close a task a working thread holds | VM |
| `tasks-start-claims-with-the-thread` | a thread started on a task claims it in its creating transaction, so two starts make one thread | VM |
| `tasks-team-list-follows-machine-roles` | the team task list shows only machines the caller holds a role on | VM |
| `threads-sidebar-follows-machine-roles` | the team thread list shows only machines the caller holds a role on | VM |
| `tasks-one-creator` | migration 47: a task has exactly one creator, a thread or a person | VM |
| `tasks-board-state` | a task held by a working thread is on the board as claimed, not stale (a lib unit test) | VM |
| `tasks-unblocks-through-chains` | `unblocks` counts tasks waiting through chains, not only direct waiters (a lib unit test) | VM |
| `console-board-column-from-state` | the board puts a task in the column of the state the server computed (Vitest) | VM |
| `console-graph-keeps-what-unblocks-most` | over the cap, the graph draws the tasks that unblock the most (Vitest) | VM |
| `console-graph-label-plain` | a task title cannot change the Mermaid diagram (Vitest) | VM |
| `console-close-needs-note` | the console sends no close without a note (Vitest) | VM |
| `tasks-history-names-the-person` | a task's history names the person who acted | VM |
| `console-team-actions-follow-machine-role` | on the team Tasks page, actions follow the person's role on each task's machine (Vitest) | VM |
| `console-team-start-uses-task-machine` | a thread started from the team page goes through the task's own machine (Vitest) | VM |
| `console-team-filter-asks-server` | the team page's machine filter asks the server for that machine (Vitest) | VM |
| `cli-task-close-checks-outcome` | `hearth task close` refuses an outcome other than done or dropped before any request | VM |
| `cli-task-list-ready-filter` | `hearth task list <team>/<machine> --ready` shows ready tasks only | VM |
| `cli-task-start-uses-machine` | `hearth task start` goes through the task's machine | VM |
| `tasks-updates-run-unasked-in-ask` | in ask mode the agent's task_add, task_claim and task_close run without waiting | VM |
| `upgrade-keeps-legacy-session-rows` | the upgrade from schema 23 leaves every column of a legacy provider session as it was (`--features synthetic-provider`) | VM |
| `upgrade-invents-no-legacy-launch` | the upgrade from schema 23 gives a legacy provider session no trusted launch pin (`--features synthetic-provider`) | VM |
| `grant-lock-runs-as-owner` | `native_gateway_grant_lock()` runs with the owner's rights, so the serving role can lock a grant | VM |
| `serving-role-may-call-the-grant-lock` | `migrate` grants the serving role EXECUTE on `native_gateway_grant_lock()` | VM |
| `serving-role-never-updates-a-grant` | the serving role holds no UPDATE on gateway grants, the lock function notwithstanding | VM |
| `grant-verification-locks-through-the-function` | verifying a gateway grant locks it through the function, as `hearth_app` (`--features synthetic-provider`) | VM |
| `grant-revocation-locks-through-the-function` | revoking a gateway grant locks it through the function, as `hearth_app` (`--features synthetic-provider`) | VM |
| `grant-lock-function-share-locks` | the function share-locks the grant, so a verifier waits for a revoker's lock (`--features synthetic-provider`) | VM |
| `run-reads-only-what-each-step-added` | each step of a run reads only the journal events written since the step before | VM |
| `run-looks-up-its-open-run-once` | a run looks up its open run as it begins, not again at every step | VM |
| `connection-keeps-its-statements` | a pooled connection prepares a statement once and keeps it | VM |
| `transaction-keeps-its-statements` | a transaction prepares a statement once on its connection and keeps it | VM |
| `library-refuses-uncached-queries` | clippy refuses a library query that prepares its statement on every call | VM (clippy) |
| `rules-deny-refuses-in-every-mode` | a team's deny rule refuses a matching call in every mode (the decision table) | VM |
| `rules-ask-holds-in-auto` | a team's ask rule holds a matching call even in auto, and the wait names the rule | VM |
| `rules-deny-before-allow` | deny is decided before allow, so a deny wins wherever both match | VM |
| `rules-allow-needs-a-parse` | an allow rule never allows a command that does not parse as plain words | VM |
| `rules-allow-needs-every-command` | an allow rule lets a chain run only when every command of it matches one or only reads | VM |
| `rules-allow-counts-read-only-commands` | a read-only command in an allowed chain needs no allow rule of its own | VM |
| `rules-lenient-reads-substitutions` | deny and ask find a rule's words inside `$( … )` and backticks | VM |
| `rules-lenient-removes-quotes` | deny and ask match a rule's words through quotes | VM |
| `rules-other-teams-never-apply` | a thread is decided with its own team's rules only | VM |
| `rules-removed-rules-stop-applying` | a removed rule stops applying at the next call | VM |
| `rules-recheck-at-approval` | a call approved after a deny rule was added is refused before it runs | VM |
| `rules-members-cannot-add` | only a team's admins and owners add and remove its rules | VM |
| `rules-changes-are-audited` | adding a rule writes its audit row in the same transaction | VM |
| `console-rules-held-call-names-its-rule` | the approval card names the team's rule that holds the call, with its reason | VM (Vitest) |
| `console-rules-refused-call-names-its-rule` | a call a team's deny rule refused names that rule in the thread | VM (Vitest) |
| `console-rules-person-denial-keeps-held-rule` | a person's denial keeps the rule that held the call | VM (Vitest) |
| `console-rules-only-admins-write` | the rules page offers Add and Remove to team admins and owners only | VM (Vitest) |
| `console-rules-command-plain-words` | the rules page sends a command only as plain words | VM (Vitest) |
| `console-rules-other-tool-sends-no-command` | a rule on a tool other than bash is sent without a command | VM (Vitest) |
| `ask-waits-in-every-mode` | an `ask` call waits for a person even in auto | VM |
| `ask-cannot-be-approved` | an `ask` call is answered or declined, never approved | VM |
| `ask-answer-must-be-an-option` | an answer must pick an offered option or Other | VM |
| `console-question-waits-for-every-answer` | the question card sends nothing until every question has an answer (Vitest) | VM |
| `console-question-replaces-approval` | a waiting `ask` call shows the question card, not Approve (Vitest) | VM |
| `todo-dropped-needs-reason` | the todo tool refuses a dropped task without a reason | VM |
| `todo-text-counts-characters` | the 80-character task text limit counts characters, not bytes | VM |
| `todo-added-stays-counted` | a task added after the first list stays counted when a later list repeats it | VM |
| `console-progress-dropped-needs-reason` | the console refuses a journaled dropped task without a reason (Vitest) | VM |
| `console-progress-dropped-not-work-left` | a dropped task leaves the done/total count and is counted apart (Vitest) | VM |
| `paid-mcp-proof-cannot-approve` | a paid-MCP payment proof never approves a purchase; nothing is reserved or paid until the person approves in Hearth | VM |
| `paid-mcp-challenge-waits-for-approval` | paid MCP serves no payment challenge before the person approves, so no client pays first | VM |

Add one when a fix's regression test proves itself red: make the defect, save
`git diff -- <file> > defect.patch`, undo it with `git apply -R defect.patch`, and
run `bash scripts/regression-mutation-check.sh <name>`. A mutation that stops
applying after a refactor is reported as BROKEN; regenerate it against the new code.

## Combined native-prompt verification — 2026-10-24

The [combined Linux receipt](../../docs/verification/combined-native-2026-10-24/README.md) supersedes the earlier pending behavior checks for `native-context-fits-the-prompt-frame`, `native-prompt-budget-counts-json-escaping`, `native-view-tightens-persisted-batches` and `native-prompt-persists-constrained-view`. All four retained defects were caught at their expected assertions using the exact guarded Cargo selectors; restored native/OptChat checks passed. The coordinator used in-VM commands rather than invoking the Mac outer wrappers. All 129 patches apply; the other 125 mutation checks were not rerun in this continuation.

## Guest egress proxy — 2026-11-03

Fifty-five proofs guard guest egress (`crates/hearth-egress`, hearth-host and the control plane's ingest) ([spec](../../docs/plans/guest-egress.md),
[decisions](../../docs/decisions/guest-egress.md)). Their checks run cargo in
the Lima VM by default; `HEARTH_EGRESS_CARGO` names another cargo, because the
crate builds on any host. `scripts/gate-egress.sh` replays them all.

- `egress-allowlist-substring`: `*.github.com` does not match `evilgithub.com`.
- `egress-host-labels-only`: a name with anything but host labels is refused, whatever it ends with.
- `egress-resolves-checked-spelling`: the resolver gets the spelling the allowlist checked, not the client's.
- `egress-wildcard-not-numeric`: a wildcard over a numeric name is refused at start.
- `egress-host-overwritten`: a plain request's `Host` is the name the allowlist checked.
- `egress-fold-stays-with-its-header`: a folded line cannot extend the new `Host`.
- `egress-ssrf-private-range`: link-local `169.254/16` is never public.
- `egress-ssrf-mixed-answer`: one private address anywhere in an answer refuses the name.
- `egress-port-443-only`: `CONNECT` to another port is refused and logged.
- `egress-log-every-tunnel`: a refused request still writes its one line.
- `egress-tunnel-limit`: a request above the machine's tunnel limit is refused.
- `egress-head-bytes-charged`: header bytes count against the minute's budget.
- `egress-dns-logged`: an answered DNS query writes its one line.
- `egress-dns-unlisted-refused`: a name not on the allowlist is refused and never reaches upstream.
- `egress-dns-listed-name-resolves`: a name on the allowlist is still forwarded and answered.
- `egress-dns-refusal-logged`: a name refused by the allowlist writes its one line.
- `egress-dns-one-question`: a second question cannot ride behind a listed one.
- `egress-dns-reads-the-live-list`: a name approved or removed while the forwarder runs takes effect at once.
- `egress-guest-no-timesyncd`: the NixOS guest does not run `timesyncd`, because NTP has no route out.
- `egress-dns-limit`: a query over the minute's budget is refused and never reaches upstream.
- `egress-dns-tcp-answer`: a TCP query is forwarded over TCP, so a truncated UDP answer can be retried whole.
- `egress-tap-rule-names-guest-and-host`: a TAP's egress accepts name its guest and host addresses.
- `egress-tap-rules-only-when-opted-in`: without the egress config no TAP opens a port.
- `egress-host-tells-slot-up`: hearth-egress hears when a slot comes up.
- `egress-events-refuse-bad-slots`: an event for slot 0 or past the last slot is ignored.
- `egress-boot-flag-only-when-opted-in`: without the egress config a guest boots without `hearth.egress=1`.
- `egress-dispatcher-checks-proxy-address`: agent commands get proxy variables only for a machine's own proxy address.
- `egress-dispatcher-refuses-links`: a proxy file that is a symbolic link is ignored.
- `egress-log-leaves-a-partial-line`: a line still being written waits for the next read.
- `egress-log-reads-only-day-files`: a link named like a day file is not read.
- `egress-log-identity-is-the-first-line`: a growing file keeps its identity.
- `egress-ingest-rows-and-cursor-together`: a read's rows and cursor commit in one transaction.
- `egress-ingest-re-read-dedupes`: a re-read line is dropped by the unique key.
- `egress-ingest-events-only-from-new-rows`: a re-read repeats no audit row or papercut.
- `egress-ingest-caps-denials`: endless names cannot write endless audit rows.
- `egress-list-refusals-by-default`: the list shows refusals unless everything is asked for.
- `egress-approved-file-exact-names-only`: a wildcard or address in the approved file is refused.
- `egress-removal-closes-open-tunnels`: a tunnel closes when its name leaves the list.
- `egress-allowlist-read-per-request`: a name allowed while running works at its next request.
- `egress-host-writes-exact-names-only`: hearth-host writes nothing but exact names.
- `egress-only-an-admin-decides`: a team owner cannot allow a name.
- `egress-ask-needs-a-refusal`: only a name this machine was refused can be asked for.
- `egress-host-catches-up-on-digest`: a host that missed a decision gets the list again.
- `egress-removal-reaches-the-host`: removing a name sends the shorter list.
- `egress-nixos-firewall-opens-the-taps`: a NixOS host's firewall lets a guest reach its proxy and DNS (evaluation only).
- `egress-session-checks-proxy-address`: a provider session gets proxy variables only for a machine's own address.
- `egress-log-partial-line-finishes-a-day`: a partial last line does not hold a finished day.
- `egress-log-long-line-moves-on`: a line longer than a chunk does not stop the log.
- `egress-ingest-apart-from-approved-names`: the log comes in when the approved names cannot be sent.
- `egress-approved-sent-once-per-tick`: the approved names are sent once per tick.
- `egress-ingest-older-line-has-no-owner`: a line older than its slot's machine is not that machine's.
- `egress-ingest-normalises-names`: a name is stored as the allowlist compares it.
- `egress-states-only-this-machines-names`: a machine sees where only its own refused names stand.
- `egress-retention-lookups-expire-sooner`: lookups expire sooner than requests.
- `egress-retention-bounded-batch`: pruning removes a bounded batch each tick.

## Keep-rate observer and Fleet attribution

`keep-rate-helper-bound-to-proposal`, `keep-rate-waits-seven-days`
(`tests/improvement_observer.rs`), `fleet-association-needs-published-evidence` and
`signals-attribute-only-through-fleet-evidence` (`tests/improvement.rs`) guard the
Fleet-verified improvement attribution and the on-demand keep-rate observation
(`docs/operations/improvement-reporting.md`). Each `check` runs one test through the
Lima VM. Written without a build: the defects are checked only with `git apply --check`
and have not been replayed.

## Stopping a machine on x86_64 — 2026-11-23

The x86_64 real-stack gate (`docs/verification/real-stack-gate-2026-11-23/`) found two
stop defects. Both proofs use `FakeSys` and plain cargo, like the other `hearth-host`
checks.

- `x86-stop-sends-ctrl-alt-del` guards `Host::stop`, which sends the configured
  `GuestShutdown`. On x86_64 a guest poweroff leaves Firecracker running, so every
  stop waited out `stop_timeout` and ended in SIGKILL. The defect matches on a fixed
  `Poweroff`, which is how it was before.
- `jail-cgroup-drain-waits` guards `sys::jail::drained`, which waits up to 5 s for
  the jail cgroup to empty. A killed VMM's leader reads as exited while its last
  thread is still in the cgroup (40–70 ms on the gate host). `machine stop` then
  failed with "still has cgroup processes", and the retry recorded `crashed`. The
  defect gives up after the first read.

**Replay.** Both were replayed on 2026-11-23 on the gate VM (x86_64, Rust 1.99.0) in
a plain copy of the uncommitted tree, using the checks' own commands. In each case the
check passed clean, failed with the defect (exit 101, `expect` matched) and passed
again after the defect was reversed. The Lima path has not been replayed.

**Native choice.** `a_default_host_stops_its_own_architectures_guest_cleanly` checks
`GuestShutdown::native()`. Its defect (`native()` returns `Poweroff`) is caught only
on x86_64: an aarch64 run would pass with it, so it has no directory here. It was
replayed once on the gate VM and caught.

## The filesystem helper's account — 2026-11-23

`filesystem-helper-needs-an-account` guards `sys::filesystem::helper_account`.
Filesystem work is refused when the helper's UID or GID has no record in
`/etc/passwd` or `/etc/group`. The check runs before an operation takes helper
ownership.

- **Why it matters.** systemd refuses a `User=` with no account (`217/USER`).
  Without this check, the appliance unit failed after the intent was written, and
  only a host reboot and `filesystem reconcile` released the disk. That happened
  on the 2026-11-23 x86_64 gate.
- **The defect** skips the passwd lookup.
- **Replay.** It was replayed on the gate VM in a plain copy of the uncommitted
  tree, using the check's own command: the check passed clean, failed with the
  defect, and passed after it was reversed.

The preflight's matching rule has no mutation directory. It is a script over the
host's `/etc` files, so it was checked on the gate VM instead, against the real
account and two broken setups (`docs/operations/real-stack-host.md`).

## A qualification run fails closed — 2026-11-23

A qualification run fails on a missing input instead of skipping it.

- `preflight-qualify-warning-fails` guards `gate-host-preflight.sh --qualify`:
  every WARN is a FAIL, so a nested-virtualization host fails a qualification run.
  The defect keeps the warning as a warning.
- `smoke-qualify-needs-nixos` guards `smoke-slice1.sh --qualify`: it refuses to
  start without `--nixos-kernel` and `--nixos-rootfs-ext4`. Before this, the NixOS
  section was skipped when they were not given. The defect lets the run go on,
  and the test's non-root run then stops at the root check, before any pool is
  allocated.

Both tests are in `scripts/test_gate_qualify.py`. They use stub commands, so they
need no root, VM or network. Both were replayed on macOS in the uncommitted tree:
each check passed clean, failed with its defect (matching `AssertionError`) and
passed after the defect was reversed. The preflight's stubbed run has not been
replayed on Linux.

## Codex launch limits — 2026-11-24

Two limits on the native Codex launch in `adapters/acp/codex.ts`.

- `codex-gateway-retries-capped` guards the provider's `request_max_retries=2`
  and `stream_max_retries=0`. With Codex's defaults (4 and 5), the pinned
  0.163.0 made 30 calls for one step against a gateway that always answers 500
  when run on its own (`codex exec`). Through `CodexBackend` it made 5, because
  Hearth ends the turn at Codex's first reconnect notice (an `error`
  notification the adapter does not accept). With the caps it makes 3, the
  built-in agent's limit. The defect removes both fields.
- `codex-grant-not-in-commands` guards
  `shell_environment_policy.exclude=["HEARTH_GATEWAY_GRANT"]`. Without it,
  commands Codex runs inherit the grant Codex uses to call the gateway:
  `codex sandbox -- /usr/bin/env` printed it on macOS. The defect removes the line.

Both checks run one unit test in `adapters/acp/codex.test.ts` natively with
Node 24. It reads the launch arguments a scripted peer records. Both were
replayed on macOS with `scripts/regression-mutation-check.sh` on the committed
fix (`c4894a08`) and caught.

`adapters/acp/qualification/codex-limits-native.test.ts` runs the pinned Codex
through `CodexBackend` against a local gateway. It is part of
`qualification/run-native.sh`, which needs Linux, and that run has not been
done. On macOS, a copy without the file's Linux and loopback-only guards passed
with the fix and failed with each defect: 5 calls instead of 3, and the grant
in a request body. It passed again after each defect was reversed. In one of 16
runs, the grant test also failed under the retry defect, with no message
recorded. It did not recur, and its assertions now print what the gateway
observed.

## A Codex error notice ends only its turn — 2026-11-24

`codex-error-notice-ends-only-its-turn` guards the `error` branch of
`CodexBackend.receive`. The pinned Codex reports a failed model call with an
`error` notification, before a retry or before `turn/completed` with status
`failed`. The adapter used to reject it as unsupported, and `NativeProcess`
answers an invalid callback by killing the process group, so one failed model
call ended the whole native session. The adapter now accepts a notice that
names the current turn and lets the completion end the turn. The defect
removes the branch.

The check runs `a final Codex error fails its turn and leaves the native session
usable` in `adapters/acp/codex.test.ts` natively. It was replayed with
`scripts/regression-mutation-check.sh` on macOS and caught. With the defect
applied, the real-Codex test `a failed model call ends its turn, not the native
session` in `qualification/codex-limits-native.test.ts` also failed (`Invalid
native callback` instead of `Native turn failed`). That run used a macOS copy
without the file's Linux guards; the Linux qualification run has not been done.
