//! Improvement-loop attribution and report: registration, the verified Fleet
//! thread-to-repository association, and the weekly report, against real
//! PostgreSQL through the control plane's authorization.

mod common;

use common::World;
use serde_json::json;
use uuid::Uuid;

async fn owned_machine(w: &World, who: &hearth_control::principal::Principal) -> Uuid {
    w.control
        .create_machine(
            who,
            "acme",
            &hearth_control::service::NewMachine {
                name: format!("test-{}", Uuid::new_v4().simple()),
                image: "ubuntu".into(),
                vcpus: 1,
                mem_mib: 256,
                disk_gib: None,
                region: None,
            },
        )
        .await
        .unwrap()
        .id
}

/// Seed the published Fleet rows for `thread` and bind it to `repo` as the
/// team admin would. The admin needs view access to the thread's machine.
async fn bind_fleet(w: &World, machine: Uuid, thread: Uuid, repo: Uuid) {
    let client = w.db.connect().await;
    client
        .execute(
            "INSERT INTO machine_grants (machine_id, user_id, role) VALUES ($1, $2, 'viewer')
             ON CONFLICT (machine_id, user_id) DO NOTHING",
            &[&machine, &w.dave.user_id().unwrap()],
        )
        .await
        .unwrap();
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
    w.control
        .associate_thread_repo(&w.dave, "acme", thread, repo)
        .await
        .unwrap();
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
            2,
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
        if seq == 1 {
            machine_seq += 1;
            client
                .execute(
                    "UPDATE machine_event_counters SET seq = seq + 1 WHERE machine_id = $1",
                    &[&machine],
                )
                .await
                .unwrap();
        }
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
    let duplicate = w
        .control
        .register_repo(&w.dave, "acme", "main-repo", "refs/heads/main")
        .await;
    assert!(
        duplicate.is_err(),
        "duplicate repository identity must be rejected"
    );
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

    let machine = owned_machine(&w, &w.dave).await;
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
            .is_err(),
        "an ordinary thread has no published Fleet evidence"
    );
    let client = w.db.connect().await;
    let visible: Option<Uuid> = client
        .query_one(
            "SELECT repo_id FROM improvement_signal_observations WHERE thread_id = $1 AND signal_kind = 'tool.result'",
            &[&thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(visible, None, "unverified labels never attribute signals");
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
    let got: Option<Uuid> = client
        .query_one("SELECT repo_id FROM threads WHERE id = $1", &[&thread])
        .await
        .unwrap()
        .get(0);
    assert_eq!(got, Some(repo));
    let event = client
        .query_one(
            "SELECT payload->>'repo_id' FROM thread_events WHERE thread_id = $1 AND kind = 'improvement.repository_associated'",
            &[&thread],
        )
        .await
        .expect("association must be journaled with the update");
    assert_eq!(event.get::<_, String>(0), repo.to_string());
    let visible: Option<Uuid> = client
        .query_one(
            "SELECT repo_id FROM improvement_signal_observations WHERE thread_id = $1 AND signal_kind = 'tool.result'",
            &[&thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(visible, Some(repo), "a verified association attributes");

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
    let mut ids = Vec::new();
    for key in ["first", "second"] {
        let made = w
            .control
            .register_repo(&w.dave, "acme", key, "refs/heads/main")
            .await
            .unwrap();
        ids.push(made["id"].as_str().unwrap().parse::<Uuid>().unwrap());
    }
    let (first, second) = (ids[0], ids[1]);
    let machine = owned_machine(&w, &w.dave).await;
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
    let value: Option<Uuid> = c
        .query_one(
            "SELECT repo_id FROM improvement_signal_observations WHERE thread_id=$1 AND signal_kind='tool.result'",
            &[&malformed],
        )
        .await
        .unwrap()
        .get(0);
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

    let other_machine = owned_machine(&w, &w.dave).await;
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

    let machine = owned_machine(&w, &w.alice).await;
    let verified = journal_tool_result(
        &w,
        machine,
        repo,
        "InvalidArguments",
        "binding-a",
        "2026-10-01T00:00:00Z",
    )
    .await;
    bind_fleet(&w, machine, verified, repo).await;
    let machine2 = owned_machine(&w, &w.alice).await;
    let aborted = journal_tool_result(
        &w,
        machine2,
        repo,
        "UserAborted",
        "binding-a",
        "2026-10-05T00:00:00Z",
    )
    .await;
    bind_fleet(&w, machine2, aborted, repo).await;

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

#[tokio::test]
async fn weekly_report_omits_redacted_journal_evidence() {
    let w = World::new().await;
    let made = w
        .control
        .register_repo(&w.dave, "acme", "main-repo", "refs/heads/main")
        .await
        .unwrap();
    let repo: Uuid = made["id"].as_str().unwrap().parse().unwrap();
    let machine = owned_machine(&w, &w.alice).await;
    let thread = journal_tool_result(
        &w,
        machine,
        repo,
        "InvalidArguments",
        "binding-a",
        "2026-10-01T00:00:00Z",
    )
    .await;
    bind_fleet(&w, machine, thread, repo).await;
    let visible = w
        .control
        .weekly_report(&w.alice, "acme", repo, "2026-10-05T00:00:00Z")
        .await
        .unwrap();
    assert_eq!(
        visible["baseline"].as_array().unwrap().len(),
        1,
        "the verified event is reported before redaction: {visible}"
    );
    let client = w.db.connect().await;
    client
        .execute(
            "INSERT INTO thread_event_redactions \
             (thread_id, seq, ordinal, profile_id, run_id, from_sha256, to_sha256, findings) \
             VALUES ($1, 2, 1, $2, $3, $4, $5, '{}'::jsonb)",
            &[
                &thread,
                &Uuid::new_v4(),
                &Uuid::new_v4(),
                &vec![0u8; 32],
                &vec![1u8; 32],
            ],
        )
        .await
        .unwrap();
    let report = w
        .control
        .weekly_report(&w.alice, "acme", repo, "2026-10-05T00:00:00Z")
        .await
        .unwrap();
    assert_eq!(report["baseline"].as_array().unwrap().len(), 0, "{report}");
}

#[tokio::test]
async fn weekly_report_excludes_threads_without_machine_access() {
    let w = World::new().await;
    let repo: Uuid = w
        .control
        .register_repo(&w.dave, "acme", "main-repo", "refs/heads/main")
        .await
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let machine = w
        .control
        .create_machine(
            &w.alice,
            "acme",
            &hearth_control::service::NewMachine {
                name: "private-dev".into(),
                image: "ubuntu".into(),
                vcpus: 1,
                mem_mib: 256,
                disk_gib: None,
                region: None,
            },
        )
        .await
        .unwrap();
    let thread = journal_tool_result(
        &w,
        machine.id,
        repo,
        "InvalidArguments",
        "binding-a",
        "2026-10-01T00:00:00Z",
    )
    .await;
    bind_fleet(&w, machine.id, thread, repo).await;
    let permitted = w
        .control
        .weekly_report(&w.alice, "acme", repo, "2026-10-05T00:00:00Z")
        .await
        .unwrap();
    assert_eq!(permitted["baseline"].as_array().unwrap().len(), 1);
    let restricted = w
        .control
        .weekly_report(&w.bob, "acme", repo, "2026-10-05T00:00:00Z")
        .await
        .unwrap();
    assert_eq!(restricted["baseline"].as_array().unwrap().len(), 0);
}
