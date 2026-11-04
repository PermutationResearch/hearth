# Backup and restore

Two scripts, run as root on the host (they call `zfs`; give the database URL a
role that can dump and restore the Hearth database).

```bash
scripts/hearth-backup.sh --database-url 'host=/var/run/postgresql dbname=hearth user=hearth' \
  --pool tank --out /var/backups/hearth --passphrase-file /root/hearth-backup.pass \
  --control-state /var/lib/hearth-control --host-root /var/lib/hearth \
  --config /etc/hearth/control.toml --config /etc/hearth/host.toml
```

It writes `hearth-backup-<UTC id>/` with `database.dump.gpg`, `images.zstream.gpg`,
`machines.zstream.gpg`, `control-state.tar.gpg`, `host-root.tar.gpg`,
`config.tar.gpg` and `manifest.json` (artifact SHA-256s, schema version,
the audit chain's `audit_anchor`, datasets, tool versions). Then copy that directory off the host; the script
sends nothing anywhere. Keep the passphrase somewhere else.

```bash
scripts/hearth-restore.sh --backup /mnt/offsite/hearth-backup-20261020T051955Z \
  --database-url 'host=/var/run/postgresql dbname=hearth user=hearth' --pool tank \
  --passphrase-file /root/hearth-backup.pass --control-state /var/lib/hearth-control \
  --host-root /var/lib/hearth --config-dir /etc/hearth
```

Restore needs an empty database, a pool without `images/` and `machines/`, and
empty (or absent) directories, and it checks every artifact before decrypting
anything. Then point the services at the restored paths and start them. No
machine runs until someone starts it.

Restore also refuses a dump whose audit row at the manifest's `audit_anchor`
has a different hash, and prints the command that recomputes the whole
history afterwards: `hearth-control audit verify --anchor SEQ:HEX`. Keep the
anchors where the database owner cannot write them; see
[database roles and tamper evidence](database-roles.md).

## What it guarantees, and what it does not

- The database dump is one serializable snapshot. The ZFS snapshot is atomic
  across every image and machine volume. Running machines are captured
  crash-consistent (as after a power loss), and their device caches are
  flushed first, so a write the guest was told had finished is in the
  snapshot rather than in the host's page cache
  (scripts/lib/flush-devices.sh; docs/verification/checkpoint-flush-2026-10-30).
- The two are not one transaction: the dump is taken first, so a lifecycle
  operation in between can leave a disk newer than its record. A machine
  record that still says running is corrected the next time the control
  plane asks its host (a start, a connection, the idle sweep). There is no
  separate reconciler, and nothing is replayed.
- Off-host copying, scheduling, retention and a key-escrow policy are the
  operator's. Full streams only, no incrementals yet.
- Verified on a single aarch64 VM with disposable file-backed pools
  (`scripts/smoke-backup.sh`). Not yet run against a physical host, a
  populated production pool, or a machine running during the snapshot.
