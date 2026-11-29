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
async fn leap_second_clock_still_records_a_started_firing_with_its_thread() {
    let w = world(
        vec![Reply::text("scheduled work processed")],
        Duration::from_secs(30),
    )
    .await;
    let r = created(
        &w,
        &w.alice,
        json!({
            "name": "leap-boundary",
            "schedule": "59 23 31 12 *",
            "message": "process the scheduled payload"
        }),
    )
    .await;
    let routine: uuid::Uuid = r["id"].as_str().unwrap().parse().unwrap();
    let due = 1_483_228_740_i64; // 2016-12-31 23:59:00 UTC.
    w.h.db
        .connect()
        .await
        .execute(
            "UPDATE routines SET next_due_at = to_timestamp($2::bigint) WHERE id = $1",
            &[&routine, &due],
        )
        .await
        .unwrap();
    let leap_second: Timestamp = "2016-12-31T23:59:60Z".parse().unwrap();
    assert_eq!(leap_second.as_second(), due + 59);

    assert_eq!(
        w.h.app
            .threads
            .fire_due_routines(&w.h.app.control, leap_second)
            .await
            .unwrap(),
        1
    );
    w.h.app.threads.idle_for_tests().await;

    let firing = firings(&w, &w.alice, &r["id"]).await.1[0].clone();
    assert_eq!(firing["outcome"], "started");
    let thread = w.thread(firing["thread"]["id"].as_str().unwrap()).await;
    assert_eq!(thread["routine_id"], r["id"]);
    assert_eq!(thread["state"], "idle");
    assert_eq!(thread["state"], "idle");
    assert!(
        w.events(thread["id"].as_str().unwrap())
            .await
            .iter()
            .any(|(kind, _)| kind == "assistant.message"),
        "a firing must not be marked started without producing its thread output"
    );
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
async fn a_firing_cut_off_by_a_restart_is_uncertain() {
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
    assert_eq!(last["outcome"], "uncertain", "{last}");
    assert!(last["detail"].as_str().unwrap().contains("reconciliation"));
}

#[tokio::test]
async fn a_historical_bare_firing_thread_requires_reconciliation_without_replay() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let r = created(
        &w,
        &w.alice,
        json!({"name":"historical", "schedule":"@daily", "message":"original routine prompt"}),
    )
    .await;
    assert_eq!(
        change(&w, &w.alice, &r["id"], json!({"enabled":false}))
            .await
            .0,
        StatusCode::OK
    );
    let db = w.h.db.connect().await;
    let firing: i64 = db.query_one("INSERT INTO routine_firings(routine_id, due_at, fired_at) VALUES($1::text::uuid, now() - interval '1 day', now() - interval '10 minutes') RETURNING id", &[&r["id"].as_str().unwrap()]).await.unwrap().get(0);
    let original_firing: Value = db
        .query_one(
            "SELECT to_jsonb(f) - 'outcome' - 'detail' FROM routine_firings f WHERE id=$1",
            &[&firing],
        )
        .await
        .unwrap()
        .get(0);
    let id = uuid::Uuid::new_v4();
    db.execute("INSERT INTO threads(id, team_id, machine_id, started_by, title, model, profile_digest, workdir, routine_firing_id) SELECT $1, team_id, machine_id, runs_as, 'historical bare thread', 'chat', 'historical', '/home/fixture', $2 FROM routines WHERE id = $3::text::uuid", &[&id, &firing, &r["id"].as_str().unwrap()]).await.unwrap();
    let counter = db.query_one("INSERT INTO machine_event_counters(machine_id, seq) SELECT machine_id, 1 FROM threads WHERE id = $1 ON CONFLICT(machine_id) DO UPDATE SET seq = machine_event_counters.seq + 1 RETURNING seq", &[&id]).await.unwrap().get::<_, i64>(0);
    db.execute("INSERT INTO thread_events(thread_id, seq, machine_id, machine_seq, actor_kind, kind, payload) SELECT id, 1, machine_id, $2, 'system', 'thread.created', '{\"historical\":true}'::jsonb FROM threads WHERE id = $1", &[&id, &counter]).await.unwrap();
    let raw: Value = db.query_one("SELECT jsonb_build_object('thread',to_jsonb(t),'events',(SELECT jsonb_agg(to_jsonb(e) ORDER BY seq) FROM thread_events e WHERE e.thread_id=t.id)) FROM threads t WHERE id=$1", &[&id]).await.unwrap().get(0);
    assert_eq!(fire(&w, Timestamp::now().as_second()).await, 0);
    let (status, rows) = firings(&w, &w.alice, &r["id"]).await;
    assert_eq!(status, StatusCode::OK);
    let recovered = rows
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == firing)
        .unwrap();
    assert_eq!(
        recovered["outcome"], "uncertain",
        "a bare thread is not a successfully started firing: {recovered}"
    );
    assert!(
        recovered["detail"]
            .as_str()
            .unwrap()
            .contains("reconciliation required"),
        "{recovered}"
    );
    assert_eq!(recovered["thread"]["id"], id.to_string());
    let after: Value = db.query_one("SELECT jsonb_build_object('thread',to_jsonb(t),'events',(SELECT jsonb_agg(to_jsonb(e) ORDER BY seq) FROM thread_events e WHERE e.thread_id=t.id)) FROM threads t WHERE id=$1", &[&id]).await.unwrap().get(0);
    assert_eq!(
        after, raw,
        "recovery must retain raw thread/history without reconstructing or replaying work"
    );
    let after_firing: Value = db
        .query_one(
            "SELECT to_jsonb(f) - 'outcome' - 'detail' FROM routine_firings f WHERE id=$1",
            &[&firing],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        after_firing, original_firing,
        "preserve the original firing identity and timestamps"
    );
    assert_eq!(
        show(&w, &r["id"]).await["message"],
        "original routine prompt"
    );
    assert_eq!(fire(&w, Timestamp::now().as_second()).await, 0);
    assert!(w.chat.requests().is_empty());
}

async fn reject_routine_audit(w: &World, action: &str) {
    w.h.db.connect().await.batch_execute(&format!("CREATE FUNCTION reject_routine_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_routine_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action = '{action}' AND NEW.outcome = 'ok') EXECUTE FUNCTION reject_routine_audit()")).await.unwrap();
}

#[tokio::test]
async fn failed_routine_create_audit_leaves_no_schedule() {
    let w = world(vec![], Duration::from_secs(30)).await;
    reject_routine_audit(&w, "routine.create").await;
    let (status, _) = create(
        &w,
        &w.alice,
        json!({"name":"daily", "schedule":"@daily", "message":"work"}),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let count: i64 =
        w.h.db
            .connect()
            .await
            .query_one("SELECT count(*) FROM routines", &[])
            .await
            .unwrap()
            .get(0);
    assert_eq!(
        count, 0,
        "failed creation must not leave an active schedule"
    );
}

#[tokio::test]
async fn failed_routine_remove_audit_keeps_the_schedule() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let r = created(
        &w,
        &w.alice,
        json!({"name":"daily", "schedule":"@daily", "message":"work"}),
    )
    .await;
    reject_routine_audit(&w, "routine.remove").await;
    let path = format!("/api/v1/routines/{}", r["id"].as_str().unwrap());
    assert_eq!(
        w.call(&w.alice, "DELETE", &path, None).await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    let after = show(&w, &r["id"]).await;
    assert_eq!(after["enabled"], true);
    assert_eq!(after["next_due_at_unix"], r["next_due_at_unix"]);
}

#[tokio::test]
async fn failed_routine_run_audit_leaves_no_firing() {
    let w = world(vec![Reply::text("must not run")], Duration::from_secs(30)).await;
    let r = created(
        &w,
        &w.alice,
        json!({"name":"daily", "schedule":"@daily", "message":"work"}),
    )
    .await;
    reject_routine_audit(&w, "routine.run").await;
    let path = format!("/api/v1/routines/{}/run", r["id"].as_str().unwrap());
    assert_eq!(
        w.call(&w.alice, "POST", &path, None).await.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    let count: i64 =
        w.h.db
            .connect()
            .await
            .query_one("SELECT count(*) FROM routine_firings", &[])
            .await
            .unwrap()
            .get(0);
    assert_eq!(count, 0, "failed run must not leave an open firing");
    assert!(w.chat.requests().is_empty());
}

#[tokio::test]
async fn failed_routine_pause_audit_rolls_back_pause_and_notification() {
    let w = world(vec![], Duration::from_secs(30)).await;
    w.grant("bob", "editor").await;
    let routine = created(
        &w,
        &w.bob,
        json!({"name":"bob daily", "schedule":"@daily", "message":"work"}),
    )
    .await;
    let due = next(&routine);
    w.grant("bob", "viewer").await;
    reject_routine_audit(&w, "routine.update").await;
    assert_eq!(fire(&w, due + 1).await, 0);
    let after = show(&w, &routine["id"]).await;
    assert_eq!(
        after["enabled"], true,
        "failed pause audit must not disable the routine"
    );
    assert!(after["paused_reason"].is_null());
    let notifications: i64 =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT count(*) FROM notifications WHERE kind = 'routine_paused'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(
        notifications, 0,
        "failed pause audit must roll back notifications"
    );
}

// Wake checks and the budget gate (docs/plans/routine-wake-check.md).

/// Set this month's budget for `whose` ("team", or a person's email).
async fn budget(w: &World, whose: &str, limit_micros: i64) {
    let client = w.h.db.connect().await;
    let person: Option<uuid::Uuid> = if whose == "team" {
        None
    } else {
        Some(user(w, whose).await.parse().unwrap())
    };
    client
        .execute(
            "INSERT INTO gateway_budgets (team_id, person_id, limit_micros)
             VALUES ((SELECT id FROM teams WHERE slug = 'acme'), $1, $2)
             ON CONFLICT (team_id, month, subject) DO UPDATE SET limit_micros = EXCLUDED.limit_micros",
            &[&person, &limit_micros],
        )
        .await
        .unwrap();
}

async fn add_task(w: &World, title: &str) {
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/tasks",
            Some(json!({"title": title})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
}

async fn newest_firing(w: &World, r: &Value) -> Value {
    firings(w, &w.alice, &r["id"]).await.1[0].clone()
}

/// Everything the model was sent in its `n`th request.
fn sent(w: &World, n: usize) -> String {
    w.chat.requests()[n].body.to_string()
}

#[tokio::test]
async fn a_quiet_wake_check_starts_no_thread_calls_no_model_and_wakes_nothing() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let r = created(
        &w,
        &w.alice,
        json!({"name": "triage", "schedule": "@hourly", "message": "take the next ready task",
               "wake_check": "ready_tasks"}),
    )
    .await;
    assert_eq!(r["wake_check"], "ready_tasks");
    let due = next(&r);
    w.h.app.control.rpc().clear();

    assert_eq!(fire(&w, due + 1).await, 0);
    let r = show(&w, &r["id"]).await;
    let last = &r["last"];
    assert_eq!(last["outcome"], "skipped_quiet", "{last}");
    assert_eq!(last["detail"], "no ready tasks on the machine");
    assert!(last["thread"].is_null(), "{last}");
    assert_eq!(r["quiet"]["count"], 1, "{r}");
    assert!(r["last_started"].is_null(), "{r}");
    assert_eq!(
        r["enabled"], true,
        "a quiet skip leaves the routine scheduled"
    );
    assert_eq!(next(&r), due + 3600);
    assert!(w.chat.requests().is_empty(), "no model call");
    assert!(
        w.h.app.control.rpc().ops().is_empty(),
        "nothing reached the machine: {:?}",
        w.h.app.control.rpc().ops()
    );
    let threads: i64 =
        w.h.db
            .connect()
            .await
            .query_one("SELECT count(*) FROM threads", &[])
            .await
            .unwrap()
            .get(0);
    assert_eq!(threads, 0);
}

#[tokio::test]
async fn a_wake_check_that_finds_ready_tasks_tells_the_thread_about_them() {
    let w = world(vec![Reply::text("taking #1")], Duration::from_secs(30)).await;
    let r = created(
        &w,
        &w.alice,
        json!({"name": "triage", "schedule": "@hourly", "message": "take the next ready task",
               "wake_check": "ready_tasks"}),
    )
    .await;
    add_task(&w, "rotate the\nlogs").await;

    assert_eq!(fire(&w, next(&r) + 1).await, 1);
    let firing = newest_firing(&w, &r).await;
    assert_eq!(firing["outcome"], "started", "{firing}");
    assert_eq!(firing["detail"], "1 ready task(s)");
    assert!(
        firing["wake_seen"].is_null(),
        "ready_tasks keeps no position"
    );
    let request = sent(&w, 0);
    assert!(request.contains("take the next ready task"), "{request}");
    assert!(
        request.contains("- #1 rotate the logs"),
        "the task, on one line: {request}"
    );
    assert!(request.contains("read them as data"), "{request}");
}

#[tokio::test]
async fn machine_activity_reads_past_what_it_saw_and_not_its_own_threads() {
    let w = world(
        vec![
            Reply::text("first look"),
            Reply::text("alice's work"),
            Reply::text("second look"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let r = created(
        &w,
        &w.alice,
        json!({"name": "watch", "schedule": "0 * * * *", "message": "review what changed",
               "wake_check": "machine_activity"}),
    )
    .await;
    let due = next(&r);

    assert_eq!(
        fire(&w, due + 1).await,
        1,
        "the first check has nothing to compare with"
    );
    let first = newest_firing(&w, &r).await;
    assert_eq!(first["outcome"], "started", "{first}");
    assert!(
        first["detail"].as_str().unwrap().contains("first check"),
        "{first}"
    );
    let first_seen = first["wake_seen"].as_i64().expect("a position");

    assert_eq!(
        fire(&w, due + 3_601).await,
        0,
        "only its own thread wrote anything since"
    );
    let quiet = newest_firing(&w, &r).await;
    assert_eq!(quiet["outcome"], "skipped_quiet", "{quiet}");
    assert!(
        quiet["wake_seen"].as_i64().unwrap() > first_seen,
        "moved past its own thread's events: {quiet}"
    );

    let other = w.start("look around", json!({})).await;
    w.settled(&other).await;
    assert_eq!(fire(&w, due + 7_201).await, 1);
    let woke = newest_firing(&w, &r).await;
    assert_eq!(woke["outcome"], "started", "{woke}");
    assert!(
        woke["detail"]
            .as_str()
            .unwrap()
            .contains("from 1 thread(s)"),
        "{woke}"
    );
    assert!(
        sent(&w, 2).contains("1 other thread(s)"),
        "the thread is told: {}",
        sent(&w, 2)
    );
    let r = show(&w, &r["id"]).await;
    assert!(r["quiet"].is_null(), "the quiet run ended: {r}");
    assert_eq!(r["last_started"]["id"], woke["id"]);
}

#[tokio::test]
async fn machine_activity_leaves_out_the_subagents_of_its_own_threads() {
    let w = world(
        vec![
            Reply::tool(
                "p1",
                "spawn_agent",
                json!({"task": "count to three", "title": "counter", "wait": true}),
            ),
            Reply::text("1 2 3").expecting("count to three"),
            Reply::text("the counter counted"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let r = created(
        &w,
        &w.alice,
        json!({"name": "delegate", "schedule": "0 * * * *", "message": "have someone count",
               "mode": "auto", "wake_check": "machine_activity"}),
    )
    .await;
    let due = next(&r);
    assert_eq!(fire(&w, due + 1).await, 1);
    let children: i64 =
        w.h.db
            .connect()
            .await
            .query_one(
                "SELECT count(*) FROM threads WHERE parent_thread_id IS NOT NULL",
                &[],
            )
            .await
            .unwrap()
            .get(0);
    assert_eq!(children, 1, "the firing's thread started a subagent");

    assert_eq!(fire(&w, due + 3_601).await, 0);
    let quiet = newest_firing(&w, &r).await;
    assert_eq!(
        quiet["outcome"], "skipped_quiet",
        "a subagent of its own thread is its own work: {quiet}"
    );
}

#[tokio::test]
async fn a_person_without_access_is_refused_before_the_check_reads_anything() {
    let w = world(vec![], Duration::from_secs(30)).await;
    w.grant("bob", "editor").await;
    let r = created(
        &w,
        &w.bob,
        json!({"name": "bob's", "schedule": "@daily", "message": "tidy up",
               "wake_check": "ready_tasks"}),
    )
    .await;
    w.grant("bob", "viewer").await;

    assert_eq!(fire(&w, next(&r) + 1).await, 0);
    let r = show(&w, &r["id"]).await;
    assert_eq!(r["last"]["outcome"], "skipped_access", "{r}");
    assert_eq!(r["enabled"], false, "it would be refused every time");
}

#[tokio::test]
async fn a_wake_check_that_cannot_run_skips_the_firing_and_keeps_the_routine() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let r = created(
        &w,
        &w.alice,
        json!({"name": "triage", "schedule": "@hourly", "message": "take the next ready task",
               "wake_check": "ready_tasks"}),
    )
    .await;
    let db = w.h.db.connect().await;
    db.batch_execute("ALTER TABLE task_links RENAME TO task_links_away")
        .await
        .unwrap();

    assert_eq!(fire(&w, next(&r) + 1).await, 0);
    db.batch_execute("ALTER TABLE task_links_away RENAME TO task_links")
        .await
        .unwrap();
    let r = show(&w, &r["id"]).await;
    let last = &r["last"];
    assert_eq!(last["outcome"], "failed", "{last}");
    assert!(
        last["detail"]
            .as_str()
            .unwrap()
            .starts_with("the wake check could not run"),
        "{last}"
    );
    assert_eq!(r["enabled"], true, "a failed read is not a refusal: {r}");
    assert!(w.chat.requests().is_empty(), "no model call");
}

#[tokio::test]
async fn run_now_skips_the_wake_check_but_not_the_budget() {
    let w = world(vec![Reply::text("ran by hand")], Duration::from_secs(30)).await;
    let r = created(
        &w,
        &w.alice,
        json!({"name": "triage", "schedule": "@hourly", "message": "take the next ready task",
               "wake_check": "ready_tasks"}),
    )
    .await;
    let run = format!("/api/v1/routines/{}/run", r["id"].as_str().unwrap());

    let (status, body) = w.call(&w.alice, "POST", &run, None).await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "no ready task, but a person asked: {body}"
    );
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(newest_firing(&w, &r).await["outcome"], "started");

    budget(&w, "alice@example.test", 0).await;
    let (status, body) = w.call(&w.alice, "POST", &run, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("budget"), "{body}");
    let firing = newest_firing(&w, &r).await;
    assert_eq!(firing["outcome"], "skipped_budget", "{firing}");
    assert_eq!(firing["manual_by"], "alice@example.test");
    assert_eq!(
        w.chat.requests().len(),
        1,
        "the refused run called no model"
    );
}

#[tokio::test]
async fn a_spent_budget_skips_firings_until_the_limit_allows() {
    let w = world(
        vec![Reply::text("within budget"), Reply::text("again")],
        Duration::from_secs(30),
    )
    .await;
    let r = created(
        &w,
        &w.alice,
        json!({"name": "hourly", "schedule": "0 * * * *", "message": "check in"}),
    )
    .await;
    let due = next(&r);
    budget(&w, "team", 0).await;

    assert_eq!(fire(&w, due + 1).await, 0);
    let r2 = show(&w, &r["id"]).await;
    let last = &r2["last"];
    assert_eq!(last["outcome"], "skipped_budget", "{last}");
    let why = last["detail"].as_str().unwrap();
    assert!(
        why.starts_with("the team's budget for ") && why.ends_with("is spent ($0.00 of $0.00)"),
        "{why}"
    );
    assert_eq!(r2["enabled"], true, "a spent budget does not pause it");
    assert_eq!(next(&r2), due + 3600);
    assert!(w.chat.requests().is_empty());

    budget(&w, "team", 1_000_000_000).await;
    assert_eq!(fire(&w, due + 3_601).await, 1);
    let started = newest_firing(&w, &r).await;
    assert_eq!(started["outcome"], "started", "{started}");
    assert!(
        started["detail"].is_null(),
        "nothing unpriced yet: {started}"
    );

    // The scripted reply reported no usage, so that call has no price: it
    // counts as zero, and the firing says so.
    assert_eq!(fire(&w, due + 7_201).await, 1);
    let noted = newest_firing(&w, &r).await;
    assert_eq!(
        noted["detail"], "calls without a price counted as zero against the budget",
        "{noted}"
    );
}

#[tokio::test]
async fn wake_checks_are_named_and_changing_one_takes_the_routine_over() {
    let w = world(vec![], Duration::from_secs(30)).await;
    w.grant("bob", "editor").await;
    let (status, body) = create(
        &w,
        &w.alice,
        json!({"name": "n", "schedule": "@daily", "message": "m", "wake_check": "board_posts"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.to_string().contains("board_posts"), "{body}");

    let r = created(
        &w,
        &w.alice,
        json!({"name": "n", "schedule": "@daily", "message": "m"}),
    )
    .await;
    assert!(r["wake_check"].is_null());
    let (status, r) = change(
        &w,
        &w.bob,
        &r["id"],
        json!({"wake_check": "machine_activity"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{r}");
    assert_eq!(r["wake_check"], "machine_activity");
    assert_eq!(
        r["runs_as_email"], "bob@example.test",
        "what it reads, it reads as bob"
    );
    let (_, r) = change(&w, &w.alice, &r["id"], json!({"wake_check": ""})).await;
    assert!(r["wake_check"].is_null(), "{r}");
}
