# OpenTelemetry tracing

Status: **approved and built 2026-10-22.** The owner asked, with a pasted note
on vendor-neutral OpenTelemetry instrumentation for agent loops: "for hearth.sh
instrument the code and merge the outcomes right in." Operator guide:
[tracing](../operations/tracing.md). Verification:
[otel-tracing-2026-10-22](../verification/otel-tracing-2026-10-22/README.md).

## Why

The note's goal: instrument once with OpenTelemetry, export standard OTLP to
any backend, so that people and agents can read traces and find slow paths,
O(n) work and high query counts, without a vendor's MCP or backend.

Before this, `hearth-control` had no tracing at all. `/metrics`
([monitoring](../operations/monitoring.md)) counts things across the
installation; nothing showed where one request or one agent run spent its
time, or what queries it made. [Agent sessions](agent-sessions.md) listed "a
native OTLP exporter … later, if anyone needs it"; this is that, for the
control plane's own work.

## Decisions

**OT-D1. Standard OTLP over HTTP, configured only by the standard
variables, off by default.**
- `serve` exports when `OTEL_EXPORTER_OTLP_ENDPOINT`,
  `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` or `OTEL_TRACES_EXPORTER=otlp` asks;
  `OTEL_SDK_DISABLED` and `OTEL_TRACES_EXPORTER=none` turn it off. No
  `control.toml` key, so any OpenTelemetry deployment guide applies as written.
- `http/protobuf` by default, `http/json` on request. gRPC is refused at
  startup: it would add tonic, and every collector accepts OTLP/HTTP.
- No backend is bundled. With export off, no subscriber is installed and the
  database pool is the one it was.
- Crates: `opentelemetry`, `opentelemetry_sdk`, `opentelemetry-otlp` 0.33.1
  (its blocking reqwest client is the reqwest 0.13 Hearth already uses),
  `tracing` 0.1.44, `tracing-subscriber` 0.3.23 (registry only),
  `tracing-opentelemetry` 0.34.0.

**OT-D2. `tracing` spans, named and attributed by the semantic conventions.**
- HTTP server spans (`http.route`, never the path), GenAI spans
  (`invoke_agent`, `chat`, `execute_tool` with `gen_ai.*`), database client
  spans (`db.*`). Hearth's own attributes start with `hearth.`.
- Spans sit at the choke points, not across the code: the router, the run
  task, `Model::converse`, `Threads::execute`, `SshHostRpc::call`, machine
  reach, verify and each background tick.

**OT-D3. Database spans from the wire protocol, not from call sites.**
- About 590 query call sites use `deadpool_postgres` directly. Instead of
  wrapping them, the pool opens its connections itself while traces are on and
  reads (never changes) the PostgreSQL protocol on each socket
  (`otel/pg.rs`). Each executed statement and each simple query is one span;
  a statement's first execution includes its prepare round trip.
- A query's parent is the span that checked its connection out of the pool,
  noted by the pool's post-create and post-recycle hooks. The query runs on the
  connection's own task, so the innermost span at the time of the query is not
  known; the checkout span is.
- A message that does not frame stops the reading of that connection, never
  the connection. A socket the pool cannot open itself falls back to
  tokio-postgres's own connect, untraced.

**OT-D4. Runs and ticks are traces of their own.** A run outlives the
request or tick that started it; it links to it (`follows_from`) instead of
growing a 50 ms request into an hour-long trace. Each background loop's tick
is a root span, so periodic work is visible and can be sampled apart.

**OT-D5. What a span never holds.** No person, email or team name; no
request path or query string; no prompt, model output, tool argument or tool
output; no bound query value; no text of a simple query (it can hold
literals); no PostgreSQL error message, only its SQLSTATE. A failed model
call's provider message is kept, cut to 300 characters.

## The skills in the request

The note pointed at OllyGarden's and Dash0's agent skills, installed with
`npx skills add <GitHub repository>`. They were not installed: Hearth's ground
rules ([briefing](../BRIEFING.md) §2) forbid running downloaded repositories,
and those skills cover Go, Java, Python, Node, .NET, Ruby and browsers, not
Rust. This instrumentation follows the upstream semantic conventions those
skills teach, so the same reading of spans applies.

## Not done

- `hearth-host`, guest agents, the CLI and the console are not traced, and no
  trace context goes out to model providers or hosts.
- No OpenTelemetry metrics or logs; `/metrics` and stderr are unchanged.
- No gRPC and no gzip.
- Of the performance findings in the verification record, reaching a
  machine was cut the same day
  ([machine-reach-queries](../verification/machine-reach-queries-2026-10-22/README.md));
  the run's journal reloads and per-call prepares were fixed the same day too
  ([query-cache](../verification/query-cache-2026-10-22/README.md)).
