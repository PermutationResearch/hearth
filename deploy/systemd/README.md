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

- `hearth-render.socket` + `hearth-render@.service`: the `html_render`
  renderer. Each connection to `/run/hearth-render/render.sock` (group
  `hearth` only) starts one instance, which draws one page in headless
  Chromium and exits. The page's scripts run there, so the instance has no
  network: `PrivateNetwork`, `RestrictAddressFamilies=AF_UNIX` and
  `IPAddressDeny=any`. It needs `hearth-render-page` in `/usr/local/bin` and
  a Chromium at `/usr/bin/chromium` (or edit `HEARTH_RENDER_CHROMIUM`); a
  snap Chromium will not run there. The control plane offers `html_render`
  only when `/etc/hearth/control.toml` names the socket:

  ```toml
  [render]
  socket = "/run/hearth-render/render.sock"
  ```

  On Ubuntu 24.04 and later, Chromium's own sandbox needs user namespaces,
  which AppArmor restricts. Grant them to the Chromium binary alone, with
  the path of the binary `HEARTH_RENDER_CHROMIUM` runs, in
  `/etc/apparmor.d/hearth-render-chromium`, then
  `sudo apparmor_parser -r /etc/apparmor.d/hearth-render-chromium`:

  ```
  abi <abi/4.0>,
  include <tunables/global>
  profile hearth-render-chromium /usr/lib/chromium/chromium-headless-shell flags=(unconfined) {
    userns,
  }
  ```

  Without it Chromium refuses to start ("No usable sandbox!"). The fallback
  is `Environment=HEARTH_RENDER_NO_SANDBOX=1`, which leaves the unit as the
  only boundary around the page's process. Verified installed this way on
  an Ubuntu 26.04 host, with Debian's Chromium unpacked at
  `/opt/hearth-render/chromium` and named by a drop-in
  (`HEARTH_RENDER_CHROMIUM`, `LD_LIBRARY_PATH`, `FONTCONFIG_FILE`) and the
  profile written for that path: refused without the profile, sandboxed
  and with no network with it (`tests/render-egress/host-path.sh`,
  `docs/verification/render-visuals-finish-2026-10-29/`). The
  `/usr/lib/chromium` path above is Debian's package layout and was not
  itself tested; write the profile for the binary your host runs.

```bash
sudo useradd --system --home /var/lib/hearth-control --shell /usr/sbin/nologin hearth
sudo install -m 755 hearth-control /usr/local/bin/hearth-control
sudo install -m 755 hearth-render-page /usr/local/bin/hearth-render-page
for s in hearth-backup hearth-snapshots hearth-replicate hearth-wal-archive hearth-pg-basebackup hearth-pitr-restore hearth-offsite; do
  sudo install -D -m 755 "scripts/$s.sh" "/usr/local/lib/hearth/$s.sh"
done
sudo install -m 644 deploy/systemd/hearth-*.service deploy/systemd/hearth-*.timer deploy/systemd/hearth-*.socket /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now hearth-control.service hearth-backup.timer \
  hearth-snapshot@hourly.timer hearth-snapshot@daily.timer hearth-replicate.timer \
  hearth-pg-basebackup.timer hearth-offsite.timer hearth-render.socket
```

Checked with `systemd-analyze verify` on Ubuntu 24.04 (aarch64 `fcnest`); the
only findings were the scripts not installed there. Not yet run as installed
services on a host.
