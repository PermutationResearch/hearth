//! The `ask` tool through the real producer, journal and HTTP routes: a
//! question waits for a person in every mode, only an offered option or
//! Other answers it, and the answer is the call's result.
use crate::common;
use axum::http::StatusCode;
use common::agent::world;
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use std::time::Duration;

fn sudo() -> Value {
    json!({"questions":[{"id":"sudo","header":"Privilege boundary",
        "question":"How should I close the remaining human-sudo boundary?",
        "options":[
            {"label":"Remove guest sudo","description":"Fail closed; human sudo stops working.","recommended":true},
            {"label":"Preserve sudo","description":"Keep the capability; keep the gate blocked."}]}]})
}

#[tokio::test]
async fn a_question_waits_in_auto_mode_and_its_answer_is_the_result() {
    let w = world(
        vec![
            Reply::tool("q1", "ask", sudo()),
            Reply::text("Removing guest sudo, keeping break-glass")
                .expecting("Other: Remove it, but keep a break-glass account"),
        ],
        Duration::from_secs(30),
    )
    .await;
    // The test world starts threads in auto, where inside calls run unasked.
    let id = w.start("Close the sudo boundary", json!({})).await;
    assert_eq!(
        w.settled(&id).await["state"],
        "waiting_approval",
        "a question waits for a person even in auto"
    );
    let events = w.events(&id).await;
    let pending: Vec<_> = events.iter().filter(|(k, _)| k == "tool.pending").collect();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].1["tool"], "ask");
    assert_eq!(
        w.decide(&w.alice, &id, "q1", "approve").await,
        StatusCode::CONFLICT,
        "a question is answered, not approved"
    );
    let path = format!("/api/v1/threads/{id}/tool-calls/q1/answer");
    let pick = |choice: &str| json!({"answers":[{"id":"sudo","choices":[choice]}]});
    let (status, body) = w
        .call(&w.bob, "POST", &path, Some(pick("Remove guest sudo")))
        .await;
    assert!(
        matches!(status, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND),
        "a viewer cannot answer: {status} {body}"
    );
    let (status, body) = w
        .call(&w.alice, "POST", &path, Some(pick("Keep sudo forever")))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &path,
            Some(json!({"answers":[{"id":"sudo","other":"Remove it, but keep a break-glass account"}]})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(w.settled(&id).await["state"], "idle");
    let events = w.events(&id).await;
    let answered = events
        .iter()
        .find(|(k, _)| k == "tool.answered")
        .expect("the answer is journaled");
    assert_eq!(
        answered.1["answers"][0]["other"],
        "Remove it, but keep a break-glass account"
    );
    let result = w
        .results(&id)
        .await
        .into_iter()
        .find(|r| r["call_id"] == "q1")
        .expect("the answer is the call's result");
    assert_eq!(result["is_error"], false);
    assert!(
        result["output"]
            .as_str()
            .unwrap()
            .starts_with("alice@example.test answered:"),
        "{result}"
    );
    assert_eq!(w.call_state(&id, "q1").await, "done");
    let (status, _) = w
        .call(&w.alice, "POST", &path, Some(pick("Preserve sudo")))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "the first answer wins");
}

#[tokio::test]
async fn a_malformed_question_goes_back_to_the_agent_without_waiting() {
    let mut one = sudo();
    one["questions"][0]["options"]
        .as_array_mut()
        .unwrap()
        .truncate(1);
    let w = world(
        vec![
            Reply::tool("q1", "ask", one),
            Reply::text("I will offer two options").expecting("must offer 2 to 4 options"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("Close the sudo boundary", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert!(
        !w.kinds(&id).await.iter().any(|k| k == "tool.pending"),
        "nothing waits for a question nobody can answer"
    );
}

#[tokio::test]
async fn a_declined_question_tells_the_agent_who_declined() {
    let w = world(
        vec![
            Reply::tool("q1", "ask", sudo()),
            Reply::text("Leaving sudo as it is").expecting("declined to answer"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("Close the sudo boundary", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    assert_eq!(
        w.decide(&w.alice, &id, "q1", "deny").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&id).await["state"], "idle");
    let result = w
        .results(&id)
        .await
        .into_iter()
        .find(|r| r["call_id"] == "q1")
        .unwrap();
    assert_eq!(
        result["output"],
        "alice@example.test declined to answer. Go on without the answer, or ask differently."
    );
}

#[tokio::test]
async fn a_waiting_question_obeys_a_later_deny_rule() {
    let w = world(
        vec![
            Reply::tool("q1", "ask", sudo()),
            Reply::text("Continuing without the answer").expecting("questions are paused"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("Close the sudo boundary", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let (status, listing) = w
        .call(
            &w.carol,
            "POST",
            "/api/v1/teams/acme/approval-rules",
            Some(json!({"decision":"deny", "tool":"ask", "reason":"questions are paused"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{listing}");
    let rule = listing["rules"].as_array().unwrap().last().unwrap()["id"].clone();
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/threads/{id}/tool-calls/q1/answer"),
            Some(json!({"answers":[{"id":"sudo","choices":["Remove guest sudo"]}]})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(w.settled(&id).await["state"], "idle");
    assert_eq!(
        w.call_state(&id, "q1").await,
        "denied",
        "the later team rule prevents recording an answer"
    );
    let events = w.events(&id).await;
    assert!(
        !events.iter().any(|(kind, _)| kind == "tool.answered"),
        "the refused answer is not journaled"
    );
    let result = w
        .results(&id)
        .await
        .into_iter()
        .find(|r| r["call_id"] == "q1")
        .unwrap();
    assert_eq!(result["denied"], true);
    assert_eq!(result["rule"], rule);
    assert!(
        result["output"]
            .as_str()
            .unwrap()
            .contains("questions are paused"),
        "{result}"
    );
}

#[tokio::test]
async fn failed_answer_audit_keeps_question_pending() {
    let w = world(
        vec![Reply::tool("q1", "ask", sudo())],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("question", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let before = w.kinds(&id).await;
    let owner = w.h.db.connect().await;
    owner.batch_execute("CREATE FUNCTION reject_decision_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_decision_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action = 'tool.approve' AND NEW.outcome = 'ok') EXECUTE FUNCTION reject_decision_audit()").await.unwrap();
    let path = format!("/api/v1/threads/{id}/tool-calls/q1/answer");
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &path,
            Some(json!({"answers":[{"id":"sudo","choices":["Remove guest sudo"]}]})),
        )
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(w.call_state(&id, "q1").await, "pending_approval");
    assert_eq!(w.thread(&id).await["state"], "waiting_approval");
    assert_eq!(w.kinds(&id).await, before);
}

#[tokio::test]
async fn failed_denial_audit_keeps_question_pending() {
    let w = world(
        vec![Reply::tool("q1", "ask", sudo())],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("question", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let before = w.kinds(&id).await;
    let owner = w.h.db.connect().await;
    owner.batch_execute("CREATE FUNCTION reject_decision_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_decision_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action = 'tool.deny' AND NEW.outcome = 'ok') EXECUTE FUNCTION reject_decision_audit()").await.unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, "q1", "deny").await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(w.call_state(&id, "q1").await, "pending_approval");
    assert_eq!(w.thread(&id).await["state"], "waiting_approval");
    assert_eq!(w.kinds(&id).await, before);
}

#[tokio::test]
async fn failed_approval_audit_keeps_tool_pending() {
    let w = world(
        vec![Reply::tool("d1", "deploy", json!({"env":"staging"}))],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("deploy", json!({"mode":"ask"})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let before = w.kinds(&id).await;
    let owner = w.h.db.connect().await;
    owner.batch_execute("CREATE FUNCTION reject_decision_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_decision_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action = 'tool.approve' AND NEW.outcome = 'ok') EXECUTE FUNCTION reject_decision_audit()").await.unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, "d1", "approve").await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(w.call_state(&id, "d1").await, "pending_approval");
    assert_eq!(w.thread(&id).await["state"], "waiting_approval");
    assert_eq!(w.kinds(&id).await, before);
    assert_eq!(w.deploys.load(std::sync::atomic::Ordering::SeqCst), 0);
}
