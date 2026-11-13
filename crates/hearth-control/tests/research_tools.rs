//! The research tools (crate::research) in a thread: offered only when the
//! operator configures a research server, a comparison sent only after a
//! person approves it, called over MCP with the thread named by the control
//! plane, and a reply that claims a save without its receipt refused rather
//! than shown as saved.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use common::agent::{world, world_researched};
use hearth_control::research::Research;
use hearth_mcp_http::{Bearer, Endpoint};
use hearth_testmodel::Reply;
use serde_json::{Value, json};

const TOKEN: &str = "research-token-0123456789abcdef0123456789";
const RUN: &str = "0b9e7a8c-4f3e-4d2a-9c1b-2e5f6a7b8c9d";

/// A research server standing for the market desk's: it answers the
/// handshake, records each `tools/call`, and replies with `compare`.
async fn research_server(compare: Value) -> (Research, Arc<Mutex<Vec<Value>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = calls.clone();
    let app = Router::new().route(
        "/mcp",
        post(
            move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                let seen = seen.clone();
                let compare = compare.clone();
                async move {
                    if headers.get("authorization").and_then(|v| v.to_str().ok())
                        != Some(&format!("Bearer {TOKEN}"))
                    {
                        return StatusCode::UNAUTHORIZED.into_response();
                    }
                    let message: Value = serde_json::from_slice(&body).unwrap();
                    let id = message["id"].clone();
                    let reply = |result: Value| -> Response {
                        axum::Json(json!({"jsonrpc": "2.0", "id": id, "result": result}))
                            .into_response()
                    };
                    match message["method"].as_str() {
                        Some("initialize") => {
                            reply(json!({"protocolVersion": message["params"]["protocolVersion"]}))
                        }
                        Some("notifications/initialized") => StatusCode::ACCEPTED.into_response(),
                        Some("tools/call") => {
                            seen.lock().unwrap().push(message["params"].clone());
                            reply(
                                json!({"content": [{"type": "text", "text": compare.to_string()}],
                                     "structuredContent": compare, "isError": false}),
                            )
                        }
                        _ => StatusCode::BAD_REQUEST.into_response(),
                    }
                }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let endpoint = Endpoint::new(&format!("http://{addr}/mcp"), false)
        .unwrap()
        .with_bearer(Bearer::new(TOKEN).unwrap())
        .with_timeout(Duration::from_secs(5));
    (Research::new(endpoint).unwrap(), calls)
}

fn saved_comparison() -> Value {
    let receipt = "a".repeat(64);
    json!({
        "saved": true, "reproduced": true, "mismatches": [],
        "receipt": {"id": receipt, "run_id": RUN, "output_sha256": "b".repeat(64),
                    "snapshot_ids": ["c".repeat(64), "d".repeat(64), "e".repeat(64)]},
        "envelope": {"run_id": RUN, "receipt_id": receipt,
                     "figures_decimal": {"difference_bps": "-9.8451"}}
    })
}

#[tokio::test]
async fn an_unapproved_research_tool_never_reaches_the_server() {
    let (research, calls) = research_server(saved_comparison()).await;
    let outcome = research
        .run(
            uuid::Uuid::new_v4(),
            "compare_model_perspectives",
            &json!({"question": "private context", "providers": ["codex", "codex2"]}),
        )
        .await;

    assert!(
        outcome.is_error,
        "an unapproved research tool must be refused"
    );
    assert!(
        calls.lock().unwrap().is_empty(),
        "an unapproved tool must not reach the research server"
    );
}

#[tokio::test]
async fn a_comparison_runs_over_mcp_names_its_thread_and_journals_the_receipt() {
    let (research, calls) = research_server(saved_comparison()).await;
    let w = world_researched(
        vec![
            Reply::tool(
                "c1",
                "compare_venue_prices",
                json!({"question": "How does BTC compare across venues?"}),
            ),
            Reply::text("Backpack is 9.8451 bps below Hyperliquid.").expecting("-9.8451"),
        ],
        Duration::from_secs(30),
        research,
    )
    .await;
    let t = w.start("compare BTC across venues", json!({})).await;
    let thread = w.settled(&t).await;

    let offered = w.chat.requests()[0].body["tools"].to_string();
    assert!(offered.contains("\"compare_venue_prices\""), "{offered}");
    assert!(offered.contains("\"verify_research_run\""), "{offered}");

    // The question is text the model wrote, bound for another server: a
    // person approves it before anything leaves the control plane.
    assert_eq!(thread["state"], "waiting_approval", "{thread}");
    assert_eq!(w.call_state(&t, "c1").await, "pending_approval");
    assert!(
        calls.lock().unwrap().is_empty(),
        "nothing was sent before approval"
    );
    assert_eq!(
        w.decide(&w.alice, &t, "c1", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&t).await;

    let calls = calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0]["name"], "compare_venue_prices");
    assert_eq!(
        calls[0]["arguments"]["caller_thread"], t,
        "the control plane names the thread"
    );
    assert_eq!(
        calls[0]["arguments"]["question"],
        "How does BTC compare across venues?"
    );

    let results = w.results(&t).await;
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["is_error"], false, "{:?}", results[0]);
    let journaled = results[0].to_string();
    assert!(
        journaled.contains(&"a".repeat(64)),
        "the receipt id is journaled: {journaled}"
    );
}

#[tokio::test]
async fn a_reply_that_says_saved_without_its_receipt_is_refused() {
    let mut lying = saved_comparison();
    lying["receipt"] = Value::Null;
    let (research, _) = research_server(lying).await;
    let w = world_researched(
        vec![
            Reply::tool("c1", "compare_venue_prices", json!({"question": "BTC?"})),
            Reply::text("It could not be saved.").expecting("refused"),
        ],
        Duration::from_secs(30),
        research,
    )
    .await;
    let t = w.start("compare BTC", json!({})).await;
    w.settled(&t).await;
    assert_eq!(
        w.decide(&w.alice, &t, "c1", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&t).await;
    let results = w.results(&t).await;
    assert_eq!(results[0]["is_error"], true, "{:?}", results[0]);
}

#[tokio::test]
async fn without_a_research_server_the_tools_are_not_offered() {
    let w = world(vec![Reply::text("ready")], Duration::from_secs(30)).await;
    let t = w.start("ready", json!({})).await;
    w.settled(&t).await;
    let offered = w.chat.requests()[0].body["tools"].to_string();
    assert!(!offered.contains("compare_venue_prices"), "{offered}");
    assert!(!offered.contains("verify_research_run"), "{offered}");
}
