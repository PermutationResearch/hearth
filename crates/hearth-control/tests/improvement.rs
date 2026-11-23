//! Improvement-loop attribution and report: registration, the verified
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

    // A member cannot associate; an admin can.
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
    let event = client
        .query_one(
            "SELECT payload->>'repo_id' FROM thread_events WHERE thread_id = $1 AND kind = 'improvement.repository_associated'",
            &[&thread],
        )
        .await
        .expect("association must be journaled with the update");
    assert_eq!(event.get::<_, String>(0), repo.to_string());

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
async fn weekly_report_returns_attributed_signals() {
    let w = World::new().await;
    let made = w
        .control
        .register_repo(&w.dave, "acme", "main-repo", "refs/heads/main")
        .await
        .unwrap();
    let repo: Uuid = made["id"].as_str().unwrap().parse().unwrap();

    let machine = owned_machine(&w, &w.alice).await;
    journal_tool_result(
        &w,
        machine,
        repo,
        "InvalidArguments",
        "binding-a",
        "2026-10-01T00:00:00Z",
    )
    .await;
    journal_tool_result(
        &w,
        Uuid::new_v4(),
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

#[tokio::test]
async fn weekly_report_omits_redacted_journal_evidence() {
    let w = World::new().await;
    let made = w
        .control
        .register_repo(&w.dave, "acme", "main-repo", "refs/heads/main")
        .await
        .unwrap();
    let repo: Uuid = made["id"].as_str().unwrap().parse().unwrap();
    let thread = journal_tool_result(
        &w,
        owned_machine(&w, &w.alice).await,
        repo,
        "InvalidArguments",
        "binding-a",
        "2026-10-01T00:00:00Z",
    )
    .await;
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
    journal_tool_result(
        &w,
        machine.id,
        repo,
        "InvalidArguments",
        "binding-a",
        "2026-10-01T00:00:00Z",
    )
    .await;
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
