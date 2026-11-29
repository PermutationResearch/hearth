//! Traces (docs/plans/otel-tracing.md): an agent run is one trace of its
//! model calls, tool calls and queries; each query is a span of whoever
//! checked its connection out; a request continues its caller's trace. Real
//! runner, router and PostgreSQL, spans kept in memory.
use crate::common;

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::Duration;

use common::TestDb;
use common::agent::{world, world_checkpointed};
use common::harness::Harness;
use hearth_control::{db, otel};
use hearth_testmodel::{Reply, Usage};
use opentelemetry::trace::{SpanId, Status, TraceContextExt, TraceId};
use opentelemetry_sdk::trace::{InMemorySpanExporter, SdkTracerProvider, SpanData};
use serde_json::json;
use tracing::Instrument;
use tracing_opentelemetry::OpenTelemetrySpanExt;

/// Every span this test binary ends. Installed once: the tests share it and
/// tell their spans apart by trace.
fn exported() -> &'static InMemorySpanExporter {
    static EXPORTER: OnceLock<InMemorySpanExporter> = OnceLock::new();
    EXPORTER.get_or_init(|| {
        let exporter = InMemorySpanExporter::default();
        let provider = SdkTracerProvider::builder()
            .with_simple_exporter(exporter.clone())
            .build();
        otel::install(provider).unwrap();
        exporter
    })
}

fn spans() -> Vec<SpanData> {
    exported().get_finished_spans().unwrap()
}

fn attr(span: &SpanData, key: &str) -> Option<String> {
    span.attributes
        .iter()
        .find(|kv| kv.key.as_str() == key)
        .map(|kv| kv.value.as_str().into_owned())
}

fn is_query(span: &SpanData) -> bool {
    attr(span, "db.system.name").as_deref() == Some("postgresql")
}

/// The spans of `trace`, waiting up to five seconds for one `until` accepts.
async fn trace_until(until: impl Fn(&SpanData) -> bool) -> Vec<SpanData> {
    for _ in 0..100 {
        let all = spans();
        if let Some(found) = all.iter().find(|s| until(s)) {
            let trace = found.span_context.trace_id();
            return all
                .into_iter()
                .filter(|s| s.span_context.trace_id() == trace)
                .collect();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no such span among {:#?}", names(&spans()));
}

fn names(spans: &[SpanData]) -> Vec<String> {
    spans.iter().map(|s| s.name.to_string()).collect()
}

fn children<'a>(spans: &'a [SpanData], parent: &SpanData) -> Vec<&'a SpanData> {
    let id = parent.span_context.span_id();
    spans.iter().filter(|s| s.parent_span_id == id).collect()
}

fn one<'a>(spans: &'a [SpanData], name: &str) -> &'a SpanData {
    let found: Vec<_> = spans.iter().filter(|s| s.name == name).collect();
    assert_eq!(found.len(), 1, "{name} in {:#?}", names(spans));
    found[0]
}

#[tokio::test]
async fn an_agent_run_is_one_trace_of_model_calls_tool_calls_and_queries() {
    exported();
    let usage = Usage {
        input_tokens: 120,
        output_tokens: 7,
        cache_read_tokens: 20,
        cache_write_tokens: 0,
    };
    let w = world(
        vec![
            Reply::tool("c1", "bash", json!({"command": "printf hi"})).with_usage(usage),
            Reply::text("done").with_usage(usage),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("say hi", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");

    let trace = trace_until(|s| {
        s.name == "invoke_agent hearth"
            && attr(s, "gen_ai.conversation.id").as_deref() == Some(id.as_str())
    })
    .await;
    let run = one(&trace, "invoke_agent hearth");
    assert_eq!(
        run.parent_span_id,
        SpanId::INVALID,
        "a run is a trace's root"
    );
    assert_eq!(attr(run, "hearth.run.ending").as_deref(), Some("completed"));

    // The request that started it is linked, not a parent.
    let started = run.links.links.first().expect("a link to the request");
    let request = spans()
        .into_iter()
        .find(|s| s.span_context.span_id() == started.span_context.span_id())
        .expect("the linked span was exported");
    assert_eq!(
        request.name,
        "POST /api/v1/teams/{team}/machines/{machine}/threads"
    );
    assert_eq!(
        attr(&request, "http.response.status_code").as_deref(),
        Some("201")
    );

    let model_calls: Vec<_> = trace.iter().filter(|s| s.name == "chat chat-v1").collect();
    assert_eq!(model_calls.len(), 2, "{:#?}", names(&trace));
    let reasons: Vec<_> = model_calls
        .iter()
        .map(|s| attr(s, "gen_ai.response.finish_reasons").unwrap())
        .collect();
    assert_eq!(reasons, ["[\"tool_calls\"]", "[\"stop\"]"]);
    for call in &model_calls {
        assert_eq!(call.parent_span_id, run.span_context.span_id());
        assert_eq!(
            attr(call, "gen_ai.usage.input_tokens").as_deref(),
            Some("120")
        );
        assert_eq!(
            attr(call, "gen_ai.usage.output_tokens").as_deref(),
            Some("7")
        );
        assert_eq!(
            attr(call, "gen_ai.usage.cache_read.input_tokens").as_deref(),
            Some("20")
        );
    }

    let tool = one(&trace, "execute_tool bash");
    assert_eq!(tool.parent_span_id, run.span_context.span_id());
    assert_eq!(attr(tool, "hearth.tool.outcome").as_deref(), Some("done"));
    assert_eq!(attr(tool, "gen_ai.tool.call.id").as_deref(), Some("c1"));
    assert_eq!(
        children(&trace, tool)
            .iter()
            .filter(|s| s.name == "hearth.machine.reach")
            .count(),
        1
    );

    // Every query has a parent in the trace; the run and the tool both made
    // some.
    let ids: HashSet<SpanId> = trace.iter().map(|s| s.span_context.span_id()).collect();
    let queries: Vec<_> = trace.iter().filter(|s| is_query(s)).collect();
    assert!(
        queries.iter().all(|q| ids.contains(&q.parent_span_id)),
        "{:#?}",
        names(&trace)
    );
    assert!(children(&trace, run).iter().any(|s| is_query(s)));
    assert!(children(&trace, tool).iter().any(|s| is_query(s)));
    eprintln!(
        "one run: {} spans, {} queries ({} under the run itself, {} under the tool call)",
        trace.len(),
        queries.len(),
        children(&trace, run).iter().filter(|s| is_query(s)).count(),
        children(&trace, tool)
            .iter()
            .filter(|s| is_query(s))
            .count(),
    );
}

/// Queries one reach of a machine may make: authorization, the tunnel's
/// lease and the host's view of the machine, the certificate, and their
/// audit rows. The first reach of the run below also wakes the machine.
/// Each reach also refuses a fleet worker's thread (one query) and a
/// machine that is a cancelled Heartbox, standalone or fleet (one query
/// for both); they took a running machine from 25 to 27.
const REACH_QUERIES: [usize; 2] = [33, 27];

#[tokio::test]
async fn reaching_a_machine_stays_within_its_query_budget() {
    exported();
    let w = world(
        vec![
            Reply::tool("c1", "bash", json!({"command": "printf hi"})),
            Reply::text("done"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("say hi", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let trace = trace_until(|s| {
        s.name == "invoke_agent hearth"
            && attr(s, "gen_ai.conversation.id").as_deref() == Some(id.as_str())
    })
    .await;
    // The tool call's reach (which wakes the machine), then the end-of-run
    // snapshot's (a running machine).
    let mut reaches: Vec<_> = trace
        .iter()
        .filter(|s| s.name == "hearth.machine.reach")
        .collect();
    reaches.sort_by_key(|s| s.start_time);
    assert_eq!(reaches.len(), 2, "{:#?}", names(&trace));
    for (reach, budget) in reaches.into_iter().zip(REACH_QUERIES) {
        // Not counted: the `SET ROLE` a connection the pool opens meanwhile
        // runs first (as `hearth_app`). It is the pool's, and whether the
        // pool opens one is up to it.
        let mut queries: Vec<_> = children(&trace, reach)
            .into_iter()
            .filter(|s| is_query(s) && attr(s, "db.operation.name").as_deref() != Some("SET"))
            .collect();
        queries.sort_by_key(|q| q.start_time);
        let listed: Vec<String> = queries
            .iter()
            .map(|q| {
                let text = attr(q, "db.query.text").unwrap_or_default();
                let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
                format!("{}  {}", q.name, text.chars().take(120).collect::<String>())
            })
            .collect();
        assert!(
            queries.len() <= budget,
            "reaching the machine made {} queries (budget {budget}):\n{}",
            queries.len(),
            listed.join("\n")
        );
    }
}

/// A run of eight `bash` calls, one per model call, then an answer: its
/// trace, and the kinds of the events in its thread's journal.
async fn eight_tool_calls() -> (Vec<SpanData>, Vec<String>) {
    exported();
    let mut script: Vec<Reply> = (1..=8)
        .map(|i| {
            Reply::tool(
                format!("c{i}"),
                "bash",
                json!({"command": format!("printf {i}")}),
            )
        })
        .collect();
    script.push(Reply::text("done"));
    let w = world(script, Duration::from_secs(30)).await;
    let id = w.start("count to eight", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let trace = trace_until(|s| {
        s.name == "invoke_agent hearth"
            && attr(s, "gen_ai.conversation.id").as_deref() == Some(id.as_str())
    })
    .await;
    (trace, w.kinds(&id).await)
}

#[tokio::test]
async fn a_run_reads_its_journal_once_not_once_per_step() {
    let (trace, kinds) = eight_tool_calls().await;
    // The run's own events: those after its `turn.started`.
    let started = kinds
        .iter()
        .rposition(|k| k == "turn.started")
        .expect("the run started");
    let written = (kinds.len() - started - 1) as u64;
    let text = |s: &SpanData| attr(s, "db.query.text").unwrap_or_default();
    let queries: Vec<_> = trace.iter().filter(|s| is_query(s)).collect();
    // The journal read from a point on.
    let read: u64 = queries
        .iter()
        .filter(|s| {
            let text = text(s);
            text.contains("FROM thread_events") && text.contains("seq > $2 ORDER BY seq")
        })
        .map(|s| {
            attr(s, "db.response.returned_rows")
                .and_then(|rows| rows.parse::<u64>().ok())
                .unwrap_or(0)
        })
        .sum();
    // The person's message the open run answers (`Threads::open_run`).
    let lookups = queries
        .iter()
        .filter(|s| text(s).starts_with("SELECT seq, payload->>'text'"))
        .count();
    eprintln!(
        "eight tool calls: {written} events; {read} journal rows read; {lookups} open-run lookups"
    );
    // Once as the run begins (and once as it ends, outside its span), not
    // once a step.
    assert!(
        lookups <= 2,
        "the run looked up its open run {lookups} times"
    );
    // Each step reads only what the step before it wrote. Every step used to
    // read the whole run again.
    assert!(
        read <= 2 * written,
        "the run read {read} journal rows for its {written} events"
    );
}

#[tokio::test]
async fn a_connection_prepares_each_statement_once() {
    let (trace, _) = eight_tool_calls().await;
    let mut ran: HashMap<(String, String), usize> = HashMap::new();
    let mut prepared: HashMap<(String, String), usize> = HashMap::new();
    // Simple queries (BEGIN, COMMIT, SET ROLE) have no text and nothing to
    // prepare.
    for span in trace.iter().filter(|s| is_query(s)) {
        let Some(text) = attr(span, "db.query.text") else {
            continue;
        };
        let connection =
            attr(span, "hearth.db.connection").expect("each query names its connection");
        let key = (connection, text);
        if attr(span, "hearth.db.prepared").is_some() {
            *prepared.entry(key.clone()).or_default() += 1;
        }
        *ran.entry(key).or_default() += 1;
    }
    eprintln!(
        "eight tool calls: {} statements ran, {} prepared",
        ran.values().sum::<usize>(),
        prepared.values().sum::<usize>()
    );
    assert!(
        ran.values().any(|n| *n > 1),
        "no statement ran twice on one connection, so nothing was checked"
    );
    let again: Vec<_> = prepared.iter().filter(|(_, n)| **n > 1).collect();
    assert!(
        again.is_empty(),
        "prepared again on the same connection: {} statements",
        again.len()
    );
}

#[tokio::test]
async fn a_query_is_a_span_of_whoever_checked_its_connection_out() {
    exported();
    let database = TestDb::with_migrations(&[]).await;
    // One connection, so every checkout after the first is a recycled one.
    let pool = db::pool(&database.url, 1).unwrap();

    let first = tracing::info_span!("first checkout");
    async {
        let mut client = pool.get().await.unwrap();
        let rows = client
            .query("SELECT generate_series(1, $1::int)", &[&3i32])
            .await
            .unwrap();
        assert_eq!(rows.len(), 3);
        let missing = client.query("SELECT 1 FROM no_such_table", &[]).await;
        assert!(missing.is_err());
        let tx = client.transaction().await.unwrap();
        tx.query_one("SELECT 1", &[]).await.unwrap();
        tx.commit().await.unwrap();
    }
    .instrument(first.clone())
    .await;
    // Outside any span: nothing is recorded.
    let unowned = pool.get().await.unwrap();
    unowned.query_one("SELECT 'unowned'", &[]).await.unwrap();
    drop(unowned);
    let second = tracing::info_span!("second checkout");
    async {
        let client = pool.get().await.unwrap();
        client.query_one("SELECT 2", &[]).await.unwrap();
    }
    .instrument(second.clone())
    .await;

    let (first_id, second_id) = (
        first.context().span().span_context().span_id(),
        second.context().span().span_context().span_id(),
    );
    let trace = first.context().span().span_context().trace_id();
    drop((first, second));
    let queries: Vec<_> = spans().into_iter().filter(is_query).collect();
    let under = |id: SpanId| -> Vec<&SpanData> {
        queries.iter().filter(|q| q.parent_span_id == id).collect()
    };
    let first_queries = under(first_id);
    assert_eq!(
        names(
            &first_queries
                .iter()
                .map(|s| (*s).clone())
                .collect::<Vec<_>>()
        ),
        [
            "SELECT",
            "SELECT no_such_table",
            "START TRANSACTION",
            "SELECT",
            "COMMIT"
        ]
    );
    assert!(
        first_queries
            .iter()
            .all(|q| q.span_context.trace_id() == trace)
    );
    let series = first_queries[0];
    assert_eq!(
        attr(series, "db.query.text").as_deref(),
        Some("SELECT generate_series(1, $1::int)")
    );
    assert_eq!(
        attr(series, "db.response.returned_rows").as_deref(),
        Some("3")
    );
    assert_eq!(attr(series, "hearth.db.prepared").as_deref(), Some("true"));
    let missing = first_queries[1];
    assert_eq!(missing.status, Status::error("SQLSTATE 42P01"));
    assert_eq!(
        attr(missing, "db.response.status_code").as_deref(),
        Some("42P01")
    );
    assert_eq!(
        attr(first_queries[2], "db.query.text"),
        None,
        "a simple query's text may hold values"
    );

    assert_eq!(
        under(second_id).len(),
        1,
        "a recycled connection serves its new owner"
    );
    assert!(
        !queries
            .iter()
            .any(|q| attr(q, "db.query.text").as_deref() == Some("SELECT 'unowned'")),
        "a checkout outside any span records nothing"
    );
    pool.close();
    database.drop_db().await;
}

#[tokio::test]
async fn a_request_continues_its_callers_trace_and_keeps_no_path() {
    exported();
    let h = Harness::new().await;
    let caller = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";
    let (status, _, _) = h
        .send("GET", "/healthz", &[("traceparent", caller)], None)
        .await;
    assert!(status.is_success());
    let trace = TraceId::from_hex("0af7651916cd43dd8448eb211c80319c").unwrap();
    let spans = trace_until(|s| s.span_context.trace_id() == trace).await;
    let request = one(&spans, "GET /healthz");
    assert_eq!(
        request.parent_span_id,
        SpanId::from_hex("b7ad6b7169203331").unwrap()
    );
    assert_eq!(attr(request, "http.route").as_deref(), Some("/healthz"));
    assert_eq!(
        attr(request, "http.response.status_code").as_deref(),
        Some("200")
    );

    let other = "00-1af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";
    h.send(
        "GET",
        "/no/such/one-time-code-4711",
        &[("traceparent", other)],
        None,
    )
    .await;
    let trace = TraceId::from_hex("1af7651916cd43dd8448eb211c80319c").unwrap();
    let spans = trace_until(|s| s.span_context.trace_id() == trace).await;
    let unrouted = one(&spans, "GET");
    assert!(
        !format!("{:?}", unrouted.attributes).contains("4711"),
        "{:?}",
        unrouted.attributes
    );
}

/// Queries a turn's checkpoint makes, and a retention pass that retires and
/// releases one checkpoint (docs/plans/turn-checkpoints.md).
const CHECKPOINT_QUERIES: usize = 13;
const PRUNE_QUERIES: usize = 9;

#[tokio::test]
async fn a_checkpointed_turn_stays_within_its_query_budget() {
    exported();
    let w = world_checkpointed(
        vec![Reply::text("one"), Reply::text("two")],
        Duration::from_secs(30),
        1,
    )
    .await;
    let id = w.start("first", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "second"})),
        )
        .await;
    assert!(status.is_success(), "{status} {body}");
    assert_eq!(w.settled(&id).await["state"], "idle");
    let runs: Vec<_> = spans()
        .into_iter()
        .filter(|s| {
            s.name == "invoke_agent hearth"
                && attr(s, "gen_ai.conversation.id").as_deref() == Some(id.as_str())
        })
        .collect();
    assert_eq!(runs.len(), 2);
    let second = runs.iter().max_by_key(|s| s.start_time).unwrap();
    let trace: Vec<_> = spans()
        .into_iter()
        .filter(|s| s.span_context.trace_id() == second.span_context.trace_id())
        .collect();
    for (name, budget) in [
        ("hearth.checkpoint.turn", CHECKPOINT_QUERIES),
        ("hearth.checkpoint.prune", PRUNE_QUERIES),
    ] {
        let step = one(&trace, name);
        let mut queries: Vec<_> = children(&trace, step)
            .into_iter()
            .filter(|s| is_query(s) && attr(s, "db.operation.name").as_deref() != Some("SET"))
            .collect();
        queries.sort_by_key(|q| q.start_time);
        let listed: Vec<String> = queries
            .iter()
            .map(|q| {
                let text = attr(q, "db.query.text").unwrap_or_default();
                let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
                format!("{}  {}", q.name, text.chars().take(120).collect::<String>())
            })
            .collect();
        assert!(
            queries.len() <= budget,
            "{name} made {} queries (budget {budget}):\n{}",
            queries.len(),
            listed.join("\n")
        );
    }
}
