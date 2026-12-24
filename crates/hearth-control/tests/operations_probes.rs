//! C14: probes for an operator's monitoring. Liveness and readiness say
//! nothing about the installation; metrics need the configured token and
//! name no person, team or machine. Real routes and PostgreSQL.
use crate::common;

use std::time::Duration;

use axum::body::Body;
use axum::http::Request;
use common::agent::world;
use common::harness::METRICS_TOKEN;
use http_body_util::BodyExt;
use serde_json::json;
use tower::ServiceExt;

async fn get(w: &common::agent::World, path: &str, token: Option<&str>) -> (u16, String) {
    let mut request = Request::builder().uri(path);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let response =
        w.h.router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn liveness_readiness_and_metrics_answer_an_operator() {
    let w = world(
        vec![hearth_testmodel::Reply::text("done")],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;

    assert_eq!(get(&w, "/healthz", None).await, (200, "ok\n".to_owned()));
    assert_eq!(get(&w, "/readyz", None).await, (200, "ready\n".to_owned()));

    assert_eq!(
        get(&w, "/metrics", None).await.0,
        401,
        "metrics need the token"
    );
    assert_eq!(
        get(&w, "/metrics", Some("wrong-token-wrong-token-wrong-token"))
            .await
            .0,
        401
    );
    let (status, text) = get(&w, "/metrics", Some(METRICS_TOKEN)).await;
    assert_eq!(status, 200, "{text}");
    for line in [
        "hearth_threads{state=\"idle\"} 1",
        "hearth_machines{state=",
        "hearth_thread_leases_expired 0",
        "hearth_tool_calls_waiting_approval 0",
        "hearth_model_calls{outcome=\"ok\"} 1",
        "hearth_schema_version ",
    ] {
        assert!(text.contains(line), "missing {line:?} in:\n{text}");
    }
    for private in ["acme", "alice", "dev", &id] {
        assert!(!text.contains(private), "metrics name {private:?}:\n{text}");
    }

    // A database newer than the binary is not ready.
    let client = w.h.db.connect().await;
    client
        .execute(
            "INSERT INTO schema_migrations (version, name, sha256) VALUES (9999, 'future', 'x')",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        get(&w, "/readyz", None).await,
        (503, "not ready\n".to_owned())
    );
    assert_eq!(get(&w, "/healthz", None).await.0, 200, "still alive");
}
