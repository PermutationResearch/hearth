//! Improvement-loop attribution and report: registration, verified Fleet
//! thread-to-repository association, and the weekly report, against real
//! PostgreSQL through the control plane's authorization.

mod common;

use common::World;
use serde_json::json;
use uuid::Uuid;

/// A real team machine with an owner grant for alice, so her report can see
/// its events.
async fn granted_machine(w: &World) -> Uuid {
    let client = w.db.connect().await;
    let host: Uuid = client
        .query_one("SELECT id FROM hosts ORDER BY id LIMIT 1", &[])
        .await
        .unwrap()
        .get(0);
    let id = Uuid::new_v4();
    client
        .execute(
            "INSERT INTO machines (id, team_id, name, host_id, host_machine_name, image, vcpus, mem_mib, state)
             VALUES ($1, $2, $3, $4, $5, 'ubuntu', 2, 1024, 'stopped')",
            &[
                &id,
                &w.team.id,
                &format!("dev{}", &id.simple().to_string()[..4]),
                &host,
                &format!("m-{}", &id.simple().to_string()[..12]),
            ],
        )
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO machine_grants (machine_id, user_id, role) VALUES ($1, $2, 'owner')",
            &[&id, &w.alice.user_id().unwrap()],
        )
        .await
        .unwrap();
    id
}

/// Insert a thread and one `tool.result` journal event with the given
/// attribution, stepping the machine counter so the dense/machine-seq
/// triggers accept it. `at` is a timestamptz literal.
async fn journal_tool_result(
    w: &World,
    machine: Uuid,
    repo: Uuid,
    failure_class: &str,
    model_binding: &str,
    at: &str,
) -> Uuid {
    let thread = Uuid::new_v4();
    let client = w.db.connect().await;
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
            &[&thread, &w.team.id, &machine, &w.dave.user_id().unwrap(), &repo],
        )
        .await
        .unwrap();
    // turn.started (seq 1), then tool.result (seq 2).
    let mseq: i64 = client
        .query_one(
            "SELECT seq FROM machine_event_counters WHERE machine_id = $1 FOR UPDATE",
            &[&machine],
        )
        .await
        .unwrap()
        .get(0);
    let mut machine_seq = mseq;
    for (seq, kind, payload) in [
        (1_i64, "turn.started", json!({})),
        (
            2_i64,
            "tool.result",
            json!({
                "tool": "edit", "is_error": true, "failure_class": failure_class,
                "repo_id": repo, "detector_version": 1, "model_binding": model_binding,
            }),
        ),
    ] {
        client
            .execute(
                "INSERT INTO thread_events (thread_id, seq, at, actor_kind, actor_user, kind, payload, machine_id, machine_seq)
                 VALUES ($1, $2, $3::text::timestamptz, 'system', NULL, $4, $5, $6, $7)",
                &[&thread, &seq, &at, &kind, &payload, &machine, &machine_seq],
            )
            .await
            .unwrap();
        machine_seq += 1;
        client
            .execute(
                "UPDATE machine_event_counters SET seq = seq + 1 WHERE machine_id = $1",
                &[&machine],
            )
            .await
            .unwrap();
    }
    thread
}

#[tokio::test]
async fn registration_is_admin_only_and_persists() {
    let w = World::new().await;
    // A member is refused.
    let denied = w
        .control
        .register_repo(&w.alice, "acme", "main-repo", "refs/heads/main")
        .await;
    assert!(denied.is_err(), "a member must not register a repository");

    // An admin registers it, and the row lands with the team's id.
    let made = w
        .control
        .register_repo(&w.dave, "acme", "main-repo", "refs/heads/main")
        .await
        .unwrap();
    let id: Uuid = made["id"].as_str().unwrap().parse().unwrap();
    let client = w.db.connect().await;
    let row = client
        .query_one(
            "SELECT team_id, repo_key, default_ref FROM improvement_repositories WHERE id = $1",
            &[&id],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, Uuid>(0), w.team.id);
    assert_eq!(row.get::<_, String>(1), "main-repo");
    assert_eq!(row.get::<_, String>(2), "refs/heads/main");
}

#[tokio::test]
async fn association_verifies_team_and_sets_the_thread() {
    let w = World::new().await;
    let made = w
        .control
        .register_repo(&w.dave, "acme", "main-repo", "refs/heads/main")
        .await
        .unwrap();
    let repo: Uuid = made["id"].as_str().unwrap().parse().unwrap();

    let machine = granted_machine(&w).await;
    let thread = journal_tool_result(
        &w,
        machine,
        repo,
        "InvalidArguments",
        "binding-a",
        "2026-10-01T00:00:00Z",
    )
    .await;

    // A team admin cannot turn a declaration into evidence for an ordinary
    // thread, even if a database row already contains its label.
    assert!(
        w.control
            .associate_thread_repo(&w.dave, "acme", thread, repo)
            .await
            .is_err()
    );
    let client = w.db.connect().await;
    let visible: Option<Uuid> = client.query_one(
        "SELECT repo_id FROM improvement_signal_observations WHERE thread_id = $1 AND signal_kind = 'tool.result'",
        &[&thread],
    ).await.unwrap().get(0);
    assert_eq!(visible, None, "unverified labels never attribute signals");
    drop(client);
    common::published_fleet(
        &w.db,
        w.team.id,
        machine,
        w.dave.user_id().unwrap(),
        thread,
        "/repo",
        "refs/heads/main",
    )
    .await;

    // A member cannot associate; an admin can when Fleet evidence exists.
    assert!(
        w.control
            .associate_thread_repo(&w.alice, "acme", thread, repo)
            .await
            .is_err()
    );
    w.control
        .associate_thread_repo(&w.dave, "acme", thread, repo)
        .await
        .unwrap();
    let client = w.db.connect().await;
    let got: Option<Uuid> = client
        .query_one("SELECT repo_id FROM threads WHERE id = $1", &[&thread])
        .await
        .unwrap()
        .get(0);
    assert_eq!(got, Some(repo));

    // A repository that is not this team's is refused.
    assert!(
        w.control
            .associate_thread_repo(&w.dave, "acme", thread, Uuid::new_v4())
            .await
            .is_err(),
        "an unknown repository must not associate"
    );
}

#[tokio::test]
async fn fleet_association_rejects_mismatched_identity_and_reassignment() {
    let w = World::new().await;
    let first: Uuid = w
        .control
        .register_repo(&w.dave, "acme", "first", "refs/heads/main")
        .await
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let second: Uuid = w
        .control
        .register_repo(&w.dave, "acme", "second", "refs/heads/main")
        .await
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let machine = granted_machine(&w).await;
    let user = w.dave.user_id().unwrap();
    let pending = journal_tool_result(
        &w,
        machine,
        first,
        "Timeout",
        "binding",
        "2026-10-01T00:00:00Z",
    )
    .await;
    common::unpublished_fleet(
        &w.db,
        w.team.id,
        machine,
        user,
        pending,
        "/repo",
        "refs/heads/main",
    )
    .await;
    assert!(
        w.control
            .associate_thread_repo(&w.dave, "acme", pending, first)
            .await
            .is_err(),
        "a verified but unpublished candidate is not attribution evidence"
    );
    let malformed = journal_tool_result(
        &w,
        machine,
        first,
        "Timeout",
        "binding",
        "2026-10-01T00:00:00Z",
    )
    .await;
    common::malformed_fleet(
        &w.db,
        w.team.id,
        machine,
        user,
        malformed,
        "/repo",
        "refs/heads/main",
    )
    .await;
    assert!(
        w.control
            .associate_thread_repo(&w.dave, "acme", malformed, first)
            .await
            .is_err(),
        "published rows with mismatched receipt digests are not evidence"
    );
    let c = w.db.connect().await;
    let value: Option<Uuid> = c.query_one("SELECT repo_id FROM improvement_signal_observations WHERE thread_id=$1 AND signal_kind='tool.result'", &[&malformed]).await.unwrap().get(0);
    assert_eq!(
        value, None,
        "malformed published evidence must not attribute existing events"
    );
    drop(c);
    let worker = journal_tool_result(
        &w,
        machine,
        first,
        "Timeout",
        "binding",
        "2026-10-01T00:00:00Z",
    )
    .await;
    common::published_fleet(
        &w.db,
        w.team.id,
        machine,
        user,
        worker,
        "/repo",
        "refs/heads/main",
    )
    .await;
    w.control
        .associate_thread_repo(&w.dave, "acme", worker, first)
        .await
        .unwrap();
    assert!(
        w.control
            .associate_thread_repo(&w.dave, "acme", worker, second)
            .await
            .is_err(),
        "a verified thread cannot be rebound"
    );
    let c = w.db.connect().await;
    assert_eq!(
        c.query_one(
            "SELECT fleet_run_id FROM improvement_repositories WHERE id=$1",
            &[&second]
        )
        .await
        .unwrap()
        .get::<_, Option<Uuid>>(0),
        None,
        "failed rebind must roll back the anchor"
    );
    drop(c);

    let other_machine = granted_machine(&w).await;
    for (machine_id, path, target) in [
        (machine, "/different-repo", "refs/heads/main"),
        (other_machine, "/repo", "refs/heads/main"),
        (machine, "/repo", "refs/heads/other"),
    ] {
        let other = journal_tool_result(
            &w,
            machine_id,
            first,
            "Timeout",
            "binding",
            "2026-10-01T00:00:00Z",
        )
        .await;
        common::published_fleet(&w.db, w.team.id, machine_id, user, other, path, target).await;
        assert!(
            w.control
                .associate_thread_repo(&w.dave, "acme", other, first)
                .await
                .is_err(),
            "different machine, configured path or target must not bind"
        );
    }
}

#[tokio::test]
async fn weekly_report_returns_attributed_signals() {
    let w = World::new().await;
    let made = w
        .control
        .register_repo(&w.dave, "acme", "main-repo", "refs/heads/main")
        .await
        .unwrap();
    let repo: Uuid = made["id"].as_str().unwrap().parse().unwrap();

    let machine = granted_machine(&w).await;
    let verified_thread = journal_tool_result(
        &w,
        machine,
        repo,
        "InvalidArguments",
        "binding-a",
        "2026-10-01T00:00:00Z",
    )
    .await;
    common::published_fleet(
        &w.db,
        w.team.id,
        machine,
        w.dave.user_id().unwrap(),
        verified_thread,
        "/repo",
        "refs/heads/main",
    )
    .await;
    w.control
        .associate_thread_repo(&w.dave, "acme", verified_thread, repo)
        .await
        .unwrap();
    let machine2 = granted_machine(&w).await;
    journal_tool_result(
        &w,
        machine2,
        repo,
        "UserAborted",
        "binding-a",
        "2026-10-05T00:00:00Z",
    )
    .await;

    // A member reads the report for the team's repository.
    let report = w
        .control
        .weekly_report(&w.alice, "acme", repo, "2026-10-05T00:00:00Z")
        .await
        .unwrap();
    let baseline = report["baseline"].as_array().unwrap();
    // The InvalidArguments call (baseline window) is counted; the abort is not
    // an error, and the abort-in-current-week call is out of the baseline.
    assert_eq!(baseline.len(), 1, "{report}");
    let row = &baseline[0];
    assert_eq!(row["tool"], "edit");
    assert_eq!(row["model_binding"], "binding-a");
    assert_eq!(row["errors"], 1);
    assert_eq!(row["eligible"], 1);

    // A repository that is not this team's is refused.
    let unknown = Uuid::new_v4();
    assert!(
        w.control
            .weekly_report(&w.alice, "acme", unknown, "2026-10-05T00:00:00Z")
            .await
            .is_err()
    );
}
