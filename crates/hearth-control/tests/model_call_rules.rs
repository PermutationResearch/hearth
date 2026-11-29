//! The rules around each model call of a turn (threads/run.rs): a failure
//! that is safe to retry is asked again; a final failure is said in words; a
//! request that does not fit the model's window is not sent; a call that
//! would pass the budget is not made. Real thread runner and PostgreSQL;
//! scripted models.
use crate::common;

use std::time::Duration;

use common::agent::{World, world, world_windowed};
use hearth_testmodel::{Reply, Usage};
use serde_json::{Value, json};

const LEASE: Duration = Duration::from_secs(30);

fn of<'a>(events: &'a [(String, Value)], kind: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|(k, _)| k == kind)
        .map(|(_, p)| p)
        .collect()
}

async fn ledger(w: &World, id: &str) -> Vec<Value> {
    let (status, calls) = w
        .call(
            &w.alice,
            "GET",
            &format!("/api/v1/threads/{id}/model-calls"),
            None,
        )
        .await;
    assert!(status.is_success(), "{calls}");
    calls
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["purpose"] == "turn")
        .map(|c| c["outcome"].clone())
        .collect()
}

async fn failure(w: &World, id: &str) -> String {
    let events = w.events(id).await;
    let failed = of(&events, "turn.failed");
    assert_eq!(failed.len(), 1, "{events:?}");
    failed[0]["error"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn an_empty_reply_is_asked_again_and_the_turn_goes_on() {
    let w = world(vec![Reply::text(""), Reply::text("hello")], LEASE).await;
    let id = w.start("hi", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    let events = w.events(&id).await;
    assert!(
        events.iter().any(|(k, _)| k == "turn.completed"),
        "{events:?}"
    );
    let retries = of(&events, "model.retry");
    assert_eq!(retries.len(), 1, "{events:?}");
    assert!(
        retries[0]["error"]
            .as_str()
            .unwrap()
            .contains("neither message content nor tool calls"),
        "{}",
        retries[0]
    );
    assert_eq!(ledger(&w, &id).await, vec![json!("error"), json!("ok")]);
    assert_eq!(w.chat.requests().len(), 2);
}

#[tokio::test]
async fn a_rate_limited_provider_is_retried_then_the_turn_fails_in_words() {
    let w = world(
        (0..4).map(|_| Reply::error(429, "overloaded")).collect(),
        LEASE,
    )
    .await;
    let id = w.start("hi", json!({})).await;
    w.settled(&id).await;
    assert_eq!(w.chat.requests().len(), 4, "the first try and three more");
    let error = failure(&w, &id).await;
    assert!(
        error.starts_with("the model call failed after 4 tries: "),
        "{error}"
    );
    assert!(error.contains("overloaded"), "{error}");
    assert!(
        !error.contains("TransportError") && !error.contains("boundary"),
        "a person reads it: {error}"
    );
    assert_eq!(of(&w.events(&id).await, "model.retry").len(), 3);
}

#[tokio::test]
async fn a_server_error_is_not_retried_because_it_may_have_been_accepted() {
    // The transport counts a 5xx as ambiguous: the provider may have run,
    // and billed, the request. Only a client that can reconcile retries it.
    let w = world(
        vec![Reply::error(503, "upstream broke"), Reply::text("unused")],
        LEASE,
    )
    .await;
    let id = w.start("hi", json!({})).await;
    w.settled(&id).await;
    assert_eq!(w.chat.requests().len(), 1);
    let error = failure(&w, &id).await;
    assert!(error.contains("upstream broke"), "{error}");
    assert!(of(&w.events(&id).await, "model.retry").is_empty());
}

#[tokio::test]
async fn a_refused_request_is_not_retried_and_is_said_plainly() {
    let w = world(vec![Reply::error(400, "the prompt is malformed")], LEASE).await;
    let id = w.start("hi", json!({})).await;
    w.settled(&id).await;
    assert_eq!(w.chat.requests().len(), 1, "a refusal does not pass");
    let error = failure(&w, &id).await;
    assert!(error.starts_with("the model call failed: "), "{error}");
    assert!(error.contains("the prompt is malformed"), "{error}");
    assert!(!error.contains("TransportError {"), "{error}");
}

#[tokio::test]
async fn a_request_too_big_for_the_configured_window_is_not_sent() {
    let w = world_windowed(vec![Reply::text("never")], LEASE, 2_000).await;
    let id = w.start("hi", json!({})).await;
    w.settled(&id).await;
    assert!(w.chat.requests().is_empty(), "nothing was sent");
    let error = failure(&w, &id).await;
    assert!(
        error.contains(
            "has a 2000-token context window (context_window_tokens in the configuration)"
        ),
        "{error}"
    );
    assert!(error.contains("OLLAMA_CONTEXT_LENGTH"), "{error}");
    assert!(ledger(&w, &id).await.is_empty(), "no call in the ledger");
}

#[tokio::test]
async fn the_window_a_server_reports_is_believed_over_the_configuration() {
    // Configured for 32,000 tokens, but the server serves 2,048, as Ollama
    // does by default: the request would be cut, so it is not sent.
    let w = world(vec![Reply::text("never")], LEASE).await;
    w.chat.set_context_window(Some(2_048));
    let id = w.start("hi", json!({})).await;
    w.settled(&id).await;
    assert!(w.chat.requests().is_empty(), "nothing was sent");
    let error = failure(&w, &id).await;
    assert!(
        error.contains("has a 2048-token context window (what the model server reports)"),
        "{error}"
    );
}

#[tokio::test]
async fn an_ollama_window_is_checked_once_the_model_is_loaded() {
    // Ollama lists a model's window only once it is loaded: before that the
    // window is not known, and it is asked again at the next call.
    let w = world(vec![Reply::text("first"), Reply::text("never")], LEASE).await;
    w.chat.set_loaded_models(Some(vec![]));
    let id = w.start("hi", json!({})).await;
    w.settled(&id).await;
    assert_eq!(w.chat.requests().len(), 1, "not loaded yet: sent");
    w.chat
        .set_loaded_models(Some(vec![("chat-v1".to_owned(), 2_048)]));
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "again"})),
        )
        .await;
    assert!(status.is_success(), "{body}");
    w.settled(&id).await;
    assert_eq!(w.chat.requests().len(), 1, "loaded at 2,048: not sent");
    let error = failure(&w, &id).await;
    assert!(
        error.contains("has a 2048-token context window (what the model server reports)"),
        "{error}"
    );
}

#[tokio::test]
async fn a_window_with_room_lets_the_turn_run() {
    let w = world(vec![Reply::text("fine")], LEASE).await;
    w.chat.set_context_window(Some(64_000));
    let id = w.start("hi", json!({})).await;
    w.settled(&id).await;
    assert_eq!(w.chat.requests().len(), 1);
    assert!(
        w.events(&id)
            .await
            .iter()
            .any(|(k, _)| k == "turn.completed")
    );
}

#[tokio::test]
async fn a_call_that_would_pass_the_budget_is_not_made() {
    let used = Usage {
        input_tokens: 500,
        output_tokens: 200,
        ..Usage::default()
    };
    let w = world(
        vec![
            Reply::tool("t1", "bash", json!({"command": "true"})).with_usage(used),
            Reply::text("done").with_usage(used),
        ],
        LEASE,
    )
    .await;
    let id = w
        .start("go", json!({"mode": "auto", "token_budget": 1000}))
        .await;
    let thread = w.settled(&id).await;
    // 700 used; the next call's prompt is at least the last one's 500, and
    // 700 + 500 would pass 1,000, so it is not made.
    assert_eq!(thread["state"], "waiting_budget", "{thread}");
    assert_eq!(thread["tokens_used"], 700, "never past the budget");
    assert_eq!(w.chat.requests().len(), 1);
}
