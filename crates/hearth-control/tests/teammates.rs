//! Teammates (docs/plans/teammates.md): a handle, a home machine, a brief,
//! a memory built from Hearth's records, and an inbox worked one ask at a
//! time. Every thread acts as the person who asked (TM-D1).

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_testmodel::Reply;
use jiff::Timestamp;
use serde_json::{Value, json};

const MATES: &str = "/api/v1/teams/acme/teammates";
const REVIEWER: &str = "/api/v1/teams/acme/teammates/reviewer";
const BRIEF: &str = "You review changes to the payments service before they ship.";

async fn add(w: &World, token: &str, body: Value) -> (StatusCode, Value) {
    w.call(token, "POST", MATES, Some(body)).await
}

async fn reviewer(w: &World) -> Value {
    let (status, m) = add(
        w,
        &w.alice,
        json!({"handle": "reviewer", "name": "Reviewer", "machine": "dev", "brief": BRIEF}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{m}");
    m
}

async fn ask(w: &World, token: &str, message: &str) -> Value {
    let (status, a) = w
        .call(
            token,
            "POST",
            &format!("{REVIEWER}/asks"),
            Some(json!({"message": message})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{a}");
    a
}

async fn show(w: &World) -> Value {
    let (status, m) = w.call(&w.alice, "GET", REVIEWER, None).await;
    assert_eq!(status, StatusCode::OK, "{m}");
    m
}

async fn dispatch(w: &World) -> usize {
    let n =
        w.h.app
            .threads
            .dispatch_teammates(&w.h.app.control)
            .await
            .unwrap();
    w.h.app.threads.idle_for_tests().await;
    n
}

fn thread_of(ask: &Value) -> String {
    ask["thread"]["id"]
        .as_str()
        .unwrap_or_else(|| panic!("not started: {ask}"))
        .to_owned()
}

async fn user(w: &World, email: &str) -> String {
    let client = w.h.db.connect().await;
    let id: uuid::Uuid = client
        .query_one("SELECT id FROM users WHERE email = $1", &[&email])
        .await
        .unwrap()
        .get(0);
    id.to_string()
}

/// The system prompt of each recorded model request, in order.
fn systems(w: &World) -> Vec<String> {
    w.chat
        .requests()
        .iter()
        .map(|r| r.body["messages"][0]["content"].to_string())
        .collect()
}

#[tokio::test]
async fn a_teammate_lives_on_one_machine_under_a_unique_handle() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let m = reviewer(&w).await;
    assert_eq!(
        (&m["handle"], &m["machine"], &m["status"], &m["waiting"]),
        (&json!("reviewer"), &json!("dev"), &json!("idle"), &json!(0))
    );
    assert_eq!(
        (&m["mode"], &m["token_budget"]),
        (&json!("auto"), &json!(200_000))
    );

    let (status, body) = add(
        &w,
        &w.alice,
        json!({"handle": "second", "machine": "dev", "brief": "b"}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "one teammate per machine: {body}"
    );
    assert!(
        body.to_string().contains("already a teammate's home"),
        "{body}"
    );
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines",
            Some(json!({"name": "box", "image": "ubuntu"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, body) = add(
        &w,
        &w.alice,
        json!({"handle": "reviewer", "machine": "box", "brief": "b"}),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.to_string()
            .contains("already has a teammate @reviewer"),
        "{body}"
    );
    for (body, says) in [
        (
            json!({"handle": "Bad_Handle", "machine": "box", "brief": "b"}),
            "a handle",
        ),
        (
            json!({"handle": "ok", "machine": "box", "brief": " "}),
            "a brief",
        ),
        (
            json!({"handle": "ok", "machine": "box", "brief": "b", "model": "nope"}),
            "no model named nope",
        ),
    ] {
        let (status, reply) = add(&w, &w.alice, body.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {reply}");
        assert!(reply.to_string().contains(says), "{body}: {reply}");
    }

    // bob, a viewer on dev, sees it but cannot change it or hand it work.
    let (_, list) = w.call(&w.bob, "GET", MATES, None).await;
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    let (status, _) = add(
        &w,
        &w.bob,
        json!({"handle": "bobs", "machine": "dev", "brief": "b"}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = w
        .call(
            &w.bob,
            "POST",
            &format!("{REVIEWER}/asks"),
            Some(json!({"message": "hi"})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        w.call(&w.bob, "PATCH", REVIEWER, Some(json!({"brief": "mine"})))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.call(&w.bob, "DELETE", REVIEWER, None).await.0,
        StatusCode::FORBIDDEN
    );
    // A member with no grant on dev does not see it; someone outside the
    // team is refused.
    let erin = w.h.login("erin").await;
    let (status, _) = w
        .call(
            &w.admin,
            "POST",
            "/api/v1/teams/acme/members",
            Some(json!({"email": "erin@example.test", "role": "member"})),
        )
        .await;
    assert!(status.is_success());
    let (_, list) = w.call(&erin, "GET", MATES, None).await;
    assert_eq!(list, json!([]), "erin cannot see dev");
    assert_eq!(
        w.call(&erin, "GET", REVIEWER, None).await.0,
        StatusCode::FORBIDDEN
    );
    let dave = w.h.login("dave").await;
    assert_eq!(
        w.call(&dave, "GET", MATES, None).await.0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn asks_wait_their_turn_and_each_thread_is_told_where_it_left_off() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("Reviewed: the refund path double-charges.").expecting("Denied"),
            Reply::text("Checked the fix.").expecting("the refund path double-charges"),
        ],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w).await;
    let first = ask(&w, &w.alice, "review the refund change").await;
    assert_eq!(
        first["state"], "started",
        "a free teammate starts at once: {first}"
    );
    let t1 = thread_of(&first);
    assert_eq!(w.settled(&t1).await["state"], "waiting_approval");

    w.grant("bob", "editor").await;
    let second = ask(&w, &w.bob, "check the fix").await;
    assert_eq!(second["state"], "queued", "{second}");
    assert!(second["thread"].is_null());
    let m = show(&w).await;
    assert_eq!(
        (&m["status"], &m["waiting"]),
        (&json!("waiting"), &json!(1)),
        "{m}"
    );
    assert_eq!(m["current"]["id"], t1);
    assert_eq!(dispatch(&w).await, 0, "busy: the ask keeps waiting");

    assert_eq!(
        w.decide(&w.alice, &t1, "d1", "deny").await,
        StatusCode::ACCEPTED
    );
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(dispatch(&w).await, 1, "free again: the next ask starts");
    let m = show(&w).await;
    let asks = m["asks"].as_array().unwrap();
    assert_eq!(asks[0]["state"], "started");
    let t2 = thread_of(&asks[0]);

    let thread = w.thread(&t2).await;
    assert_eq!(thread["teammate_handle"], "reviewer");
    assert_eq!(
        thread["started_by"].as_str().unwrap(),
        user(&w, "bob@example.test").await,
        "it acts as whoever asked"
    );
    let preamble = thread["preamble"].as_str().unwrap();
    assert!(
        preamble.contains("You are @reviewer (Reviewer)"),
        "{preamble}"
    );
    assert!(preamble.contains(BRIEF), "{preamble}");
    assert!(
        preamble.contains(
            "\"review the refund change\" (idle): Reviewed: the refund path double-charges."
        ),
        "the first thread's conclusion: {preamble}"
    );
    let sent = systems(&w);
    assert!(
        sent[2].contains("the refund path double-charges"),
        "it reached the model"
    );
    assert!(
        sent[0].contains("Where you left off") && sent[0].contains("- none yet"),
        "{}",
        sent[0]
    );
    let work: Vec<&Value> = m["work"].as_array().unwrap().iter().collect();
    assert_eq!(work.len(), 2);
    assert_eq!(work[0]["for"], "bob@example.test");
}

#[tokio::test]
async fn an_ask_that_cannot_start_fails_and_the_next_one_goes() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("stopped"),
            Reply::text("alice's turn").expecting("third"),
        ],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w).await;
    let t1 = thread_of(&ask(&w, &w.alice, "first").await);
    w.grant("bob", "editor").await;
    let bobs = ask(&w, &w.bob, "second").await;
    let alices = ask(&w, &w.alice, "third").await;
    w.grant("bob", "viewer").await;
    w.settled(&t1).await;
    assert_eq!(
        w.decide(&w.alice, &t1, "d1", "deny").await,
        StatusCode::ACCEPTED
    );
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(dispatch(&w).await, 1);
    let asks = show(&w).await["asks"].as_array().unwrap().clone();
    let by_id = |id: &Value| asks.iter().find(|a| a["id"] == *id).unwrap().clone();
    let failed = by_id(&bobs["id"]);
    assert_eq!(failed["state"], "failed", "{failed}");
    assert!(
        failed["detail"].as_str().unwrap().contains("thread.create"),
        "{failed}"
    );
    assert_eq!(by_id(&alices["id"])["state"], "started");
}

#[tokio::test]
async fn cancelling_and_removing_keep_the_record() {
    let w = world(
        vec![Reply::tool("d1", "deploy", json!({"env": "prod"}))],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w).await;
    let t1 = thread_of(&ask(&w, &w.alice, "first").await);
    w.settled(&t1).await;
    let queued = ask(&w, &w.alice, "second").await;
    let also = ask(&w, &w.alice, "third").await;
    let cancel = format!("{REVIEWER}/asks/{}/cancel", queued["id"]);
    let (status, a) = w.call(&w.alice, "POST", &cancel, None).await;
    assert_eq!(status, StatusCode::OK, "{a}");
    assert_eq!(
        (&a["state"], &a["detail"]),
        (
            &json!("cancelled"),
            &json!("cancelled by alice@example.test")
        )
    );
    assert_eq!(
        w.call(&w.alice, "POST", &cancel, None).await.0,
        StatusCode::CONFLICT,
        "only a waiting ask"
    );

    assert_eq!(
        w.call(&w.alice, "DELETE", REVIEWER, None).await.0,
        StatusCode::NO_CONTENT
    );
    let (_, list) = w.call(&w.alice, "GET", MATES, None).await;
    assert_eq!(list, json!([]));
    assert_eq!(
        w.call(&w.alice, "GET", REVIEWER, None).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        w.thread(&t1).await["state"],
        "waiting_approval",
        "its running thread carries on"
    );
    assert_eq!(dispatch(&w).await, 0);

    let client = w.h.db.connect().await;
    let state: String = client
        .query_one(
            "SELECT state || ': ' || detail FROM teammate_asks WHERE id = $1",
            &[&also["id"].as_i64().unwrap()],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(state, "cancelled: the teammate was removed");
    for (sql, says) in [
        ("UPDATE teammates SET name = 'back'", "was removed"),
        ("DELETE FROM teammates", "append-only"),
        (
            "UPDATE teammate_asks SET state = 'queued' WHERE state = 'cancelled'",
            "cannot go from cancelled to queued",
        ),
        (
            "UPDATE teammate_asks SET message = 'other'",
            "only changes its state",
        ),
        ("DELETE FROM teammate_asks", "append-only"),
    ] {
        let error = client.execute(sql, &[]).await.unwrap_err();
        assert!(format!("{error:?}").contains(says), "{sql}: {error:?}");
    }
    // The handle and the machine are free again.
    let (status, body) = add(
        &w,
        &w.alice,
        json!({"handle": "reviewer", "machine": "dev", "brief": "again"}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

#[tokio::test]
async fn a_routine_can_be_a_teammates_work() {
    let w = world(
        vec![
            Reply::text("nightly review done").expecting(BRIEF),
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("not deploying"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let (status, m) = add(
        &w,
        &w.alice,
        json!({"handle": "reviewer", "machine": "dev", "brief": BRIEF, "mode": "ask", "token_budget": 1234}),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{m}");
    let (status, r) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/routines",
            Some(json!({"name": "nightly", "schedule": "@daily", "message": "review today's merges", "teammate": "reviewer"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{r}");
    assert_eq!(
        (&r["teammate"], &r["mode"], &r["token_budget"]),
        (&json!("reviewer"), &json!("ask"), &json!(1234)),
        "defaults come from the teammate"
    );
    let due = r["next_due_at_unix"].as_i64().unwrap();
    let fire = |at: i64| {
        let w = &w;
        async move {
            let n =
                w.h.app
                    .threads
                    .fire_due_routines(&w.h.app.control, Timestamp::from_second(at).unwrap())
                    .await
                    .unwrap();
            w.h.app.threads.idle_for_tests().await;
            n
        }
    };
    assert_eq!(fire(due + 1).await, 1);
    let thread = show(&w).await["work"][0]["id"].as_str().unwrap().to_owned();
    let thread = w.thread(&thread).await;
    assert_eq!(
        (&thread["teammate_handle"], &thread["routine_name"]),
        (&json!("reviewer"), &json!("nightly"))
    );
    assert!(thread["preamble"].as_str().unwrap().contains(BRIEF));

    // While the teammate works on an ask, the routine skips.
    let t = thread_of(&ask(&w, &w.alice, "deploy it").await);
    assert_eq!(w.settled(&t).await["state"], "waiting_approval");
    assert_eq!(fire(due + 86_401).await, 0);
    let (_, firings) = w
        .call(
            &w.alice,
            "GET",
            &format!("/api/v1/routines/{}/firings", r["id"].as_str().unwrap()),
            None,
        )
        .await;
    assert_eq!(
        (&firings[0]["outcome"], &firings[0]["detail"]),
        (&json!("skipped_busy"), &json!("its teammate was busy"))
    );

    // A routine names a teammate on its own machine only.
    w.call(
        &w.alice,
        "POST",
        "/api/v1/teams/acme/machines",
        Some(json!({"name": "box", "image": "ubuntu"})),
    )
    .await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/box/routines",
            Some(json!({"name": "elsewhere", "schedule": "@daily", "message": "m", "teammate": "reviewer"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.to_string().contains("lives on another machine"),
        "{body}"
    );

    // Its teammate removed, the routine pauses at its next firing.
    assert_eq!(
        w.decide(&w.alice, &t, "d1", "deny").await,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        w.call(&w.alice, "DELETE", REVIEWER, None).await.0,
        StatusCode::NO_CONTENT
    );
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(fire(due + 2 * 86_400 + 1).await, 0);
    let (_, list) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/machines/dev/routines",
            None,
        )
        .await;
    assert_eq!(list[0]["enabled"], false);
    assert_eq!(
        list[0]["paused_reason"],
        "invalid: its teammate @reviewer was removed"
    );
}

#[tokio::test]
async fn a_start_cut_off_by_a_restart_goes_back_in_the_queue() {
    let w = world(
        vec![Reply::text("picked it up").expecting("survive")],
        Duration::from_secs(30),
    )
    .await;
    let m = reviewer(&w).await;
    let alice = user(&w, "alice@example.test").await;
    let client = w.h.db.connect().await;
    client
        .execute(
            "INSERT INTO teammate_asks (teammate_id, asked_by, message, state, started_at)
             VALUES ($1::text::uuid, $2::text::uuid, 'survive a restart', 'starting', now() - interval '10 minutes')",
            &[&m["id"].as_str().unwrap(), &alice],
        )
        .await
        .unwrap();
    assert_eq!(show(&w).await["status"], "idle");
    assert_eq!(dispatch(&w).await, 1, "requeued, then started");
    let a = &show(&w).await["asks"][0];
    assert_eq!(a["state"], "started", "{a}");
    assert_eq!(w.thread(&thread_of(a)).await["state"], "idle");
}

#[tokio::test]
async fn the_memory_is_bounded() {
    let long = "x".repeat(500);
    let mut script: Vec<Reply> = (1..=6)
        .map(|i| Reply::text(format!("answer {i} {long}")))
        .collect();
    script.push(Reply::text("seventh"));
    let w = world(script, Duration::from_secs(30)).await;
    let m = reviewer(&w).await;
    for i in 1..=6 {
        let a = ask(&w, &w.alice, &format!("job {i}")).await;
        assert_eq!(a["state"], "started");
        w.h.app.threads.idle_for_tests().await;
    }
    let client = w.h.db.connect().await;
    let machine: uuid::Uuid = client
        .query_one(
            "SELECT machine_id FROM teammates WHERE id = $1::text::uuid",
            &[&m["id"].as_str().unwrap()],
        )
        .await
        .unwrap()
        .get(0);
    for i in 0..22 {
        client
            .execute(
                "INSERT INTO machine_tasks (machine_id, team_id, title)
                 SELECT $1, team_id, $2 FROM machines WHERE id = $1",
                &[&machine, &format!("task {i}")],
            )
            .await
            .unwrap();
    }
    let t = thread_of(&ask(&w, &w.alice, "job 7").await);
    w.h.app.threads.idle_for_tests().await;
    let preamble = w.thread(&t).await["preamble"].as_str().unwrap().to_owned();
    let threads: Vec<&str> = preamble.lines().filter(|l| l.contains("\"job ")).collect();
    assert_eq!(threads.len(), 5, "the last five: {preamble}");
    assert!(
        threads[0].contains("\"job 6\"") && !preamble.contains("\"job 1\""),
        "{preamble}"
    );
    let answer = threads[0].split(": ").nth(1).unwrap();
    assert_eq!(
        answer.chars().count(),
        401,
        "400 characters and an ellipsis"
    );
    assert!(answer.ends_with('…'));
    assert_eq!(
        preamble.lines().filter(|l| l.starts_with("- #")).count(),
        20
    );
    assert!(
        preamble.ends_with("- and 2 more (use your task tools)"),
        "{preamble}"
    );
}

#[tokio::test]
async fn a_routine_firing_being_started_keeps_the_teammate_busy() {
    let w = world(
        vec![Reply::text("after the routine")],
        Duration::from_secs(30),
    )
    .await;
    let m = reviewer(&w).await;
    let (status, r) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/routines",
            Some(json!({"name": "nightly", "schedule": "@daily", "message": "m", "teammate": "reviewer"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{r}");
    let client = w.h.db.connect().await;
    // As if the scheduler were between recording the firing and starting its
    // thread.
    let firing: i64 = client
        .query_one(
            "INSERT INTO routine_firings (routine_id, due_at) VALUES ($1::text::uuid, now()) RETURNING id",
            &[&r["id"].as_str().unwrap()],
        )
        .await
        .unwrap()
        .get(0);
    let a = ask(&w, &w.alice, "wait for the routine").await;
    assert_eq!(a["state"], "queued", "the routine's thread goes first: {a}");
    assert_eq!(dispatch(&w).await, 0);
    client
        .execute(
            "UPDATE routine_firings SET outcome = 'failed' WHERE id = $1",
            &[&firing],
        )
        .await
        .unwrap();
    assert_eq!(dispatch(&w).await, 1);
    assert_eq!(show(&w).await["asks"][0]["state"], "started", "{m}");
}
