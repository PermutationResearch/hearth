//! Aggregate team benchmarks: latency and outcomes from the journal, no
//! per-person detail.

use crate::common;

use axum::http::StatusCode;
use common::agent::world;
use hearth_control::db::GenericClient;
use std::time::Duration;
use uuid::Uuid;

async fn seed(w: &common::agent::World) -> (uuid::Uuid, uuid::Uuid, uuid::Uuid, uuid::Uuid) {
    let db = w.h.db.connect().await;
    let team: Uuid = db
        .query_one("SELECT id FROM teams WHERE slug = 'acme'", &[])
        .await
        .unwrap()
        .get(0);
    let machine: Uuid = db
        .query_one("SELECT id FROM machines WHERE name = 'dev'", &[])
        .await
        .unwrap()
        .get(0);
    let user: Uuid = db
        .query_one("SELECT id FROM users WHERE oidc_subject = 'alice'", &[])
        .await
        .unwrap()
        .get(0);
    let thread = Uuid::new_v4();
    db.execute(
        "INSERT INTO threads (id, team_id, machine_id, started_by, title, model, profile_digest)
         VALUES ($1, $2, $3, $4, 'Benchmarks', 'scripted', 'test')",
        &[&thread, &team, &machine, &user],
    )
    .await
    .unwrap();
    (team, machine, user, thread)
}

#[tokio::test]
async fn tool_and_model_latency_are_reported_per_team() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let (_team, _machine, _user, thread) = seed(&w).await;
    let db = w.h.db.connect().await;

    for (index, ms) in [10.0f64, 20.0, 30.0, 40.0, 50.0].into_iter().enumerate() {
        db.execute(
            "INSERT INTO thread_tool_calls
               (thread_id, call_id, run_seq, reply_seq, position, tool, arguments, class,
                state, created_at, started_at, finished_at)
             VALUES ($1, $2, 1, 1, $3, 'bash', '{}', 'inside', 'done',
                     now() - interval '10 minutes',
                     now() - interval '10 minutes',
                     now() - interval '10 minutes'
                       + make_interval(secs => $4::double precision / 1000.0))",
            &[&thread, &format!("c{index}"), &(index as i32), &ms],
        )
        .await
        .unwrap();
    }
    for (index, secs) in [1.0f64, 2.0].into_iter().enumerate() {
        db.execute(
            "INSERT INTO model_calls
               (thread_id, team_id, machine_id, user_id, purpose, model, owner,
                started_at, finished_at, outcome, input_tokens, output_tokens, cost_micros)
             VALUES ($1, (SELECT team_id FROM threads WHERE id = $1),
                     (SELECT machine_id FROM threads WHERE id = $1),
                     (SELECT started_by FROM threads WHERE id = $1),
                     'turn', 'alpha', $2,
                     now() - interval '10 minutes',
                     now() - interval '10 minutes' + make_interval(secs => $3::double precision),
                     'ok', 10, 5, 100)",
            &[&thread, &format!("owner{index}"), &secs],
        )
        .await
        .unwrap();
    }

    let (status, body) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/benchmarks?days=7",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["window_days"], 7);

    let tool = &body["tools"][0];
    assert_eq!(tool["tool"], "bash", "{body}");
    assert_eq!(tool["calls"], 5);
    let p50 = tool["p50_ms"].as_f64().unwrap();
    let p95 = tool["p95_ms"].as_f64().unwrap();
    assert!((p50 - 30.0).abs() < 0.5, "p50 {p50}: {body}");
    assert!((p95 - 48.0).abs() < 0.5, "p95 {p95}: {body}");
    assert_eq!(body["tool_totals"]["calls"], 5);

    let model = &body["models"][0];
    assert_eq!(model["model"], "alpha");
    assert_eq!(model["calls"], 2);
    assert_eq!(model["cost_micros"], 200);
    let model_p50 = model["p50_ms"].as_f64().unwrap();
    let model_p95 = model["p95_ms"].as_f64().unwrap();
    assert!(
        (model_p50 - 1500.0).abs() < 0.5,
        "model p50 {model_p50}: {body}"
    );
    assert!(
        (model_p95 - 1950.0).abs() < 0.5,
        "model p95 {model_p95}: {body}"
    );
}

#[tokio::test]
async fn approvals_and_denials_are_counted_for_the_window() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let (_team, _machine, _user, thread) = seed(&w).await;
    let db = w.h.db.connect().await;

    db.execute(
        "INSERT INTO thread_tool_calls
           (thread_id, call_id, run_seq, reply_seq, position, tool, arguments, class,
            state, created_at, decided_at)
         VALUES ($1, 'denied', 1, 1, 0, 'bash', '{}', 'outside', 'denied',
                 now() - interval '10 minutes', now() - interval '9 minutes')",
        &[&thread],
    )
    .await
    .unwrap();
    db.execute(
        "INSERT INTO thread_tool_calls
           (thread_id, call_id, run_seq, reply_seq, position, tool, arguments, class,
            state, created_at, started_at, finished_at, decided_at)
         VALUES ($1, 'approved', 1, 1, 1, 'bash', '{}', 'outside', 'done',
                 now() - interval '10 minutes', now() - interval '9 minutes',
                 now() - interval '9 minutes' + interval '100 milliseconds',
                 now() - interval '10 minutes')",
        &[&thread],
    )
    .await
    .unwrap();

    let (status, body) = w
        .call(
            &w.alice,
            "GET",
            "/api/v1/teams/acme/benchmarks?days=7",
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["tool_totals"]["denied"], 1, "{body}");
    assert_eq!(body["tool_totals"]["approved"], 1, "{body}");
    assert_eq!(body["tool_totals"]["pending"], 0, "{body}");
}

#[tokio::test]
async fn a_non_member_cannot_read_team_benchmarks() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let dave = w.h.login("dave").await;
    let (status, body) = w
        .call(&dave, "GET", "/api/v1/teams/acme/benchmarks?days=7", None)
        .await;
    assert!(
        status == StatusCode::NOT_FOUND || status == StatusCode::FORBIDDEN,
        "unexpected {status}: {body}"
    );
}
