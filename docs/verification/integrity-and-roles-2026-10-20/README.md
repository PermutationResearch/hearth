# Database roles and tamper-evident history (2026-10-20)

Defect 5 of the [conformance review](../../reviews/architecture-conformance-2026-10-20.md):
one database role, append-only enforced only by triggers its owner can
disable, and no tamper evidence. Operator guide:
[database roles and tamper evidence](../../operations/database-roles.md).

## What was built

- **Migration 27 (`0027_integrity_chain.sql`).** Adds the audit hash chain
  (`chain_seq`, `prev_hash`, `hash`, plus a single locked head row) and
  per-thread journal chains, and backfills existing rows in their original
  order. The triggers run as the owner (SECURITY DEFINER), sort last (`zz_`),
  and ignore any chain values a client sends.
- **`integrity::verify`.** Recomputes both chains in Rust from the stored
  columns, in batches of 5,000. It checks continuity, each `prev_hash` and
  hash, the recorded head, journal heads fixed by `integrity.checkpoint`
  audit rows, and an optional external anchor. CLI: `hearth-control audit
  verify [--anchor SEQ:HEX] | head | checkpoint`.
- **Runtime role `hearth_app`.** `migrate` grants it every run
  (`db::apply_runtime_grants`): read and insert everywhere, no
  UPDATE/DELETE on tables guarded by an append-only trigger, no TRUNCATE or
  DDL, no writes to `schema_migrations` or `audit_chain_head`. Serving uses
  it through `database_role` (`SET ROLE` on each pooled connection). A
  separate serving login is also supported: `owner_database_url` gives
  `migrate` its own connection.
- **Backups.** `hearth-backup.sh` records `audit_anchor` in `manifest.json`.
  `hearth-restore.sh` refuses a dump whose anchored row differs, before
  writing anything. `hearth-backup.service` runs `audit checkpoint` first.

## Results (aarch64 `fcnest`, PostgreSQL 16)

- `tests/integrity.rs`, 4/4:
  - 16 concurrent audit writers form one valid chain, and forged chain
    values are overwritten;
  - a row edited in place is found;
  - a full rewrite of the audit chain is self-consistent but caught by an
    anchor taken before it;
  - a journal edit is found, and a full journal rewrite is caught by a
    checkpoint.
- `tests/runtime_role.rs`, 2/2. As `hearth_app`:
  - allowed: an audit insert, a machine update, an unfinished model-call
    update;
  - refused with 42501: UPDATE/DELETE on `audit_events`, `thread_events`
    and `ssh_certificates`, DELETE on `model_calls`, TRUNCATE, ALTER TABLE
    … DISABLE TRIGGER, writes to `audit_chain_head` and
    `schema_migrations`.

  A table guarded later loses UPDATE/DELETE at the next migrate.
- Mutants (each red against its target test, then restored):
  - hash check skipped → `an_audit_row_edited_in_place_is_found` FAILED;
  - anchor ignored → `a_rewritten_audit_chain…` FAILED;
  - checkpoint ignored → `a_journal_edit…` FAILED;
  - append-only revoke dropped → `the_runtime_role_works…` FAILED;
  - head `FOR UPDATE` dropped → `fresh_chains_verify…` FAILED.

  The last one depends on the race: 16 writers made it fail in this run,
  but it is not deterministic.
- Whole `hearth-control` suite with `HEARTH_TEST_DATABASE_ROLE=hearth_app`:
  300 passed, 1 failed. The failure was the test's lock watcher, not
  serving: PostgreSQL hides other logins' wait state from a non-member role.
  The watchers in `people_accounts`, `membership_races` and
  `teammate_dispatch` now observe through the owner connection, and those
  tests pass in both modes (`membership_races` 0.3 s, where it had silently
  waited out a 5 s fallback).
- `scripts/smoke-backup.sh`, 19/19:
  - the manifest's anchor equals the post-checkpoint head;
  - a manifest whose anchor differs is refused before anything is written;
  - restored rows match;
  - the restored chains verify against the anchor (pg_restore creates
    triggers after the data, so restored rows keep their chain values).
- Throughput (pgbench, 16 clients, 15 s, autocommit): about 4,650 chained
  audit inserts/s, against 34,460/s with the trigger disabled.
  `audit verify` on 200,000 rows took 0.53 s with 13.8 MB peak memory
  (hearth-control built at opt-level 0).

## Not covered

- The strong setup (a separate serving login) was not run: it needs a second
  login and a pg_hba map in the dev VM. Its rights are the same `hearth_app`
  grants tested above; the `pg_hba`/`pg_ident` lines in the guide follow the
  PostgreSQL 16 documentation and are unexecuted.
- History rewritten after the newest anchor is not detectable until a later
  anchor exists.
