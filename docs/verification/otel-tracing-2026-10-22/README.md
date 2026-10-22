# OpenTelemetry tracing (2026-10-22)

**Plan:** [otel-tracing](../../plans/otel-tracing.md). **Operator guide:**
[tracing](../../operations/tracing.md).

## What changed

- `crates/hearth-control/src/otel.rs`: reads the standard `OTEL_*`
  variables, exports over OTLP/HTTP, installs the `tracing` →
  OpenTelemetry bridge, the HTTP request span (W3C `traceparent` in), and
  the background-tick span.
- `crates/hearth-control/src/otel/pg.rs`: database spans read from the
  PostgreSQL wire protocol of each pooled connection, owned by the span that
  checked the connection out (pool hooks).
- Spans at the choke points: the router (`http.rs`), each run
  (`threads/mod.rs`), `Model::converse` (`models.rs`), tool calls, machine
  reach and verify (`threads/calls.rs`), host RPC (`hostrpc.rs`), and every
  background loop's tick (`main.rs`). `db::pool_as` uses the reading
  connector only while traces are on.

## Tests

These ran in the Lima VM `fcnest` through `scripts/lima-dev.sh`
(`--release`, `hearth-control` at `opt-level=0`, one compile job), against
its PostgreSQL 16.

- **`otel::tests`** (4, unit): what the variables ask for: nothing by
  default; the generic endpoint gets `/v1/traces`, the signal one is used
  whole, `OTEL_TRACES_EXPORTER=otlp` alone means `localhost:4318`; JSON on
  request; gRPC and unknown exporters refused; disabling wins.
- **`otel::pg::tests`** (8, unit, fed one byte at a time): a prepared query
  is one span from its Parse with its rows; a statement run again starts at
  its Bind; pipelined exchanges are answered in order; an error keeps its
  SQLSTATE and never its message; a statement that fails to prepare is a
  span; a 4 MiB row is skipped, not buffered; a message that does not frame,
  or an answer to nothing, stops the reading; statement names.
- **`tests/otel_traces.rs`** (3, real router, runner and PostgreSQL, spans
  in memory):
  - `an_agent_run_is_one_trace_of_model_calls_tool_calls_and_queries`: a
    run with one `bash` call is a root `invoke_agent` span linked to the
    `POST …/threads` request (201); two `chat` spans with tokens and
    `["tool_calls"]` then `["stop"]`; one `execute_tool bash` (outcome
    `done`) with its `hearth.machine.reach`; every query's parent is in the
    trace, and both the run and the tool made some.
  - `a_query_is_a_span_of_whoever_checked_its_connection_out`: with a pool of
    one connection, a prepared query (rows, text, `prepared`), a missing
    table (SQLSTATE `42P01`, error status), `START TRANSACTION` / `COMMIT`
    without text; a checkout outside any span records nothing; the recycled
    connection's next query belongs to its new owner.
  - `a_request_continues_its_callers_trace_and_keeps_no_path`: `GET
    /healthz` with a `traceparent` is a child of the caller; an unrouted
    request is named `GET`, and its path appears in no attribute.
- **`tests/otel_export.rs`** (1): with only `OTEL_EXPORTER_OTLP_ENDPOINT`
  and `OTEL_SERVICE_NAME` set, a span reaches a local OTLP receiver at
  `/v1/traces` as `application/x-protobuf`, sent at shutdown, carrying the
  span, service and scope names. With nothing set, nothing is installed.

| Run | Result |
|---|---|
| Full `hearth-control` suite, plain (106 test binaries) | 591 passed, 0 failed, 15 ignored |
| The same as `hearth_app` (`HEARTH_TEST_DATABASE_ROLE=hearth_app`) | 591 passed, 0 failed, 15 ignored |
| `cargo clippy -p hearth-control --all-targets -- -D warnings` (no allows) | clean |
| `scripts/check-before-commit.sh` on the commit's files | passed (gitleaks, rustfmt, toml, migration numbers; the others had no files) |

The ignored tests are the existing live and real-stack ones; none is new.
Not run: the `synthetic-provider` feature build, `hearth-cli`, the console,
any smoke test on a real Firecracker machine, and an export to a real
collector or backend (the export test's receiver is an axum route).

### Red proofs

Twelve mutations under `tests/mutations/otel-*`, replayed with
`scripts/regression-mutation-check.sh` (each check passes on the clean tree
and fails with its defect, matching `expect`). **All 12 caught**
(`regression-mutation-check: all 12 defects caught`), from commit `15a3725`:

| Mutation | Defect | Caught by |
|---|---|---|
| `otel-query-owner-taken-at-checkout` | the post-create hook no longer claims the connection | `a_query_is_a_span_of_whoever_checked_its_connection_out` |
| `otel-query-owner-follows-each-checkout` | the post-recycle hook no longer claims it | the same |
| `otel-failed-prepare-is-a-query` | a failed prepare makes no span | `otel::pg::tests::a_statement_that_fails_to_prepare_is_a_query_with_its_error` |
| `otel-simple-query-text-not-kept` | simple-query text is recorded | `a_query_is_a_span_of_whoever_checked_its_connection_out` |
| `otel-large-row-not-buffered` | row bodies are buffered | `otel::pg::tests::a_large_row_is_skipped_not_kept` |
| `otel-run-is-a-trace-of-its-own` | the run span inherits the request as parent | `an_agent_run_is_one_trace_of_model_calls_tool_calls_and_queries` |
| `otel-chat-span-records-usage` | a reply's tokens and ending are not recorded | the same |
| `otel-tool-span-records-outcome` | a tool call's outcome is not recorded | the same |
| `otel-request-continues-callers-trace` | the caller's `traceparent` is ignored | `a_request_continues_its_callers_trace_and_keeps_no_path` |
| `otel-request-path-never-recorded` | `url.path` is recorded | the same |
| `otel-grpc-is-refused` | `grpc` is accepted as protobuf over HTTP | `otel::tests::json_is_spoken_on_request_and_grpc_is_refused` |
| `otel-export-is-protobuf-by-default` | JSON becomes the default protocol | `spans_are_posted_as_protobuf_to_the_named_collector` |

## What the first traces show

The run test's trace is a scripted world (a scripted model, a local sshd
for the machine, a fresh database), so its durations mean nothing; its query
counts are Hearth's own. One run, one user message, two model calls and one
`bash` call made **206 queries**:

| Span | Queries | Most repeated |
|---|---:|---|
| `invoke_agent hearth` (the run itself) | 101 | `SELECT thread_events` 17, `SELECT threads` 12, `WITH threads` 11, 9 transactions |
| `execute_tool bash` | 18 | admission and result: `SELECT threads` 3, 2 transactions |
| `hearth.machine.reach` under the tool call | 51 | `SELECT team_members` 5, `SELECT users` 5, `SELECT machine_accounts` 4, 4 transactions |
| `hearth.machine.reach` at the end of the run (the changes snapshot) | 36 | `SELECT team_members` 4, 4 transactions |
| `chat chat-v1`, twice | 0 | |

Leads, not fixes (none was changed here):

- **Reaching a machine costs 36 to 51 queries** in 4 transactions, for each
  tool call that runs in the machine and again for the end-of-run snapshot.
  Authorization (`team_members`, `users`, `machine_grants`), account
  provisioning and the activity lease are each looked up more than once.
- **The run re-reads its journal every step.** `Threads::open_run` (three
  queries) runs again after each model call and tool call, and loads every
  event since the run started (`SELECT thread_events` 17 times here), so the
  rows a run reads grow with the square of its steps.
- **Statements are prepared on every call.** No query uses
  `prepare_cached`; tokio-postgres prepares SQL passed as text each time it
  runs, so each query is two round trips. In this run all 168 statements
  carried `hearth.db.prepared`; the other 38 queries were `START
  TRANSACTION` and `COMMIT`.

The breakdown and the prepared count came from a temporary probe in the run
test, removed before commit.

Followed up the same day: reaching a machine now makes 25 queries (36
before) for a running machine and 33 (51) when it wakes it, held by a query
budget test ([machine-reach-queries](../machine-reach-queries-2026-10-22/README.md)).
A run now reads each step's new journal events only, and each connection
prepares a statement once and keeps it
([query-cache](../query-cache-2026-10-22/README.md)).
