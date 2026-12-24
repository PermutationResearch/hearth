//! C13: the console reads and decides native permission requests through
//! their own routes, never the tool-call ones. Wiring and refusals here; the
//! decision rules themselves are in provider_native_permissions.rs.
use crate::common;

use std::time::Duration;

use axum::http::StatusCode;
use common::agent::world;
use hearth_testmodel::Reply;
use serde_json::json;

#[tokio::test]
async fn native_permission_routes_list_for_viewers_and_refuse_unknown_requests() {
    let w = world(vec![Reply::text("done")], Duration::from_secs(30)).await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    let list = format!("/api/v1/threads/{id}/provider-permissions");
    for who in [&w.alice, &w.bob] {
        let (status, body) = w.call(who, "GET", &list, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!([]), "a builtin thread has no native requests");
    }
    let unknown = "00000000-0000-4000-8000-000000000001";
    for verb in ["approve", "deny"] {
        let (status, body) = w
            .call(&w.alice, "POST", &format!("{list}/{unknown}/{verb}"), None)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{verb}: {body}");
    }
    let (status, _) = w
        .call(
            &w.alice,
            "POST",
            &format!("{list}/not-a-uuid/approve"),
            None,
        )
        .await;
    assert!(status.is_client_error(), "{status}");
}
