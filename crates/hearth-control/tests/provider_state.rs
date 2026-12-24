//! A23: private provider continuation state. A stateless OpenAI Responses
//! call (`store: false`) needs the reasoning items a reply returned replayed
//! before that reply's function calls on the next step of the run. Hearth
//! keeps them outside the journal and every API, and only for their run.
//! Real thread runner, PostgreSQL and SSH tools; a scripted Responses server.
use crate::common;

use std::time::Duration;

use common::agent::world_of;
use hearth_control::models::ModelKind;
use hearth_testmodel::Reply;
use serde_json::{Value, json};

const SECRET: &str = "opaque-continuation-c2VjcmV0";

fn reasoning() -> Value {
    json!({"type": "reasoning", "id": "rs_scripted_1", "summary": [], "encrypted_content": SECRET})
}

/// The `input` items of one recorded Responses request.
fn input(body: &Value) -> Vec<Value> {
    body["input"].as_array().cloned().unwrap_or_default()
}

#[tokio::test]
async fn responses_reasoning_is_replayed_within_its_run_and_never_journaled() {
    let w = world_of(
        vec![
            Reply::tool("call-1", "bash", json!({"command": "true"})).with_reasoning(reasoning()),
            Reply::text("done"),
            Reply::text("second answer"),
        ],
        Duration::from_secs(30),
        ModelKind::OpenaiResponses,
    )
    .await;
    let id = w.start("do the work", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    let requests = w.chat.requests();
    assert_eq!(requests.len(), 2, "one tool step, then the answer");
    let items = input(&requests[1].body);
    let at_reasoning = items
        .iter()
        .position(|item| *item == reasoning())
        .unwrap_or_else(|| panic!("the reasoning item was not replayed verbatim: {items:?}"));
    let at_call = items
        .iter()
        .position(|item| item["type"] == "function_call" && item["call_id"] == "call-1")
        .unwrap_or_else(|| panic!("no function call in the replay: {items:?}"));
    assert!(
        at_reasoning < at_call,
        "reasoning must precede the call it planned"
    );

    // Private: not in the journal, the thread, its calls or its results.
    let journal = serde_json::to_string(&w.events(&id).await).unwrap();
    assert!(
        !journal.contains(SECRET),
        "provider state reached the journal"
    );
    for path in ["", "/tool-calls", "/model-calls"] {
        let (status, body) = w
            .call(
                &w.alice,
                "GET",
                &format!("/api/v1/threads/{id}{path}"),
                None,
            )
            .await;
        assert!(status.is_success(), "{path}: {body}");
        assert!(!body.to_string().contains(SECRET), "{path} exposed it");
    }

    // Only for its run: the next run neither replays nor keeps it.
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "and then?"})),
        )
        .await;
    assert!(status.is_success(), "{body}");
    w.settled(&id).await;
    let requests = w.chat.requests();
    assert_eq!(requests.len(), 3);
    assert!(
        !requests[2].body.to_string().contains(SECRET),
        "a later run replayed an earlier run's private state"
    );
    let client = w.h.db.connect().await;
    let kept: i64 = client
        .query_one(
            "SELECT count(*) FROM thread_provider_state WHERE thread_id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(kept, 0, "a new run clears the thread's provider state");
}
