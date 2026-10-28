# Turn checkpoints — 2026-10-28

Source: `feat/checkpoint-caller` on `slice-2/control-plane` `32e73e7`:
`dd40487` (feature), `afa460e` (a planner test message) and `5cb9303` (red
proofs). It was written and first verified on `642ed78` as `ff2c3a5`,
`00f7fdf` and `fb125fb`. The rebase onto `32e73e7` (goal-runs review fix)
changed only the context of `tests/mutations/README.md` (`git range-diff`);
every other file of this change kept its blob. The design is in
[turn-checkpoints](../../plans/turn-checkpoints.md).

It was then rebased once more, onto `c013de2` (first trim: `html_render` no
longer offered), as `f444e62`, `796ab3b`, `9b05cb3` and this record, for the
merge. `git range-diff` shows all four patches unchanged. The upstream change
touches the system prompt text and the removed `publish_render` in
`threads/mod.rs`, plus `tools.rs` and `calls.rs`, none of which this change
calls. On that tree, on macOS: strict Clippy (hearth-host and hearth-control,
all targets, without `synthetic-provider`) is clean;
`scripts/eval_verdict_guard.py --range c013de2 HEAD` passes; and the 11
`defect.patch` files of this change still apply. The suites below were not
rerun on it.

## macOS

Plain rustc 1.99 from a build copy outside `$HOME` (private `CARGO_HOME`, so
no workspace wrapper), PostgreSQL 16.14, and
`HEARTH_TEST_DATABASE_ROLE=hearth_app`.

On `fb125fb`'s tree:
- `cargo test -p hearth-host --test checkpoint`: 17 passed (5 new).
- `cargo test -p hearth-control --features synthetic-provider`: the lib unit
  tests (58, 3 new for the retention planner), `turn_checkpoints` (5, new),
  `provider_native_turn_checkpoints` (3, new), `provider_native_checkpoints`
  (4), `provider_native_restore` (6), `provider_native_lifecycle` (6),
  `native_runtime` (8), `migrations` (9), `authz_table` (1), `service` (14),
  `heartbox_native` (17), `p0_reconcile` (5) and `audit_atomicity` (5) pass.
- `otel_traces`: 5 of 7 pass, including the new
  `a_checkpointed_turn_stays_within_its_query_budget` (13 queries for the
  checkpoint step, 9 for a pass that retires and releases one). The two
  failures are `an_agent_run_is_one_trace_of_model_calls_tool_calls_and_queries`
  (the run ends `failed`) and `reaching_a_machine_stays_within_its_query_budget`
  (34 queries, budget 33). Their agent tool calls run `/usr/bin/setpriv`,
  which macOS does not have. The same build copy reset to `642ed78`, without
  this change, fails the same two tests the same way.
- Strict Clippy, all targets, `-D warnings`, is clean for hearth-host and
  hearth-control, with and without `synthetic-provider`.
- `scripts/regression-mutation-check.sh`, in a detached worktree at
  `fb125fb`, caught all 11 defects: the 9 new proofs and the 2 regenerated
  ones (`checkpoint-needs-a-live-lease-before-the-snapshot`,
  `checkpoint-publication-needs-an-unmoved-journal-head`). Each check passed
  on the clean tree, failed with its defect, and printed its `expect` text.
- Of the 193 committed `defect.patch` files on `5cb9303`, 186 apply. The 7
  that do not
  (`authz-owner-actions-need-owner`, `configuration-tools-stay-selected`,
  `console-board-column-from-state`, `console-rules-only-admins-write`,
  `console-sidebar-icons-distinct`, `eval-loads-in-every-arm`,
  `library-refuses-uncached-queries`) fail the same way against `642ed78`'s
  blobs, so they predate this change.

On the rebased head `5cb9303`:
- Strict Clippy as above: clean, with and without `synthetic-provider`.
- hearth-host `checkpoint` 17 passed; hearth-control lib 58,
  `turn_checkpoints` 5, `provider_native_turn_checkpoints` 3,
  `provider_native_checkpoints` 4 and `provider_native_restore` 6 passed.
- `scripts/check-before-commit.sh --range 32e73e7` and
  `scripts/eval_verdict_guard.py --range 32e73e7 HEAD` pass.

## Linux (fcnest)

The Lima VM `fcnest` runs Ubuntu 26.04 on Linux 7.0.0-38, aarch64. Its
toolroot provides rustc and cargo 1.93.1 and PostgreSQL 18.6, with
`HEARTH_TEST_DATABASE_ROLE=hearth_app`. The source was `git archive
5cb9303`, built offline with `-j2` and debuginfo off. The live hearth VM
was stopped at 10:47 EDT, once the session running a paid eval on it said
it was free. After this run, fcnest passed, still running, to another
session's test run, which restarts hearth.

- `cargo test -p hearth-host --no-fail-fast`: 190 passed, 0 failed (185
  before this change, 5 new), `checkpoint` 17 of them.
- `cargo test -p hearth-control --features synthetic-provider`: 158 passed
  and 1 failed. The lib unit tests (62), `turn_checkpoints` (5),
  `provider_native_turn_checkpoints` (3), `provider_native_checkpoints` (4),
  `provider_native_restore` (6), `provider_native_lifecycle` (6),
  `native_runtime` (8), `migrations` (9), `authz_table` (1), `service`
  (14), `heartbox_native` (17), `p0_reconcile` (5), `audit_atomicity` (5)
  and `goal_runs` (7) pass, and so do 6 of `otel_traces`' 7, the new
  checkpoint budget among them.
- The failure is `otel_traces::reaching_a_machine_stays_within_its_query_budget`:
  34 queries, budget 33. They are the same 34 queries as on macOS, all on
  the machine-reach path, which this change does not touch; checkpoints are
  off in that test. The 33-query budget is from `b300091` (2026-10-22), and
  `3d2606e` (2026-10-25) later added a heartbox session lookup
  (`SELECT * FROM heartbox_sessions WHERE id=$1`) to that path. `3d2606e`
  is an ancestor of `642ed78`. On macOS, `642ed78` without this change fails
  this test the same way, and the goal-runs record saw the same 34 in
  fcnest. This test was not run on the Linux base.

## Real ZFS (command level)

`evidence/zfs-release-check.sh` ran in the Lima VM `heartbox01a1722f`
(OpenZFS 2.4.1) in a throwaway file-backed pool, destroyed afterwards. Its
log is `evidence/zfs-release-check.log`. It showed:

- `zfs list -H -t snapshot,bookmark -d 1 -s createtxg -o name` lists the
  disk's checkpoints, scheduled snapshots and bookmarks oldest first; the
  host keeps only the `@checkpoint-<32 hex>` names.
- A plain `zfs destroy` of one checkpoint removes it alone: the hourly
  snapshot, its bookmark and the other checkpoints stay.
- After that, `zfs get` on it reports "dataset does not exist", which the
  host reads as already released.
- A checkpoint with a clone refuses the destroy ("snapshot has dependent
  clones"), and so does a held one ("it's being held"). Both stay.

The hearth-host binary itself did not run against real ZFS.

## After the merges

`slice-2/control-plane` is now `dd00905`. Two later records ran this
change's suites or touched what failed above:

- Subagent wakes merged `630cba8` as `2d6fe5f`
  ([subagent-wakes](../subagent-wakes-2026-10-28/README.md)). On that tree,
  strict Clippy for hearth-control (all targets, without
  `synthetic-provider`) was clean on macOS. In fcnest, the lib unit tests
  (62), `turn_checkpoints` (5) and `provider_native_turn_checkpoints` (3)
  passed.
- The reach budget failure was fixed in `20a64da` and merged as `d45572c`
  ([reach-query-budget](../reach-query-budget-2026-10-28/README.md)). The fix
  makes one Heartbox probe and sets `REACH_QUERIES = [33, 27]`. Its runs used
  a tree without this change.

Since `2d6fe5f`, only `service/heartbox.rs` and `tests/otel_traces.rs` have
changed under `crates/`. The checkpoint step calls the host RPC directly, not
through the Heartbox probe, and its budget check is an upper bound. On
`dd00905`, all 11 `defect.patch` files of this change apply.

Not run on a tree with both changes: `otel_traces`, Clippy with
`synthetic-provider`, and the 11 replays.

## Live (2026-10-28)

The live instance (the Lima VM `hearth`, see
[mac-bridge-host](../../operations/mac-bridge-host.md)) was moved from
`dfb9f0f` (schema 62) to `5bad4df` (schema 70) at 19:02 EDT. Its scripts and
receipts are in the VM's `~/hearth-live/staging-5bad4df-20261028/`.

- **Build.** Binaries came from fcnest: `git archive 5bad4df`, toolroot
  cargo 1.93.1, dev profile with debuginfo off, the same profile as the
  previous deploy. The console was built on the Mac with `npm ci`. `tsc` was
  clean, and Vitest passed 465 of 467. The two failures were in
  `embedded-wallet` and happened only under full-suite load: one timed out at
  5 s, and the file alone passed 17 of 17, twice.
- **Rehearsal.** A restored copy of the live database was migrated by the
  new binary. Migrations 63–70 applied, and `audit verify` passed from the
  dump's anchor. Every original row was still present and unchanged; 3
  `redaction_stores` rows were added. The live `control.toml` parsed with a
  `[checkpoints]` table.
- **Cutover.**
  - Control was down from 19:00:28 to 19:02:20 EDT.
  - The final backup was a dump, the files and a recursive ZFS snapshot,
    with a verified copy off the VM.
  - On the live database, `migrate` applied 63–70, `audit verify` passed
    from the frozen anchor, and every original row was kept.
  - Afterwards, `/readyz` returned 200 and `host check local` reported the
    host schedulable.
- **Checkpoints, with `keep = 1` for the check.** Two built-in turns ran on
  the machine `dev` (thread `fe7805c6…`), neither using tools.
  - Each turn published `provider.checkpoint.published` right after
    `turn.started`, before its model call. Both were `stopped`
    consistency, and each snapshot's guid matched the journal.
  - After the second turn ended, `provider.checkpoint.retired` named the
    first checkpoint (`keep: 1`, `reason: retention`), and its snapshot was
    destroyed.
  - The machine's other snapshots (the deploy snapshots) stayed.
  - Then `keep = 10` was set and Control restarted; `/readyz` returned 200.

## Not covered

- The live check ran two turns with no tools on one machine. No restore ran
  live, and no live turn failed to checkpoint.
- The native tests drive `drive_native` to the gateway with a test
  `MachineAccess` (a real `Control` tunnel on FakeSys) and a gateway that
  refuses, so no provider launched. `App`'s two new `MachineAccess` methods
  are exercised by the built-in tests, which go through `App`.
- The production binary still composes no `NativeRuntime`.
- The toolroot has no Clippy, so Clippy ran on macOS only, and the red
  proofs were replayed on macOS only.
