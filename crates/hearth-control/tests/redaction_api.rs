//! Historical redaction, slice 5 (docs/plans/historical-redaction.md): the
//! admin API. An instance admin lists rules, profiles and runs, creates,
//! publishes and retires profiles, and starts, pauses, resumes and cancels
//! runs; anyone else is refused, and every change is audited. Real
//! PostgreSQL, through the HTTP router.
mod common;

use axum::http::StatusCode;
use common::harness::Harness;
use hearth_control::redaction::rules::{RuleSet, install};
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
