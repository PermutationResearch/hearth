# Database roles and tamper evidence

Two layers protect the history Hearth keeps (audit log, thread journal, model
ledger, certificates). Separate roles stop a fault or an injected statement in
serving from rewriting it. Hash chains make any rewrite visible, including
one by the database owner.

## Roles

| Role | Who | Rights |
| --- | --- | --- |
| owner (e.g. `hearth`) | `hearth-control migrate` | owns every table, function and trigger |
| `hearth_app` (`NOLOGIN`) | serving connections | read every table; insert everywhere except `thread_event_redactions`; update and delete only where no append-only trigger guards the table; no TRUNCATE, no DDL, no writes to `schema_migrations` or `audit_chain_head`; may execute `redact_thread_event()`, `redact_stored()` and `native_gateway_grant_lock()` |

`migrate` grants these rights on every run, pending migrations or not, so a
table added later is covered. A table guarded by `threads_append_only`,
`audit_events_append_only` or `ssh_certificates_append_only` loses UPDATE and
DELETE for the role. If `hearth_app` does not exist, `migrate` grants nothing
and serving runs as the owner.

A row lock (`SELECT … FOR SHARE` or `FOR UPDATE`) needs UPDATE on the table,
so the role cannot lock a row of an append-only table either. Where serving
needs such a lock, a `SECURITY DEFINER` function takes it as the owner and
writes nothing. For gateway grants,
`native_gateway_grant_lock(jti, exclusive)` (migration 49) share-locks a grant
to verify it and locks it exclusively to revoke it. Before revoking UPDATE on
another table, look for locking reads of it in the code and in invoker-rights
functions.

Immutable commerce purchases use `commerce_purchase_lock(id, person_id)`
(migration 55). The function locks a matching purchase and writes nothing;
serving reads its latest event in a separate statement after the lock. This
keeps concurrent transitions serialized without granting purchase UPDATE or
DELETE. `migrate` grants execution only to the serving role.

Create the role once, as a superuser:

```sql
CREATE ROLE hearth_app NOLOGIN;
```

Then choose one of the two setups below and run `hearth-control migrate`.

### Strong: a serving login that owns nothing

Serving logs in as `hearth_serve`, which only inherits `hearth_app`. Injected
SQL cannot get more rights than that, because there is no owner role in the
session to switch back to.

```sql
CREATE ROLE hearth_serve LOGIN IN ROLE hearth_app;
```

With peer authentication, map the service's OS user to both logins:

```text
# pg_ident.conf
hearth   hearth   hearth
hearth   hearth   hearth_serve

# pg_hba.conf (before any broader local line)
local   hearth   hearth,hearth_serve   peer map=hearth
```

```toml
# /etc/hearth/control.toml
database_url = "host=/var/run/postgresql dbname=hearth user=hearth_serve"
owner_database_url = "host=/var/run/postgresql dbname=hearth user=hearth"
```

### Convenient: one login, `SET ROLE`

```sql
GRANT hearth_app TO hearth;
```

```toml
database_role = "hearth_app"
```

Every serving connection runs `SET ROLE hearth_app` before its first
statement. That stops application faults, but a session can leave a role it
set (`RESET ROLE`, `set_config('role', ...)`), so injected SQL can reach owner
rights. Use the strong setup when that matters.

Local admin commands (`host enroll`, `audit …`) use `database_url` and, if it
is set, `database_role`.

## Hash chains (migration 27)

- **Audit log**: one chain over every row. `chain_seq` is the row's place;
  `hash = sha256(prev_hash || fields)`, where the fields are joined by 0x1f.
  The first `prev_hash` is 32 zero bytes. A trigger assigns all three values;
  any values a client sends are ignored. The trigger locks the single
  `audit_chain_head` row, so the chain order is the commit order.
- **Thread journal**: one chain per thread, in `seq` order. Threads never wait
  on each other.
  - **Since migration 34,** a link covers the SHA-256 of the event's payload
    (`payload_sha256`, set by a trigger), not the payload itself.
  - **Redaction.** A recorded redaction may then replace a payload:
    `redact_thread_event()`, see
    [historical redaction](../plans/historical-redaction.md). It is the only
    such path:
    - it is the guard's one exception;
    - it writes a `thread_event_redactions` row and a `redaction.applied`
      audit row;
    - `hearth_app` may call it, but cannot update the journal or write a
      redaction record itself.
  - **The one-time re-chain.** Migration 34 re-chained the existing journal
    once:
    - each event keeps its old hash in `v1_hash`;
    - an `integrity.rechain` audit row fixes the digest of the old heads;
    - checkpoints written before it are checked against the old hashes.

```bash
hearth-control audit verify                 # recompute both chains
hearth-control audit verify --anchor SEQ:HEX
hearth-control audit head                   # SEQ:HEX of the newest audit row
hearth-control audit checkpoint             # write every thread's head into the audit chain
```

`verify` exits non-zero and prints one `BROKEN:` line per problem:

- a row edited in place ("was changed after it was written"). For the
  journal, that means a payload that no longer hashes to its digest, or to
  its latest redaction's;
- a row edited with its hash recomputed (the next row "does not follow");
- missing rows;
- a recorded head that differs from the rows;
- a redaction record that does not follow the one before it, or that has
  no audit row.

A rewrite that recomputes every later hash is consistent with itself. Only a
copy of the chain kept outside the database exposes it:

- **Anchors.** Each backup's `manifest.json` records `audit_anchor`, the audit
  head when the dump was taken. `hearth-restore.sh` refuses a dump whose
  anchored row has a different hash. `verify --anchor` proves that nothing up
  to the anchor changed. Keep the manifests, or just the anchors, somewhere the
  database owner cannot write.
- **Checkpoints.** `audit checkpoint` writes each thread's head into the audit
  chain, so an anchor taken after it also fixes the journals. The backup unit
  runs it before every backup.

Verification reads in batches of 5,000 rows. In the dev VM it checked 200,000
audit rows in 0.53 s with 13.8 MB peak memory.

### Limits

- **Detection, not prevention.** The owner can still rewrite history; verify
  shows that it happened, not what the old values were. The old values are in
  the backups.
- **Rows after the newest anchor are unprotected.** They can be rewritten or
  cut off without detection until a later anchor exists. Back up and record
  anchors as often as you need that window to be short.
- **Audit inserts take turns on one head row.** In the dev VM (4 vCPUs,
  16 clients, autocommit) that measured about 4,650 audit rows/s, against
  34,460/s without the chain. Audit rows come from people's and admins'
  actions, far below that. Inside a transaction, write the audit row last
  (`audit::record` says so), so the head lock is held only until commit.

## Development

The tests run against your login. To also run them through the role:

```bash
sudo -u postgres psql -c 'CREATE ROLE hearth_app NOLOGIN' -c 'GRANT hearth_app TO cno'
HEARTH_TEST_DATABASE_ROLE=hearth_app cargo test -p hearth-control
```

`tests/runtime_role.rs` needs the role and fails, saying so, without it.
