//! Reconciliation records a human decision without dispatching the old work.
use crate::common;

use axum::http::StatusCode;
use common::agent::world;
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn uncertain_teammate_ask_can_be_reconciled_without_replay() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let (status, mate) = w.call(&w.alice, "POST", "/api/v1/teams/acme/teammates", Some(json!({
        "handle": "reviewer", "name": "Reviewer", "machine": "dev", "brief": "Review changes"
    }))).await;
    assert_eq!(status, StatusCode::CREATED, "{mate}");
    let db = w.h.db.connect().await;
    let ask: i64 = db.query_one(
        "INSERT INTO teammate_asks(teammate_id, asked_by, message, state, started_at)
         VALUES ($1::text::uuid, (SELECT id FROM users WHERE oidc_subject = 'alice'), 'review original', 'starting', now() - interval '10 minutes') RETURNING id",
        &[&mate["id"].as_str().unwrap()],
    ).await.unwrap().get(0);
    assert_eq!(
        w.h.app
            .threads
            .dispatch_teammates(&w.h.app.control)
            .await
            .unwrap(),
        0
    );
    let recovered: String = db
        .query_one("SELECT state FROM teammate_asks WHERE id = $1", &[&ask])
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        recovered, "uncertain",
        "the interrupted start must be recovered before reconciliation"
    );
    let bad = json!({"job":{"type":"teammate_ask", "ask_id":ask}, "disposition":"not_started", "evidence":"  "});
    let (status, _) = w
        .call(&w.alice, "POST", "/api/v1/job-reconciliations", Some(bad))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let body = json!({
        "job": {"type": "teammate_ask", "ask_id": ask},
        "disposition": "not_started",
        "evidence": "Checked the thread history and confirmed no thread was created."
    });
    let (denied, _) = w
        .call(
            &w.bob,
            "POST",
            "/api/v1/job-reconciliations",
            Some(body.clone()),
        )
        .await;
    assert_eq!(
        denied,
        StatusCode::FORBIDDEN,
        "a viewer cannot reconcile another person's work"
    );
    let (status, record) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/job-reconciliations",
            Some(body.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{record}");
    assert_eq!(record["disposition"], "not_started");
    assert!(
        db.execute(
            "UPDATE job_reconciliations SET evidence = 'replacement' WHERE job_id = $1",
            &[&ask]
        )
        .await
        .is_err(),
        "evidence is append-only"
    );

    let path = format!("/api/v1/job-reconciliations?job_type=teammate_ask&job_id={ask}");
    let (status, found) = w.call(&w.alice, "GET", &path, None).await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(
        found["evidence"],
        "Checked the thread history and confirmed no thread was created."
    );
    let (status, _) = w.call(&w.bob, "GET", &path, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (duplicate, _) = w
        .call(&w.alice, "POST", "/api/v1/job-reconciliations", Some(body))
        .await;
    assert_eq!(
        duplicate,
        StatusCode::CONFLICT,
        "a decision cannot be silently replaced"
    );
    assert_eq!(
        w.h.app
            .threads
            .dispatch_teammates(&w.h.app.control)
            .await
            .unwrap(),
        0
    );
    let row = db.query_one("SELECT state, (SELECT count(*) FROM threads WHERE teammate_ask_id = a.id) FROM teammate_asks a WHERE id = $1", &[&ask]).await.unwrap();
    assert_eq!(
        row.get::<_, String>(0),
        "uncertain",
        "the historical state remains unchanged"
    );
    assert_eq!(
        row.get::<_, i64>(1),
        0,
        "reconciliation never creates a replacement thread"
    );
}

#[tokio::test]
async fn uncertain_firing_is_recorded_without_starting_a_thread() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let (status, routine) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/machines/dev/routines",
            Some(json!({"name":"nightly", "schedule":"0 3 * * *", "message":"check"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{routine}");
    let db = w.h.db.connect().await;
    let firing: i64 = db.query_one("INSERT INTO routine_firings(routine_id, due_at, outcome) VALUES ($1::text::uuid, now(), 'uncertain') RETURNING id", &[&routine["id"].as_str().unwrap()]).await.unwrap().get(0);
    let body = json!({"job":{"type":"routine_firing", "firing_id":firing}, "disposition":"partially_completed", "evidence":"The remote effect needs follow-up."});
    let (status, result) = w
        .call(&w.alice, "POST", "/api/v1/job-reconciliations", Some(body))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{result}");
    let row = db.query_one("SELECT outcome, (SELECT count(*) FROM threads WHERE routine_firing_id = f.id) FROM routine_firings f WHERE id=$1", &[&firing]).await.unwrap();
    assert_eq!(row.get::<_, String>(0), "uncertain");
    assert_eq!(row.get::<_, i64>(1), 0);
    let count: i64 = db
        .query_one(
            "SELECT count(*) FROM audit_events WHERE action = 'job.reconciled'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 1);
}
