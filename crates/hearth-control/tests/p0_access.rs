use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::agent::world;
use futures_util::{SinkExt, StreamExt};
use hearth_control::auth::SessionKind;
use hearth_control::renders;
use http_body_util::BodyExt;
use serde_json::json;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;

async fn revoke(w: &common::agent::World) {
    let me = w.h.app.auth.me(&w.alice, SessionKind::Cli).await.unwrap();
    let sessions = w.h.app.auth.sessions(me.id, &w.alice).await.unwrap();
    let session = sessions.into_iter().find(|s| s.current).unwrap();
    w.h.app
        .auth
        .revoke_session(me.id, session.id)
        .await
        .unwrap();
}

#[test]
fn authenticated_render_documents_are_never_cached() {
    let mut headers = axum::http::HeaderMap::new();
    renders::headers(&mut headers);
    assert_eq!(
        headers["cache-control"], "no-store",
        "authorization can change while the render bytes stay immutable"
    );
}

#[tokio::test]
async fn idle_sse_closes_after_session_revocation() {
    let w = world(
        vec![hearth_testmodel::Reply::text("ready")],
        Duration::from_secs(30),
    )
    .await;
    let t = w.start("ready", json!({})).await;
    w.settled(&t).await;
    let request = Request::builder()
        .uri(format!("/api/v1/threads/{t}/events?after=999999"))
        .header("authorization", format!("Bearer {}", w.alice))
        .body(Body::empty())
        .unwrap();
    let response = w.h.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    revoke(&w).await;
    assert!(
        tokio::time::timeout(Duration::from_secs(3), body.frame())
            .await
            .expect("revocation must close an idle stream without waiting for a new thread event")
            .is_none()
    );
}

#[tokio::test]
async fn ahp_rechecks_session_before_initialization_and_closes_idle_connections() {
    let w = world(
        vec![hearth_testmodel::Reply::text("ready")],
        Duration::from_secs(30),
    )
    .await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = w.h.router.clone();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut request = format!("ws://{addr}/api/v1/teams/acme/machines/dev/ahp")
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", w.alice).parse().unwrap(),
    );
    let (mut ws, _) = tokio_tungstenite::client_async(
        request,
        tokio::net::TcpStream::connect(addr).await.unwrap(),
    )
    .await
    .unwrap();
    revoke(&w).await;
    ws.send(Message::Text(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "channel":"ahp-root://", "protocolVersions":["1.0.0"],"clientId":"revoked","initialSubscriptions":["ahp-root://"]
    }}).to_string().into())).await.unwrap();
    let frame = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap();
    if let Some(Ok(Message::Text(text))) = frame {
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(
            value.get("error").is_some(),
            "a revoked session received data: {value}"
        );
        assert_eq!(value["error"]["code"], -32009);
    }
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn sse_discards_deltas_from_a_replaced_run_generation() {
    let w = world(
        vec![hearth_testmodel::Reply::text("OLD_GENERATION_PRIVATE_TEXT").slow(20)],
        Duration::from_secs(30),
    )
    .await;
    let t = w.start("stream", json!({})).await;
    tokio::time::timeout(Duration::from_secs(3), async {
        while w.chat.requests().is_empty() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
    let request = Request::builder()
        .uri(format!("/api/v1/threads/{t}/events?after=999999"))
        .header("authorization", format!("Bearer {}", w.alice))
        .body(Body::empty())
        .unwrap();
    let response = w.h.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut body = response.into_body();
    let client = w.h.db.connect().await;
    client
        .execute(
            "UPDATE threads SET lease_owner='replacement' WHERE id=$1::text::uuid",
            &[&t],
        )
        .await
        .unwrap();
    let next = tokio::time::timeout(Duration::from_millis(400), body.frame()).await;
    drop(body);
    w.h.app.threads.idle_for_tests().await;
    assert!(
        next.is_err(),
        "stale provider delta must not enter the replacement stream: {next:?}"
    );
}

#[test]
fn historical_render_documents_are_served_as_inert_source() {
    let mut headers = axum::http::HeaderMap::new();
    renders::headers(&mut headers);
    assert_eq!(headers["content-type"], "text/plain; charset=utf-8");
    let csp = headers["content-security-policy"].to_str().unwrap();
    assert!(
        csp.starts_with("sandbox;"),
        "historical agent scripts must not execute: {csp}"
    );
    assert!(!csp.contains("allow-scripts"));
}

#[tokio::test]
async fn active_html_is_refused_until_an_isolated_renderer_is_qualified() {
    let w=world(vec![hearth_testmodel::Reply::tool("r1","html_render",json!({
        "title":"unsafe active page","height":300,"html":"<script>document.body.textContent='ran'</script>"
    })),hearth_testmodel::Reply::text("Use a diagram instead").expecting("There is no tool called html_render.")],Duration::from_secs(30)).await;
    let t = w.start("show a page", json!({})).await;
    let thread = w.settled(&t).await;
    assert_eq!(thread["state"], "idle");
    assert!(!w.kinds(&t).await.iter().any(|k| k == "render.shown"));
    assert_eq!(w.results(&t).await[0]["is_error"], true);
}

#[tokio::test]
async fn an_idle_initialized_ahp_socket_closes_after_revocation() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = w.h.router.clone();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut request = format!("ws://{addr}/api/v1/teams/acme/machines/dev/ahp")
        .into_client_request()
        .unwrap();
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", w.alice).parse().unwrap(),
    );
    let (mut ws, _) = tokio_tungstenite::client_async(
        request,
        tokio::net::TcpStream::connect(addr).await.unwrap(),
    )
    .await
    .unwrap();
    ws.send(Message::Text(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "channel":"ahp-root://","protocolVersions":["1.0.0"],"clientId":"idle-revoke"
        }})
        .to_string()
        .into(),
    ))
    .await
    .unwrap();
    let first = tokio::time::timeout(Duration::from_secs(3), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(first, Message::Text(_)));
    revoke(&w).await;
    let closed = tokio::time::timeout(Duration::from_secs(3), ws.next()).await;
    server.abort();
    let _ = server.await;
    assert!(
        matches!(closed, Ok(Some(Ok(Message::Close(_)))) | Ok(None)),
        "idle revoked socket did not close: {closed:?}"
    );
}
