//! A25: a model reply cut off at its output-token limit fails closed. Its tool
//! calls never reach admission (their arguments may be incomplete), and a
//! cut-off answer is never presented as a complete one. Real thread runner,
//! PostgreSQL and SSH tools; model replies are scripted.
use crate::common;

use std::time::Duration;

use common::agent::world;
use hearth_testmodel::Reply;
use serde_json::json;

const MARKER: &str = "[response truncated: the model reached its output-token limit";

#[tokio::test]
async fn a_cut_off_reply_cannot_run_its_tool_calls() {
    let w = world(
        vec![
            Reply::tool(
                "cut-call",
                "bash",
                json!({"command": "printf ran > truncated-marker"}),
            )
            .truncated(),
            Reply::text("finished without it"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("do the work", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    assert!(
        !w.sshd.work().join("truncated-marker").exists(),
        "a tool call from a cut-off reply ran"
    );
    let kinds = w.kinds(&id).await;
    assert!(
        !kinds
            .iter()
            .any(|k| k == "tool.started" || k == "tool.pending"),
        "a cut-off call reached admission: {kinds:?}"
    );
    assert_eq!(w.call_state(&id, "cut-call").await, "failed");
    let results = w.results(&id).await;
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["is_error"], true);
    assert!(
        results[0]["output"]
            .as_str()
            .is_some_and(|o| o.contains("was not executed") && o.contains("cut off")),
        "the model must be told why nothing ran: {results:?}"
    );
    let requests = w.chat.requests();
    assert_eq!(requests.len(), 2, "the model gets one more call to recover");
    assert!(
        requests[1].body.to_string().contains("was not executed"),
        "the second model call carries the refusal"
    );
    assert!(kinds.iter().any(|k| k == "turn.completed"), "{kinds:?}");
}

#[tokio::test]
async fn a_cut_off_answer_is_marked_incomplete() {
    let w = world(
        vec![Reply::text("the first half of the answer").truncated()],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("explain it", json!({})).await;
    w.settled(&id).await;
    let events = w.events(&id).await;
    let answer = events
        .iter()
        .find(|(kind, _)| kind == "assistant.message")
        .map(|(_, payload)| payload.clone())
        .unwrap_or_else(|| panic!("no answer: {events:?}"));
    assert_eq!(answer["truncated"], true);
    let text = answer["text"].as_str().unwrap();
    assert!(
        text.starts_with("the first half of the answer") && text.contains(MARKER),
        "a cut-off answer must say so: {text:?}"
    );
    assert!(events.iter().any(|(kind, _)| kind == "turn.completed"));
}

#[tokio::test]
async fn a_cut_off_reply_with_nothing_in_it_fails_the_turn() {
    let w = world(vec![Reply::text("").truncated()], Duration::from_secs(30)).await;
    let id = w.start("explain it", json!({})).await;
    w.settled(&id).await;
    let events = w.events(&id).await;
    assert!(
        !events.iter().any(|(kind, _)| kind == "turn.completed"),
        "an empty cut-off reply completed the turn: {events:?}"
    );
    assert!(
        events.iter().any(|(kind, payload)| kind == "turn.failed"
            && payload["error"]
                .as_str()
                .is_some_and(|e| e.contains("output-token limit"))),
        "the turn needs a durable reason: {events:?}"
    );
    let (status, calls) = w
        .call(
            &w.alice,
            "GET",
            &format!("/api/v1/threads/{id}/model-calls"),
            None,
        )
        .await;
    assert!(status.is_success(), "{calls}");
    // The OpenAI-compatible client refuses the empty reply before Hearth sees
    // its usage: the ledger says error with unknown usage, never invented.
    assert_eq!(calls[0]["outcome"], "error", "{calls}");
    for field in ["input_tokens", "output_tokens", "cost_micros"] {
        assert!(calls[0][field].is_null(), "{field} was invented: {calls}");
    }
}
