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
async fn asks_wait_their_turn_and_do_not_import_prior_threads() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("Reviewed: the refund path double-charges.").expecting("Denied"),
            Reply::text("Checked the fix."),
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
    assert!(!preamble.contains("review the refund change"), "{preamble}");
    assert!(
        !preamble.contains("the refund path double-charges"),
        "{preamble}"
    );
    let sent = systems(&w);
    assert!(!sent[2].contains("the refund path double-charges"));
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
async fn a_start_cut_off_by_a_restart_is_uncertain_and_not_replayed() {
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
    assert_eq!(
        dispatch(&w).await,
        0,
        "an interrupted start must not be replayed"
    );
    let a = &show(&w).await["asks"][0];
    assert_eq!(a["state"], "uncertain", "{a}");
    assert_eq!(dispatch(&w).await, 0, "uncertainty survives later dispatch");
}

#[tokio::test]
async fn the_open_task_list_is_bounded() {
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
                "INSERT INTO machine_tasks (machine_id, team_id, title, created_by_user)
                 SELECT $1, team_id, $2, (SELECT id FROM users WHERE oidc_subject = 'alice')
                   FROM machines WHERE id = $1",
                &[&machine, &format!("task {i}")],
            )
            .await
            .unwrap();
    }
    let t = thread_of(&ask(&w, &w.alice, "job 7").await);
    w.h.app.threads.idle_for_tests().await;
    let preamble = w.thread(&t).await["preamble"].as_str().unwrap().to_owned();
    assert!(!preamble.contains("job 6"), "{preamble}");
    assert!(!preamble.contains("answer 6"), "{preamble}");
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

#[tokio::test]
async fn shared_verify_needs_an_owner_and_legacy_commands_need_explicit_review() {
    let w = world(vec![], Duration::from_secs(30)).await;
    w.grant("bob", "editor").await;
    let (status, _) = add(
        &w,
        &w.bob,
        json!({
            "handle": "reviewer", "machine": "dev", "brief": BRIEF, "verify": "true"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let m = reviewer(&w).await;
    for command in ["true", ""] {
        assert_eq!(
            w.call(&w.bob, "PATCH", REVIEWER, Some(json!({"verify": command})))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
    }
    let (owner, editor) = tokio::join!(
        w.call(&w.alice, "PATCH", REVIEWER, Some(json!({"verify": "true"}))),
        w.call(
            &w.bob,
            "PATCH",
            REVIEWER,
            Some(json!({"brief": "Updated brief"}))
        ),
    );
    assert_eq!(owner.0, StatusCode::OK, "{}", owner.1);
    assert_eq!(editor.0, StatusCode::OK, "{}", editor.1);
    let current = show(&w).await;
    assert_eq!(current["verify"], "true");
    assert_eq!(current["brief"], "Updated brief");
    let client = w.h.db.connect().await;
    let mate: uuid::Uuid = m["id"].as_str().unwrap().parse().unwrap();
    client
        .execute(
            "UPDATE teammates SET requires_verify_review = true WHERE id = $1",
            &[&mate],
        )
        .await
        .unwrap();
    assert_eq!(
        w.call(
            &w.bob,
            "POST",
            &format!("{REVIEWER}/asks"),
            Some(json!({"message": "run"}))
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert!(w.chat.requests().is_empty());
    // Changing prose cannot approve the saved executable.
    assert_eq!(
        w.call(
            &w.bob,
            "PATCH",
            REVIEWER,
            Some(json!({"brief": "Still blocked"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(show(&w).await["requires_verify_review"], true);
    assert_eq!(
        w.call(&w.alice, "PATCH", REVIEWER, Some(json!({"verify": "true"})))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(show(&w).await["requires_verify_review"], false);

    client
        .batch_execute(
            "CREATE FUNCTION refuse_verify_audit() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'simulated audit failure'; END $$;
         CREATE TRIGGER refuse_verify_audit BEFORE INSERT ON audit_events FOR EACH ROW
          WHEN (NEW.action = 'teammate.update') EXECUTE FUNCTION refuse_verify_audit()",
        )
        .await
        .unwrap();
    let (status, _) = w
        .call(
            &w.alice,
            "PATCH",
            REVIEWER,
            Some(json!({"verify": "false"})),
        )
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        show(&w).await["verify"],
        "true",
        "audit failure rolls back the command"
    );
    let audits: i64 = client
        .query_one(
            "SELECT count(*) FROM audit_events WHERE action = 'teammate.update' AND outcome = 'ok'
           AND detail->>'teammate' = $1 AND detail->>'verify_changed' = 'true'",
            &[&mate.to_string()],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        audits, 2,
        "one audit per committed owner command change/review"
    );
}

#[tokio::test]
async fn a_legacy_routine_cannot_run_or_resume_until_its_runner_accepts_the_command() {
    let w = world(vec![], Duration::from_secs(30)).await;
    reviewer(&w).await;
    w.grant("bob", "editor").await;
    let (status, r) = w.call(&w.alice, "POST", "/api/v1/teams/acme/machines/dev/routines", Some(json!({
        "name": "review", "schedule": "@daily", "message": "review", "teammate": "reviewer", "verify": "true"
    }))).await;
    assert_eq!(status, StatusCode::CREATED, "{r}");
    let id = r["id"].as_str().unwrap();
    let path = format!("/api/v1/routines/{id}");
    let client = w.h.db.connect().await;
    client.execute(
        "UPDATE routines SET requires_verify_review = true, enabled = false, next_due_at = NULL WHERE id = $1::text::uuid", &[&id],
    ).await.unwrap();
    assert_eq!(
        w.call(&w.bob, "POST", &format!("{path}/run"), None).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.call(&w.bob, "PATCH", &path, Some(json!({"enabled": true})))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert!(w.chat.requests().is_empty());
    let (status, changed) = w
        .call(&w.bob, "PATCH", &path, Some(json!({"verify": "true"})))
        .await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    assert_eq!(changed["requires_verify_review"], false);
    assert_eq!(changed["runs_as"], user(&w, "bob@example.test").await);
}

#[tokio::test]
async fn a_historical_bare_ask_thread_requires_reconciliation_without_replay() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let m = reviewer(&w).await;
    let alice = user(&w, "alice@example.test").await;
    let db = w.h.db.connect().await;
    let ask: i64 = db.query_one(
        "INSERT INTO teammate_asks (teammate_id, asked_by, message, title, state, started_at) VALUES ($1::text::uuid, $2::text::uuid, 'original accepted ask', 'Original title', 'starting', now() - interval '10 minutes') RETURNING id",
        &[&m["id"].as_str().unwrap(), &alice],
    ).await.unwrap().get(0);
    let original_ask: Value = db
        .query_one(
            "SELECT to_jsonb(a) - 'state' - 'detail' FROM teammate_asks a WHERE id=$1",
            &[&ask],
        )
        .await
        .unwrap()
        .get(0);
    let id = uuid::Uuid::new_v4();
    db.execute(
        "INSERT INTO threads (id, team_id, machine_id, started_by, title, model, profile_digest, workdir, teammate_id, teammate_ask_id) SELECT $1, team_id, machine_id, $2::text::uuid, 'historical bare thread', 'chat', 'historical', '/home/fixture', id, $3 FROM teammates WHERE id = $4::text::uuid",
        &[&id, &alice, &ask, &m["id"].as_str().unwrap()],
    ).await.unwrap();
    // The old creation crash left the creation event, but no accepted message.
    let counter = db.query_one("INSERT INTO machine_event_counters(machine_id, seq) SELECT machine_id, 1 FROM threads WHERE id = $1 ON CONFLICT (machine_id) DO UPDATE SET seq = machine_event_counters.seq + 1 RETURNING seq", &[&id]).await.unwrap().get::<_, i64>(0);
    db.execute("INSERT INTO thread_events(thread_id, seq, machine_id, machine_seq, actor_kind, kind, payload) SELECT id, 1, machine_id, $2, 'system', 'thread.created', '{\"historical\":true}'::jsonb FROM threads WHERE id = $1", &[&id, &counter]).await.unwrap();
    let raw: Value = db.query_one("SELECT jsonb_build_object('thread', to_jsonb(t), 'events', (SELECT jsonb_agg(to_jsonb(e) ORDER BY seq) FROM thread_events e WHERE e.thread_id = t.id)) FROM threads t WHERE id = $1", &[&id]).await.unwrap().get(0);
    assert_eq!(dispatch(&w).await, 0);
    let visible = show(&w).await;
    let recovered = visible["asks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == ask)
        .unwrap();
    assert_eq!(
        recovered["state"], "uncertain",
        "a bare thread is not evidence that accepted work started: {recovered}"
    );
    assert!(
        recovered["detail"]
            .as_str()
            .unwrap()
            .contains("reconciliation required"),
        "{recovered}"
    );
    assert_eq!(recovered["message"], "original accepted ask");
    assert_eq!(recovered["title"], "Original title");
    assert_eq!(recovered["thread"]["id"], id.to_string());
    let after: Value = db.query_one("SELECT jsonb_build_object('thread', to_jsonb(t), 'events', (SELECT jsonb_agg(to_jsonb(e) ORDER BY seq) FROM thread_events e WHERE e.thread_id = t.id)) FROM threads t WHERE id = $1", &[&id]).await.unwrap().get(0);
    assert_eq!(
        after, raw,
        "recovery must preserve raw thread history instead of inventing the missing message"
    );
    let after_ask: Value = db
        .query_one(
            "SELECT to_jsonb(a) - 'state' - 'detail' FROM teammate_asks a WHERE id=$1",
            &[&ask],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        after_ask, original_ask,
        "preserve the raw accepted ask and its timestamps"
    );
    assert_eq!(
        dispatch(&w).await,
        0,
        "recovery remains settled without automatic replay"
    );
    assert!(w.chat.requests().is_empty());
}

async fn reject_teammate_audit(w: &World, action: &str) {
    let client = w.h.db.connect().await;
    client.batch_execute(&format!("CREATE FUNCTION reject_teammate_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_teammate_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action = '{action}' AND NEW.outcome = 'ok') EXECUTE FUNCTION reject_teammate_audit()" )).await.unwrap();
}

async fn busy_teammate_with_queued_ask() -> (World, i64) {
    let w = world(
        vec![Reply::tool("d1", "deploy", json!({"env":"prod"}))],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w).await;
    let first = thread_of(&ask(&w, &w.alice, "first").await);
    w.settled(&first).await;
    let queued = ask(&w, &w.alice, "second").await;
    assert_eq!(queued["state"], "queued");
    (w, queued["id"].as_i64().unwrap())
}

#[tokio::test]
async fn failed_ask_audit_leaves_no_queued_ask() {
    let w = world(vec![], Duration::from_secs(30)).await;
    reviewer(&w).await;
    reject_teammate_audit(&w, "teammate.ask").await;
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("{REVIEWER}/asks"),
            Some(json!({"message":"do work"})),
        )
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let count: i64 =
        w.h.db
            .connect()
            .await
            .query_one("SELECT count(*) FROM teammate_asks", &[])
            .await
            .unwrap()
            .get(0);
    assert_eq!(count, 0, "an unaudited ask must not remain queued");
}

#[tokio::test]
async fn failed_cancel_ask_audit_leaves_the_ask_queued() {
    let (w, id) = busy_teammate_with_queued_ask().await;
    reject_teammate_audit(&w, "teammate.ask").await;
    assert_eq!(
        w.call(
            &w.alice,
            "POST",
            &format!("{REVIEWER}/asks/{id}/cancel"),
            None
        )
        .await
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    let state: String =
        w.h.db
            .connect()
            .await
            .query_one("SELECT state FROM teammate_asks WHERE id=$1", &[&id])
            .await
            .unwrap()
            .get(0);
    assert_eq!(state, "queued");
}

#[tokio::test]
async fn failed_remove_teammate_audit_leaves_teammate_and_asks_unchanged() {
    let (w, id) = busy_teammate_with_queued_ask().await;
    reject_teammate_audit(&w, "teammate.remove").await;
    assert_eq!(
        w.call(&w.alice, "DELETE", REVIEWER, None).await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    let client = w.h.db.connect().await;
    let row = client.query_one("SELECT t.removed_at IS NULL, a.state FROM teammate_asks a JOIN teammates t ON t.id=a.teammate_id WHERE a.id=$1", &[&id]).await.unwrap();
    assert!(row.get::<_, bool>(0), "teammate must stay active");
    assert_eq!(row.get::<_, String>(1), "queued");
}

#[tokio::test]
async fn teammate_prompt_does_not_import_another_persons_thread() {
    let w = world(
        vec![Reply::text("alice-private-answer"), Reply::text("done")],
        Duration::from_secs(30),
    )
    .await;
    reviewer(&w).await;
    ask(&w, &w.alice, "alice-private-task").await;
    w.h.app.threads.idle_for_tests().await;
    w.grant("bob", "editor").await;
    let bob = ask(&w, &w.bob, "bob-task").await;
    w.h.app.threads.idle_for_tests().await;
    let thread = w.thread(&thread_of(&bob)).await;
    let prompt = thread["preamble"].as_str().unwrap();
    assert!(
        !prompt.contains("alice-private-task"),
        "prior title leaked: {prompt}"
    );
    assert!(
        !prompt.contains("alice-private-answer"),
        "prior answer leaked: {prompt}"
    );
    let sent = systems(&w);
    assert!(!sent.last().unwrap().contains("alice-private-answer"));
}
