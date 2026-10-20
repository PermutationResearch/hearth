# Snapshots, replication, point-in-time recovery, off-host copies (2026-10-20)

Conformance review, diagram row "storage and backups": no snapshot policy,
replication, PITR or artifact storage. Guide:
[recovery infrastructure](../../operations/recovery.md).

## What was built

| Piece | Script | Smoke |
| --- | --- | --- |
| Scheduled local snapshots with per-class retention | `scripts/hearth-snapshots.sh` | `smoke-replication.sh` |
| Off-host ZFS replication: incremental, resumable, clone-aware, guid + byte verification, retention on both sides or on the replica only | `scripts/hearth-replicate.sh` | `smoke-replication.sh` |
| WAL archive: zstd + AES-256, atomic, idempotent, never overwrites | `scripts/hearth-wal-archive.sh` | `smoke-pitr.sh` |
| Base backups: `pg_verifybackup`, packed + encrypted, retention by WAL need | `scripts/hearth-pg-basebackup.sh` | `smoke-pitr.sh` |
| Point-in-time restore into a new directory, drill mode beside the live cluster | `scripts/hearth-pitr-restore.sh` | `smoke-pitr.sh` |
| Append-only off-host copies, read back at the destination | `scripts/hearth-offsite.sh` | `smoke-offsite.sh` |
| Schedules | `deploy/systemd/hearth-{snapshot@,replicate,pg-basebackup,offsite}.{service,timer}` | `systemd-analyze verify` |

`hearth-host` machine delete now waits up to 10 s for a disk briefly held by
a `zfs send`, then refuses with a message naming it
(`tests/lifecycle.rs::deleting_waits_out_a_disk_briefly_held_by_a_replication_send`).

## Results (aarch64 `fcnest`, Ubuntu 24.04, OpenZFS, PostgreSQL 16)

- **`scripts/smoke-replication.sh`, 16/16.** Two file-backed pools; the
  checks:
  - per-class retention, with `@base` untouched;
  - a held snapshot kept and reported;
  - first sends with `--verify-data`, a machine received as a clone of its
    image, and a machine cloned from a machine received as a clone of that
    machine;
  - incremental sends;
  - an interrupted stream left resumable, then resumed;
  - a disk changed on the target refused while the others replicate and
    the run fails;
  - a disk deleted at the source kept and listed;
  - retention on both sides, and the newest restore point byte-identical;
  - `--keep-target 0` deletes nothing there, and `--prune-replica` prunes
    there without touching `@base`.

  The first run failed "a machine arrives as a clone of its image": the
  first send carried only the newest snapshot, so `@base` never reached the
  target. Fixed by sending clone-origin snapshots in order.
- **`scripts/smoke-pitr.sh`, 13/13.** A throwaway cluster archiving through
  the script; the checks:
  - base backup verified with `pg_verifybackup`;
  - archived WAL neither plain zstd nor readable;
  - a re-push of identical content succeeds; different content is refused
    and the archive is unchanged;
  - a missing segment returns exit 1;
  - a tampered base backup and a non-empty target are refused;
  - recovery to a moment between the base backup and a `DROP TABLE
    audit_events` stops before that commit and promotes onto timeline 2;
  - all 75 audit rows are back, including the 25 written after the base
    backup, and the restored chains verify against the anchor taken before
    the drop;
  - the drill wrote nothing into the archive;
  - retention keeps 2 of 3 base backups and removes only WAL older than
    the oldest kept one.

  The first run failed: the read-back check refused every segment, because
  the temporary file lacked its suffix and decoded to nothing. Fixed; the
  check now also fails loudly on unknown names.
- **`scripts/smoke-offsite.sh`, 7/7.** The checks:
  - only finished sets, base backups and archived WAL are sent;
  - modes are owner-only at the destination;
  - sets are verified against their manifests and marked;
  - a second run sends nothing;
  - a file changed here never replaces the copy there, and `--verify-all`
    reports it;
  - a set changed there fails;
  - destination retention keeps N and the WAL needed from the oldest kept
    base backup.

  Mutants, each turning the smoke red:

  | Mutant | Checks failed |
  | --- | --- |
  | the INCOMPLETE exclusion placed after the includes | 2 |
  | `--ignore-existing` removed | 2 |

  The overwrite mutant first passed: the corrupted file kept the same size
  and mtime second. The test now gives it a clearly newer time.
- **`scripts/smoke-backup.sh`, 19/19** (unchanged from the database-roles
  slice).
- **`hearth-host` delete test.** It passes, and a mutant without the busy
  retry fails it. Lifecycle tests: 17/17.
- **Units.** `systemd-analyze verify` on every new unit, with the timer
  calendars normalized: `hourly`, `*:0/15`, `*:0/5`. The only findings were
  the scripts not being installed in the VM.

## Not covered

- No second host. `--ssh` paths run the same commands through `ssh host --`
  but were not executed. The `zfs allow` delegation lines in the guide
  follow the OpenZFS documentation and were not run.
- No installed timers on a real host. No measured RPO/RTO: the guide's loss
  table states what the schedules allow.
- No full host rebuild from a replica.
- No PITR drill on a packaged cluster: the drill used `initdb`. A packaged
  cluster has its configuration outside the data directory; in that case
  the restore writes a minimal local-only configuration.
- WAL archive throughput under heavy write load was not measured. The
  command compresses, encrypts and reads back each 16 MiB segment.
