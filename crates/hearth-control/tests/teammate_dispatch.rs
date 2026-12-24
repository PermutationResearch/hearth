//! A02: a teammate works one thing at a time. An inbox ask, a scheduled
//! routine firing and a routine run by hand must share one reservation, so
//! two of them never both find the teammate free. Real routes, PostgreSQL and
//! the thread runner; model replies are scripted.
use crate::common;

use std::time::{Duration, Instant};

use axum::http::StatusCode;
use common::agent::{World, world};
use hearth_testmodel::Reply;
use jiff::Timestamp;
use serde_json::{Value, json};

const REVIEWER: &str = "/api/v1/teams/acme/teammates/reviewer";

async fn teammate_with_routine(w: &World) -> Value {
    let (status, m) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/teammates",
            Some(json!({"handle": "reviewer", "machine": "dev",
                        "brief": "You review changes before they ship."})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{m}");
    let (status, r) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/routines",
            Some(
                json!({"name": "nightly", "schedule": "@daily", "message": "review",
                        "teammate": "reviewer"}),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{r}");
    r
}

/// Threads started for the teammate so far.
async fn teammate_threads(w: &World) -> i64 {
    w.h.db
        .connect()
        .await
        .query_one(
            "SELECT count(*) FROM threads WHERE teammate_id IS NOT NULL",
            &[],
        )
        .await
        .unwrap()
        .get(0)
}

#[tokio::test]
async fn a_routine_run_by_hand_waits_while_its_teammate_works() {
    let w = world(
        vec![Reply::tool("d1", "deploy", json!({"env": "prod"}))],
        Duration::from_secs(30),
    )
    .await;
    let r = teammate_with_routine(&w).await;
    let (status, a) = w
        .call(
            &w.alice,
            "POST",
            &format!("{REVIEWER}/asks"),
            Some(json!({"message": "deploy it"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{a}");
    let thread = a["thread"]["id"]
        .as_str()
        .expect("the ask started")
        .to_owned();
    assert_eq!(w.settled(&thread).await["state"], "waiting_approval");

    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            &format!("/api/v1/routines/{}/run", r["id"].as_str().unwrap()),
            None,
        )
        .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "a busy teammate cannot also start its routine: {body}"
    );
    assert_eq!(teammate_threads(&w).await, 1, "still one piece of work");
}

#[tokio::test]
async fn a_scheduled_firing_waits_for_an_ask_being_claimed() {
    let w = world(vec![Reply::text("reviewed")], Duration::from_secs(30)).await;
    let r = teammate_with_routine(&w).await;
    let due = r["next_due_at_unix"].as_i64().unwrap();

    // The inbox dispatcher, as `claim_next` does it: the teammate locked and
    // its ask moved to `starting`, not yet committed.
    let mut holder = w.h.db.pool.get().await.unwrap();
    let claim = holder.transaction().await.unwrap();
    claim
        .execute(
            "SELECT 1 FROM teammates WHERE handle = 'reviewer' FOR UPDATE",
            &[],
        )
        .await
        .unwrap();
    claim
        .execute(
            "INSERT INTO teammate_asks (teammate_id, asked_by, message, state, started_at)
             SELECT t.id, u.id, 'an ask', 'starting', clock_timestamp()
               FROM teammates t, users u
              WHERE t.handle = 'reviewer' AND u.email = 'alice@example.test'",
            &[],
        )
        .await
        .unwrap();

    let app = w.h.app.clone();
    let firing = tokio::spawn(async move {
        app.threads
            .fire_due_routines(&app.control, Timestamp::from_second(due + 1).unwrap())
            .await
            .unwrap()
    });
    // The owner sees every session's wait state; a runtime role sees only its own.
    let watcher = w.h.db.connect().await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !firing.is_finished() {
        let waiting: i64 = watcher
            .query_one(
                "SELECT count(*) FROM pg_stat_activity
                  WHERE datname = current_database() AND wait_event_type = 'Lock'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        if waiting > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    claim.commit().await.unwrap();
    let started = firing.await.unwrap();
    w.h.app.threads.idle_for_tests().await;
    assert_eq!(
        started, 0,
        "the firing started while an ask was being claimed"
    );
    let outcome: Option<String> = watcher
        .query_one(
            "SELECT outcome FROM routine_firings ORDER BY id DESC LIMIT 1",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(outcome.as_deref(), Some("skipped_busy"));
}
