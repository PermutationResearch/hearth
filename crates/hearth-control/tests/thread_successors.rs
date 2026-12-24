//! Switching models (threads/successors.rs): a person continues a thread on
//! another model in a successor thread that starts with its memory. The
//! predecessor keeps its pinned binding and can be resumed; the two share one
//! budget; only the starter can switch, only between turns, and the model is
//! offered no way to do it.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world_with};
use hearth_control::models::ModelKind;
use hearth_testmodel::{Recorded, Reply, Usage};
use serde_json::{Value, json};
use uuid::Uuid;

const LEASE: Duration = Duration::from_secs(30);

async fn two_models(chat: Vec<Reply>, small: Vec<Reply>) -> World {
    world_with(chat, small, LEASE, ModelKind::OpenaiCompatible).await
}

async fn switch(
    w: &World,
    token: &str,
    id: &str,
    model: &str,
    message: &str,
) -> (StatusCode, Value) {
    w.call(
        token,
        "POST",
        &format!("/api/v1/threads/{id}/successor"),
        Some(json!({"model": model, "message": message})),
    )
    .await
}

/// What a model was sent, as text.
fn prompt(request: &Recorded) -> String {
    serde_json::to_string(&request.body["messages"]).unwrap()
}

/// The request whose prompt has `text`.
fn asked_with<'a>(requests: &'a [Recorded], text: &str) -> &'a Recorded {
    requests
        .iter()
        .find(|r| prompt(r).contains(text))
        .unwrap_or_else(|| panic!("no request mentions {text:?}"))
}

fn payload<'a>(events: &'a [(String, Value)], kind: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|(k, _)| k == kind)
        .map(|(_, p)| p)
        .collect()
}

async fn thread_count(w: &World) -> i64 {
    w.h.db
        .connect()
        .await
        .query_one("SELECT count(*) FROM threads", &[])
        .await
        .unwrap()
        .get(0)
}

#[tokio::test]
async fn a_successor_continues_on_the_chosen_model_with_the_memory_it_took_over() {
    let w = two_models(
        vec![Reply::text("the answer is 42")],
        vec![Reply::text("checked: 42 holds")],
    )
    .await;
    let id = w.start("what is the answer?", json!({"mode": "ask"})).await;
    let before = w.settled(&id).await;
    assert_eq!(before["state"], "idle", "{before}");
    let through: i64 = before["last_seq"].as_i64().unwrap();

    let (status, next) = switch(&w, &w.alice.clone(), &id, "small", "double-check it").await;
    assert_eq!(status, StatusCode::CREATED, "{next}");
    let sid = next["id"].as_str().unwrap().to_owned();
    let after = w.settled(&sid).await;
    assert_eq!(after["state"], "idle", "{after}");

    // A new thread, pinned to the new model, with the same bounds.
    assert_ne!(sid, id);
    assert_eq!(after["model"], "small");
    assert_eq!(after["provider"], "builtin");
    assert_eq!(after["predecessor_thread_id"], json!(id));
    assert!(after["parent_thread_id"].is_null(), "{after}");
    for field in ["mode", "workdir", "verify", "title", "started_by"] {
        assert_eq!(after[field], before[field], "{field} carries over");
    }
    assert!(
        after["token_budget"].is_null(),
        "the successor has no budget of its own"
    );
    assert_ne!(after["provider_binding"], before["provider_binding"]);
    assert!(
        after["provider_binding"].to_string().contains("\"small\""),
        "{}",
        after["provider_binding"]
    );
    // The predecessor keeps its binding.
    let kept = w.thread(&id).await;
    assert_eq!(kept["model"], "chat");
    assert_eq!(kept["provider_binding"], before["provider_binding"]);

    // The new model saw the old memory; the old model was not asked again.
    let small = w.compressor.requests();
    let asked = asked_with(&small, "double-check it");
    let seen = prompt(asked);
    for text in ["what is the answer?", "the answer is 42"] {
        assert!(
            seen.contains(text),
            "the successor's model sees {text:?}: {seen}"
        );
    }
    assert_eq!(w.chat.requests().len(), 1);
    // Nothing the model is offered can switch models.
    for tool in asked.body["tools"].as_array().unwrap() {
        let name = tool["function"]["name"].as_str().unwrap();
        assert!(
            !name.contains("model") && !name.contains("successor"),
            "{name}"
        );
        assert!(
            tool["function"]["parameters"]["properties"]
                .get("model")
                .is_none(),
            "{name} takes a model"
        );
    }

    // Both journals say what happened.
    let events = w.events(&sid).await;
    assert_eq!(events[0].0, "thread.created");
    let from = &events[0].1["predecessor"];
    assert_eq!(from["thread"], json!(id), "{from}");
    assert_eq!(from["model"], "chat");
    assert_eq!(from["through_seq"], json!(through));
    assert_eq!(from["memory_messages"], 2);
    assert_eq!(from["memory_sha256"].as_str().unwrap().len(), 64, "{from}");
    assert_eq!(events[1].0, "user.message");
    let old = w.events(&id).await;
    let succeeded = payload(&old, "thread.succeeded");
    assert_eq!(succeeded.len(), 1, "{old:?}");
    assert_eq!(succeeded[0]["thread"], json!(sid));
    assert_eq!(succeeded[0]["model"], "small");
    assert_eq!(succeeded[0]["through_seq"], json!(through));
    assert_eq!(
        old.last().unwrap().0,
        "thread.succeeded",
        "nothing ran after the switch"
    );

    // Audited, with the link.
    let audited: Vec<Value> = w
        .h
        .db
        .connect()
        .await
        .query(
            "SELECT detail FROM audit_events WHERE action = 'thread.create' AND detail ? 'predecessor'",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(
        audited,
        vec![json!({"thread": sid, "predecessor": id, "session": "web"})]
    );

    // The memory is still a function of the journals: what it took over,
    // then its own turn.
    let check =
        w.h.app
            .threads
            .check_memory(sid.parse::<Uuid>().unwrap())
            .await
            .unwrap();
    assert!(check.ok(), "{check:?}");
    assert_eq!((check.expected, check.stored), (4, 4), "{check:?}");
}

#[tokio::test]
async fn the_predecessor_keeps_its_model_and_resuming_it_reverses_the_switch() {
    let w = two_models(
        vec![
            Reply::text("first"),
            Reply::text("back on chat"),
            Reply::text("chat again"),
        ],
        vec![Reply::text("on small")],
    )
    .await;
    let id = w.start("one", json!({})).await;
    w.settled(&id).await;
    let (status, next) = switch(&w, &w.alice.clone(), &id, "small", "two").await;
    assert_eq!(status, StatusCode::CREATED, "{next}");
    let sid = next["id"].as_str().unwrap().to_owned();
    w.settled(&sid).await;

    // Resume the predecessor: the old model, the memory as it was.
    let (status, body) = w
        .call(
            &w.alice.clone(),
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "three"})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let resumed = w.settled(&id).await;
    assert_eq!(
        (resumed["state"].as_str(), resumed["model"].as_str()),
        (Some("idle"), Some("chat"))
    );
    let chat = w.chat.requests();
    let back = prompt(asked_with(&chat, "three"));
    assert!(back.contains("first"), "{back}");
    assert!(
        !back.contains("on small"),
        "the successor's turn is not the predecessor's: {back}"
    );
    // Both models started from the same memory, byte for byte.
    let view = |events: &[(String, Value)], nth: usize| {
        payload(events, "turn.started")[nth]["view_sha256"].clone()
    };
    let (theirs, ours) = (
        view(&w.events(&sid).await, 0),
        view(&w.events(&id).await, 1),
    );
    assert!(theirs.is_string(), "{theirs}");
    assert_eq!(theirs, ours);

    // Switching the successor back carries what the new model did.
    let (status, again) = switch(&w, &w.alice.clone(), &sid, "chat", "four").await;
    assert_eq!(status, StatusCode::CREATED, "{again}");
    let tid = again["id"].as_str().unwrap().to_owned();
    w.settled(&tid).await;
    let chat = w.chat.requests();
    let carried = prompt(asked_with(&chat, "four"));
    for text in ["one", "first", "two", "on small"] {
        assert!(carried.contains(text), "{text:?} carried over: {carried}");
    }
    let check =
        w.h.app
            .threads
            .check_memory(tid.parse::<Uuid>().unwrap())
            .await
            .unwrap();
    assert!(
        check.ok(),
        "a chain of two switches still checks: {check:?}"
    );
    assert_eq!(check.stored, 6);
}

#[tokio::test]
async fn a_successor_shares_its_predecessors_budget() {
    let used = Usage {
        input_tokens: 400,
        output_tokens: 200,
        ..Usage::default()
    };
    let w = two_models(
        vec![Reply::text("spent 600").with_usage(used)],
        vec![Reply::text("spent 600 more").with_usage(used)],
    )
    .await;
    let id = w.start("go", json!({"token_budget": 1000})).await;
    assert_eq!(w.settled(&id).await["tokens_used"], 600);
    let (status, next) = switch(&w, &w.alice.clone(), &id, "small", "go on").await;
    assert_eq!(status, StatusCode::CREATED, "{next}");
    let sid = next["id"].as_str().unwrap().to_owned();
    assert_eq!(w.settled(&sid).await["tokens_used"], 600);
    // The successor's usage counts against the budget it shares.
    assert_eq!(w.thread(&id).await["tokens_used"], 1200);

    let asked = w.compressor.requests().len();
    let (status, body) = w
        .call(
            &w.alice.clone(),
            "POST",
            &format!("/api/v1/threads/{sid}/messages"),
            Some(json!({"text": "more"})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let stopped = w.settled(&sid).await;
    assert_eq!(stopped["state"], "waiting_budget", "{stopped}");
    assert_eq!(
        w.compressor.requests().len(),
        asked,
        "no model call past the shared budget"
    );
    let events = w.events(&sid).await;
    let ends = payload(&events, "turn.stopped");
    assert_eq!(ends.len(), 1, "{events:?}");
    assert_eq!(ends[0]["reason"], "the thread used its token budget");
}

#[tokio::test]
async fn only_the_starter_switches_between_turns_to_another_known_model() {
    let w = two_models(
        vec![
            Reply::tool("c1", "deploy", json!({"env": "prod"})),
            Reply::text("not deploying"),
        ],
        vec![],
    )
    .await;
    let id = w.start("ship it", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let (status, body) = switch(&w, &w.alice.clone(), &id, "small", "x").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("between turns"), "{body}");
    assert_eq!(
        w.decide(&w.alice.clone(), &id, "c1", "deny").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");

    let (status, body) = switch(&w, &w.alice.clone(), &id, "nope", "x").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.to_string().contains("no model named nope"), "{body}");
    let (status, body) = switch(&w, &w.alice.clone(), &id, "chat", "x").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.to_string().contains("already runs on chat"), "{body}");
    // A viewer, and a team admin who did not start it, cannot.
    for token in [w.bob.clone(), w.carol.clone()] {
        let (status, body) = switch(&w, &token, &id, "small", "x").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    }
    assert_eq!(thread_count(&w).await, 1, "no switch made a thread");
    assert!(payload(&w.events(&id).await, "thread.succeeded").is_empty());
}

#[tokio::test]
async fn a_memory_that_does_not_match_its_journal_is_not_carried_over() {
    let w = two_models(vec![Reply::text("fine")], vec![]).await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    // A message the journal never had.
    w.h.db
        .connect()
        .await
        .execute(
            "INSERT INTO thread_memory_log (thread_id, seq, kind, text, at)
             VALUES ($1::text::uuid, 2, 'user', 'never said', 0)",
            &[&id],
        )
        .await
        .unwrap();
    let (status, body) = switch(&w, &w.alice.clone(), &id, "small", "go on").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.to_string().contains("does not match its journal"),
        "{body}"
    );
    assert_eq!(thread_count(&w).await, 1);
}

#[tokio::test]
async fn the_link_is_fixed_and_shaped_at_the_storage_boundary() {
    let w = two_models(vec![Reply::text("a")], vec![Reply::text("b")]).await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    let (status, next) = switch(&w, &w.alice.clone(), &id, "small", "go on").await;
    assert_eq!(status, StatusCode::CREATED, "{next}");
    let sid = next["id"].as_str().unwrap().to_owned();
    w.settled(&sid).await;
    let db = w.h.db.connect().await;
    let err = db
        .execute(
            "UPDATE threads SET predecessor_thread_id = NULL WHERE id = $1::text::uuid",
            &[&sid],
        )
        .await
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("predecessor is fixed"),
        "{err:?}"
    );
    // A thread has one link up: never a parent and a predecessor.
    let err = db
        .execute(
            "UPDATE threads SET parent_thread_id = $2::text::uuid WHERE id = $1::text::uuid",
            &[&sid, &id],
        )
        .await
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("threads_successor_shape"),
        "{err:?}"
    );
}

#[tokio::test]
async fn reverting_a_prompt_forks_before_it_and_leaves_the_original_usable() {
    let w = two_models(
        vec![
            Reply::text("first answer"),
            Reply::text("discarded answer"),
            Reply::text("new answer"),
        ],
        vec![],
    )
    .await;
    let id = w.start("first prompt", json!({})).await;
    w.settled(&id).await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/messages"),
            Some(json!({"text": "discarded prompt"})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    w.settled(&id).await;
    let db = w.h.db.connect().await;
    let before: i64 = db.query_one("SELECT seq FROM thread_events WHERE thread_id = $1::text::uuid AND kind = 'user.message' AND payload ->> 'text' = 'discarded prompt'", &[&id]).await.unwrap().get(0);
    let path = format!("/api/v1/threads/{id}/revert");
    let (status, denied) = w
        .call(
            &w.bob,
            "POST",
            &path,
            Some(json!({"before_seq": before, "message": "replacement"})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    let (status, invalid) = w
        .call(
            &w.alice,
            "POST",
            &path,
            Some(json!({"before_seq": before - 1, "message": "replacement"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    let (status, next) = w
        .call(
            &w.alice,
            "POST",
            &path,
            Some(json!({"before_seq": before, "message": "replacement"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{next}");
    let successor = next["id"].as_str().unwrap();
    assert_ne!(successor, id);
    let settled = w.settled(successor).await;
    assert_eq!(settled["state"], "idle", "{settled}");
    let requests = w.chat.requests();
    let seen = prompt(asked_with(&requests, "replacement"));
    assert!(
        seen.contains("first prompt") && seen.contains("first answer"),
        "{seen}"
    );
    assert!(
        !seen.contains("discarded prompt") && !seen.contains("discarded answer"),
        "{seen}"
    );
    let old = w.events(&id).await;
    assert!(
        payload(&old, "user.message")
            .iter()
            .any(|p| p["text"] == "discarded prompt")
    );
    let events = w.events(successor).await;
    assert_eq!(events[0].1["predecessor"]["before_seq"], before);
    let check =
        w.h.app
            .threads
            .check_memory(successor.parse().unwrap())
            .await
            .unwrap();
    assert!(check.ok(), "{check:?}");
}
