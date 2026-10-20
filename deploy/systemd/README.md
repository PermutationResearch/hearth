# systemd units

- `hearth-control.service`: the control plane, as user `hearth`, applying pending
  migrations before each start. Hardened (`systemd-analyze security`: 3.4, OK).
  Probes for monitoring: `GET /healthz` (alive), `GET /readyz` (database answers
  with the expected schema; 503 otherwise), and `GET /metrics` (Prometheus text,
  only when `metrics_token_file` is set in the config, behind that bearer token).
- `hearth-backup.service` + `hearth-backup.timer`: a daily run of
  `scripts/hearth-backup.sh` as root, after an `audit checkpoint`. See
  `docs/operations/backup-and-restore.md`.
- `hearth-snapshot@.service` + `hearth-snapshot@.timer`: local ZFS snapshots;
  the instance is the class and the calendar (`hearth-snapshot@hourly.timer`,
  `@daily`).
- `hearth-replicate.service` + `.timer`: off-host ZFS replication every
  15 minutes.
- `hearth-pg-basebackup.service` + `.timer`: a daily PostgreSQL base backup as
  `postgres`, with retention of base backups and WAL.
- `hearth-offsite.service` + `.timer`: append-only off-host copies of backup
  sets, base backups and WAL every 5 minutes.

The last four are described in `docs/operations/recovery.md`; WAL archiving
itself is PostgreSQL's `archive_command`.

```bash
sudo useradd --system --home /var/lib/hearth-control --shell /usr/sbin/nologin hearth
sudo install -m 755 hearth-control /usr/local/bin/hearth-control
for s in hearth-backup hearth-snapshots hearth-replicate hearth-wal-archive hearth-pg-basebackup hearth-pitr-restore hearth-offsite; do
  sudo install -D -m 755 "scripts/$s.sh" "/usr/local/lib/hearth/$s.sh"
done
sudo install -m 644 deploy/systemd/hearth-*.service deploy/systemd/hearth-*.timer /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now hearth-control.service hearth-backup.timer \
  hearth-snapshot@hourly.timer hearth-snapshot@daily.timer hearth-replicate.timer \
  hearth-pg-basebackup.timer hearth-offsite.timer
```

Checked with `systemd-analyze verify` on Ubuntu 24.04 (aarch64 `fcnest`); the
only findings were the scripts not installed there. Not yet run as installed
services on a host.
