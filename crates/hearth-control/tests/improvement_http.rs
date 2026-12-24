//! The improvement-loop HTTP routes: registration, the thread-to-repository
//! association, and the weekly report, through the real router with
//! authorization, cross-team, and per-machine-visibility checks.

use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::{World, world};
use serde_json::{Value, json};
use uuid::Uuid;

async fn team_id(w: &World, slug: &str) -> Uuid {
    let client = w.h.db.connect().await;
    client
        .query_one("SELECT id FROM teams WHERE slug = $1", &[&slug])
        .await
        .unwrap()
        .get(0)
}

async fn alice_id(w: &World) -> Uuid {
    let client = w.h.db.connect().await;
    client
        .query_one(
            "SELECT id FROM users WHERE email = 'alice@example.test'",
            &[],
        )
        .await
        .unwrap()
        .get(0)
}

/// The team's `dev` machine (which alice owns) and its host.
async fn dev_machine(w: &World, team: Uuid) -> (Uuid, Uuid) {
    let client = w.h.db.connect().await;
    let row = client
        .query_one(
            "SELECT id, host_id FROM machines WHERE team_id = $1 AND name = 'dev'",
            &[&team],
        )
        .await
        .unwrap();
    (row.get(0), row.get(1))
}

/// Insert a thread and one attributed `tool.result` event on `machine`.
async fn insert_attributed_event(
    w: &World,
    machine: Uuid,
    team: Uuid,
    started_by: Uuid,
    repo: Uuid,
    failure_class: &str,
) -> Uuid {
    let thread = Uuid::new_v4();
    let client = w.h.db.connect().await;
    client
        .execute(
            "INSERT INTO machine_event_counters (machine_id, seq) VALUES ($1, 1)
             ON CONFLICT (machine_id) DO NOTHING",
            &[&machine],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO threads (id, team_id, machine_id, started_by, title, model, profile_digest, repo_id)
             VALUES ($1, $2, $3, $4, 't', 'model-a', 'p', $5)",
            &[&thread, &team, &machine, &started_by, &repo],
        )
        .await
        .unwrap();
    let mseq: i64 = client
        .query_one(
            "SELECT seq FROM machine_event_counters WHERE machine_id = $1",
            &[&machine],
        )
        .await
        .unwrap()
        .get(0);
    client
        .execute(
            "INSERT INTO thread_events (thread_id, seq, at, actor_kind, actor_user, kind, payload, machine_id, machine_seq)
             VALUES ($1, 1, '2026-10-01T00:00:00Z'::text::timestamptz, 'system', NULL, 'tool.result', $2, $3, $4)",
            &[
                &thread,
                &json!({
                    "tool": "edit", "is_error": true, "failure_class": failure_class,
                    "repo_id": repo, "detector_version": 1, "model_binding": "binding-a",
                }),
                &machine,
                &mseq,
            ],
        )
        .await
        .unwrap();
    thread
}

async fn carol_id(w: &World) -> Uuid {
    let client = w.h.db.connect().await;
    client
        .query_one(
            "SELECT id FROM users WHERE email = 'carol@example.test'",
            &[],
        )
        .await
        .unwrap()
        .get(0)
}

/// Grant the team admin carol view access to `machine`, as association needs.
async fn grant_carol(w: &World, machine: Uuid) {
    let carol = carol_id(w).await;
    let client = w.h.db.connect().await;
    client
        .execute(
            "INSERT INTO machine_grants (machine_id, user_id, role) VALUES ($1, $2, 'viewer')
             ON CONFLICT (machine_id, user_id) DO NOTHING",
            &[&machine, &carol],
        )
        .await
        .unwrap();
}

/// Publish a Fleet run for `thread` and let the team admin bind it to `repo`.
async fn publish_and_associate(
    w: &World,
    team: Uuid,
    machine: Uuid,
    user: Uuid,
    thread: Uuid,
    repo: Uuid,
) {
    grant_carol(w, machine).await;
    common::published_fleet(
        &w.h.db,
        team,
        machine,
        user,
        thread,
        "/repo",
        "refs/heads/main",
    )
    .await;
    let (status, body) = w
        .call(
            &w.carol,
            "POST",
            &format!("/api/v1/teams/acme/threads/{thread}/repo"),
            Some(json!({"repo": repo})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

fn repo_body() -> Value {
    json!({"repo_key": "main-repo", "default_ref": "refs/heads/main"})
}

#[tokio::test]
async fn registration_is_admin_only_and_rejects_duplicates() {
    let w = world(vec![], Duration::from_secs(30)).await;

    // A member is refused (ManageImprovement is team-admin).
    let (status, body) = w
        .call(
            &w.alice,
            "POST",
            "/api/v1/teams/acme/repos",
            Some(repo_body()),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // A team admin registers it.
    let (status, body) = w
        .call(
            &w.carol,
            "POST",
            "/api/v1/teams/acme/repos",
            Some(repo_body()),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // The same key again is a conflict, not a second repository.
    let (status, body) = w
        .call(
            &w.carol,
            "POST",
            "/api/v1/teams/acme/repos",
            Some(repo_body()),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let client = w.h.db.connect().await;
    let n: i64 = client
        .query_one(
            "SELECT count(*) FROM improvement_repositories WHERE repo_key = 'main-repo'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(n, 1, "duplicate registration must not persist");

    // A user outside the team is refused.
    let stranger = w.h.login("stranger").await;
    let (status, _) = w
        .call(
            &stranger,
            "POST",
            "/api/v1/teams/acme/repos",
            Some(repo_body()),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn association_is_team_checked_and_admin_only() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let (_, reg) = w
        .call(
            &w.carol,
            "POST",
            "/api/v1/teams/acme/repos",
            Some(repo_body()),
        )
        .await;
    let repo: Uuid = reg["id"].as_str().unwrap().parse().unwrap();

    let team = team_id(&w, "acme").await;
    let alice = alice_id(&w).await;
    let (dev, _) = dev_machine(&w, team).await;
    let thread = insert_attributed_event(&w, dev, team, alice, repo, "InvalidArguments").await;
    let uri = format!("/api/v1/teams/acme/threads/{thread}/repo");

    // A member cannot associate; an admin can.
    let (status, body) = w
        .call(&w.alice, "POST", &uri, Some(json!({"repo": repo})))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    // A team admin still needs permission to view this machine's thread.
    let (status, body) = w
        .call(&w.carol, "POST", &uri, Some(json!({"repo": repo})))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let client = w.h.db.connect().await;
    let carol = carol_id(&w).await;
    client
        .execute(
            "INSERT INTO machine_grants (machine_id, user_id, role) VALUES ($1, $2, 'viewer')",
            &[&dev, &carol],
        )
        .await
        .unwrap();
    // An admin cannot attach an ordinary thread: only a published Fleet
    // worker is evidence.
    let (status, body) = w
        .call(&w.carol, "POST", &uri, Some(json!({"repo": repo})))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    common::published_fleet(
        &w.h.db,
        team,
        dev,
        alice,
        thread,
        "/repo",
        "refs/heads/main",
    )
    .await;
    let (status, body) = w
        .call(&w.carol, "POST", &uri, Some(json!({"repo": repo})))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let got: Option<Uuid> = client
        .query_one("SELECT repo_id FROM threads WHERE id = $1", &[&thread])
        .await
        .unwrap()
        .get(0);
    assert_eq!(got, Some(repo));

    // A repository that is not this team's is refused.
    let (status, _) = w
        .call(
            &w.carol,
            "POST",
            &uri,
            Some(json!({"repo": Uuid::new_v4()})),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn report_is_readable_by_members_and_scoped_to_their_repository() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let (_, reg) = w
        .call(
            &w.carol,
            "POST",
            "/api/v1/teams/acme/repos",
            Some(repo_body()),
        )
        .await;
    let repo: Uuid = reg["id"].as_str().unwrap().parse().unwrap();

    let team = team_id(&w, "acme").await;
    let alice = alice_id(&w).await;
    let (dev, _) = dev_machine(&w, team).await;
    let thread = insert_attributed_event(&w, dev, team, alice, repo, "InvalidArguments").await;
    publish_and_associate(&w, team, dev, alice, thread, repo).await;

    // A member reads the report for the team's repository.
    let (status, body) = w
        .call(
            &w.alice,
            "GET",
            &format!("/api/v1/teams/acme/repos/{repo}/report?week=2026-10-05T00:00:00Z"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let baseline = body["baseline"].as_array().unwrap();
    assert_eq!(baseline.len(), 1, "{body}");
    assert_eq!(baseline[0]["tool"], "edit");
    assert_eq!(baseline[0]["model_binding"], "binding-a");
    assert_eq!(baseline[0]["errors"], 1);

    // A repository that is not this team's is refused.
    let (status, _) = w
        .call(
            &w.alice,
            "GET",
            &format!(
                "/api/v1/teams/acme/repos/{}/report?week=2026-10-05T00:00:00Z",
                Uuid::new_v4()
            ),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn report_is_scoped_to_the_machines_the_caller_can_view() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let (_, reg) = w
        .call(
            &w.carol,
            "POST",
            "/api/v1/teams/acme/repos",
            Some(repo_body()),
        )
        .await;
    let repo: Uuid = reg["id"].as_str().unwrap().parse().unwrap();

    let team = team_id(&w, "acme").await;
    let alice = alice_id(&w).await;
    let (dev, _) = dev_machine(&w, team).await;
    let thread = insert_attributed_event(&w, dev, team, alice, repo, "InvalidArguments").await;
    publish_and_associate(&w, team, dev, alice, thread, repo).await;

    let (status, body) = w
        .call(
            &w.alice,
            "GET",
            &format!("/api/v1/teams/acme/repos/{repo}/report?week=2026-10-05T00:00:00Z"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let baseline = body["baseline"].as_array().unwrap();
    // Alice can view dev, so the report contains its verified Fleet event.
    assert_eq!(baseline.len(), 1, "{body}");
    assert_eq!(baseline[0]["errors"], 1, "{body}");
    assert_eq!(baseline[0]["eligible"], 1, "{body}");
    assert_eq!(baseline[0]["unclassified_errors"], 0, "{body}");
    // Carol is a team admin but loses her view grant: thread data stays hidden.
    let client = w.h.db.connect().await;
    client
        .execute(
            "DELETE FROM machine_grants WHERE machine_id = $1 AND user_id = $2",
            &[&dev, &carol_id(&w).await],
        )
        .await
        .unwrap();
    let (status, body) = w
        .call(
            &w.carol,
            "GET",
            &format!("/api/v1/teams/acme/repos/{repo}/report?week=2026-10-05T00:00:00Z"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["baseline"].as_array().unwrap().is_empty(), "{body}");
}
