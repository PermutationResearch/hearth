# C14: backup and restore (2026-10-20)

Platform: aarch64 `fcnest` (Ubuntu 24.04, OpenZFS, Postgres 16.15, GnuPG),
disposable file-backed pools of 512 MiB, release `hearth-control` from the
working tree. Not a physical host.

`scripts/smoke-backup.sh --hearth-control ~/hearth-target/release/hearth-control`:
**16 passed, 0 failed**.

- Source: real schema at version 26 via `hearth-control migrate`, with a person,
  team, membership, host and machine; `images/ubuntu` (8 MiB of seeded data,
  `@base`) and `machines/m-0123456789ab` cloned from it and then written, as
  hearth-host lays them out; control and host state with 0600 keys; a mount
  that must not be backed up.
- Backup: only `.gpg` artifacts and the manifest; no plain row readable; the
  backup snapshot removed from the source.
- Refusals: a changed byte in an artifact fails the manifest check before
  decrypting; a wrong passphrase fails; both leave the alternate targets
  empty; a second restore into populated targets is refused.
- Restore: image and machine zvol bytes match (SHA-256 of the devices), the
  image keeps `@base`, schema text matches, every table's rows and every
  sequence match, state files, keys and modes match, mounts are absent, the
  config file returns, and `hearth-control migrate` reports the restored schema
  up to date.
- First run: 15/16. The row check compared whole `pg_dump --data-only` text,
  whose table order follows object ids, which change on restore. Replaced by a
  per-table, key-ordered comparison; no data differed.
- Cleanup: no pools, `hb_*` databases or temp directories left.

`shellcheck -S warning` clean on all three scripts.
