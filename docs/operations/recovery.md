# Recovery infrastructure

Hearth keeps two kinds of state. Machine disks are ZFS volumes on the host.
Everything else is in PostgreSQL. Local snapshots alone do not survive the
loss of the host (spec §5.3). The pieces below keep independent copies and
check them where they land.

| Piece | Protects against | Script | Schedule (systemd) |
| --- | --- | --- | --- |
| Local snapshots | mistakes inside a machine | `hearth-snapshots.sh` | `hearth-snapshot@hourly.timer`, `@daily` |
| Off-host replication | host or pool loss: every disk on a second host | `hearth-replicate.sh` | `hearth-replicate.timer` (15 min) |
| WAL archive | database loss, or a bad change: recover to any moment | `hearth-wal-archive.sh` (as `archive_command`) | continuous; `archive_timeout = 60` |
| Base backups | the starting points for WAL recovery | `hearth-pg-basebackup.sh` | `hearth-pg-basebackup.timer` (daily) |
| Full backup sets | everything at once, including keys and config | `hearth-backup.sh` ([guide](backup-and-restore.md)) | `hearth-backup.timer` (daily) |
| Off-host copies | host loss for the three above | `hearth-offsite.sh` | `hearth-offsite.timer` (5 min) |

Install the scripts in `/usr/local/lib/hearth/` and the units from
`deploy/systemd/`; each unit's header names its environment file.

## How much can be lost

| Event | Recover from | Lose at most |
| --- | --- | --- |
| A machine's disk damaged from inside | local snapshot | the time since the last snapshot class you keep (an hour) |
| The database damaged by a bad change | base backup + WAL to just before it | nothing committed before the chosen moment |
| The database host lost | off-host base backup + WAL | `archive_timeout` + the off-host copy interval (about 6 minutes) |
| The ZFS pool or host lost | replica on the second host | the replication interval (15 minutes) |

These are what the schedules above allow, not measurements of a real
outage. Disks are crash-consistent at each snapshot, as after a power loss.

## Interrupted machine creation

A machine stuck in `creating` retains its name and capacity reservation while
Hearth cannot establish what happened on its host. The machine page identifies
the host and its native machine name when host resources remain. Do not retry
create under that identity, delete the registry row, remove the state directory,
or destroy a dataset merely to clear the reservation: the original create or
clone may still be running, and an incomplete disk may contain data.

1. On the named host, check `hearth-host machine show <native-name>` and inspect
   the host service logs. Use the host's configured `--root` and `--pool` when
   they differ from the defaults. Check the exact machine state directory and
   `<pool>/machines/<native-name>` dataset, including any active VMM, mounts and
   jail resources. A failed inventory is uncertainty, not evidence of absence.
2. If `show` returns a valid machine, let control-plane creation reconciliation
   adopt it. If the host is unavailable, restore host connectivity and wait for
   another sweep. Confirm the machine page leaves `creating`.
3. If resources exist but the machine cannot be inspected, preserve them and
   escalate to the host operator for resource-specific diagnosis and data
   recovery. `machine reconcile` handles interrupted launches of a recorded
   machine; it is not a general partial-create cleanup command.
4. Once a qualified operator has resolved the underlying resources, let the
   control-plane reconciler recheck the exact identity. It releases an absent
   reservation only after the host proves absence and durably fences the name
   against delayed create or clone requests. Never substitute a manual database
   delete for that proof.

## Local snapshots

```bash
hearth-snapshots.sh --pool tank --class hourly --keep 24
hearth-snapshots.sh --pool tank --class daily --keep 14
```

Each run takes one atomic recursive snapshot, `tank/machines@hearth-auto-<class>-<UTC>`,
and keeps the newest N of that class on every disk. It never touches
`@base`, `@clone-*`, replication snapshots or other classes. A snapshot that
cannot be destroyed (a clone was made from it, a hold) is kept and
reported. Deleting a machine deletes its local snapshots; its replica stays.

## Session checkpoints

A session checkpoint is a ZFS snapshot of one machine's disk, named in the
thread's journal. The snapshot holds the bytes; PostgreSQL holds its
identity and the journal head it was taken under. Provider state such as
Pi Durable can be referenced by a checkpoint record, but is never its source.

`hearth-host rpc` op `checkpoint` (`name`, `id`: 32 lowercase hex digits)
takes `<pool>/machines/<name>@checkpoint-<id>` and reports its guid,
createtxg, creation time and consistency. Retrying an id returns the
snapshot already taken. It is refused while the host's own account or disk
growth changes are unfinished. Consistency is `stopped` when the machine was
stopped with no disk writer, and `crash` otherwise: a running guest's
filesystem is not frozen first, so the disk is what a power cut would leave.
For `crash`, the host first flushes the writes it holds in its page cache for
the machine's device (`blockdev --flushbufs`), so the checkpoint keeps every
write the guest's disk has finished, including ones it synced a moment ago.
Firecracker's drive keeps its default `Unsafe` cache, so a guest's sync does
not push them there itself
([evidence](../verification/checkpoint-flush-2026-10-30/README.md)).

`ProviderSessions::publish_checkpoint` publishes one under a live session
lease. It reads the journal head, asks the host for the snapshot, then
re-checks the lease under the thread lock and appends
`provider.checkpoint.published` only if the head has not moved. Otherwise
the snapshot stays on the host, unpublished and without authority.
Publication grants no restore or resume authority.

Turns publish them when the operator keeps them (plan:
[turn-checkpoints](../plans/turn-checkpoints.md)):

```toml
[checkpoints]
keep = 10        # per machine, 1..=100; absent: turns take none
```

- A native turn takes one after its launch is recorded and before its
  gateway opens. A built-in turn takes one after `turn.started` and before
  its first model call, under its run lease. Subagent threads and fleet
  workers take none.
- A failed or slow snapshot (bounded at 30 s) never stops the turn. The
  thread gets `provider.checkpoint.failed` with a reason class (`host`,
  `timeout`, `conflict` or `error`); the host's error text is only in the
  control plane's log.
- After such a turn ends, retention keeps the newest `keep` live
  checkpoints of the machine. It journals `provider.checkpoint.retired` for
  each older one, then has the host destroy it (`hearth-host rpc` op
  `release_checkpoint`: `name`, `id`, `guid`, a plain `zfs destroy`). It
  also destroys snapshots an older restore discarded and unpublished ones at
  least an hour old. A snapshot the host could not destroy (a hold, a busy
  dataset) stays retired and is tried again after the next turn. One a
  clone was made from is not tried until that clone is gone. Op
  `checkpoints` (`name`) lists the checkpoint snapshots on the machine's
  disk and on the disks restores kept for it.
- A disk a restore kept is dropped once every checkpoint dropping it would
  destroy was published and is no longer live (op `drop_kept`: `name`,
  `restore`, `retired`). The host first promotes its newest clone, so the
  snapshots that clone needs move to it. An unpublished checkpoint on a
  kept disk keeps the disk, however old: it may be a whole disk the
  journal never heard of. Inspect it by hand.
- Restore refuses a retired checkpoint.

### Fencing and restore

A native session whose guest boot is gone can never send a root cleanup
receipt, so it stays `cleanup_uncertain` and blocks every later epoch of its
thread. Two machine operations end that (plan:
[session-restore](../plans/session-restore.md)):

- `POST /api/v1/teams/{team}/machines/{machine}/fence` (stop right) stops the
  machine through the host. Once the host's reply shows it `stopped`, every
  `active` or `cleanup_uncertain` session on the machine becomes `stopped`,
  with a `provider_runtime_fences` row. The row keeps the host's report and
  the boot and root key the launch was pinned to. Each such thread gets
  `provider.session.fenced`.
- `POST /api/v1/teams/{team}/machines/{machine}/restore {"checkpoint": id}`
  (owner right) fences the machine, then has the host swap its disk for a
  clone of that published checkpoint (`hearth-host rpc` op `restore`:
  `name`, `id`, `guid`, `restore`, `before`; plan:
  [undoable-restore](../plans/undoable-restore.md)). The checkpoint's thread
  gets `provider.checkpoint.restored`, with the calls after the watermark
  that may have reached outside the machine (`outside_effects`). The
  replaced disk's head is published as a checkpoint (`"turn":
  "pre_restore"`), so restoring it undoes the restore. Every other thread on
  the machine with events after the watermark gets `machine.disk.restored`.
- `GET …/machines/{machine}/checkpoints` lists the published checkpoints,
  newest first. `GET …/checkpoints/{id}/restore-preview` lists what a
  restore to one would not undo. Both need the owner right, as restore
  does. The console shows them under **Checkpoints** on the machine page.

Both refuse while any turn on the machine is running or waiting for
approval. Neither resumes a thread: the interrupted turn stays ended, and the
next human message opens a new epoch. The machine is left stopped. Its next
boot needs the operator to enroll that boot's identity before native turns
run again.

The host restores only a stopped machine with an idle disk. It also checks
that the snapshot has the published guid and that the disk was not resized
since the checkpoint. It destroys nothing:
1. It snapshots the current disk as checkpoint `before`.
2. It clones the target to `<pool>/machines/<name>.restoring`.
3. It renames the current disk to `<pool>/kept/<name>/<restore>`.
4. It renames the clone to `<pool>/machines/<name>`.

The kept disk keeps every snapshot it had: hourly and daily ones,
replication snapshots and newer checkpoints. Kept disks are outside
`machines/`, so replication and the snapshot classes do not see them. A
retry with the same `restore` id finishes a half-done swap or reports the
finished one, and never makes a second. Deleting the machine drops its kept
disks first.

After a restore, the replica still holds replication snapshots newer than
any the machine's disk has, and Hearth never receives with `-F`. So
`hearth-replicate.sh` fails that disk's incremental send, reports it, and
goes on with the other disks, until an operator reconciles the replica's
copy.

Not built yet: freezing the guest filesystem before a snapshot.
`hearth-snapshots.sh` does not prune checkpoint snapshots; turn retention
does, and without `[checkpoints]` they are kept until the machine is
deleted.

## Off-host replication

```bash
hearth-replicate.sh --pool tank --target backup/hearth --ssh replica@vault.example.org
```

- **What a run sends.** Every disk under `tank/images` and `tank/machines`
  goes to `backup/hearth/...` on the other host. The first send is full; a
  machine whose image is already there is received as a clone of that image,
  so it costs only what it changed. Later sends are incremental from the
  newest snapshot both sides have, matched by guid.
- **Interruptions.** An interrupted stream is resumed on the next run.
- **Nothing there is overwritten.** A disk changed on the replica, or one
  with no snapshot in common, is reported and skipped, and the run exits
  non-zero. Disks deleted here stay on the replica and are listed.
- **Verification.** Each run checks the new snapshot by guid on both sides.
  `--verify-data` also hashes each disk's bytes on both sides (it reads
  every disk; run it weekly). `--status` writes a JSON summary for
  monitoring.
- **A replica this host cannot erase.** Give the replica account no destroy
  right, pass `--keep-target 0`, and run retention on the replica host
  itself:

  ```bash
  # on the replica host, as root, once:
  zfs create -o canmount=off backup/hearth
  zfs allow -u replica create,mount,receive,clone,canmount,snapdev backup/hearth
  # there, on a timer:
  hearth-replicate.sh --prune-replica --target backup/hearth --keep-target 14
  ```

  `receive` lets an account force a rollback with `receive -F`. On OpenZFS
  versions that have it, grant `receive:append` instead (Hearth never uses
  `-F`). The permission names follow the
  [OpenZFS `zfs allow` documentation](https://openzfs.github.io/openzfs-docs/man/v2.4/8/zfs-allow.8.html).
  These delegation lines have not been run.
- **Encrypted datasets.** `--raw` sends them without their keys.
- **Machine deletes.** Deleting a machine waits up to 10 seconds if a send
  is reading its disk, then refuses with a message saying so.

### Bringing a machine back from the replica

On a replacement host, send the newest restore point back (from an account
with `send` rights on the replica, e.g. root there), then give the records to
`hearth-host`:

```bash
ssh root@vault zfs send -c backup/hearth/images/ubuntu@hearth-repl-<id> | zfs receive -u tank/images/ubuntu
ssh root@vault zfs send -c backup/hearth/machines/m-<name>@hearth-repl-<id> | zfs receive -u tank/machines/m-<name>
```

Machine and image records (`/var/lib/hearth`) come from the newest backup
set (`host-root.tar`). Restoring a whole host from a replica has not been
drilled.

## Point-in-time recovery

In `postgresql.conf` (restart once to turn archiving on):

```text
wal_level = replica
archive_mode = on
archive_timeout = 60
archive_command = '/usr/local/lib/hearth/hearth-wal-archive.sh push --archive /var/lib/hearth-wal --passphrase-file /etc/hearth/wal.pass %p %f'
```

- **The archive command.** It compresses with zstd and, with the
  passphrase, encrypts with AES-256. It writes a temporary file, reads it
  back, syncs it, then renames it. A segment pushed again with the same
  content succeeds; different content under an archived name is refused and
  never overwritten.
- **Base backups.** `hearth-pg-basebackup.sh` takes a daily one: plain
  format, with its WAL streamed alongside, checked with `pg_verifybackup`,
  then packed, encrypted and read back. Retention keeps the newest N and
  removes only the WAL older than the oldest kept backup. There is never an
  age cutoff.
- **Restoring.** Restore to a moment, into a new directory:

  ```bash
  hearth-pitr-restore.sh --base /var/lib/hearth-pg-base/base-<id>.json \
    --archive /var/lib/hearth-wal --data-dir /var/lib/postgresql/16/restored \
    --target-time '2026-10-20 06:39:00+00' --passphrase-file /etc/hearth/wal.pass
  ```

  It refuses a non-empty directory and a backup that differs from its
  `.json`. It runs `pg_verifybackup` on the unpacked copy, then recovers to
  the last transaction committed at or before the target and promotes. A
  target the archive does not reach fails rather than stopping early.

  Afterwards, check the history against an anchor you kept:
  `hearth-control audit verify --anchor SEQ:HEX`
  ([database roles and tamper evidence](database-roles.md)).
- **A drill beside the live cluster.** Add `--port 5433 --socket-dir
  /tmp/pitr --no-archive --start`. The restored cluster listens on a local
  socket only and writes nothing into the archive. Packaged clusters keep
  their configuration outside the data directory; the restore then writes a
  minimal local-only one and never copies the live one, which names the
  live data directory.

## Off-host copies

```bash
hearth-offsite.sh --dest /srv/hearth --ssh offsite@vault.example.org \
  --backups /var/backups/hearth --pg-base /var/lib/hearth-pg-base --wal /var/lib/hearth-wal
```

- **What goes.** Finished backup sets (never one marked INCOMPLETE), base
  backups and WAL; files still being written are skipped.
- **Append-only.** A file already there is never replaced, so corruption or
  tampering here cannot reach the copy there.
- **Read back there.** Every file sent must match this host's copy. Every
  backup set must match its own manifest before it is marked
  `.offsite-verified`. `--verify-all` rechecks everything already there.
- **Retention there** only when asked (`--keep-backups`, `--keep-pg-base`).
  For a copy an attacker on this host cannot erase, use a destination
  account that cannot delete, and prune there.

## Drills

Each is one command on a Linux host with ZFS and PostgreSQL 16, using
disposable pools, clusters and directories:

```bash
scripts/smoke-replication.sh                                  # snapshots + replication, 16 checks
scripts/smoke-pitr.sh --hearth-control target/release/hearth-control   # 13 checks
scripts/smoke-offsite.sh                                      # 7 checks
scripts/smoke-backup.sh --hearth-control target/release/hearth-control # 19 checks
```

Run them after changing any of these scripts, ZFS or PostgreSQL versions, or
archive targets.
