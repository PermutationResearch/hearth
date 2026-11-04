//! A Router, recall and subscriptions (docs/plans/router-workers.md). Real
//! PostgreSQL, the real router and a scripted model.
mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_testmodel::Reply;
use serde_json::{Value, json};

async fn start_router(w: &World) -> String {
    let (status, created) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/routers",
            Some(json!({"message": "route my work"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    created["id"].as_str().unwrap().to_owned()
}

fn output(results: &[Value], call: &str) -> String {
    results
        .iter()
        .find(|r| r["call_id"] == call)
        .unwrap_or_else(|| panic!("no result for {call}: {results:?}"))["output"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn a_router_has_no_shell() {
    let replies = vec![
        Reply::tool("c0", "bash", json!({"command": "true"})),
        Reply::text("done"),
    ];
    let w = world(replies, Duration::from_secs(30)).await;

    let id = start_router(&w).await;
    w.settled(&id).await;

    assert!(output(&w.results(&id).await, "c0").contains("no tool called bash"));
}

#[tokio::test]
async fn an_ordinary_thread_has_no_router_tools() {
    let replies = vec![
        Reply::tool(
            "c0",
            "recall",
            json!({"thread": "00000000-0000-0000-0000-000000000000", "seq": 1}),
        ),
        Reply::text("done"),
    ];
    let w = world(replies, Duration::from_secs(30)).await;

    let id = w.start("hello", json!({"mode": "auto"})).await;
    w.settled(&id).await;

    assert!(output(&w.results(&id).await, "c0").contains("no tool called recall"));
}

#[tokio::test]
async fn recall_returns_the_event_as_recorded_and_refuses_what_is_not_there() {
    // The Router's id is chosen here, so the script can name its own first event.
    let id = uuid::Uuid::new_v4();
    let replies = vec![
        Reply::tool("c0", "recall", json!({"thread": id.to_string(), "seq": 1})),
        Reply::tool(
            "c1",
            "recall",
            json!({"thread": id.to_string(), "seq": 100000}),
        ),
        Reply::text("done"),
    ];
    let w = world(replies, Duration::from_secs(30)).await;
    let who =
        w.h.app
            .auth
            .authenticate(&w.alice, hearth_control::auth::SessionKind::Web)
            .await
            .unwrap();
    w.h.app
        .threads
        .create_router(
            &w.h.app.control,
            &who,
            "acme",
            "dev",
            hearth_control::threads::NewThread {
                message: "route my work".into(),
                id: Some(id),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let text = id.to_string();
    w.settled(&text).await;

    let results = w.results(&text).await;
    let client = w.h.db.connect().await;
    let row = client
        .query_one(
            "SELECT kind, payload::text FROM thread_events WHERE thread_id = $1 AND seq = 1",
            &[&id],
        )
        .await
        .unwrap();
    let (kind, payload): (String, String) = (row.get(0), row.get(1));
    assert_eq!(output(&results, "c0"), format!("{kind}: {payload}"));
    assert!(output(&results, "c1").contains("no such event"));
}

#[tokio::test]
async fn a_delivery_arrives_once_per_id_and_unsubscribing_stops_it() {
    let replies = vec![
        Reply::tool("c0", "subscribe", json!({"source": "github:acme/app#7"})),
        Reply::text("subscribed"),
        Reply::text("heard it"),
        Reply::tool("c1", "unsubscribe", json!({"source": "github:acme/app#7"})),
        Reply::text("unsubscribed"),
    ];
    let w = world(replies, Duration::from_secs(30)).await;
    let id = start_router(&w).await;
    w.settled(&id).await;

    let threads = &w.h.app.threads;
    let control = &w.h.app.control;
    let first = threads
        .deliver(control, "github:acme/app#7", "d1", "a comment")
        .await
        .unwrap();
    let again = threads
        .deliver(control, "github:acme/app#7", "d1", "a comment")
        .await
        .unwrap();
    w.settled(&id).await;

    assert_eq!((first, again), (1, 0));
    let delivered = w
        .kinds(&id)
        .await
        .iter()
        .filter(|k| *k == "trigger.delivered")
        .count();
    assert_eq!(delivered, 1);

    let path = format!("/api/v1/threads/{id}/messages");
    w.call(
        &w.alice,
        "POST",
        &path,
        Some(json!({"message": "stop listening"})),
    )
    .await;
    w.settled(&id).await;
    let after = threads
        .deliver(control, "github:acme/app#7", "d2", "another")
        .await
        .unwrap();
    assert_eq!(after, 0);
}
