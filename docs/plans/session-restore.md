# Fencing and restoring a machine from a session checkpoint

Status: built on `feat/zfs-session-restore`, from `slice-2/control-plane`
`9315209`. Replaces the guest-upload design of `codex/pi-durable-guest-recovery`
(`974e837`), which the owner ruled out on 2026-10-27: checkpoint bytes are a
ZFS snapshot taken by the host, never bytes uploaded into the guest.

Since 2026-10-28 a restore destroys nothing: it swaps in a clone of the
checkpoint and keeps the replaced disk, whose head becomes a checkpoint too
([undoable-restore](undoable-restore.md)). The rollback described in step 2
and under "What a restore loses" is how it was first built.

## The problem

A native provider session ends `stopped` only with a root cleanup receipt
signed in the guest boot it was launched in. When that guest is gone (a
crash, a reboot, a host restart), no such receipt can ever arrive. The
session stays `cleanup_uncertain`, `begin` refuses every later epoch, and the
thread is stuck for good.

## Fencing

The host is more trusted than the guest: it runs the guest's VMM. When the
authenticated host reports a machine `stopped`, no process of any earlier
guest boot is still running. That is enough to retire every unresolved
provider session launched on that machine before the stop.

`POST /api/v1/teams/{team}/machines/{machine}/fence` (machine stop right):

1. Every thread on the machine is locked, in id order. Any thread with a turn
   running or waiting for approval refuses the operation. Recovery takes over
   expired runs first and ends them, so they never block for long.
2. The machine is stopped through the normal audited stop path. Only a reply
   whose machine view says `stopped` counts.
3. Each `active` or `cleanup_uncertain` session on the machine gets a row in
   `provider_runtime_fences`: the host's stop outcome and report, and the boot
   id and root key the launch was pinned to (when it was recorded). The
   session becomes `stopped`. Its pending native permissions are invalidated,
   and `provider.session.fenced` is journaled in its thread.

Migration 0069 lets `stopped` rest on a fence as well as on a root receipt.

## Restoring

`POST /api/v1/teams/{team}/machines/{machine}/restore {"checkpoint": id}`
(machine restore right, the same as delete). It fences first, as above, then:

1. It finds the checkpoint's `provider.checkpoint.published` event among the
   machine's threads. The checkpoint must be on this machine, and no earlier
   restore may have discarded it.
2. It asks the host for op `restore` (`name`, `id`, `guid`). The host refuses
   unless the machine is stopped with an idle disk, its account and growth
   changes are finished, the snapshot is a Hearth checkpoint with the expected
   guid, and the disk's size has not changed since. It then runs
   `zfs rollback -r` to the snapshot and lists every snapshot and bookmark
   that destroyed. It never uses `-R`, so a later snapshot with a clone
   refuses the restore.
3. The checkpoint's thread gets `provider.checkpoint.restored`, with the
   watermark, the snapshot, what the host discarded, and the published
   checkpoints among those (`discarded_checkpoints`). Each other thread on the
   machine with journal events after the watermark (by machine sequence) gets
   `machine.disk.restored`, saying those events are no longer on the disk.

## What happens to the threads afterwards

No thread is resumed. Recovery only takes over `running` threads, so the idle
threads stay idle. The interrupted turn already ended with `turn.failed`, and
its work is not replayed. The next human message starts a fresh turn. A
native thread's `begin` sees the fenced session `stopped` and the newer human
message, and so opens the next epoch.

The machine stays stopped. Starting it boots a new guest. Native turns then
also need the operator to enroll that boot's identity, as they did before.

## What a restore loses

- **Disk writes after the checkpoint**, from every thread and every person on
  that machine. That is the point of a restore, and the journals record it.
- **Newer local snapshots** (hourly and daily, replication, newer
  checkpoints), destroyed by `rollback -r`. The reply lists them, and the
  journal records the published checkpoints among them.
- **Replication of that disk.** The replica keeps replication snapshots
  newer than any the disk has left, and Hearth never receives with `-F`. So
  `hearth-replicate.sh` fails that disk's incremental send, and keeps
  failing it until an operator reconciles the replica's copy.

A restore that keeps the newer snapshots (clone, promote and swap the
dataset) is built since: [undoable-restore](undoable-restore.md). Machine
deletion drops the kept disks first, retention drops one once nothing it
would destroy is live, and replication is unchanged.

## Not built

- Freezing the guest filesystem before a snapshot.

Turn checkpoints and their retention are built since: see
[turn-checkpoints](turn-checkpoints.md). With `[checkpoints]` set, every
built-in and native turn publishes one, and restore refuses one that
retention retired.
