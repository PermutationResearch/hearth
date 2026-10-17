//! Routines (Threads plan T-D16): scheduled prompts. Each firing starts a
//! fresh thread as the person the routine runs as; busy routines skip; missed
//! times fire once; a lost permission pauses the routine. The clock is the
//! test's: it calls the scheduler with the time it wants.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_control::schedule::Schedule;
use hearth_testmodel::Reply;
use jiff::Timestamp;
use serde_json::{Value, json};

const ROUTINES: &str = "/api/v1/teams/acme/machines/dev/routines";

async fn create(w: &World, token: &str, body: Value) -> (StatusCode, Value) {
    w.call(token, "POST", ROUTINES, Some(body)).await
}

async fn created(w: &World, token: &str, body: Value) -> Value {
    let (status, routine) = create(w, token, body).await;
    assert_eq!(status, StatusCode::CREATED, "{routine}");
    routine
}

async fn list(w: &World, token: &str) -> Vec<Value> {
    let (status, body) = w.call(token, "GET", ROUTINES, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body.as_array().unwrap().clone()
}

async fn show(w: &World, id: &Value) -> Value {
    list(w, &w.alice)
        .await
        .into_iter()
        .find(|r| r["id"] == *id)
        .unwrap_or_else(|| panic!("no routine {id}"))
}

async fn change(w: &World, token: &str, id: &Value, body: Value) -> (StatusCode, Value) {
    let uri = format!("/api/v1/routines/{}", id.as_str().unwrap());
    w.call(token, "PATCH", &uri, Some(body)).await
}

async fn firings(w: &World, token: &str, id: &Value) -> (StatusCode, Value) {
    let uri = format!("/api/v1/routines/{}/firings", id.as_str().unwrap());
    w.call(token, "GET", &uri, None).await
}

/// Run the scheduler as if it were `at` (unix seconds), then let the
/// threads it started finish their turns.
async fn fire(w: &World, at: i64) -> usize {
    let n =
        w.h.app
            .threads
            .fire_due_routines(&w.h.app.control, Timestamp::from_second(at).unwrap())
            .await
            .unwrap();
    w.h.app.threads.idle_for_tests().await;
    n
}

fn next(r: &Value) -> i64 {
    r["next_due_at_unix"]
        .as_i64()
        .unwrap_or_else(|| panic!("not scheduled: {r}"))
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

async fn audited(w: &World, action: &str, outcome: &str) -> Vec<Value> {
    let client = w.h.db.connect().await;
    client
        .query(
            "SELECT detail FROM audit_events WHERE action = $1 AND outcome = $2 ORDER BY id",
            &[&action, &outcome],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
}

#[tokio::test]
async fn a_scheduled_firing_starts_a_fresh_thread_once() {
    let w = world(
        vec![Reply::text("the build is green").expecting("check the build")],
        Duration::from_secs(30),
    )
    .await;
    let r = created(
        &w,
        &w.alice,
        json!({"name": "nightly", "schedule": "0 3 * * *", "message": "check the build"}),
    )
    .await;
    assert_eq!(r["runs_as_email"], "alice@example.test");
    assert_eq!(
        (&r["time_zone"], &r["token_budget"]),
        (&json!("UTC"), &json!(200_000))
    );
    let due = next(&r);
    let expected = Schedule::parse("0 3 * * *", "UTC")
        .unwrap()
        .next_after(Timestamp::from_second(r["created_at_unix"].as_i64().unwrap()).unwrap())
        .unwrap();
    assert_eq!(due, expected.as_second(), "the next 03:00 UTC");

    assert_eq!(fire(&w, due - 60).await, 0, "not due yet");
    assert_eq!(fire(&w, due + 30).await, 1);
    let r = show(&w, &r["id"]).await;
    assert_eq!(next(&r), due + 86_400, "tomorrow's");
    let last = &r["last"];
    assert_eq!(last["outcome"], "started", "{last}");
    assert_eq!(last["due_at_unix"], due);
    let date = Timestamp::from_second(due)
        .unwrap()
        .strftime("%Y-%m-%d")
        .to_string();
    assert_eq!(
        last["thread"]["title"],
        format!("nightly · {date} 03:00 UTC")
    );

    let thread = w.thread(last["thread"]["id"].as_str().unwrap()).await;
    assert_eq!(thread["routine_id"], r["id"]);
    assert_eq!(thread["routine_name"], "nightly");
    assert_eq!(
        thread["started_by"].as_str().unwrap(),
        user(&w, "alice@example.test").await
    );
    assert_eq!(thread["token_budget"], 200_000);
    assert_eq!(thread["state"], "idle", "the turn ran: {thread}");

    assert_eq!(fire(&w, due + 30).await, 0, "a time fires once");
    assert_eq!(
        firings(&w, &w.alice, &r["id"])
            .await
            .1
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let creates = audited(&w, "thread.create", "ok").await;
    assert_eq!(creates.len(), 1);
    assert!(creates[0]["routine_firing"].is_i64(), "{creates:?}");
    assert_eq!(audited(&w, "routine.create", "ok").await.len(), 1);
}

#[tokio::test]
async fn a_routine_whose_last_thread_still_works_skips() {
    let w = world(
        vec![
            Reply::tool("d1", "deploy", json!({"env": "prod"})),
            Reply::text("not deploying"),
            Reply::text("second run"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let r = created(
        &w,
        &w.alice,
        json!({"name": "deployer", "schedule": "0 * * * *", "message": "deploy it"}),
    )
    .await;
    let due = next(&r);
    assert_eq!(fire(&w, due + 1).await, 1);
    let first = show(&w, &r["id"]).await["last"]["thread"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(w.thread(&first).await["state"], "waiting_approval");

    assert_eq!(
        fire(&w, due + 3_601).await,
        0,
        "the hour after: still waiting"
    );
    let last = show(&w, &r["id"]).await["last"].clone();
    assert_eq!(last["outcome"], "skipped_busy", "{last}");
    assert!(last["thread"].is_null());
    let run = format!("/api/v1/routines/{}/run", r["id"].as_str().unwrap());
    let (status, body) = w.call(&w.alice, "POST", &run, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("still working"), "{body}");

    assert_eq!(
        w.decide(&w.alice, &first, "d1", "deny").await,
        StatusCode::ACCEPTED
    );
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(fire(&w, due + 7_201).await, 1, "free again");
    let outcomes: Vec<Value> = firings(&w, &w.alice, &r["id"])
        .await
        .1
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["outcome"].clone())
        .collect();
    assert_eq!(
        outcomes,
        [json!("started"), json!("skipped_busy"), json!("started")]
    );
}

#[tokio::test]
async fn the_person_it_runs_as_is_checked_at_every_firing() {
    let w = world(vec![Reply::text("fired as alice")], Duration::from_secs(30)).await;
    w.grant("bob", "editor").await;
    let r = created(
        &w,
        &w.bob,
        json!({"name": "bob's", "schedule": "@daily", "message": "tidy up"}),
    )
    .await;
    assert_eq!(r["runs_as_email"], "bob@example.test");
    let due = next(&r);
    w.grant("bob", "viewer").await;

    assert_eq!(fire(&w, due + 1).await, 0);
    let r = show(&w, &r["id"]).await;
    assert_eq!(r["last"]["outcome"], "skipped_access", "{r}");
    assert_eq!(r["enabled"], false, "it would be refused every time");
    assert!(r["next_due_at_unix"].is_null());
    let reason = r["paused_reason"].as_str().unwrap();
    assert!(reason.contains("thread.create"), "{reason}");
    assert_eq!(r["last"]["detail"], reason);
    assert_eq!(audited(&w, "thread.create", "denied").await.len(), 1);
    let pauses = audited(&w, "routine.update", "ok").await;
    assert_eq!(pauses.len(), 1);
    assert_eq!(pauses[0]["paused"], reason);

    // Resuming makes alice the one it runs as.
    let (status, r) = change(&w, &w.alice, &r["id"], json!({"enabled": true})).await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["runs_as_email"], "alice@example.test");
    assert!(r["paused_reason"].is_null());
    assert_eq!(fire(&w, next(&r) + 1).await, 1);
    let thread = show(&w, &r["id"]).await["last"]["thread"]["id"].clone();
    let thread = w.thread(thread.as_str().unwrap()).await;
    assert_eq!(
        thread["started_by"].as_str().unwrap(),
        user(&w, "alice@example.test").await
    );
}

#[tokio::test]
async fn editors_change_and_run_routines_and_viewers_read_them() {
    let w = world(vec![Reply::text("ran by hand")], Duration::from_secs(30)).await;
    let r = created(
        &w,
        &w.alice,
        json!({"name": "weekly", "schedule": "0 9 * * 1", "time_zone": "Europe/Paris", "message": "summarise the week"}),
    )
    .await;
    let id = r["id"].clone();
    let path = format!("/api/v1/routines/{}", id.as_str().unwrap());

    // bob, a viewer, reads but changes nothing.
    assert_eq!(list(&w, &w.bob).await.len(), 1);
    assert_eq!(firings(&w, &w.bob, &id).await.0, StatusCode::OK);
    let (status, _) = create(
        &w,
        &w.bob,
        json!({"name": "x", "schedule": "@daily", "message": "m"}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        change(&w, &w.bob, &id, json!({"message": "mine"})).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.call(&w.bob, "POST", &format!("{path}/run"), None).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        w.call(&w.bob, "DELETE", &path, None).await.0,
        StatusCode::FORBIDDEN
    );
    // Someone outside the team is refused, as everywhere else.
    let dave = w.h.login("dave").await;
    assert_eq!(
        w.call(&dave, "GET", ROUTINES, None).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(firings(&w, &dave, &id).await.0, StatusCode::FORBIDDEN);

    // An editor who changes what it does becomes the one it runs as.
    w.grant("bob", "editor").await;
    let (status, r) = change(
        &w,
        &w.bob,
        &id,
        json!({"message": "summarise the week in French"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["runs_as_email"], "bob@example.test");
    // Pausing changes nothing about who it runs as.
    let (_, r) = change(&w, &w.alice, &id, json!({"enabled": false})).await;
    assert_eq!(
        (&r["enabled"], &r["runs_as_email"]),
        (&json!(false), &json!("bob@example.test"))
    );
    assert!(r["next_due_at_unix"].is_null());

    // Run now runs as whoever pressed it; the routine keeps its runner.
    let (status, body) = w.call(&w.alice, "POST", &format!("{path}/run"), None).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    w.h.app.threads.idle_for_tests().await;
    let thread = w.thread(body["thread"].as_str().unwrap()).await;
    assert_eq!(
        thread["started_by"].as_str().unwrap(),
        user(&w, "alice@example.test").await
    );
    assert_eq!(thread["routine_name"], "weekly");
    assert!(
        thread["title"].as_str().unwrap().ends_with(" (by hand)"),
        "{thread}"
    );
    let last = show(&w, &id).await;
    assert_eq!(last["last"]["manual_by"], "alice@example.test");
    assert_eq!(last["runs_as_email"], "bob@example.test");
    assert_eq!(audited(&w, "routine.run", "ok").await.len(), 1);
}

#[tokio::test]
async fn schedules_that_cannot_work_are_refused() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let base = json!({"name": "r", "schedule": "@daily", "message": "m"});
    let with = |field: &str, value: Value| {
        let mut body = base.clone();
        body[field] = value;
        body
    };
    for (body, status, says) in [
        (
            with("schedule", json!("* * * * *")),
            StatusCode::BAD_REQUEST,
            "at most every 5 min",
        ),
        (
            with("schedule", json!("0 0 30 2 *")),
            StatusCode::BAD_REQUEST,
            "never fires",
        ),
        (
            with("time_zone", json!("Mars/Base")),
            StatusCode::BAD_REQUEST,
            "unknown time zone",
        ),
        (
            with("token_budget", json!(0)),
            StatusCode::BAD_REQUEST,
            "token_budget",
        ),
        (
            with("model", json!("nope")),
            StatusCode::BAD_REQUEST,
            "no model named nope",
        ),
        (
            with("workdir", json!("relative")),
            StatusCode::BAD_REQUEST,
            "absolute path",
        ),
        (with("name", json!(" ")), StatusCode::BAD_REQUEST, "name"),
    ] {
        let (got, reply) = create(&w, &w.alice, body.clone()).await;
        assert_eq!(got, status, "{body}: {reply}");
        assert!(reply.to_string().contains(says), "{body}: {reply}");
    }
    created(&w, &w.alice, with("schedule", json!("*/10 * * * *"))).await;
    let (status, reply) = create(&w, &w.alice, with("name", json!("R"))).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "names are unique per machine: {reply}"
    );
}

#[tokio::test]
async fn missed_times_fire_once_and_a_removed_routine_keeps_its_history() {
    let w = world(vec![Reply::text("late but here")], Duration::from_secs(30)).await;
    let r = created(
        &w,
        &w.alice,
        json!({"name": "hourly", "schedule": "0 * * * *", "message": "look around"}),
    )
    .await;
    let id = r["id"].clone();
    let due = next(&r);
    // The control plane was down for five hours.
    assert_eq!(
        fire(&w, due + 5 * 3_600 + 10).await,
        1,
        "once, not five times"
    );
    let r = show(&w, &id).await;
    assert_eq!(next(&r), due + 6 * 3_600, "the next time counts from now");
    assert_eq!(
        r["last"]["due_at_unix"], due,
        "recorded as the time it was due"
    );

    let path = format!("/api/v1/routines/{}", id.as_str().unwrap());
    assert_eq!(
        w.call(&w.alice, "DELETE", &path, None).await.0,
        StatusCode::NO_CONTENT
    );
    assert!(list(&w, &w.alice).await.is_empty());
    assert_eq!(
        fire(&w, due + 9 * 3_600).await,
        0,
        "a removed routine never fires"
    );
    assert_eq!(
        change(&w, &w.alice, &id, json!({"enabled": true})).await.0,
        StatusCode::NOT_FOUND
    );
    let (status, history) = firings(&w, &w.alice, &id).await;
    assert_eq!(
        (status, history.as_array().unwrap().len()),
        (StatusCode::OK, 1)
    );
    assert_eq!(audited(&w, "routine.remove", "ok").await.len(), 1);

    let client = w.h.db.connect().await;
    let rid = id.as_str().unwrap();
    for (sql, says) in [
        ("UPDATE routines SET name = 'back' WHERE id = $1::text::uuid", "was removed"),
        ("DELETE FROM routines WHERE id = $1::text::uuid", "append-only"),
        ("UPDATE routine_firings SET outcome = 'failed' WHERE routine_id = $1::text::uuid", "settled once"),
        ("DELETE FROM routine_firings WHERE routine_id = $1::text::uuid", "append-only"),
        (
            "INSERT INTO routine_firings (routine_id, due_at, outcome)
             SELECT routine_id, due_at, 'started' FROM routine_firings WHERE routine_id = $1::text::uuid",
            "routine_firings_routine_id_due_at_key",
        ),
    ] {
        let error = client.execute(sql, &[&rid]).await.unwrap_err();
        let text = format!("{error:?}");
        assert!(text.contains(says), "{sql}: {text}");
    }
}

#[tokio::test]
async fn a_firing_cut_off_by_a_restart_is_settled() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let r = created(
        &w,
        &w.alice,
        json!({"name": "cut", "schedule": "@daily", "message": "m"}),
    )
    .await;
    let client = w.h.db.connect().await;
    let rid = r["id"].as_str().unwrap();
    client
        .execute(
            "INSERT INTO routine_firings (routine_id, due_at, fired_at)
             VALUES ($1::text::uuid, now() - interval '1 day', now() - interval '10 minutes')",
            &[&rid],
        )
        .await
        .unwrap();
    // Still starting, as far as anyone knows: run now waits for it.
    let run = format!("/api/v1/routines/{rid}/run");
    assert_eq!(
        w.call(&w.alice, "POST", &run, None).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(fire(&w, next(&r) - 60).await, 0);
    let last = show(&w, &r["id"]).await["last"].clone();
    assert_eq!(last["outcome"], "failed", "{last}");
    assert_eq!(
        last["detail"],
        "the control plane stopped while starting it"
    );
}
