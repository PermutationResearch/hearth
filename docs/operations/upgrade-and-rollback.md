# Upgrading and rolling back

How to move an installation to new Hearth binaries, and back. The rules come
from how the binaries treat the database and the host's records. They are
not a supported-version matrix: nothing here was run as an upgrade drill on a
real installation.

## What the binaries enforce

- **The schema is forward only.** `hearth-control migrate` applies every
  pending migration in one transaction, under an advisory lock, and records
  each one's SHA-256.
  - A migration whose text changed after it was applied is refused.
  - `serve` refuses to run against any schema but its own, and so does
    `/readyz`, which answers 503.
  - A binary older than the database's schema is refused: "the database
    schema (N) is newer than this binary (M)".

  So a migration can only be undone by restoring the database.
- **No rolling upgrade across schema versions.** Old instances turn not
  ready as soon as a new one migrates ([several instances](high-availability.md)).
  Expand-and-contract migrations, which a rolling upgrade would need, do not
  exist.
- **hearth-host has no daemon.** Each RPC runs the binary on the host over
  SSH, so replacing the binary changes the next call. Running VMMs keep
  running. Its records (machine and image JSON under `/var/lib/hearth`)
  take new fields with defaults.
- **Two downgrade hazards.**
  - **Private images.** Images materialized from a staged artifact record
    the artifact, which makes them private (team templates). An older
    hearth-host ignores that field and would serve them to anyone by name.
    Do not roll hearth-host back past the private-image change (`c556641`)
    while a host holds a materialized image. Remove those images first, or
    keep the newer hearth-host.
  - **Interrupted imports.** A hearth-host older than the materializer
    (`2e3c035`) does not know interrupted import records. Roll back only
    with none left: `hearth-host image list` reports each interrupted import
    and the `image recover` command for it.

## Upgrading

1. **Look at what is running.**
   - `hearth-control` instances: `hearth_control_instances` on `/metrics`.
   - The schema version: `hearth_schema_version`.
   - Threads mid-run: `hearth_threads{state="running"}`, and
     `hearth_tool_calls_waiting_approval`.

   Running threads are handed over or resumed (below), but a quiet moment
   leaves less to resume.
2. **Back up first.** Run `scripts/hearth-backup.sh`
   ([backup and restore](backup-and-restore.md)), or note the time for
   point-in-time recovery ([recovery](recovery.md)): the schema change is
   one-way. Keep the backup's `manifest.json`, which records the schema
   version and the audit anchor.
3. **Stop every `hearth-control` instance** (`systemctl stop
   hearth-control`). On SIGTERM an instance starts no new work, hands its
   running threads to others by expiring their leases, and lets open
   requests finish for 10 seconds.
4. **Install the new binaries:**
   - `hearth-control` on the control-plane machines;
   - `hearth-host` on every host;
   - the console, which is embedded in `hearth-control`.

   With NixOS, `nixos-rebuild switch` on the new flake revision
   ([NixOS](nixos.md)).
5. **Migrate once,** from one machine: `hearth-control migrate`. It prints
   the versions it applied.
6. **Start the instances.**
   - Check `/readyz` (200) on each, and that `hearth_schema_version` is the
     new one.
   - Check that `hearth_thread_leases_expired` returns to 0: recovery has
     picked up the threads that were running.
7. **Check each host:** `hearth-control host check <host>`. It records the
   host's public images and capacity, and takes off a template any receipt
   whose image the host no longer holds.

## Rolling back

**Before a new migration was applied:** stop the new instances and start the
old binaries. Nothing in the database changed.

**After a migration was applied:** the old binary refuses the newer schema.
Rolling back means going back to the database as it was:

1. Stop every `hearth-control` instance.
2. Restore the database from the backup taken in step 2, or recover it to
   the moment before `migrate` (`hearth-pitr-restore.sh --target-time ...`).
   Anything written after that point is lost: messages, tool calls, usage,
   audit rows.
3. Verify the restored history against an anchor you kept:
   `hearth-control audit verify --anchor SEQ:HEX`.
4. Reinstall the old binaries and start them. `/readyz` must answer 200.
5. Mind the two hearth-host hazards above before putting the old
   hearth-host back.

A machine's disk lives on its host's ZFS pool, not in the database, so a
database rollback does not undo what happened inside machines. A machine
created after the restore point exists on its host but not in the restored
registry. `hearth-control host check` does not adopt it; it needs an
operator.

## Not done

- No upgrade drill on a real installation, and no supported version matrix.
- No rolling upgrade (expand-and-contract migrations).
- No automated rollback, and no adoption of host machines the registry lost
  in a database restore.
