//! Teammates, phase 2 (docs/plans/teammates.md TM-D8..TM-D10): a person's
//! `@handle` hands a teammate an ask, agents ask teammates with a tool, and
//! people get notifications for what needs or concerns them.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_testmodel::{Reply, Usage};
use serde_json::{Value, json};

const BRIEF: &str = "You review what people and agents hand you.";

async fn reviewer(w: &World, machine: &str, handle: &str) {
    let (status, m) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/teammates",
            Some(json!({"handle": handle, "machine": machine, "brief": BRIEF})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{m}");
}

async fn say(w: &World, token: &str, thread: &str, text: &str) -> StatusCode {
    w.call(
        token,
        "POST",
        &format!("/api/v1/threads/{thread}/messages"),
        Some(json!({"text": text})),
    )
    .await
    .0
}

/// Let every run, and every teammate ask waiting to start, finish.
async fn settle(w: &World) {
    for _ in 0..5 {
        w.h.app.threads.idle_for_tests().await;
        if w.h
            .app
            .threads
            .dispatch_teammates(&w.h.app.control)
            .await
            .unwrap()
            == 0
        {
            break;
        }
    }
    w.h.app.threads.idle_for_tests().await;
}

async fn asks(w: &World) -> Vec<Value> {
    let client = w.h.db.connect().await;
    client
        .query(
            "SELECT json_build_object('via', a.via, 'state', a.state, 'source', a.source_thread,
                    'thread', t.id, 'by', u.email, 'handle', m.handle)
               FROM teammate_asks a JOIN users u ON u.id = a.asked_by
               JOIN teammates m ON m.id = a.teammate_id
               LEFT JOIN threads t ON t.teammate_ask_id = a.id ORDER BY a.id",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

async fn inbox(w: &World, token: &str) -> Value {
    let (status, body) = w
        .call(token, "GET", "/api/v1/me/notifications?all=true", None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

fn kinds(inbox: &Value) -> Vec<String> {
    inbox["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["kind"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn a_message_addressed_to_a_teammate_hands_it_over() {
    let w = world(
        vec![
            Reply::text("The logs show a timeout in the refund path."),
            Reply::text("Reviewed: the timeout is the retry loop.")
                .expecting("a timeout in the refund path"),
        ],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w, "dev", "reviewer").await;
    let t = w.start("look at the logs", json!({})).await;
    w.settled(&t).await;

    assert_eq!(
        say(&w, &w.alice, &t, "@reviewer please look at this").await,
        StatusCode::ACCEPTED
    );
    settle(&w).await;
    let kinds_t = w.kinds(&t).await;
    assert_eq!(
        kinds_t[kinds_t.len() - 2..],
        ["user.note", "mention.sent"],
        "addressed: no turn for this thread's agent: {kinds_t:?}"
    );
    assert_eq!(
        w.chat.requests().len(),
        2,
        "this thread's agent did not run again"
    );
    let a = &asks(&w).await[0];
    assert_eq!(
        (&a["via"], &a["state"], &a["source"], &a["by"]),
        (
            &json!("mention"),
            &json!("started"),
            &json!(t),
            &json!("alice@example.test")
        )
    );
    let r = a["thread"].as_str().unwrap();
    let preamble = w.thread(r).await["preamble"].as_str().unwrap().to_owned();
    assert!(
        preamble.contains("This ask came from a person in the thread \"look at the logs\". Its latest answer there: The logs show a timeout"),
        "{preamble}"
    );
    let sent = w
        .events(&t)
        .await
        .into_iter()
        .find(|(k, _)| k == "mention.sent")
        .unwrap()
        .1;
    assert_eq!(
        (&sent["handle"], &sent["thread"]),
        (&json!("reviewer"), &json!(r))
    );

    let n = inbox(&w, &w.alice).await;
    assert_eq!(kinds(&n), ["done"], "{n}");
    assert_eq!(
        n["items"][0]["title"],
        "@reviewer finished \"@reviewer please look at this\""
    );
    assert_eq!(n["items"][0]["thread"], r);
}

#[tokio::test]
async fn a_mention_in_passing_also_goes_to_the_thread_and_code_is_not_a_mention() {
    // The thread's turn and the teammate's ask race for the scripted model:
    // both get the same reply.
    let w = world(
        vec![
            Reply::text("on it"),
            Reply::text("on it"),
            Reply::text("fine"),
            Reply::text("fine"),
            Reply::text("fine"),
            Reply::text("fine"),
        ],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w, "dev", "reviewer").await;
    let t = w.start("build it", json!({})).await;
    w.settled(&t).await;
    assert_eq!(
        say(
            &w,
            &w.alice,
            &t,
            "Check the build, then ask @reviewer to look; ignore `@reviewer` and bob@reviewer.dev"
        )
        .await,
        StatusCode::ACCEPTED
    );
    settle(&w).await;
    let a = asks(&w).await;
    assert_eq!(a.len(), 1, "one ask, for the mention in prose only: {a:?}");
    let kinds_t = w.kinds(&t).await;
    assert!(
        kinds_t.iter().filter(|k| *k == "turn.completed").count() == 2,
        "the thread ran again: {kinds_t:?}"
    );

    // Unknown handles, decorators, code and email addresses are text.
    for text in [
        "@param x is fine, @Override too",
        "see `@reviewer` in the docs",
        "```\n@reviewer\n```",
        "mail bob@reviewer.dev",
    ] {
        let before = w.chat.requests().len();
        assert_eq!(say(&w, &w.alice, &t, text).await, StatusCode::ACCEPTED);
        settle(&w).await;
        assert_eq!(
            w.chat.requests().len(),
            before + 1,
            "{text:?}: a normal turn"
        );
        assert_eq!(asks(&w).await.len(), 1, "{text:?}: no ask");
    }
}

#[tokio::test]
async fn a_mention_by_someone_who_cannot_ask_is_recorded_not_sent() {
    let w = world(vec![Reply::text("ok")], Duration::from_secs(30)).await;
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines",
            Some(json!({"name": "box", "image": "ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    reviewer(&w, "box", "builder").await;
    w.grant("bob", "editor").await;
    let t = w.start_as(&w.bob.clone(), "hello", json!({})).await;
    w.settled(&t).await;
    assert_eq!(
        say(&w, &w.bob, &t, "@builder rebuild please").await,
        StatusCode::ACCEPTED
    );
    settle(&w).await;
    let refused = w
        .events(&t)
        .await
        .into_iter()
        .find(|(k, _)| k == "mention.refused")
        .unwrap()
        .1;
    assert_eq!(refused["handle"], "builder");
    assert!(
        refused["reason"].as_str().unwrap().contains("teammate.ask"),
        "{refused}"
    );
    assert!(asks(&w).await.is_empty());
}

/// The first message of the thread the only teammate ask started.
async fn teammate_message(w: &World) -> common::agent::Written {
    let thread = asks(w).await[0]["thread"].as_str().unwrap().to_owned();
    w.written(&thread)
        .await
        .into_iter()
        .find(|e| e.kind == "user.message")
        .unwrap()
}

#[tokio::test]
async fn an_agents_ask_is_written_by_that_agent() {
    let w = world(
        vec![
            Reply::tool(
                "a1",
                "ask_teammate",
                json!({"handle": "reviewer", "message": "check the logs"}),
            ),
            Reply::text("The logs are clean.").expecting("check the logs"),
            Reply::text("Reviewer says the logs are clean."),
        ],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w, "dev", "reviewer").await;
    let t = w.start("get the logs reviewed", json!({})).await;
    assert_eq!(w.settled(&t).await["state"], "waiting_approval");
    assert_eq!(
        w.decide(&w.alice, &t, "a1", "approve").await,
        StatusCode::ACCEPTED
    );
    settle(&w).await;
    let person = w
        .written(&t)
        .await
        .into_iter()
        .find(|e| e.kind == "user.message")
        .unwrap()
        .actor_user;
    assert!(person.is_some());
    let message = teammate_message(&w).await;
    assert_eq!(message.actor_kind, "agent", "{message:?}");
    assert_eq!(message.actor_user, person, "{message:?}");
    assert_eq!(message.payload["by_thread"], t.as_str(), "{message:?}");
}

#[tokio::test]
async fn a_persons_ask_stays_the_persons() {
    let w = world(
        vec![Reply::text("The logs are clean.").expecting("check the logs")],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w, "dev", "reviewer").await;
    let (status, a) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/teammates/reviewer/asks",
            Some(json!({"message": "check the logs"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{a}");
    settle(&w).await;
    let message = teammate_message(&w).await;
    assert_eq!(message.actor_kind, "user", "{message:?}");
    assert!(message.payload.get("by_thread").is_none(), "{message:?}");
}

#[tokio::test]
async fn an_agent_asks_a_teammate_and_reads_its_answer() {
    let w = world(
        vec![
            Reply::tool(
                "a1",
                "ask_teammate",
                json!({"handle": "reviewer", "message": "check the logs"}),
            ),
            Reply::text("The logs are clean.").expecting("check the logs"),
            Reply::text("Reviewer says the logs are clean.").expecting("The logs are clean."),
        ],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w, "dev", "reviewer").await;
    let t = w.start("get the logs reviewed", json!({})).await;
    assert_eq!(
        w.settled(&t).await["state"],
        "waiting_approval",
        "outside: a person allows it"
    );
    assert_eq!(kinds(&inbox(&w, &w.alice).await), ["approval"]);
    assert_eq!(
        w.decide(&w.alice, &t, "a1", "approve").await,
        StatusCode::ACCEPTED
    );
    settle(&w).await;
    assert_eq!(w.thread(&t).await["state"], "idle");
    let result = w
        .results(&t)
        .await
        .into_iter()
        .find(|r| r["call_id"] == "a1")
        .unwrap();
    let output = result["output"].as_str().unwrap();
    assert!(output.starts_with("Asked @reviewer (ask "), "{output}");
    assert!(
        output.contains("It says it finished; nothing has checked this")
            && output.contains("The logs are clean."),
        "{output}"
    );
    let a = &asks(&w).await[0];
    assert_eq!(
        (&a["via"], &a["source"], &a["by"]),
        (&json!("agent"), &json!(t), &json!("alice@example.test"))
    );
    assert_eq!(
        kinds(&inbox(&w, &w.alice).await),
        ["approval"],
        "an agent's ask sends no done notification"
    );
}

#[tokio::test]
async fn a_teammates_report_names_its_verify_command_when_it_has_one() {
    let w = world(
        vec![
            Reply::tool(
                "a1",
                "ask_teammate",
                json!({"handle": "reviewer", "message": "check the logs"}),
            ),
            Reply::text("The logs are clean.").expecting("check the logs"),
            Reply::text("Reviewer says the logs are clean."),
        ],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w, "dev", "reviewer").await;
    let (status, m) = w
        .call(
            &w.alice,
            "PATCH",
            "/api/v1/teams/acme/teammates/reviewer",
            Some(json!({"verify": "true"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{m}");
    let t = w.start("get the logs reviewed", json!({})).await;
    assert_eq!(w.settled(&t).await["state"], "waiting_approval");
    assert_eq!(
        w.decide(&w.alice, &t, "a1", "approve").await,
        StatusCode::ACCEPTED
    );
    settle(&w).await;
    let result = w
        .results(&t)
        .await
        .into_iter()
        .find(|r| r["call_id"] == "a1")
        .unwrap();
    let output = result["output"].as_str().unwrap();
    assert!(
        output.contains("It says it finished and its verify command passed"),
        "{output}"
    );
    assert!(!output.contains("nothing has checked this"), "{output}");
}

#[tokio::test]
async fn an_agent_asks_only_where_its_person_may() {
    let w = world(
        vec![
            Reply::text("hi"),
            Reply::tool(
                "a1",
                "ask_teammate",
                json!({"handle": "builder", "message": "rebuild"}),
            ),
            Reply::text("could not").expecting("teammate.ask"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines",
            Some(json!({"name": "box", "image": "ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    reviewer(&w, "box", "builder").await;
    w.grant("bob", "editor").await;
    // bob may look at box, not hand its teammate work.
    let (status, body) = w
        .call(
            &w.alice,
            "PUT",
            "/api/v1/teams/acme/machines/box/grants/bob@example.test",
            Some(json!({"role": "viewer"})),
        )
        .await;
    assert!(status.is_success(), "{body}");
    let t = w.start_as(&w.bob.clone(), "hello", json!({})).await;
    w.settled(&t).await;
    assert_eq!(
        say(&w, &w.bob, &t, "get it rebuilt").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&t).await["state"], "waiting_approval");
    assert_eq!(
        w.decide(&w.bob, &t, "a1", "approve").await,
        StatusCode::ACCEPTED
    );
    settle(&w).await;
    let result = w
        .results(&t)
        .await
        .into_iter()
        .find(|x| x["call_id"] == "a1")
        .unwrap();
    assert_eq!(
        result["is_error"], true,
        "bob has no grant on box: {result}"
    );
    assert!(asks(&w).await.is_empty());
}

#[tokio::test]
async fn a_chain_of_asks_cannot_wait_on_itself() {
    let w = world(
        vec![
            Reply::tool(
                "a1",
                "ask_teammate",
                json!({"handle": "reviewer", "message": "ask yourself"}),
            ),
            Reply::text("could not").expecting("already part of this chain of asks"),
        ],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w, "dev", "reviewer").await;
    let (status, a) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/teammates/reviewer/asks",
            Some(json!({"message": "loop"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{a}");
    let r = a["thread"]["id"].as_str().unwrap().to_owned();
    assert_eq!(w.settled(&r).await["state"], "waiting_approval");
    assert_eq!(
        w.decide(&w.alice, &r, "a1", "approve").await,
        StatusCode::ACCEPTED
    );
    settle(&w).await;
    let result = w
        .results(&r)
        .await
        .into_iter()
        .find(|x| x["call_id"] == "a1")
        .unwrap();
    assert_eq!(result["is_error"], true, "{result}");
    assert_eq!(asks(&w).await.len(), 1, "no second ask");
}

#[tokio::test]
async fn notifications_reach_the_right_person_once_and_are_read_once() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("not deploying"),
            Reply::tool("d2", "deploy", json!({"env": "staging"})),
            Reply::error(500, "provider down"),
            Reply::text("spent").with_usage(Usage {
                input_tokens: 2000,
                output_tokens: 10,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
            }),
        ],
        Duration::from_secs(30),
    )
    .await;
    let t = w.start("deploy", json!({})).await;
    assert_eq!(w.settled(&t).await["state"], "waiting_approval");
    assert_eq!(
        w.decide(&w.alice, &t, "d1", "deny").await,
        StatusCode::ACCEPTED
    );
    w.settled(&t).await;
    // A second wait in the same thread refreshes the unread one.
    assert_eq!(
        say(&w, &w.alice, &t, "try staging").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(w.settled(&t).await["state"], "waiting_approval");
    let n = inbox(&w, &w.alice).await;
    assert_eq!(
        (kinds(&n), &n["unread"]),
        (vec!["approval".to_owned()], &json!(1)),
        "{n}"
    );
    assert!(
        n["items"][0]["body"].as_str().unwrap().contains("staging"),
        "refreshed: {n}"
    );
    assert_eq!(
        kinds(&inbox(&w, &w.bob).await),
        Vec::<String>::new(),
        "bob sees only his own"
    );

    // A failed run, and a budget stop, in two more threads.
    assert_eq!(
        w.decide(&w.alice, &t, "d2", "approve").await,
        StatusCode::ACCEPTED
    );
    w.settled(&t).await;
    let b = w.start("spend", json!({"token_budget": 1000})).await;
    w.settled(&b).await;
    assert_eq!(say(&w, &w.alice, &b, "more").await, StatusCode::ACCEPTED);
    assert_eq!(w.settled(&b).await["state"], "waiting_budget");
    let n = inbox(&w, &w.alice).await;
    assert_eq!(kinds(&n), ["budget", "failed", "approval"], "{n}");
    assert_eq!(n["unread"], 3);

    let first = n["items"][2]["id"].as_i64().unwrap();
    let (status, r) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/me/notifications/read",
            Some(json!({"ids": [first]})),
        )
        .await;
    assert_eq!((status, &r["read"]), (StatusCode::OK, &json!(1)));
    assert_eq!(inbox(&w, &w.alice).await["unread"], 2);
    let (_, r) = w
        .call(
            &w.bob,
            "POST",
            "/api/v1/me/notifications/read",
            Some(json!({})),
        )
        .await;
    assert_eq!(r["read"], 0, "bob cannot read alice's");
    let (_, r) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/me/notifications/read",
            Some(json!({})),
        )
        .await;
    assert_eq!(r["read"], 2);
    let client = w.h.db.connect().await;
    let error = client
        .execute(
            "UPDATE notifications SET read_at = now() WHERE id = $1",
            &[&first],
        )
        .await
        .unwrap_err();
    assert!(format!("{error:?}").contains("already read"), "{error:?}");
}

#[tokio::test]
async fn a_paused_routine_and_an_ask_that_could_not_start_are_told() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("x"),
        ],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w, "dev", "reviewer").await;
    w.grant("bob", "editor").await;
    let (status, r) = w
        .call(
            &w.bob,
            "POST",
            "/api/v1/teams/acme/machines/dev/routines",
            Some(json!({"name": "nightly", "schedule": "@daily", "message": "m"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{r}");
    // alice keeps the teammate busy; bob's ask waits.
    let (_, a) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/teammates/reviewer/asks",
            Some(json!({"message": "deploy"})),
        )
        .await;
    let busy = a["thread"]["id"].as_str().unwrap().to_owned();
    w.settled(&busy).await;
    let (status, _) = w
        .call(
            &w.bob,
            "POST",
            "/api/v1/teams/acme/teammates/reviewer/asks",
            Some(json!({"message": "bob's ask"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    w.grant("bob", "viewer").await;

    let due = r["next_due_at_unix"].as_i64().unwrap();
    w.h.app
        .threads
        .fire_due_routines(
            &w.h.app.control,
            jiff::Timestamp::from_second(due + 1).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        w.decide(&w.alice, &busy, "d1", "deny").await,
        StatusCode::ACCEPTED
    );
    settle(&w).await;
    let n = inbox(&w, &w.bob).await;
    assert_eq!(kinds(&n), ["ask_failed", "routine_paused"], "{n}");
    assert_eq!(n["items"][0]["teammate"], "reviewer");
    assert_eq!(n["items"][1]["title"], "Routine \"nightly\" paused");
    assert_eq!(n["items"][1]["routine_machine"], "dev");
}

#[tokio::test]
async fn failed_message_audit_does_not_send_a_teammate_mention() {
    let w = world(
        vec![Reply::text("first"), Reply::text("must not run")],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w, "dev", "reviewer").await;
    let id = w.start("first", json!({})).await;
    w.settled(&id).await;
    let before = w.kinds(&id).await;
    let owner = w.h.db.connect().await;
    owner.batch_execute("CREATE FUNCTION reject_message_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_message_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action = 'thread.message' AND NEW.outcome = 'ok') EXECUTE FUNCTION reject_message_audit()").await.unwrap();
    assert_eq!(
        say(&w, &w.alice, &id, "@reviewer please inspect").await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(
        w.kinds(&id).await,
        before,
        "failed audit must not append a note"
    );
    assert!(
        asks(&w).await.is_empty(),
        "failed audit must not dispatch a teammate"
    );
}

#[tokio::test]
async fn failed_agent_ask_audit_leaves_no_queued_ask() {
    let w = world(
        vec![
            Reply::tool(
                "a1",
                "ask_teammate",
                json!({"handle":"reviewer", "message":"check"}),
            ),
            Reply::text("ask failed"),
        ],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w, "dev", "reviewer").await;
    let id = w.start("delegate", json!({})).await;
    assert_eq!(w.settled(&id).await["state"], "waiting_approval");
    let owner = w.h.db.connect().await;
    owner.batch_execute("CREATE FUNCTION reject_agent_ask_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_agent_ask_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action = 'teammate.ask' AND NEW.outcome = 'ok') EXECUTE FUNCTION reject_agent_ask_audit()").await.unwrap();
    assert_eq!(
        w.decide(&w.alice, &id, "a1", "approve").await,
        StatusCode::ACCEPTED
    );
    w.h.app.threads.idle_for_tests().await;
    assert!(
        asks(&w).await.is_empty(),
        "failed audit must roll back the agent's ask"
    );
}
