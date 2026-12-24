//! The research tools (crate::research) in a thread: offered only when the
//! operator configures a research server, a comparison sent only after a
//! person approves it, called over MCP with the thread named by the control
//! plane, and a reply that claims a save without its receipt refused rather
//! than shown as saved.

use crate::common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use common::agent::world_chatgpt_plan;
use common::agent::world_live_comparison;
use common::agent::world_live_plan;
use common::agent::world_researched_with_external_models;
use common::agent::world_researched_with_models;
use common::agent::{world, world_researched};
use hearth_control::research::Research;
use hearth_mcp_http::{Bearer, Endpoint};
use hearth_testmodel::Reply;
use serde_json::{Value, json};

const TOKEN: &str = "research-token-0123456789abcdef0123456789";
const RUN: &str = "0b9e7a8c-4f3e-4d2a-9c1b-2e5f6a7b8c9d";

#[tokio::test]
#[ignore = "requires interactive ChatGPT plan consent and the real Sentinel fixture"]
async fn live_person_plan_comparison_with_sentinel() {
    use futures_util::FutureExt;
    use hearth_control::models::{ModelConfig, ModelKind};
    use std::os::unix::fs::PermissionsExt;
    let dir = common::TempDir::new();
    std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let slot = uuid::Uuid::new_v4();
    let plans = hearth_control::chatgpt_plan::Plans::new(
        hearth_control::chatgpt_plan_store::PlanStore::open(&dir.0).unwrap(),
        slot,
        uuid::Uuid::new_v4(),
        vec!["plan-a".into(), "plan-b".into()],
    )
    .unwrap();
    let sentinel = hearth_control::sentinel::Sentinel::from_file(
        &std::env::var("HEARTH_LIVE_SENTINEL_URL").unwrap(),
        std::path::Path::new(&std::env::var("HEARTH_LIVE_SENTINEL_KEY_FILE").unwrap()),
        Duration::from_secs(20),
    )
    .unwrap();
    let model = |name: &str, slug: &str| ModelConfig {
        name: name.into(),
        kind: ModelKind::OpenaiResponses,
        base_url: "https://api.openai.com/v1".into(),
        model: slug.into(),
        key_file: None,
        input_usd_per_mtok: 1.0,
        output_usd_per_mtok: 1.0,
        cache_read_usd_per_mtok: 1.0,
        cache_write_usd_per_mtok: 1.0,
        context_window_tokens: Some(1_000_000),
        max_output_tokens: 8192,
        timeout_secs: 150,
        prompt_cache: None,
    };
    let a = std::env::var("HEARTH_LIVE_PLAN_MODEL_A").unwrap_or_else(|_| "gpt-6.1-sol".into());
    let b = std::env::var("HEARTH_LIVE_PLAN_MODEL_B").unwrap_or_else(|_| "gpt-6-luna".into());
    let w = world_live_plan(
        plans,
        sentinel,
        vec![model("plan-a", &a), model("plan-b", &b)],
    )
    .await;
    let callback_file = std::env::var("HEARTH_LIVE_PLAN_CALLBACK_FILE").unwrap();
    let port = std::env::var("HEARTH_LIVE_PLAN_CALLBACK_PORT").unwrap();
    let (status, start) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/me/chatgpt-plan/start",
            Some(json!({"redirect_uri":format!("http://127.0.0.1:{port}/auth/callback")})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{start}");
    println!(
        "HEARTH_PLAN_AUTHORIZE_URL={}",
        start["authorize_url"].as_str().unwrap()
    );
    let callback = tokio::time::timeout(Duration::from_secs(300), async {
        loop {
            if let Ok(value) = std::fs::read_to_string(&callback_file) {
                std::fs::remove_file(&callback_file).unwrap();
                break value;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .expect("no browser callback");
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/me/chatgpt-plan/finish",
            Some(json!({"attempt":start["attempt"],"callback":callback})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let outcome = std::panic::AssertUnwindSafe(async {
    let (status, body) = w.call(&w.alice, "GET", "/api/v1/me/chatgpt-plan", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["connected"], true);
    let client = w.h.db.connect().await;
    let person: uuid::Uuid = client.query_one("SELECT id FROM users WHERE email='alice@example.test'", &[]).await.unwrap().get(0);
    for person_id in [None, Some(person)] {
        let (status, body) = w.call(&w.admin, "PUT", "/api/v1/teams/acme/gateway-budgets", Some(json!({"person_id":person_id,"limit_micros":100000000}))).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let thread = w.start("Compare research notes", json!({"token_budget":4000000})).await;
    assert_eq!(w.settled(&thread).await["state"], "waiting_approval");
    assert_eq!(w.decide(&w.alice, &thread, "plan-call", "approve").await, StatusCode::ACCEPTED);
    w.settled(&thread).await;
    let results = w.results(&thread).await;
    let result = results.iter().find(|r| r["call_id"] == "plan-call").unwrap();
    assert_eq!(result["is_error"], false, "{result}");
    let output: Value = serde_json::from_str(result["output"].as_str().unwrap()).unwrap();
    assert_eq!(output["inspection"]["status"], "inspected");
    assert_eq!(output["inspection"]["degraded"], false);
    assert_eq!(output["reputation"]["status"], "available");
    assert_eq!(output["synthesis"]["status"], "answered");
    let id = uuid::Uuid::parse_str(&thread).unwrap();
    let row = client.query_one("SELECT count(*),count(*) FILTER (WHERE outcome='ok' AND input_tokens>0 AND output_tokens>0) FROM model_calls WHERE thread_id=$1 AND purpose='comparison'", &[&id]).await.unwrap();
    assert_eq!(row.get::<_, i64>(0), 3);
    assert_eq!(row.get::<_, i64>(1), 3);
    }).catch_unwind().await;
    let (status, body) = w
        .call(&w.alice, "DELETE", "/api/v1/me/chatgpt-plan", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["remote_revocation_confirmed"], true, "{body}");
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

#[tokio::test]
async fn chatgpt_sign_in_attempt_is_bound_to_the_signed_in_person() {
    use std::os::unix::fs::PermissionsExt;
    let dir = common::TempDir::new();
    std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o700)).unwrap();
    let store = hearth_control::chatgpt_plan_store::PlanStore::open(&dir.0).unwrap();
    let plans = hearth_control::chatgpt_plan::Plans::new(
        store,
        uuid::Uuid::new_v4(),
        uuid::Uuid::new_v4(),
        vec!["chat".into()],
    )
    .unwrap();
    let w = world_chatgpt_plan(plans).await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/me/chatgpt-plan/start",
            Some(json!({"redirect_uri":"http://127.0.0.1:31415/auth/callback"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let attempt = body["attempt"].as_str().unwrap();
    let finish = json!({"attempt":attempt,"callback":"http://127.0.0.1:31415/auth/callback?state=bad&code=bad&client_id=bad"});
    let (status, denied) = w
        .call(
            &w.bob,
            "POST",
            "/api/v1/me/chatgpt-plan/finish",
            Some(finish.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(denied["error"].as_str().unwrap().contains("another person"));
    let (status, body) = w
        .call(&w.alice, "GET", "/api/v1/me/chatgpt-plan", None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["connected"], false);
    let (status, owner_result) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/me/chatgpt-plan/finish",
            Some(finish),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        owner_result["error"]
            .as_str()
            .unwrap()
            .contains("declined or invalid")
    );
}

#[tokio::test]
async fn sentinel_rejects_unsafe_endpoints_and_unprotected_key_files() {
    use hearth_control::sentinel::Sentinel;
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = common::TempDir::new();
    let key = dir.0.join("key");
    std::fs::write(&key, "test-key").unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(Sentinel::from_file("http://127.0.0.1:8123", &key, Duration::from_secs(10)).is_err());
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(Sentinel::from_file("http://127.0.0.1:8123", &key, Duration::from_secs(10)).is_ok());
    assert!(Sentinel::from_file("http://[::1]:8123", &key, Duration::from_secs(10)).is_ok());
    let link = dir.0.join("link");
    symlink(&key, &link).unwrap();
    assert!(Sentinel::from_file("http://127.0.0.1:8123", &link, Duration::from_secs(10)).is_err());
    assert!(Sentinel::from_file("http://example.com", &key, Duration::from_secs(10)).is_err());
    assert!(
        Sentinel::from_file("https://user@example.com", &key, Duration::from_secs(10)).is_err()
    );
}

#[tokio::test]
async fn only_a_team_owner_can_configure_comparison_spending_limits() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let client = w.h.db.connect().await;
    let person: uuid::Uuid = client
        .query_one("SELECT id FROM users WHERE email='alice@example.test'", &[])
        .await
        .unwrap()
        .get(0);
    let path = "/api/v1/teams/acme/gateway-budgets";
    let body = json!({"person_id": person, "limit_micros": 500000});
    let (status, _) = w.call(&w.alice, "PUT", path, Some(body.clone())).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = w.call(&w.admin, "PUT", path, Some(body)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = w.call(&w.alice, "GET", path, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = w.call(&w.admin, "GET", path, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body["budgets"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |entry| entry["person_id"] == person.to_string() && entry["limit_micros"] == 500000
            )
    );
}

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

async fn sentinel_server() -> (
    hearth_control::sentinel::Sentinel,
    Arc<Mutex<Vec<Value>>>,
    tokio::task::JoinHandle<()>,
) {
    use axum::{Json, extract::Query, routing::get};
    let seen = Arc::new(Mutex::new(Vec::new()));
    let inspected = seen.clone();
    let reputations = seen.clone();
    let app = Router::new()
        .route("/inspect", post(move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
            let seen = inspected.clone();
            async move {
                assert_eq!(headers.get("x-api-key").unwrap(), "sentinel-test-key");
                seen.lock().unwrap().push(json!({"inspect": body["prompt"]}));
                Json(json!({"suspicious":false,"reason":"allowed","_meta":{"degraded":false,"enforcement":{"mode":"observe","shadowMode":true}}}))
            }
        }))
        .route("/api/sentinel/reputation", get(move |headers: axum::http::HeaderMap, Query(query): Query<std::collections::HashMap<String,String>>| {
            let seen = reputations.clone();
            async move {
                assert_eq!(headers.get("x-api-key").unwrap(), "sentinel-test-key");
                seen.lock().unwrap().push(json!({"subject": query["query"]}));
                Json(json!({"combinedScore":1,"confidence":0.5,"evidenceStatus":"cold_start","modelVersion":"test","reasonCodes":[]}))
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let sentinel = hearth_control::sentinel::Sentinel::new(
        &format!("http://{addr}"),
        "sentinel-test-key",
        Duration::from_secs(10),
    )
    .unwrap();
    (sentinel, seen, task)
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
async fn verified_comparison_cannot_approve_unverified_routes_or_reach_sentinel() {
    let (research, external_calls) = research_server(saved_comparison()).await;
    let (sentinel, sentinel_calls, sentinel_task) = sentinel_server().await;
    let w = world_researched_with_models(
        vec![Reply::tool(
            "verified",
            "compare_model_perspectives",
            json!({
                "question": "private question", "context": "private context",
                "providers": ["chat", "small"], "inspect": true, "requireVerified": true
            }),
        )],
        vec![],
        Duration::from_secs(30),
        research,
        Some(sentinel),
    )
    .await;
    let t = w.start("compare", json!({"token_budget": 100000})).await;
    let waiting = w.settled(&t).await;
    assert_eq!(waiting["state"], "waiting_approval", "{waiting}");
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{t}/tool-calls/verified/approve"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        body["error"],
        "verified hardware transport is not configured for Hearth comparisons"
    );
    assert!(
        sentinel_calls.lock().unwrap().is_empty(),
        "no private context sent to Sentinel"
    );
    assert!(external_calls.lock().unwrap().is_empty());
    assert_eq!(
        w.chat.requests().len(),
        1,
        "no comparison call after refusal"
    );
    assert_eq!(w.compressor.requests().len(), 0);
    sentinel_task.abort();
    let _ = sentinel_task.await;
}

#[tokio::test]
async fn an_approved_model_comparison_is_charged_to_its_thread() {
    let (research, external_calls) = research_server(saved_comparison()).await;
    let (sentinel, sentinel_calls, sentinel_task) = sentinel_server().await;
    let measured = hearth_testmodel::Usage {
        input_tokens: 10,
        output_tokens: 5,
        ..Default::default()
    };
    let w = world_researched_with_models(
        vec![
            Reply::tool(
                "c1",
                "compare_model_perspectives",
                json!({
                    "question": "What matters?", "providers": ["chat", "small"],
                    "context": "source text", "inspect": true, "reputationSubject": "tool:example"
                }),
            )
            .with_usage(measured),
            Reply::text("first perspective").with_usage(measured),
            Reply::text("a synthesis of both perspectives").with_usage(measured),
            Reply::text("The perspectives are available.")
                .expecting("second perspective")
                .with_usage(measured),
        ],
        vec![Reply::text("second perspective").with_usage(measured)],
        Duration::from_secs(30),
        research,
        Some(sentinel),
    )
    .await;
    let t = w
        .start("compare perspectives", json!({"token_budget": 100000}))
        .await;
    let waiting = w.settled(&t).await;
    assert_eq!(waiting["state"], "waiting_approval", "{waiting}");
    assert_eq!(w.call_state(&t, "c1").await, "pending_approval");
    assert!(external_calls.lock().unwrap().is_empty());
    assert!(
        sentinel_calls.lock().unwrap().is_empty(),
        "Sentinel waits for approval"
    );
    assert_eq!(
        w.chat.requests().len(),
        1,
        "no extra model call before approval"
    );
    assert_eq!(
        w.compressor.requests().len(),
        0,
        "second model waits for approval"
    );
    let client = w.h.db.connect().await;
    let thread_id = uuid::Uuid::parse_str(&t).unwrap();
    let row = client
        .query_one(
            "SELECT team_id,started_by FROM threads WHERE id=$1",
            &[&thread_id],
        )
        .await
        .unwrap();
    let person: uuid::Uuid = row.get(1);
    for person_id in [None, Some(person)] {
        let (status, body) = w
            .call(
                &w.admin,
                "PUT",
                "/api/v1/teams/acme/gateway-budgets",
                Some(json!({"person_id": person_id, "limit_micros": 10000000})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(
        w.decide(&w.alice, &t, "c1", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&t).await;
    let events = w.events(&t).await;
    let approved = events
        .iter()
        .find(|(kind, data)| kind == "tool.approved" && data["call_id"] == "c1")
        .expect("comparison approval is journaled");
    assert!(
        approved.1["comparison_bindings"]["models"]["chat"]["route"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert!(
        approved.1["comparison_bindings"]["models"]["small"]["route"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert!(approved.1["comparison_bindings"]["sentinel"].is_string());
    assert!(!approved.1.to_string().contains("sentinel-test-key"));
    let results = w.results(&t).await;
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["is_error"], false, "{results:?}");
    assert!(results[0].to_string().contains("first perspective"));
    assert!(results[0].to_string().contains("second perspective"));
    assert!(
        results[0]
            .to_string()
            .contains("a synthesis of both perspectives")
    );
    let output: Value = serde_json::from_str(results[0]["output"].as_str().unwrap()).unwrap();
    assert_eq!(output["inspection"]["degraded"], false);
    assert!(
        !results[0].to_string().contains("sentinel-test-key"),
        "the API key must not enter the journal"
    );
    assert!(
        external_calls.lock().unwrap().is_empty(),
        "comparison does not use the MCP bearer"
    );
    assert_eq!(
        *sentinel_calls.lock().unwrap(),
        vec![
            json!({"inspect":"source text"}),
            json!({"subject":"tool:example"})
        ]
    );
    let c = w.h.db.connect().await;
    let rows = c.query("SELECT model, outcome, input_tokens, output_tokens FROM model_calls WHERE thread_id=$1::text::uuid AND purpose='comparison' ORDER BY id", &[&t]).await.unwrap();
    assert_eq!(
        rows.len(),
        3,
        "each model call and synthesis must have a ledger entry"
    );
    for (row, expected) in rows.iter().zip(["chat", "small", "chat"]) {
        assert_eq!(row.get::<_, String>(0), expected);
        assert_eq!(row.get::<_, Option<String>>(1).as_deref(), Some("ok"));
        assert!(row.get::<_, Option<i64>>(2).is_some());
        assert!(row.get::<_, Option<i64>>(3).is_some());
    }
    sentinel_task.abort();
    let _ = sentinel_task.await;
}

#[tokio::test]
async fn owner_can_baseline_completed_unpriced_history_for_comparison_once() {
    let (research, _) = research_server(saved_comparison()).await;
    let measured = hearth_testmodel::Usage {
        input_tokens: 10,
        output_tokens: 5,
        ..Default::default()
    };
    let w = world_researched_with_models(
        vec![
            Reply::tool(
                "c1",
                "compare_model_perspectives",
                json!({"question":"What matters?", "providers":["chat","small"]}),
            )
            .with_usage(measured),
            Reply::text("first perspective").with_usage(measured),
            Reply::text("synthesis").with_usage(measured),
            Reply::text("done").with_usage(measured),
        ],
        vec![Reply::text("second perspective").with_usage(measured)],
        Duration::from_secs(30),
        research,
        None,
    )
    .await;
    let t = w
        .start("compare perspectives", json!({"token_budget":100000}))
        .await;
    assert_eq!(w.settled(&t).await["state"], "waiting_approval");
    let c = w.h.db.connect().await;
    let id = uuid::Uuid::parse_str(&t).unwrap();
    let row = c
        .query_one(
            "SELECT team_id,started_by,machine_id FROM threads WHERE id=$1",
            &[&id],
        )
        .await
        .unwrap();
    let team: uuid::Uuid = row.get(0);
    let person: uuid::Uuid = row.get(1);
    let machine: uuid::Uuid = row.get(2);
    c.execute("INSERT INTO model_calls(thread_id,team_id,machine_id,user_id,purpose,model,owner,outcome,started_at,finished_at,input_tokens,output_tokens) VALUES($1,$2,$3,$4,'turn','chat','historic','ok',clock_timestamp()-interval '2 minutes',clock_timestamp()-interval '1 minute',10,20)", &[&id,&team,&machine,&person]).await.unwrap();
    for p in [None, Some(person)] {
        assert_eq!(
            w.call(
                &w.admin,
                "PUT",
                "/api/v1/teams/acme/gateway-budgets",
                Some(json!({"person_id":p,"limit_micros":10000000}))
            )
            .await
            .0,
            StatusCode::OK
        );
    }
    let path = "/api/v1/teams/acme/gateway-budgets/unpriced-baseline";
    let ack = json!({"acknowledge_completed_unpriced_usage":true});
    assert_eq!(
        w.call(&w.alice, "POST", path, Some(ack.clone())).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.call(
            &w.admin,
            "POST",
            path,
            Some(json!({"acknowledge_completed_unpriced_usage":false}))
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    let (status, body) = w.call(&w.admin, "POST", path, Some(ack.clone())).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["unpriced_calls"], 1);
    assert_eq!(
        w.call(&w.admin, "POST", path, Some(ack)).await.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        w.decide(&w.alice, &t, "c1", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&t).await;
    let results = w.results(&t).await;
    assert_eq!(results[0]["is_error"], false, "{results:?}");
    let row=c.query_one("SELECT count(*) FROM model_calls_accounted WHERE team_id=$1 AND owner='historic' AND cost_micros IS NULL", &[&team]).await.unwrap();
    assert_eq!(
        row.get::<_, i64>(0),
        1,
        "the historical cost remains unknown"
    );
}

#[tokio::test]
async fn comparison_without_spending_limits_never_dispatches_models() {
    let (research, _) = research_server(saved_comparison()).await;
    let measured = hearth_testmodel::Usage {
        input_tokens: 10,
        output_tokens: 5,
        ..Default::default()
    };
    let w = world_researched_with_models(
        vec![
            Reply::tool(
                "c1",
                "compare_model_perspectives",
                json!({
                    "question": "What matters?", "providers": ["chat", "small"]
                }),
            )
            .with_usage(measured),
            Reply::text("A spending limit is required.")
                .expecting("spending limits")
                .with_usage(measured),
        ],
        vec![],
        Duration::from_secs(30),
        research,
        None,
    )
    .await;
    let t = w
        .start("compare perspectives", json!({"token_budget": 100000}))
        .await;
    assert_eq!(w.settled(&t).await["state"], "waiting_approval");
    assert_eq!(
        w.decide(&w.alice, &t, "c1", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&t).await;
    assert_eq!(w.compressor.requests().len(), 0, "no second model call");
    let client = w.h.db.connect().await;
    let count: i64 = client.query_one("SELECT count(*) FROM model_calls WHERE thread_id=$1::text::uuid AND purpose='comparison'", &[&t]).await.unwrap().get(0);
    assert_eq!(count, 0, "no comparison model was dispatched");
    let results = w.results(&t).await;
    assert_eq!(results[0]["is_error"], true, "{results:?}");
    assert!(results[0].to_string().contains("spending limits"));
}

#[tokio::test]
async fn comparison_unknown_usage_keeps_the_token_and_spending_reservations() {
    let (research, _) = research_server(saved_comparison()).await;
    let measured = hearth_testmodel::Usage {
        input_tokens: 10,
        output_tokens: 5,
        ..Default::default()
    };
    let w = world_researched_with_models(
        vec![
            Reply::tool(
                "c1",
                "compare_model_perspectives",
                json!({
                    "question": "What matters?", "providers": ["chat", "small"]
                }),
            )
            .with_usage(measured),
            Reply::error(503, "provider unavailable"),
        ],
        vec![],
        Duration::from_secs(30),
        research,
        None,
    )
    .await;
    let t = w
        .start("compare perspectives", json!({"token_budget": 100000}))
        .await;
    assert_eq!(w.settled(&t).await["state"], "waiting_approval");
    let client = w.h.db.connect().await;
    let id = uuid::Uuid::parse_str(&t).unwrap();
    let row = client
        .query_one("SELECT team_id,started_by FROM threads WHERE id=$1", &[&id])
        .await
        .unwrap();
    let team: uuid::Uuid = row.get(0);
    let person: uuid::Uuid = row.get(1);
    client.execute("INSERT INTO gateway_budgets(team_id,person_id,limit_micros) VALUES($1,NULL,10000000),($1,$2,10000000)", &[&team,&person]).await.unwrap();
    assert_eq!(
        w.decide(&w.alice, &t, "c1", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&t).await;
    let row = client.query_one("SELECT c.outcome,c.input_tokens,c.output_tokens,r.reserved_micros,t.tokens_used FROM comparison_reservations r JOIN model_calls c ON c.id=r.model_call_id JOIN threads t ON t.id=c.thread_id WHERE c.thread_id=$1", &[&id]).await.unwrap();
    assert_eq!(row.get::<_, Option<String>>(0).as_deref(), Some("error"));
    assert_eq!(row.get::<_, Option<i64>>(1), None);
    assert_eq!(row.get::<_, Option<i64>>(2), None);
    assert!(
        row.get::<_, i64>(3) > 0,
        "unknown spend keeps its monetary hold"
    );
    assert!(
        row.get::<_, i64>(4) >= 32000,
        "unknown usage keeps its token hold"
    );
    assert_eq!(
        w.compressor.requests().len(),
        0,
        "no later model call after unknown usage"
    );
}

#[tokio::test]
async fn comparison_over_the_configured_bound_is_charged_and_recorded_as_failed() {
    let (research, _) = research_server(saved_comparison()).await;
    let measured = hearth_testmodel::Usage {
        input_tokens: 10,
        output_tokens: 5,
        ..Default::default()
    };
    let excessive = hearth_testmodel::Usage {
        input_tokens: 32001,
        output_tokens: 1,
        ..Default::default()
    };
    let w = world_researched_with_models(
        vec![
            Reply::tool(
                "c1",
                "compare_model_perspectives",
                json!({"question":"What matters?", "providers":["chat","small"]}),
            )
            .with_usage(measured),
            Reply::text("too much usage").with_usage(excessive),
        ],
        vec![],
        Duration::from_secs(30),
        research,
        None,
    )
    .await;
    let t = w
        .start("compare perspectives", json!({"token_budget":100000}))
        .await;
    assert_eq!(w.settled(&t).await["state"], "waiting_approval");
    let client = w.h.db.connect().await;
    let id = uuid::Uuid::parse_str(&t).unwrap();
    let row = client
        .query_one("SELECT team_id,started_by FROM threads WHERE id=$1", &[&id])
        .await
        .unwrap();
    let team: uuid::Uuid = row.get(0);
    let person: uuid::Uuid = row.get(1);
    client.execute("INSERT INTO gateway_budgets(team_id,person_id,limit_micros) VALUES($1,NULL,10000000),($1,$2,10000000)", &[&team,&person]).await.unwrap();
    assert_eq!(
        w.decide(&w.alice, &t, "c1", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&t).await;
    let row = client.query_one("SELECT c.outcome,c.input_tokens,c.output_tokens,t.tokens_used FROM model_calls c JOIN threads t ON t.id=c.thread_id WHERE c.thread_id=$1 AND c.purpose='comparison'", &[&id]).await.unwrap();
    assert_eq!(row.get::<_, Option<String>>(0).as_deref(), Some("error"));
    assert_eq!(row.get::<_, Option<i64>>(1), Some(32001));
    assert_eq!(row.get::<_, Option<i64>>(2), Some(1));
    assert!(
        row.get::<_, i64>(3) >= 32002,
        "observed tokens must not be clipped to the reservation"
    );
    assert_eq!(w.compressor.requests().len(), 0);
}

#[tokio::test]
async fn a_new_deny_rule_stops_the_next_comparison_model() {
    let (research, _) = research_server(saved_comparison()).await;
    let measured = hearth_testmodel::Usage {
        input_tokens: 10,
        output_tokens: 5,
        ..Default::default()
    };
    let w = world_researched_with_models(
        vec![
            Reply::tool(
                "c1",
                "compare_model_perspectives",
                json!({
                    "question": "What matters?", "providers": ["chat", "small"]
                }),
            )
            .with_usage(measured),
            Reply::text("first perspective")
                .with_usage(measured)
                .slow(1000),
        ],
        vec![Reply::text("second perspective").with_usage(measured)],
        Duration::from_secs(30),
        research,
        None,
    )
    .await;
    let t = w
        .start("compare perspectives", json!({"token_budget": 100000}))
        .await;
    assert_eq!(w.settled(&t).await["state"], "waiting_approval");
    let client = w.h.db.connect().await;
    let id = uuid::Uuid::parse_str(&t).unwrap();
    let row = client
        .query_one("SELECT team_id,started_by FROM threads WHERE id=$1", &[&id])
        .await
        .unwrap();
    let team: uuid::Uuid = row.get(0);
    let person: uuid::Uuid = row.get(1);
    client.execute("INSERT INTO gateway_budgets(team_id,person_id,limit_micros) VALUES($1,NULL,10000000),($1,$2,10000000)", &[&team,&person]).await.unwrap();
    assert_eq!(
        w.decide(&w.alice, &t, "c1", "approve").await,
        StatusCode::ACCEPTED
    );
    tokio::time::timeout(Duration::from_secs(10), async {
        while w.chat.requests().len() < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("first comparison model started");
    let rule = hearth_control::approval_rules::Rule {
        id: 0,
        decision: hearth_control::approval_rules::Decision::Deny,
        tool: "compare_model_perspectives".into(),
        command: None,
        reason: "stop comparisons".into(),
    };
    hearth_control::approval_rules::add(&client, team, &rule, None)
        .await
        .unwrap();
    w.settled(&t).await;
    assert_eq!(
        w.compressor.requests().len(),
        0,
        "new deny must stop the next model"
    );
    assert_eq!(w.results(&t).await[0]["is_error"], true);
}

#[tokio::test]
#[ignore = "requires the isolated live Codex and Sentinel fixture"]
async fn live_codex_and_sentinel_comparison_is_approved_and_accounted() {
    use hearth_control::models::{ModelConfig, ModelKind};
    use std::path::PathBuf;
    let proxy = std::env::var("HEARTH_LIVE_CODEX_PROXY_URL").expect("live proxy URL");
    let sentinel_url = std::env::var("HEARTH_LIVE_SENTINEL_URL").expect("live Sentinel URL");
    let sentinel_key = PathBuf::from(
        std::env::var("HEARTH_LIVE_SENTINEL_KEY_FILE").expect("live Sentinel key file"),
    );
    let key_path =
        PathBuf::from(std::env::var("HEARTH_LIVE_TEST_KEY_FILE").expect("live test key file"));
    let sentinel = hearth_control::sentinel::Sentinel::from_file(
        &sentinel_url,
        &sentinel_key,
        Duration::from_secs(20),
    )
    .unwrap();
    let (research, mcp_calls) = research_server(saved_comparison()).await;
    let route = |name: &str| ModelConfig {
        name: name.into(),
        kind: ModelKind::OpenaiCompatible,
        base_url: proxy.clone(),
        model: name.into(),
        key_file: Some(key_path.clone()),
        input_usd_per_mtok: 1.0,
        output_usd_per_mtok: 1.0,
        cache_read_usd_per_mtok: 1.0,
        cache_write_usd_per_mtok: 1.0,
        context_window_tokens: Some(1_000_000),
        max_output_tokens: 1024,
        timeout_secs: 150,
        prompt_cache: Some(false),
    };
    let measured = hearth_testmodel::Usage {
        input_tokens: 10,
        output_tokens: 5,
        ..Default::default()
    };
    let w = world_researched_with_external_models(
        vec![Reply::tool("live", "compare_model_perspectives", json!({
            "question": "Give one benefit and one limitation of locally stored research notes.",
            "context": "Synthetic note: the research is stored locally.",
            "providers": ["codex_a", "codex_b"], "inspect": true,
            "reputationSubject": "tool:research:synthetic-test:v1"
        })).with_usage(measured), Reply::text("Comparison complete.").expecting("model_comparison").with_usage(measured)],
        Duration::from_secs(180), research, vec![route("codex_a"), route("codex_b")], Some(sentinel),
    ).await;
    let t = w
        .start(
            "compare research perspectives",
            json!({"token_budget": 4000000}),
        )
        .await;
    assert_eq!(w.settled(&t).await["state"], "waiting_approval");
    let client = w.h.db.connect().await;
    let id = uuid::Uuid::parse_str(&t).unwrap();
    let row = client
        .query_one("SELECT team_id,started_by FROM threads WHERE id=$1", &[&id])
        .await
        .unwrap();
    let person: uuid::Uuid = row.get(1);
    for person_id in [None, Some(person)] {
        let (status, body) = w
            .call(
                &w.admin,
                "PUT",
                "/api/v1/teams/acme/gateway-budgets",
                Some(json!({"person_id": person_id, "limit_micros": 100000000})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert_eq!(
        w.decide(&w.alice, &t, "live", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&t).await;
    let results = w.results(&t).await;
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["is_error"], false, "{results:?}");
    let output: Value = serde_json::from_str(results[0]["output"].as_str().unwrap()).unwrap();
    assert_eq!(output["inspection"]["status"], "inspected");
    assert_eq!(output["inspection"]["degraded"], false);
    assert_eq!(output["reputation"]["status"], "available");
    assert_eq!(output["results"].as_array().unwrap().len(), 2);
    assert!(
        output["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "answered")
    );
    assert_eq!(output["synthesis"]["status"], "answered");
    assert!(
        mcp_calls.lock().unwrap().is_empty(),
        "comparison must not send an MCP bearer"
    );
    let row = client.query_one("SELECT count(*),count(*) FILTER (WHERE outcome='ok' AND input_tokens>0 AND output_tokens>0) FROM model_calls WHERE thread_id=$1 AND purpose='comparison'", &[&id]).await.unwrap();
    assert_eq!(row.get::<_, i64>(0), 3);
    assert_eq!(row.get::<_, i64>(1), 3);
}

#[tokio::test]
#[ignore = "requires the isolated live Codex and Sentinel fixture"]
async fn live_hearth_agent_uses_the_approved_accounted_comparison() {
    use std::path::PathBuf;
    let proxy = std::env::var("HEARTH_LIVE_CODEX_PROXY_URL").expect("live proxy URL");
    let key = PathBuf::from(std::env::var("HEARTH_LIVE_TEST_KEY_FILE").expect("live test key"));
    let sentinel_url = std::env::var("HEARTH_LIVE_SENTINEL_URL").expect("live Sentinel URL");
    let sentinel_key =
        PathBuf::from(std::env::var("HEARTH_LIVE_SENTINEL_KEY_FILE").expect("live Sentinel key"));
    let sentinel = hearth_control::sentinel::Sentinel::from_file(
        &sentinel_url,
        &sentinel_key,
        Duration::from_secs(20),
    )
    .unwrap();
    let w = world_live_comparison(&proxy, key, sentinel).await;
    let client = w.h.db.connect().await;
    let person: uuid::Uuid = client
        .query_one("SELECT id FROM users WHERE email='alice@example.test'", &[])
        .await
        .unwrap()
        .get(0);
    for person_id in [None, Some(person)] {
        let (status, body) = w
            .call(
                &w.admin,
                "PUT",
                "/api/v1/teams/acme/gateway-budgets",
                Some(json!({"person_id":person_id,"limit_micros":100000000})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let t = w.start("Use the compare_model_perspectives tool with question 'Give one benefit and one limitation of locally stored research notes', context 'Synthetic note: the research is stored locally.', providers [chat, small], inspect true, and reputationSubject 'tool:research:synthetic-test:v1'. Do not call other tools.", json!({"token_budget":4000000})).await;
    let waiting = w.settled(&t).await;
    assert_eq!(waiting["state"], "waiting_approval", "{waiting}");
    let calls = w.calls(&t).await;
    let call_id = calls
        .iter()
        .find(|call| {
            call["tool"] == "compare_model_perspectives" && call["state"] == "pending_approval"
        })
        .and_then(|call| call["call_id"].as_str())
        .expect("the live agent requested comparison");
    assert_eq!(
        w.decide(&w.alice, &t, call_id, "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&t).await;
    let results = w.results(&t).await;
    let result = results
        .iter()
        .find(|result| result["call_id"] == call_id)
        .expect("comparison result is journaled");
    assert_eq!(result["is_error"], false, "{result}");
    let output: Value = serde_json::from_str(result["output"].as_str().unwrap()).unwrap();
    assert_eq!(output["inspection"]["status"], "inspected");
    assert_eq!(output["inspection"]["degraded"], false);
    assert_eq!(output["reputation"]["status"], "available");
    assert!(
        output["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "answered")
    );
    assert_eq!(output["synthesis"]["status"], "answered");
    let id = uuid::Uuid::parse_str(&t).unwrap();
    let row = client.query_one("SELECT count(*),count(*) FILTER (WHERE outcome='ok' AND input_tokens>0 AND output_tokens>0) FROM model_calls WHERE thread_id=$1 AND purpose='comparison'", &[&id]).await.unwrap();
    assert_eq!(row.get::<_, i64>(0), 3);
    assert_eq!(row.get::<_, i64>(1), 3);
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

#[tokio::test]
async fn owned_cpu_comparison_waits_for_approval_binds_policy_and_accounts_each_call() {
    use hearth_control::{
        models::{ModelConfig, ModelKind},
        owned_snp::{Config, RouteConfig, Routes},
    };
    use std::os::unix::fs::PermissionsExt;
    let dir = common::TempDir::new();
    // Optional Linux qualification fixture uses the real JS bridge and TLS
    // gateway with a synthetic verifier; the normal suite uses a stub bridge.
    let external = std::env::var_os("HEARTH_OWNED_FIXTURE_DIR").map(std::path::PathBuf::from);
    let root = external.as_ref().unwrap_or(&dir.0);
    let bridge = root.join(if external.is_some() {
        "owned-snp-hearth.mjs"
    } else {
        "bridge"
    });
    let marker = root.join("calls");
    let ca = root.join("ca");
    let key = root.join("key");
    let (origin, verifier) = if external.is_some() {
        (
            format!(
                "https://127.0.0.1:{}",
                std::fs::read_to_string(root.join("port")).unwrap().trim()
            ),
            root.join("verifier"),
        )
    } else {
        std::fs::write(&ca, "synthetic-ca").unwrap();
        std::fs::write(&key, "fixture-".repeat(6)).unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        let script = format!(
            "#!/bin/sh\ncat >/dev/null\nprintf x >> '{}'\nprintf '%s' '{{\"content\":\"owned answer\",\"tool_calls\":[],\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":5,\"cache_creation_input_tokens\":3}},\"attestation\":{{\"status\":\"verified\",\"scope\":\"cpu\",\"transport\":\"encrypted-to-attested-cpu\"}}}}'\n",
            marker.display()
        );
        std::fs::write(&bridge, script).unwrap();
        std::fs::set_permissions(&bridge, std::fs::Permissions::from_mode(0o700)).unwrap();
        ("https://owned.example".into(), "/trusted/verifier".into())
    };
    let model = ModelConfig {
        name: "owned".into(),
        kind: ModelKind::OpenaiCompatible,
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "local".into(),
        key_file: None,
        input_usd_per_mtok: 1.0,
        output_usd_per_mtok: 1.0,
        cache_read_usd_per_mtok: 1.0,
        cache_write_usd_per_mtok: 2.0,
        context_window_tokens: Some(32000),
        max_output_tokens: 1024,
        timeout_secs: 20,
        prompt_cache: Some(false),
    };
    let measurement = "ab".repeat(48);
    let config = Config {
        bridge,
        routes: vec![RouteConfig {
            model,
            origin,
            ca_file: ca,
            credential_file: key,
            verifier,
            measurement: measurement.clone(),
            minimum_tcb: "1".into(),
            minimum_launch_tcb: "1".into(),
        }],
    };
    let routes = Routes::from_config(&config).unwrap();
    let mut changed = config.clone();
    changed.routes[0].measurement = "cd".repeat(48);
    assert_ne!(
        routes.binding("owned"),
        Routes::from_config(&changed).unwrap().binding("owned"),
        "a changed measurement must require a new approval"
    );
    let measured = hearth_testmodel::Usage {
        input_tokens: 10,
        output_tokens: 5,
        ..Default::default()
    };
    let w = common::agent::world_owned_snp(
        vec![
            Reply::tool(
                "owned-call",
                "compare_model_perspectives",
                json!({"question":"What matters?","providers":["owned","small"]}),
            )
            .with_usage(measured),
            Reply::text("done").with_usage(measured),
        ],
        vec![Reply::text("other answer").with_usage(measured)],
        routes,
    )
    .await;
    let t = w.start("compare", json!({"token_budget":100000})).await;
    assert_eq!(w.settled(&t).await["state"], "waiting_approval");
    assert!(
        w.chat.requests()[0].body["tools"]
            .to_string()
            .contains("owned"),
        "owned route must be offered to the comparison tool"
    );
    assert!(
        !marker.exists(),
        "owned transport must not run before approval"
    );
    let client = w.h.db.connect().await;
    let id = uuid::Uuid::parse_str(&t).unwrap();
    let person: uuid::Uuid = client
        .query_one("SELECT started_by FROM threads WHERE id=$1", &[&id])
        .await
        .unwrap()
        .get(0);
    for person_id in [None, Some(person)] {
        assert_eq!(
            w.call(
                &w.admin,
                "PUT",
                "/api/v1/teams/acme/gateway-budgets",
                Some(json!({"person_id":person_id,"limit_micros":10000000}))
            )
            .await
            .0,
            StatusCode::OK
        );
    }
    assert_eq!(
        w.decide(&w.alice, &t, "owned-call", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&t).await;
    let approved = w
        .events(&t)
        .await
        .into_iter()
        .find(|(kind, _)| kind == "tool.approved")
        .unwrap()
        .1;
    assert_eq!(
        approved["comparison_bindings"]["models"]["owned"]["owned_snp"]["measurement"],
        measurement
    );
    assert!(
        !approved.to_string().contains(
            std::fs::read_to_string(&config.routes[0].credential_file)
                .unwrap()
                .trim()
        )
    );
    let results = w.results(&t).await;
    assert_eq!(results[0]["is_error"], false, "{results:?}");
    let answer: Value = serde_json::from_str(results[0]["output"].as_str().unwrap()).unwrap();
    assert_eq!(answer["results"][0]["attestation_scope"], "amd-sev-snp-cpu");
    assert!(
        answer["results"][1].get("attestation_scope").is_none(),
        "ordinary route retains its existing output shape"
    );
    assert_eq!(answer["synthesis"]["attestation_scope"], "amd-sev-snp-cpu");
    assert_eq!(std::fs::read(&marker).unwrap(), b"xx");
    let row = client.query_one("SELECT count(*), count(*) FILTER (WHERE outcome='ok' AND input_tokens>0 AND output_tokens>0) FROM model_calls WHERE thread_id=$1 AND purpose='comparison'", &[&id]).await.unwrap();
    assert_eq!(row.get::<_, i64>(0), 3);
    assert_eq!(row.get::<_, i64>(1), 3);
    let priced = client.query("SELECT cache_write_tokens,cost_micros FROM model_calls WHERE thread_id=$1 AND purpose='comparison' AND model='owned'", &[&id]).await.unwrap();
    assert_eq!(priced.len(), 2);
    for call in priced {
        assert_eq!(call.get::<_, Option<i64>>(0), Some(3));
        assert_eq!(call.get::<_, Option<i64>>(1), Some(18));
    }
}

#[tokio::test]
async fn owned_bridge_timeout_covers_a_stalled_input_pipe() {
    use hearth_control::{
        models::{ModelConfig, ModelKind},
        owned_snp::{Config, RouteConfig, Routes},
    };
    use std::os::unix::fs::PermissionsExt;
    let dir = common::TempDir::new();
    let bridge = dir.0.join("stalled-bridge");
    let ca = dir.0.join("ca");
    let key = dir.0.join("key");
    std::fs::write(&bridge, "#!/bin/sh\nexec sleep 60\n").unwrap();
    std::fs::set_permissions(&bridge, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(&ca, "x".repeat(1024 * 1024)).unwrap();
    std::fs::write(&key, "fixture-".repeat(6)).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    let model = ModelConfig {
        name: "owned".into(),
        kind: ModelKind::OpenaiCompatible,
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "local".into(),
        key_file: None,
        input_usd_per_mtok: 1.0,
        output_usd_per_mtok: 1.0,
        cache_read_usd_per_mtok: 1.0,
        cache_write_usd_per_mtok: 1.0,
        context_window_tokens: Some(32000),
        max_output_tokens: 1024,
        timeout_secs: 1,
        prompt_cache: Some(false),
    };
    let routes = Routes::from_config(&Config {
        bridge,
        routes: vec![RouteConfig {
            model,
            origin: "https://owned.example".into(),
            ca_file: ca,
            credential_file: key,
            verifier: "/trusted/verifier".into(),
            measurement: "ab".repeat(48),
            minimum_tcb: "1".into(),
            minimum_launch_tcb: "1".into(),
        }],
    })
    .unwrap();
    let measured = hearth_testmodel::Usage {
        input_tokens: 10,
        output_tokens: 5,
        ..Default::default()
    };
    let w = common::agent::world_owned_snp(
        vec![
            Reply::tool(
                "stalled",
                "compare_model_perspectives",
                json!({"question":"What matters?", "providers":["owned", "small"]}),
            )
            .with_usage(measured),
        ],
        vec![],
        routes,
    )
    .await;
    let t = w.start("compare", json!({"token_budget":100000})).await;
    assert_eq!(w.settled(&t).await["state"], "waiting_approval");
    let client = w.h.db.connect().await;
    let id = uuid::Uuid::parse_str(&t).unwrap();
    let person: uuid::Uuid = client
        .query_one("SELECT started_by FROM threads WHERE id=$1", &[&id])
        .await
        .unwrap()
        .get(0);
    for person_id in [None, Some(person)] {
        assert_eq!(
            w.call(
                &w.admin,
                "PUT",
                "/api/v1/teams/acme/gateway-budgets",
                Some(json!({"person_id":person_id,"limit_micros":10000000}))
            )
            .await
            .0,
            StatusCode::OK
        );
    }
    assert_eq!(
        w.decide(&w.alice, &t, "stalled", "approve").await,
        StatusCode::ACCEPTED
    );
    tokio::time::timeout(Duration::from_secs(30), w.settled(&t))
        .await
        .expect("the configured deadline must cover writing to the bridge");
    let result = w.results(&t).await;
    assert_eq!(result[0]["is_error"], true, "{result:?}");
    assert!(result[0]["output"].as_str().unwrap().contains("timed out"));
    let row = client.query_one("SELECT c.outcome,c.input_tokens,r.reserved_micros,t.tokens_used FROM comparison_reservations r JOIN model_calls c ON c.id=r.model_call_id JOIN threads t ON t.id=c.thread_id WHERE c.thread_id=$1", &[&id]).await.unwrap();
    assert_eq!(row.get::<_, Option<String>>(0).as_deref(), Some("error"));
    assert_eq!(row.get::<_, Option<i64>>(1), None);
    assert!(
        row.get::<_, i64>(2) > 0 && row.get::<_, i64>(3) >= 32000,
        "unknown usage retains both holds"
    );
    assert!(
        w.compressor.requests().is_empty(),
        "the next model must not run after the timeout"
    );
}
