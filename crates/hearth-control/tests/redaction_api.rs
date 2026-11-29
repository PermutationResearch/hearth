//! Historical redaction, slice 5 (docs/plans/historical-redaction.md): the
//! admin API. An instance admin lists rules, profiles and runs, creates,
//! publishes and retires profiles, and starts, pauses, resumes and cancels
//! runs; anyone else is refused, and every change is audited. Real
//! PostgreSQL, through the HTTP router.
use crate::common;

use axum::http::StatusCode;
use common::harness::Harness;
use hearth_control::redaction::rules::{RuleSet, install};
use hearth_control::redaction::runs::{Runner, Settings};
use serde_json::{Value, json};

async fn harness() -> (Harness, String, String) {
    let h = Harness::new().await;
    // Tests migrate the schema only: install the rule set `migrate` would.
    let mut client = h.db.connect().await;
    install(&mut client, &RuleSet::embedded().unwrap())
        .await
        .unwrap();
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    (h, admin, alice)
}

async fn call(
    h: &Harness,
    token: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let (status, value, _) = h.call(method, uri, Some(token), body).await;
    (status, value)
}

#[tokio::test]
async fn only_an_instance_admin_reads_or_changes_redaction() {
    let (h, admin, alice) = harness().await;
    let (status, _) = call(
        &h,
        &admin,
        "POST",
        "/api/v1/redaction/profiles",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    for (method, uri, body) in [
        ("GET", "/api/v1/redaction".to_owned(), None),
        (
            "POST",
            "/api/v1/redaction/profiles".to_owned(),
            Some(json!({})),
        ),
    ] {
        let (status, body) = call(&h, &alice, method, &uri, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method} {uri}: {body}");
    }
    let (status, _, _) = h.call("GET", "/api/v1/redaction", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn an_admin_runs_a_profile_from_draft_to_a_cancelled_run() {
    let (h, admin, _) = harness().await;

    // The rules a profile may name, the default profile's marked.
    let (status, overview) = call(&h, &admin, "GET", "/api/v1/redaction", None).await;
    assert_eq!(status, StatusCode::OK, "{overview}");
    let rules = overview["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 224);
    assert_eq!(rules.iter().filter(|r| r["default"] == true).count(), 38);
    assert!(
        rules
            .iter()
            .any(|r| r["id"] == "pkcs12-file" && r["unsupported"].is_string())
    );

    // A named profile; a rule that cannot apply is refused.
    let (status, body) = call(
        &h,
        &admin,
        "POST",
        "/api/v1/redaction/profiles",
        Some(json!({"name": "keys", "rules": ["pkcs12-file"]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = call(
        &h,
        &admin,
        "POST",
        "/api/v1/redaction/profiles",
        Some(json!({"name": "keys", "rules": ["aws-access-token", "github-pat"]})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["status"], "draft");
    let profile = body["id"].as_str().unwrap().to_owned();

    // A draft has no run.
    let (status, body) = call(
        &h,
        &admin,
        "POST",
        "/api/v1/redaction/runs",
        Some(json!({"profile": profile})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    // Publishing queues its run.
    let (status, body) = call(
        &h,
        &admin,
        "POST",
        &format!("/api/v1/redaction/profiles/{profile}/publish"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "published");
    let (_, overview) = call(&h, &admin, "GET", "/api/v1/redaction", None).await;
    let run = overview["runs"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(overview["runs"][0]["state"], "queued");
    assert_eq!(overview["runs"][0]["profile_name"], "keys");

    // One unfinished run per profile; a queued run cannot be paused.
    let (status, _) = call(
        &h,
        &admin,
        "POST",
        "/api/v1/redaction/runs",
        Some(json!({"profile": profile})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = call(
        &h,
        &admin,
        "POST",
        &format!("/api/v1/redaction/runs/{run}/pause"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = call(
        &h,
        &admin,
        "POST",
        &format!("/api/v1/redaction/runs/{run}/explode"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = call(
        &h,
        &admin,
        "POST",
        &format!("/api/v1/redaction/runs/{run}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "cancelling");
    let (status, detail) = call(
        &h,
        &admin,
        "GET",
        &format!("/api/v1/redaction/runs/{run}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["id"], run);
    assert!(detail["shard_list"].is_array());
    assert!(detail["deferred_threads"].is_array());

    let (status, body) = call(
        &h,
        &admin,
        "POST",
        &format!("/api/v1/redaction/profiles/{profile}/retire"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "retired");

    let client = h.db.connect().await;
    let actions: Vec<String> = client
        .query(
            "SELECT action FROM audit_events WHERE action LIKE 'redaction.%' ORDER BY chain_seq",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(
        actions,
        [
            "redaction.profile.created",
            "redaction.profile.published",
            "redaction.run.requested",
            "redaction.run.cancelled",
            "redaction.profile.retired"
        ]
    );
}

async fn mutation_state(h: &Harness) -> Value {
    h.db.connect()
        .await
        .query_one(
            "SELECT jsonb_build_object(
                'profiles', (SELECT coalesce(jsonb_agg(to_jsonb(p) ORDER BY id), '[]')
                               FROM redaction_profiles p),
                'runs', (SELECT coalesce(jsonb_agg(to_jsonb(r) ORDER BY id), '[]')
                           FROM redaction_runs r),
                'audits', (SELECT coalesce(jsonb_agg(to_jsonb(a) ORDER BY chain_seq), '[]')
                             FROM audit_events a WHERE action LIKE 'redaction.%'))",
            &[],
        )
        .await
        .unwrap()
        .get(0)
}

async fn refused_mutation(h: &Harness, admin: &str, action: &str, uri: &str, body: Option<Value>) {
    let client = h.db.connect().await;
    client
        .batch_execute(&format!(
            "CREATE OR REPLACE FUNCTION refuse_audit() RETURNS trigger LANGUAGE plpgsql AS $$
               BEGIN RAISE EXCEPTION 'simulated audit failure'; END $$;
             CREATE TRIGGER refuse_audit BEFORE INSERT ON audit_events FOR EACH ROW
               WHEN (NEW.action = '{action}' AND NEW.outcome = 'ok')
               EXECUTE FUNCTION refuse_audit();"
        ))
        .await
        .unwrap();
    let before = mutation_state(h).await;
    let (status, response) = call(h, admin, "POST", uri, body).await;
    assert!(status.is_server_error(), "{action}: {status} {response}");
    assert_eq!(
        mutation_state(h).await,
        before,
        "{action} committed unaudited"
    );
    client
        .batch_execute("DROP TRIGGER refuse_audit ON audit_events")
        .await
        .unwrap();
}

#[tokio::test]
async fn redaction_mutations_commit_only_with_their_audits() {
    let (h, admin, _) = harness().await;
    let profiles = "/api/v1/redaction/profiles";
    let runs = "/api/v1/redaction/runs";
    for body in [json!({}), json!({"name": "keys", "rules": ["github-pat"]})] {
        refused_mutation(
            &h,
            &admin,
            "redaction.profile.created",
            profiles,
            Some(body),
        )
        .await;
    }
    let (status, draft) = call(&h, &admin, "POST", profiles, Some(json!({}))).await;
    assert_eq!(status, StatusCode::CREATED, "{draft}");
    let profile = draft["id"].as_str().unwrap();
    let publish = format!("{profiles}/{profile}/publish");
    for action in ["redaction.profile.published", "redaction.run.requested"] {
        refused_mutation(&h, &admin, action, &publish, None).await;
    }
    let (status, body) = call(&h, &admin, "POST", &publish, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "published");
    let before = mutation_state(&h).await;
    let (status, _) = call(&h, &admin, "POST", &publish, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        mutation_state(&h).await,
        before,
        "publication is first-transition only"
    );

    let runner = Runner::new(h.db.pool.clone(), "audit-test".into(), Settings::default());
    let run = runner.start_queued().await.unwrap().unwrap();
    let detail_uri = format!("{runs}/{run}");
    for (operation, action, state) in [
        ("pause", "redaction.run.paused", "paused"),
        ("resume", "redaction.run.resumed", "running"),
        ("cancel", "redaction.run.cancelled", "cancelling"),
    ] {
        let uri = format!("{detail_uri}/{operation}");
        refused_mutation(&h, &admin, action, &uri, None).await;
        let (_, before) = call(&h, &admin, "GET", &detail_uri, None).await;
        let (status, body) = call(&h, &admin, "POST", &uri, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["state"], state);
        assert_eq!(
            body["generation"].as_i64().unwrap(),
            before["generation"].as_i64().unwrap() + 1
        );
        let before = mutation_state(&h).await;
        let (status, _) = call(&h, &admin, "POST", &uri, None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            mutation_state(&h).await,
            before,
            "{operation} is first-transition only"
        );
    }
    assert_eq!(runner.settle().await.unwrap(), Some(run));
    refused_mutation(
        &h,
        &admin,
        "redaction.run.requested",
        runs,
        Some(json!({"profile": profile})),
    )
    .await;
    let (status, body) = call(&h, &admin, "POST", runs, Some(json!({"profile": profile}))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["state"], "queued");
    assert_ne!(body["id"], json!(run));

    let retire = format!("{profiles}/{profile}/retire");
    refused_mutation(&h, &admin, "redaction.profile.retired", &retire, None).await;
    let (status, body) = call(&h, &admin, "POST", &retire, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "retired");
    let before = mutation_state(&h).await;
    let (status, _) = call(&h, &admin, "POST", &retire, None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        mutation_state(&h).await,
        before,
        "retirement is first-transition only"
    );
}
