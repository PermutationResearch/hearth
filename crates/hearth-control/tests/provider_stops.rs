//! A reply the provider ended early for a reason other than its token limit
//! (OpenAI-compatible `finish_reason`, as DeepSeek documents them):
//! `insufficient_system_resource` and `aborted` interrupt the model call, so
//! nothing it returned is journaled, kept in memory or run; `content_filter`
//! leaves a partial answer, marked as such, whose tool calls never run. Real
//! thread runner, PostgreSQL and SSH tools; model replies are scripted.
use crate::common;

use std::time::Duration;

use common::agent::{World, world};
use hearth_testmodel::{Reply, Usage};
use serde_json::{Value, json};

const FILTERED: &str = "[response filtered: the provider's content filter withheld";

async fn memory(w: &World, id: &str) -> Vec<(String, String)> {
    w.h.db
        .connect()
        .await
        .query(
            "SELECT kind, text FROM thread_memory_log WHERE thread_id = $1::text::uuid ORDER BY seq",
            &[&id],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect()
}

async fn turn_calls(
    w: &World,
    id: &str,
) -> Vec<(String, Option<String>, Option<i64>, Option<i64>)> {
    w.h.db
        .connect()
        .await
        .query(
            "SELECT outcome, error, input_tokens, output_tokens FROM model_calls
              WHERE thread_id = $1::text::uuid AND purpose = 'turn' ORDER BY id",
            &[&id],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3)))
        .collect()
}

async fn journal_ok(w: &World, id: &str) {
    let check =
        w.h.app
            .threads
            .check_memory(id.parse().unwrap())
            .await
            .unwrap();
    assert!(
        check.ok(),
        "memory must stay what the journal implies: {check:?}"
    );
}

fn failure(events: &[(String, Value)]) -> String {
    events
        .iter()
        .find(|(kind, _)| kind == "turn.failed")
        .map(|(_, payload)| payload["error"].as_str().unwrap_or_default().to_owned())
        .unwrap_or_else(|| panic!("the turn did not fail: {events:?}"))
}

#[tokio::test]
async fn an_interrupted_reply_fails_the_turn_and_nothing_it_returned_is_used() {
    let w = world(
        vec![
            Reply::text("a partial answer that must not stand")
                .and_tool(
                    "lost-call",
                    "bash",
                    json!({"command": "printf ran > interrupted-marker"}),
                )
                .finishing("insufficient_system_resource")
                .with_usage(Usage {
                    input_tokens: 40,
                    output_tokens: 7,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                }),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("do the work", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    assert!(
        !w.sshd.work().join("interrupted-marker").exists(),
        "a tool call from an interrupted reply ran"
    );
    let events = w.events(&id).await;
    let kinds: Vec<&str> = events.iter().map(|(k, _)| k.as_str()).collect();
    assert!(
        !kinds.iter().any(|k| [
            "assistant.message",
            "tool.started",
            "tool.pending",
            "tool.result"
        ]
        .contains(k)),
        "nothing from an interrupted reply may be journaled: {kinds:?}"
    );
    let error = failure(&events);
    assert!(
        error.contains("interrupted") && error.contains("insufficient_system_resource"),
        "{error}"
    );
    assert!(
        w.calls(&id).await.is_empty(),
        "no tool call row for an interrupted reply"
    );
    let calls = turn_calls(&w, &id).await;
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].0, "error");
    assert!(
        calls[0]
            .1
            .as_deref()
            .is_some_and(|e| e.contains("interrupted")),
        "{calls:?}"
    );
    assert_eq!(
        (calls[0].2, calls[0].3),
        (Some(40), Some(7)),
        "what the interrupted call used is still billed"
    );
    let memory = memory(&w, &id).await;
    assert_eq!(
        memory,
        [("user".to_owned(), "do the work".to_owned())],
        "memory keeps the person's message and nothing of the interrupted reply"
    );
    journal_ok(&w, &id).await;
    assert!(w.papercut("model_interrupted").await.is_some());
}

#[tokio::test]
async fn an_aborted_answer_is_not_presented_as_one() {
    let w = world(
        vec![Reply::text("half of an answer").finishing("aborted")],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("explain it", json!({})).await;
    w.settled(&id).await;
    let events = w.events(&id).await;
    assert!(
        !events
            .iter()
            .any(|(k, _)| k == "assistant.message" || k == "turn.completed"),
        "an aborted answer must not complete the turn: {events:?}"
    );
    assert!(failure(&events).contains("aborted"));
    assert!(
        !memory(&w, &id)
            .await
            .iter()
            .any(|(_, text)| text.contains("half of an answer")),
        "the aborted text is not memory"
    );
    journal_ok(&w, &id).await;
}

#[tokio::test]
async fn a_filtered_answer_is_kept_and_marked_as_partial() {
    let w = world(
        vec![Reply::text("the part that came through").finishing("content_filter")],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("write it", json!({})).await;
    w.settled(&id).await;
    let events = w.events(&id).await;
    assert!(
        events.iter().any(|(k, _)| k == "turn.completed"),
        "{events:?}"
    );
    let (_, answer) = events
        .iter()
        .find(|(k, _)| k == "assistant.message")
        .expect("the filtered answer is journaled");
    let text = answer["text"].as_str().unwrap();
    assert!(
        text.starts_with("the part that came through") && text.contains(FILTERED),
        "a filtered answer must say so: {text}"
    );
    assert_eq!(answer["filtered"], true);
    assert!(
        memory(&w, &id)
            .await
            .iter()
            .any(|(kind, text)| kind == "talk" && text.contains(FILTERED)),
        "memory keeps the answer as partial"
    );
    journal_ok(&w, &id).await;
}

#[tokio::test]
async fn a_filtered_reply_cannot_run_its_tool_calls() {
    let w = world(
        vec![
            Reply::tool(
                "filtered-call",
                "bash",
                json!({"command": "printf ran > filtered-marker"}),
            )
            .finishing("content_filter"),
            Reply::text("finished without it"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("do the work", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    assert!(
        !w.sshd.work().join("filtered-marker").exists(),
        "a tool call from a filtered reply ran"
    );
    let kinds = w.kinds(&id).await;
    assert!(
        !kinds
            .iter()
            .any(|k| k == "tool.started" || k == "tool.pending"),
        "a filtered call reached admission: {kinds:?}"
    );
    assert_eq!(w.call_state(&id, "filtered-call").await, "failed");
    let results = w.results(&id).await;
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(
        results[0]["output"]
            .as_str()
            .is_some_and(|o| o.contains("was not executed") && o.contains("content filter")),
        "the model must be told why nothing ran: {results:?}"
    );
    let requests = w.chat.requests();
    assert_eq!(requests.len(), 2, "the model gets one more call to recover");
    assert!(requests[1].body.to_string().contains("was not executed"));
    assert!(kinds.iter().any(|k| k == "turn.completed"), "{kinds:?}");
    assert!(w.papercut("filtered_call").await.is_some());
    journal_ok(&w, &id).await;
}

#[tokio::test]
async fn a_wholly_filtered_reply_fails_the_turn() {
    let w = world(
        vec![Reply::text("").finishing("content_filter")],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("write it", json!({})).await;
    w.settled(&id).await;
    let events = w.events(&id).await;
    assert!(
        failure(&events).contains("content filter withheld the whole reply"),
        "{events:?}"
    );
    journal_ok(&w, &id).await;
}
