//! A07: a machine grant and the removal of that person from the team must
//! not interleave into a grant for someone who is no longer a member (it would
//! quietly restore their access if they were ever added back). Real HTTP
//! routes and PostgreSQL; the removal is held open at its commit point.
use crate::common;

use std::time::{Duration, Instant};

use common::agent::world;
use serde_json::json;

#[tokio::test]
async fn a_grant_racing_a_member_removal_never_outlives_the_membership() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let mut holder = w.h.db.pool.get().await.unwrap();
    let removal = holder.transaction().await.unwrap();
    // The removal as `Control::set_member` does it: lock the team's
    // memberships, drop the person's grants on its machines, then the member.
    removal
        .query(
            "SELECT user_id FROM team_members
              WHERE team_id = (SELECT id FROM teams WHERE slug = 'acme') FOR UPDATE",
            &[],
        )
        .await
        .unwrap();
    removal
        .execute(
            "DELETE FROM machine_grants
              WHERE user_id = (SELECT id FROM users WHERE email = 'bob@example.test')",
            &[],
        )
        .await
        .unwrap();
    removal
        .execute(
            "DELETE FROM team_members
              WHERE user_id = (SELECT id FROM users WHERE email = 'bob@example.test')",
            &[],
        )
        .await
        .unwrap();

    let router = w.h.router.clone();
    let alice = w.alice.clone();
    let granting = tokio::spawn(async move {
        let request = axum::http::Request::builder()
            .method("PUT")
            .uri("/api/v1/teams/acme/machines/dev/grants/bob@example.test")
            .header("authorization", format!("Bearer {alice}"))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                json!({"role": "editor"}).to_string(),
            ))
            .unwrap();
        tower::ServiceExt::oneshot(router, request)
            .await
            .unwrap()
            .status()
    });

    // Let the grant reach whatever it waits on (or finish), then commit.
    // The owner sees every session's wait state; a runtime role sees only its own.
    let watcher = w.h.db.connect().await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !granting.is_finished() {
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
    removal.commit().await.unwrap();
    let status = granting.await.unwrap();

    let orphans: i64 = watcher
        .query_one(
            "SELECT count(*) FROM machine_grants g
               JOIN users u ON u.id = g.user_id
              WHERE u.email = 'bob@example.test'
                AND NOT EXISTS (SELECT 1 FROM team_members m JOIN machines mm ON mm.team_id = m.team_id
                                 WHERE mm.id = g.machine_id AND m.user_id = g.user_id)",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        orphans, 0,
        "a grant outlived its membership (grant status {status})"
    );
    assert!(
        status.is_client_error(),
        "granting a removed person must be refused, not reported done: {status}"
    );
}

/// A06: an edit of one teammate field must not write back stale values of
/// the others. A concurrent writer holds the row while it renames the
/// teammate; the brief edit that queued behind it must keep the new name.
#[tokio::test]
async fn a_teammate_edit_never_restores_a_field_changed_meanwhile() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/teammates",
            Some(
                json!({"handle": "reviewer", "name": "Reviewer", "machine": "dev",
                        "brief": "You review changes before they ship."}),
            ),
        )
        .await;
    assert!(status.is_success(), "{body}");

    let mut holder = w.h.db.pool.get().await.unwrap();
    let rename = holder.transaction().await.unwrap();
    rename
        .execute(
            "UPDATE teammates SET name = 'Renamed' WHERE handle = 'reviewer'",
            &[],
        )
        .await
        .unwrap();

    let router = w.h.router.clone();
    let alice = w.alice.clone();
    let editing = tokio::spawn(async move {
        let request = axum::http::Request::builder()
            .method("PATCH")
            .uri("/api/v1/teams/acme/teammates/reviewer")
            .header("authorization", format!("Bearer {alice}"))
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                json!({"brief": "You review payments changes."}).to_string(),
            ))
            .unwrap();
        tower::ServiceExt::oneshot(router, request)
            .await
            .unwrap()
            .status()
    });
    // The owner sees every session's wait state; a runtime role sees only its own.
    let watcher = w.h.db.connect().await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !editing.is_finished() {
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
    rename.commit().await.unwrap();
    let status = editing.await.unwrap();
    assert!(status.is_success(), "the edit itself is allowed: {status}");

    let row = watcher
        .query_one(
            "SELECT name, brief FROM teammates WHERE handle = 'reviewer'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        (row.get::<_, String>(0), row.get::<_, String>(1)),
        (
            "Renamed".to_owned(),
            "You review payments changes.".to_owned()
        ),
        "the brief edit wrote back a stale name"
    );
}
