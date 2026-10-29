# A restore you can undo, that says what it cannot undo

Status: built on `feat/undoable-restore`, from `slice-2/control-plane`
`f66fa7e`. The owner approved this plan on 2026-10-28 with every
recommended choice below: promote at drop time, kept disks count toward
`keep`, every call that isn't disk-only is listed, and all four slices before
one merge. It follows
[session-restore](session-restore.md) and
[turn-checkpoints](turn-checkpoints.md).

## Why

Restore (`POST …/machines/{machine}/restore`) ran `zfs rollback -r`.
- **It couldn't be undone.** It permanently destroyed every snapshot newer
  than its target, including newer checkpoints and the disk as it was just
  before the restore. A restore to the wrong checkpoint couldn't be taken
  back.
- **It didn't say what it left behind.** A restore never undoes what the
  discarded turns did outside the machine: pushes, network and API calls,
  purchases. Its reply listed snapshots, not those calls.
- **There was no way to restore from the console.** Restore was API-only.

## The design

Four slices on one branch. Each is verified before the next starts.

### 1. Keep the old disk (host + control)

A restore becomes a clone swap. Nothing is destroyed, and `rollback` is no
longer used.

1. As today, the machine is fenced and stopped, the disk is idle, and the
   checkpoint's guid and the disk's size are checked.
2. The current disk is snapshotted as a new checkpoint, the **pre-restore
   checkpoint**, with `stopped` consistency. The control plane publishes it
   (`"turn": "pre_restore"`) in the thread holding the machine's newest
   journal event. Its watermark then covers every thread on the machine.
   Undoing a restore is just another restore, to it.
3. `zfs clone` the target to `<pool>/machines/<name>.restoring`.
4. `zfs rename` the current disk to `<pool>/kept/<name>/<restore id>`.
5. `zfs rename` the clone to `<pool>/machines/<name>`.

The machine boots the target's bytes. The kept disk holds everything that
was there before: the newer checkpoints, the scheduled snapshots, and the
head as it was just before the restore. Each kept checkpoint stays
restorable until retention retires it.

**No promote at restore time.**
[evidence/zfs-swap-check.log](../verification/undoable-restore-2026-10-28/evidence/zfs-swap-check.log)
(real OpenZFS 2.4.1, a throwaway pool) shows why. Promoting on each restore
moves the older history onto whichever dataset was promoted. After three
restores, the machine's oldest snapshots sat on a kept disk. Today's delete
(`destroy -r` of the machine) was then refused with "volume has dependent
clones", and the kept disks could only be destroyed in dependency order.
Without a promote, a restore only adds datasets, and a kept disk is
untangled once, when it is dropped (below).

The same check confirmed what the swap relies on:
- the swapped zvol reads the target's data, and the kept disk reads the old
  head;
- guids and the `hearth:checkpoint-consistency` property survive a promote;
- bookmarks move with their snapshot;
- a plain `zfs destroy` of a snapshot that a clone depends on is refused.

**Finding a checkpoint.** Checkpoints can now live on the machine or on one
of its kept disks, and a promote moves them. So the host looks a checkpoint
up by name and guid across the machine's family: `<pool>/machines/<name>`
and `<pool>/kept/<name>/*`. The full snapshot name in an old `published`
event is no longer trusted for where a checkpoint lives.

**Crash safety.** Each step is one atomic ZFS operation. The restore id is
passed by the control plane, and a retry with the same id finishes or
reports the half-done swap: a `.restoring` dataset, or a kept disk with that
id and no machine dataset. It never starts a second one.

### 2. Retention drops kept disks

- The host's `checkpoints` op lists the machine's checkpoints across its
  family, each with the dataset that holds it.
- The planner is unchanged. It keeps the newest `keep` live checkpoints by
  `createtxg`, which is pool-wide, so it orders snapshots across datasets.
  The pre-restore checkpoint counts like any other.
- A kept disk is **dropped** once each checkpoint dropping it would destroy
  was published and is no longer live. An unpublished one keeps it, however
  old: it may be a whole disk the journal never heard of. A checkpoint a
  clone was made from (`held` in the host's listing) is not released on its
  own. The new host op is `drop_kept {name, restore, retired}`:
  1. Promote each dataset cloned from one of its snapshots (the machine, a
     later kept disk, or another machine's `machine clone`). This moves the
     older history to that dataset.
  2. Refuse if the kept disk still holds a `@checkpoint-*` that the control
     plane did not list as retired.
  3. `zfs destroy -r` the kept disk. That removes the discarded future and
     its scheduled snapshots.
- A checkpoint that a clone depends on can't be released by a plain destroy,
  and isn't. It stays until the kept disk that depends on it is dropped.
- **Disk use stays bounded by `keep`:** every kept disk holds at least its
  pre-restore checkpoint, and is dropped once none of its checkpoints is
  live.
- **Machine delete** drops every kept disk first, then deletes as today.

### 3. Say what a restore can't undo (control)

- `GET …/machines/{machine}/checkpoints` lists the machine's checkpoints,
  newest first. Each entry gives:
  - the thread, and the person's last message before the checkpoint, cut
    short;
  - when it was taken, and its consistency;
  - whether it is live, retired or discarded.

  It needs the owner right, as restore does, and so does the preview.
- `GET …/machines/{machine}/checkpoints/{id}/restore-preview` lists what a
  restore to that checkpoint can't undo: the tool calls journaled after its
  boundary, on every thread of the machine, that may have reached outside it.
  - The classification reuses what every tool already declares (`tools::Spec`):
    - a call that changed nothing (`tools::changes` is false, as for a
      `bash` command `read_only` proves only reads) is not an effect;
    - an `inside` call to a tool that only touches the machine's files
      (`write_file`, `edit_file`, `lsp_rename`) is undone by the restore,
      and is counted;
    - every other changing call is listed: `bash`, `debug`,
      `integration_run`, `spec_refresh`, every `outside` tool (MCP,
      purchases, upstream sync, and the like) and any unknown tool.
  - Each listed call shows its thread, time, tool and a short summary of its
    arguments, redacted as they were journaled.
- The restore reply and `provider.checkpoint.restored` carry the same list,
  under `outside_effects`, plus the pre-restore checkpoint and the kept disk.

### 4. A Restore button (console)

- A **Checkpoints** section on the machine page shows the list above.
- Each row has **Restore…**, for people with the restore right (owner and
  admin).
- The confirm dialog says:
  - the machine will stop;
  - the current disk is kept, so this can be undone;
  - and it lists the outside effects from the preview.
- After a restore, the page offers **Undo restore…**. It opens the same
  dialog for the pre-restore checkpoint.

## What does not change

- No memory snapshots, and no resume. A restored machine boots fresh,
  interrupted work is never re-run, and the journal stays the authority.
- **Replication:** a restored disk still fails its incremental send until an
  operator reconciles the replica, as it does today. Kept disks are outside
  `machines/`, so replication and the hourly and daily snapshot classes
  ignore them. A kept disk's scheduled snapshots go when it is dropped.
- **Old journals:** `discarded_checkpoints` in earlier
  `provider.checkpoint.restored` events still makes restore refuse those
  checkpoints.

## Red proofs (`tests/mutations/`)

- A restore destroys nothing: every snapshot before it is still there.
- The machine boots the target, and the pre-restore checkpoint is published.
- Undo, a restore to the pre-restore checkpoint, gives back the head.
- A retry with the same restore id makes no second kept disk.
- Retention drops a kept disk only when none of its checkpoints is live, and
  promotes its dependents first.
- Machine delete leaves no kept disk behind.
- The preview lists a `bash` call after the checkpoint and leaves out a
  `write_file`.
- The console's Restore control is shown only with the restore right, and the
  dialog lists the preview's outside effects.

FakeSys gains `promote`, `rename` and `origin`, so the host tests model
clone dependencies. The ZFS commands are also checked on real OpenZFS again,
as in the evidence above.

## Decisions for the owner

1. **When to promote:** at drop time, not at restore time (recommended,
   from the evidence above).
2. **How long a kept disk stays:** until none of its checkpoints is live,
   so it counts toward `keep` (recommended), or for a fixed time.
3. **What counts as reaching outside:** every tool that isn't disk-only,
   unknown tools included (recommended, conservative).
4. **Order:** slices 1→4 on this branch, each verified before the next,
   then one merge on your OK.

## Verification

See `docs/verification/undoable-restore-2026-10-28/`.
