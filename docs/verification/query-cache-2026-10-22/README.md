# A run reads each step's new events; statements are kept (2026-10-22)

The first traces ([otel-tracing](../otel-tracing-2026-10-22/README.md)) left
two leads besides the machine reach: a run re-read its whole journal at every
step, and every statement was prepared again on every call. Both are fixed
in commit `6804def`.

## The run's journal

**Before.** `Threads::drive` called `open_run` at the top of every step,
after each model call and each tool call. `open_run` makes three queries;
the last reads every event since the run's `turn.started`. A run of n steps
therefore read about n²/2 events.

**After.** `drive` keeps the run it opened. At each step, `catch_up` reads
only the events after the last one the run holds: one query, and only new
rows. A terminal event among them is the same internal error as before
("the open run went away"), where `open_run` would have found no open run.

Nothing else can change a running thread's events, so a kept copy cannot go
stale:

- every event is appended under the thread's row lock, with the next `seq`
  (`insert_event`), so none can appear behind one already read;
- `redact_thread_event` (migration 34) refuses a running thread (`busy`).

| A run of eight `bash` calls (36 events) | Before | After |
|---|---:|---:|
| Journal rows read through the events queries | 179 | 67 |
| Open-run lookups in the run's span | 10 | 1 |

"Before" is the old loop as the `run-looks-up-its-open-run-once` mutation
restores it, measured by the same test.

The end-of-run `open_run` in `Threads::finish` still runs once per run,
outside the run's span.

## Statements

**Before.** No query used `prepare_cached`. tokio-postgres prepares SQL
passed as text on every call: a Parse round trip, then the query, then a
Close. In the first trace all 168 statements carried `hearth.db.prepared`.

**After.** `db::GenericClient` prepares a statement once per connection and
keeps it, in deadpool's per-connection statement cache
(`RecyclingMethod::Fast` leaves the cache in place). It is implemented for
three types, and not for tokio-postgres's own client or transaction:

- the pooled connection (`ClientWrapper`);
- its transactions (`deadpool_postgres::Transaction`, sharing the
  connection's cache);
- the pool's checkout (`deadpool_postgres::Client`).

Every helper that took `tokio_postgres::GenericClient` now takes it, and
the call sites changed with it (`&**client` → `&*client`, `&*tx` → `&tx`).

- **Kept that way by clippy.** `clippy.toml` lists tokio-postgres's
  text-preparing methods (`query`, `query_one`, `query_opt`, `execute`,
  `query_raw`, `execute_raw`, `prepare`, on `Client`, `Transaction` and
  `GenericClient`). The library denies them (`#![deny]` in lib.rs).
  Cargo.toml allows them for the package, so tests and the binary may still
  query a connection directly.
- **Not cached, on purpose.** The migration path (`migrate_with`,
  `apply_runtime_grants`, `redaction::rules::install`) and `check_current`
  keep tokio's methods: they run around schema changes.
- **Tests take the cache too.** `TestDb::connect` returns a `ClientWrapper`
  on the same connection (as the database's owner), so library calls in
  tests use the cache. Three test helpers that named tokio's types now name
  deadpool's.
- **Query spans name their connection.** `hearth.db.connection` is the
  pooled connection's number in this process, so a trace shows which
  connection prepared what ([tracing](../../operations/tracing.md)).

| A run of eight `bash` calls | Cache off | After |
|---|---:|---:|
| Statements | 534 | 534 |
| Prepared | 534 | 91 to 95 |
| Prepared again on a connection that already had the statement | 78 | 0 |

"Cache off" is a one-time measurement, not part of the commit: every
`prepare_cached(sql)` in `db.rs` was replaced by `sql`, the test was run,
and the file was restored.

**How many statements a connection keeps.** The cache never evicts, so its
size is the number of distinct statement texts. Dynamic SQL interpolates
only fixed shapes, so that number is bounded:

- notes: a column chosen by the note's kind;
- redaction: the stores and key columns of the fixed store registry, with
  placeholders, never values;
- the fixed `INSERT` of notifications;
- constant fragments such as `EVENT_COLUMNS`.

**A kept statement and a live migration.** A kept statement whose table
changes shape can fail with "cached plan must not change result type". A
few queries read `SELECT *` (gateway accounting, provider sessions, durable
sessions). The [upgrade procedure](../../operations/upgrade-and-rollback.md)
stops every instance before `migrate`, and an old instance turns not ready
once a new one migrates, so a serving process does not meet it.

## Tests

In the Lima VM `fcnest`.

- **`a_run_reads_its_journal_once_not_once_per_step`**
  (`tests/otel_traces.rs`). One run of eight `bash` calls, then an answer.
  The run's span may hold at most two open-run lookups. The events queries
  may return at most twice as many rows as the run wrote events.
- **`a_connection_prepares_each_statement_once`** (the same run). No
  statement text is prepared twice on one `hearth.db.connection`. Some
  statement must run twice on one connection, so the check cannot pass
  vacuously.

| Run | Result |
|---|---|
| `cargo clippy -p hearth-control --all-targets -- -D warnings` | clean |
| The same with `--features synthetic-provider` | 3 lints in test files this change does not touch (`tests/provider_native/common.rs` dead code ×2, `tests/native_guest_acceptance/support.rs` `chunks_exact`); the same 3 at `59d75d6` |
| Full `hearth-control` suite, plain (107 test binaries) | 608 passed, 0 failed, 15 ignored |
| The same as `hearth_app` | 608 passed, 0 failed, 15 ignored |
| The 9 test binaries gated on `synthetic-provider` | 83 passed, 8 failed, 1 ignored; the same 8 fail at `59d75d6`, at the same lines with the same errors |
| `scripts/check-before-commit.sh` on the commit's files | passed |

The eight failures that predate this change are in tests that plain
`cargo test` never builds:

- `provider_native_permissions` (4): `Denied("not allowed to tool.approve")`;
- `provider_sessions` (2): `Denied("not allowed to thread.view")`. These
  look like the explicit machine grants (`2ce0256`) reaching fixtures that
  give none; not investigated here.
- `provider_native_lifecycle` (2): the schema-23 upgrade tests fail with
  `Internal("database: db error")` at `store.begin`, before any migration
  runs.

## Red proofs

`scripts/regression-mutation-check.sh` from commit `6804def`: **all 5
caught.** The clippy check was first reported BROKEN: its script had kept a
template's doubled braces (`{{ … }}`), so bash ran its `exit 3` on the clean
tree too. Fixed, it was replayed alone and caught.

| Mutation | Defect | Caught by |
|---|---|---|
| `run-reads-only-what-each-step-added` | `catch_up` clears the run and reads it from its start again | `a_run_reads_its_journal_once_not_once_per_step` |
| `run-looks-up-its-open-run-once` | each step calls `open_run` again, as before | the same |
| `connection-keeps-its-statements` | a pooled connection's `query_opt` passes the text | `a_connection_prepares_each_statement_once` |
| `transaction-keeps-its-statements` | a transaction's `query_one` passes the text | the same |
| `library-refuses-uncached-queries` | `open_run` queries through tokio's own `Client::query_opt` | clippy (`--lib -- -D warnings`) |

## Not done

- The synthetic provider's runtime (`threads/runtime.rs`) still reads its
  run at every step. It is a test fixture behind `synthetic-provider`.
- No test reaches "the open run went away" (a run ended while its runner
  still drove it), before or after this change.
- `provider_state` still reads every provider-state row of the run at each
  step; a builtin run on a model without reasoning items has none.
