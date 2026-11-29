//! Scheduled and named agents use the same closed provider selection as threads.
use crate::common;

use axum::http::StatusCode;
use common::agent::world;
use hearth_testmodel::Reply;
use jiff::Timestamp;
use serde_json::json;
use std::time::Duration;

const ROUTINES: &str = "/api/v1/teams/acme/machines/dev/routines";
const MATES: &str = "/api/v1/teams/acme/teammates";
const MATE: &str = "/api/v1/teams/acme/teammates/helper";

#[tokio::test]
async fn routine_default_and_explicit_builtin_firings_keep_builtin_bindings() {
    let w = world(vec![Reply::text("checked")], Duration::from_secs(30)).await;
    let (status, routine) = w
        .call(
            &w.alice,
            "POST",
            ROUTINES,
            Some(json!({
                "name": "check", "schedule": "@daily", "message": "check"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{routine}");
    assert_eq!(routine["provider"], "builtin");
    let path = format!("/api/v1/routines/{}", routine["id"].as_str().unwrap());
    let (status, changed) = w
        .call(
            &w.alice,
            "PATCH",
            &path,
            Some(json!({"provider": "builtin"})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{changed}");
    let due = changed["next_due_at_unix"].as_i64().unwrap();
    assert_eq!(
        w.h.app
            .threads
            .fire_due_routines(&w.h.app.control, Timestamp::from_second(due + 1).unwrap())
            .await
            .unwrap(),
        1
    );
    w.h.app.threads.idle_for_tests().await;
    let (_, routines) = w.call(&w.alice, "GET", ROUTINES, None).await;
    let id = routines[0]["last"]["thread"]["id"].as_str().unwrap();
    assert_eq!(w.thread(id).await["provider"], "builtin");
}

#[tokio::test]
async fn teammate_defaults_and_routine_inheritance_launch_builtin() {
    let w = world(vec![Reply::text("done")], Duration::from_secs(30)).await;
    let (status, mate) = w
        .call(
            &w.alice,
            "POST",
            MATES,
            Some(json!({
                "handle": "helper", "machine": "dev", "brief": "help"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{mate}");
    assert_eq!(mate["provider"], "builtin");
    let (status, routine) = w
        .call(
            &w.alice,
            "POST",
            ROUTINES,
            Some(json!({
                "name": "check", "schedule": "@daily", "message": "check", "teammate": "helper"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{routine}");
    assert_eq!(routine["provider"], "builtin");
    let (status, ask) = w
        .call(
            &w.alice,
            "POST",
            &format!("{MATE}/asks"),
            Some(json!({"message": "help"})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{ask}");
    w.h.app.threads.idle_for_tests().await;
    let id = ask["thread"]["id"].as_str().unwrap();
    assert_eq!(w.thread(id).await["provider"], "builtin");
}

#[tokio::test]
async fn unavailable_or_unknown_template_provider_is_rejected_before_allocation() {
    let w = world(vec![], Duration::from_secs(30)).await;
    for provider in ["codex", "claude_agent", "repo-executable"] {
        let (status, body) = w
            .call(
                &w.alice,
                "POST",
                ROUTINES,
                Some(json!({
                    "name": "check", "schedule": "@daily", "message": "check", "provider": provider
                })),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{provider}: {body}");
        let (status, body) = w
            .call(
                &w.alice,
                "POST",
                MATES,
                Some(json!({
                    "handle": "helper", "machine": "dev", "brief": "help", "provider": provider
                })),
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{provider}: {body}");
    }
    assert_eq!(w.call(&w.alice, "GET", ROUTINES, None).await.1, json!([]));
    assert_eq!(w.call(&w.alice, "GET", MATES, None).await.1, json!([]));
    assert!(w.chat.requests().is_empty());
}

#[tokio::test]
async fn rejected_provider_update_does_not_change_template_content() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let (_, routine) = w
        .call(
            &w.alice,
            "POST",
            ROUTINES,
            Some(json!({
                "name": "check", "schedule": "@daily", "message": "original"
            })),
        )
        .await;
    let path = format!("/api/v1/routines/{}", routine["id"].as_str().unwrap());
    let (status, body) = w
        .call(
            &w.alice,
            "PATCH",
            &path,
            Some(json!({"provider": "codex", "message": "changed"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        w.call(&w.alice, "GET", ROUTINES, None).await.1[0]["message"],
        "original"
    );
    let (_, mate) = w
        .call(
            &w.alice,
            "POST",
            MATES,
            Some(json!({
                "handle": "helper", "machine": "dev", "brief": "original"
            })),
        )
        .await;
    assert_eq!(mate["provider"], "builtin");
    let (status, body) = w
        .call(
            &w.alice,
            "PATCH",
            MATE,
            Some(json!({"provider": "claude_agent", "brief": "changed"})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        w.call(&w.alice, "GET", MATE, None).await.1["brief"],
        "original"
    );
}

#[tokio::test]
async fn scheduled_launch_rechecks_saved_selection_without_builtin_fallback() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let (_, routine) = w
        .call(
            &w.alice,
            "POST",
            ROUTINES,
            Some(json!({
                "name": "check", "schedule": "@daily", "message": "original"
            })),
        )
        .await;
    let id = routine["id"].as_str().unwrap();
    // An operator imports an older template naming a now-disabled provider.
    w.h.db
        .connect()
        .await
        .execute(
            "UPDATE routines SET provider = 'codex' WHERE id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap();
    let due = routine["next_due_at_unix"].as_i64().unwrap();
    assert_eq!(
        w.h.app
            .threads
            .fire_due_routines(&w.h.app.control, Timestamp::from_second(due + 1).unwrap())
            .await
            .unwrap(),
        0
    );
    w.h.app.threads.idle_for_tests().await;
    let (_, routines) = w.call(&w.alice, "GET", ROUTINES, None).await;
    assert_eq!(routines[0]["last"]["outcome"], "failed");
    assert!(routines[0]["last"]["thread"].is_null());
    assert!(w.chat.requests().is_empty());
}
