# Traces

`hearth-control serve` can export OpenTelemetry traces over OTLP/HTTP to any
collector or backend: an OpenTelemetry Collector, Jaeger, Grafana Tempo,
SigNoz, or anything else that accepts OTLP. Nothing is bundled and nothing is
sent unless you ask ([plan](../plans/otel-tracing.md)).

Traces answer what `/metrics` ([monitoring](monitoring.md)) cannot: where one
slow request or one agent run spent its time, and how many queries it made.

## Turning it on

Set the standard variables in the service's environment (for systemd, an
`Environment=` line or an `EnvironmentFile=`), then restart it:

```bash
OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318   # traces go to …/v1/traces
OTEL_SERVICE_NAME=hearth-control                    # the default
OTEL_RESOURCE_ATTRIBUTES=deployment.environment.name=prod
```

| Variable | Effect |
|---|---|
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Turns export on; `/v1/traces` is appended. |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` | The same, used as the whole URL. Wins over the one above. |
| `OTEL_TRACES_EXPORTER` | `otlp` turns export on to `http://localhost:4318` when no endpoint is named; `none` turns it off. Anything else is refused at startup. |
| `OTEL_SDK_DISABLED=true` | Turns it off whatever else is set. |
| `OTEL_EXPORTER_OTLP_PROTOCOL` | `http/protobuf` (the default) or `http/json`. `grpc` is refused at startup: Hearth has no gRPC client, and protobuf sent to port 4317 would be lost. |
| `OTEL_EXPORTER_OTLP_HEADERS` | Headers for each export, such as a backend's token (`authorization=Bearer%20…`). Keep them in an `EnvironmentFile=` readable only by root. |
| `OTEL_EXPORTER_OTLP_TIMEOUT`, `OTEL_EXPORTER_OTLP_COMPRESSION` | As the specification says (`gzip` is not built in). |
| `OTEL_TRACES_SAMPLER`, `OTEL_TRACES_SAMPLER_ARG` | Sampling, such as `parentbased_traceidratio` and `0.1`. Everything is kept by default. |
| `OTEL_BSP_*` | The batch exporter's queue and delay. |

An `https://` endpoint uses the same TLS stack as the rest of the control
plane. On shutdown the control plane sends what it has buffered before it
exits.

With export off, nothing changes: no subscriber is installed and database
connections are opened exactly as before.

### Trying it locally

Any OTLP receiver works. Two that need no account:

```bash
# Jaeger's all-in-one image: UI on :16686, OTLP/HTTP on :4318.
docker run --rm -p 16686:16686 -p 4318:4318 jaegertracing/jaeger:2.11.0
# Or an OpenTelemetry Collector with the file exporter, for scripts and agents
# to read the spans as JSON lines.
```

Pin whichever image or binary you use; the tag above is an example, not a
tested version.

## What is recorded

Every span follows OpenTelemetry's semantic conventions where one exists, so
a backend groups and charts them without Hearth-specific setup.

| Span | Name | Parent | Attributes |
|---|---|---|---|
| HTTP request | `GET /api/v1/threads/{id}` (the route, or the method alone when nothing matched) | the caller's, when it sent a W3C `traceparent` | `http.request.method`, `http.route`, `http.response.status_code`; error status on a 5xx |
| Agent run | `invoke_agent hearth` | none: a trace of its own, linked to the request or tick that started it | `gen_ai.conversation.id` (the thread), `hearth.run.ending` (`completed`, `failed`, `waiting_approval`, …); error status when it failed |
| Model call | `chat <model>` | the run, or whatever made the call (summaries, evals) | `gen_ai.provider.name`, `gen_ai.request.model`, `gen_ai.usage.input_tokens` (every input token, cached or not), `gen_ai.usage.output_tokens`, `gen_ai.usage.cache_read.input_tokens`, `gen_ai.usage.cache_creation.input_tokens`, `gen_ai.response.finish_reasons`, `hearth.gen_ai.first_delta_ms` (time to the first text), `hearth.gen_ai.cost_micros`, `hearth.gen_ai.messages`, `hearth.gen_ai.tools`, `hearth.gen_ai.tool_calls`; on failure `error.type` and the provider's message, cut to 300 characters |
| Tool call | `execute_tool <tool>` | the run | `gen_ai.tool.name`, `gen_ai.tool.call.id`, `hearth.tool.outcome` (`done`, `failed`, `cancelled`, `pending_approval`); `hearth.tool.replay` for a call run again after a restart |
| Reaching a machine | `hearth.machine.reach` | the tool call | waking the machine and signing the agent's certificate |
| Verify | `hearth.verify` | the run | the thread's verify command |
| Host RPC | `host_rpc <op>` | whatever called the host | `rpc.method`, `server.address` (the host's name) |
| Background tick | `tick <loop>` | none | one per tick of the heartbeat, recovery, metering, usage sampling, idle sweep, routines, teammates, loops, evals and redaction loops |
| Database query | `SELECT threads`, `INSERT thread_events`, `BEGIN` | the span that checked its connection out of the pool | `db.system.name`, `db.operation.name`, `db.collection.name`, `db.query.summary`, `db.query.text` (parameters stay `$1`), `db.response.returned_rows`, `db.namespace`, `server.address`; `hearth.db.connection` (the pooled connection's number in this process); `hearth.db.prepared` when the span includes a separate prepare round trip; on error `db.response.status_code` and `error.type` (the SQLSTATE) |

Spans made from `tracing` also carry `code.file.path`, `code.line.number`,
`busy_ns` and `idle_ns` (time spent running versus waiting).

### How database spans are made

No query was changed. While traces are on, each pooled connection's socket is
read as PostgreSQL's wire protocol passes through it
(`crates/hearth-control/src/otel/pg.rs`): every statement executed, and every
simple query (such as `BEGIN` and `COMMIT`), is a span from its first byte
sent to the server's ReadyForQuery. A statement that fails to prepare (a
missing table, say) is a span with its error.

A query's parent is the span that took the connection from the pool, not
necessarily the innermost span when the query ran. A connection taken outside
any span (startup, migrations) records nothing.

### What is never recorded

Request paths and query strings (paths can carry one-time codes), bound query
values, the text of simple queries (they can hold literals), PostgreSQL error
messages, prompts, model output, tool arguments and tool output. Spans carry
thread and tool-call IDs, model and host names, and table names; no person,
email or team name.

## Reading traces for performance

What to look for, in any backend or in exported JSON:

- **Many queries under one span.** Count the database spans per HTTP request
  or per model step. A count that grows with the size of a thread, a team or
  a list is an N+1 or a whole-history reload: look for the same
  `db.query.summary` repeated, or one query whose `db.response.returned_rows`
  grows from run to run.
- **`hearth.db.prepared = true` twice for one statement on one
  `hearth.db.connection`.** Queries through `db::GenericClient` prepare a
  statement once per connection and keep it, so `hearth.db.prepared` marks a
  connection's first run of each statement. A second one on the same
  connection is a query that bypassed the cache and paid an extra round trip;
  in the library, clippy refuses those (`clippy.toml`).
- **Slow model calls.** Compare `hearth.gen_ai.first_delta_ms` (waiting for the
  provider) with the span's whole duration (generating), and
  `gen_ai.usage.input_tokens` against `gen_ai.usage.cache_read.input_tokens`
  (what prompt caching saved).
- **Slow tool calls.** `hearth.machine.reach` shows the time spent waking a
  machine before a tool could run.
- **Ticks.** A `tick <loop>` that grows with the number of machines, threads
  or routines is background work that scales with the installation.
- **Time spent waiting.** `idle_ns` much larger than `busy_ns` means the span
  mostly awaited something: a lock, a pool slot, the network.

## Volume

Each background loop makes a trace per tick (the heartbeat every 15 s, the
routines' tick every `routine_tick_secs`, and so on), each with its queries.
On a busy installation, sample (`OTEL_TRACES_SAMPLER=parentbased_traceidratio`)
or drop `tick *` spans in the collector. Requests and runs keep their callers'
sampling decision.

## Not covered

- Only `hearth-control` is traced. `hearth-host`, the guest agents, the CLI
  and the console are not, and no trace context is sent to model providers
  or hosts.
- Traces only. Metrics stay on `/metrics`; logs stay on stderr.
- A query whose connection was taken outside any span records nothing, and
  one taken by an outer span parents its queries there, even when an inner
  span made them.
- Receiving people's own Claude Code and Codex telemetry is a separate plan
  ([agent sessions](../plans/agent-sessions.md), AS-D5).
