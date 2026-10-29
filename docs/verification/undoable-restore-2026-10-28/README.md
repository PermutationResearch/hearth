# Undoable restore — 2026-10-28

Source: `feat/undoable-restore`, from `slice-2/control-plane` `f66fa7e`.
- `414a1a3`: the feature.
- `8479d6e`: the red proofs.
- The commit after them: two proof fixes, the console copy and this
  record.

The design is in [undoable-restore](../../plans/undoable-restore.md).

## Real ZFS (command level)

Both scripts ran in the Lima VM `heartbox01a1722f` (OpenZFS 2.4.1), each in
a throwaway file-backed pool destroyed afterwards. The hearth-host binary
itself did not run against real ZFS; FakeSys models what these runs showed.

- [evidence/zfs-swap-check.sh](evidence/zfs-swap-check.sh), log
  [evidence/zfs-swap-check.log](evidence/zfs-swap-check.log):
  - Clone, promote and rename swap a zvol in place: the machine's zvol reads
    the target's data and the kept one reads the old head.
  - guids and the `hearth:checkpoint-consistency` property survive a
    promote, and bookmarks move with their snapshot.
  - A plain destroy of a snapshot a clone depends on is refused.
  - Promoting at every restore tangles history. After three restores, the
    machine's oldest snapshots sat on a kept disk. A `destroy -r` of the
    machine was refused ("volume has dependent clones"), and the kept disks
    went only in dependency order. That is why the design promotes at drop
    time.
- [evidence/zfs-promote-open.sh](evidence/zfs-promote-open.sh), log
  [evidence/zfs-promote-open.log](evidence/zfs-promote-open.log): with the
  machine's zvol held open for writing, as a running VMM holds it, `zfs
  promote` of it and `zfs destroy -r` of the kept disk both succeed, and the
  zvol stays writable. So retention can drop a kept disk while the machine
  runs.

## macOS

Plain rustc 1.99 from a build copy outside `$HOME` (private `CARGO_HOME`,
so no workspace wrapper), PostgreSQL 16.14, and
`HEARTH_TEST_DATABASE_ROLE=hearth_app`.

- `cargo test -p hearth-host` on the final tree:
  - 194 passed, 2 failed;
  - `checkpoint` 24 (14 new or rewritten for the swap, the cross-disk
    listing, `drop_kept` and delete);
  - the 2 failures are in `vsock`. Those tests bind Unix sockets at
    Linux's 107-byte path limit, which macOS's shorter limit refuses. This
    change does not touch them, and they passed in fcnest before.
- `cargo test -p hearth-control --features synthetic-provider` on the final
  tree:
  - passed: lib 61 (the retention planner and the outside-effects
    classifier among them), `provider_native_restore` 6,
    `turn_checkpoints` 6, `provider_native_checkpoints` 4,
    `provider_native_turn_checkpoints` 3, `authz_table` 1, `service` 14,
    `threads` 21, `native_runtime` 8 and `provider_native_lifecycle` 6;
  - `turn_checkpoints`' new test drives one turn with a `bash` call and a
    `write_file`. It checks that the list, the preview and the restore
    report the same outside call, that a viewer is refused the preview, and
    that a restore to the replaced head undoes the first restore;
  - `otel_traces`: 6 of 7 pass, the checkpoint and reach query budgets among
    them. The failure is `an_agent_run_is_one_trace_of_model_calls_tool_calls_and_queries`:
    its `bash` call ends `failed`, because macOS has no `/usr/bin/setpriv`.
    The turn-checkpoints record saw the same on `642ed78`.
- Strict Clippy, all targets, `-D warnings`: clean for hearth-host and
  hearth-control, and for hearth-control with `synthetic-provider`.
- Console, from a copy with `npm ci` from the lockfile (node 24.22.1):
  `tsc --noEmit` and `tsc --noEmit -p e2e` are clean, Vitest passes all
  469, and `vite build` succeeds.
- Red proofs:
  - `scripts/regression-mutation-check.sh` caught all 18 Rust proofs: 11 of
    the 13 new ones and the 7 regenerated ones. Each check passed clean,
    failed with its defect, and printed its `expect` text.
  - The first run reported two of the new proofs BROKEN, both mistakes in
    the proofs themselves. One check named a test that does not exist (zero
    tests ran on the clean tree). The other's `expect` did not match how its
    assertion prints. Both were fixed and caught on the rerun.
  - The two console proofs were replayed on macOS with the same Vitest
    selector and `expect`. Their committed checks run Vitest in the VM
    through `scripts/lima-dev.sh`.
  - All 211 committed `defect.patch` files apply.

## After merging slice-2

The branch merged `570e679` (detached bash) as `37dfad0`, with no
conflicts. It then merged `a4c109f` as `8726dfb`, which brought only two
remade `defect.patch` files. Neither merge changed a console or hearth-host
file. On `37dfad0`, on macOS:
- Passed: lib 68, `provider_native_restore` 6, `turn_checkpoints` 6,
  `provider_native_checkpoints` 4, `provider_native_turn_checkpoints` 3,
  `service` 14, `threads` 21, and hearth-host `checkpoint` 24.
- `otel_traces` is 6 of 7, failing as above.
- `detached_calls` (new with the merge) is 0 of 7. Every failure is
  `/usr/bin/setpriv` missing on macOS: those tests run real `bash` calls and
  need Linux.
- Strict Clippy is clean, plain and with `synthetic-provider`.

All 219 committed `defect.patch` files apply on `8726dfb`.

## In a browser

The built console was served with a fake API (no control plane) and looked
at in the app's browser:
- the Checkpoints section;
- the restore dialog listing two outside calls and the undone file
  changes;
- the state after a restore, with **Undo restore…** and the replaced disk
  listed as a checkpoint;
- at 375 px wide, no horizontal overflow: the table fits its box.

## Not covered

- **No Linux run.** fcnest was held by other sessions, and running it means
  stopping the live hearth VM.
- **Nothing is deployed, and no live machine was restored.**
- **Replication is unchanged.** After a restore, the machine's disk still
  fails its incremental send until an operator reconciles the replica.
- **Kept disks take pool space.** They are bounded by `keep`, but host
  capacity reports count machines only.
