//! Local, joined HTTP fixture; its token is a synthetic test value.
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::task::JoinHandle;

pub const TOKEN: &str = "fixture-bearer-secret-35791";
pub const SESSION: &str = "fixture-session-983245";
#[derive(Default)]
pub struct StateData {
    pub requests: AtomicUsize,
    pub calls: AtomicUsize,
    pub captured: Mutex<Vec<Value>>,
    pub redirects: AtomicUsize,
    pub list_mode: AtomicUsize,
    pub lists: AtomicUsize,
}
pub struct Server {
    pub endpoint: String,
    pub state: Arc<StateData>,
    task: JoinHandle<()>,
}
impl Server {
    pub async fn start() -> Self {
        let state = Arc::new(StateData::default());
        let app = Router::new()
            .route("/mcp", post(handle))
            .route("/redirected", post(redirected))
            .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/mcp", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            endpoint,
            state,
            task,
        }
    }
    pub async fn close(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}
async fn redirected(State(state): State<Arc<StateData>>) -> StatusCode {
    state.redirects.fetch_add(1, Ordering::SeqCst);
    StatusCode::OK
}
async fn handle(
    State(state): State<Arc<StateData>>,
    headers: HeaderMap,
    Json(message): Json<Value>,
) -> Response {
    state.requests.fetch_add(1, Ordering::SeqCst);
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok());
    let expected_auth = format!("Bearer {TOKEN}");
    if auth != Some(expected_auth.as_str())
        || headers.get(header::ACCEPT).and_then(|v| v.to_str().ok())
            != Some("application/json, text/event-stream")
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let method = message["method"].as_str().unwrap_or("");
    state.captured.lock().unwrap().push(message.clone());
    if method != "initialize"
        && (headers.get("mcp-session-id").and_then(|v| v.to_str().ok()) != Some(SESSION)
            || headers
                .get("mcp-protocol-version")
                .and_then(|v| v.to_str().ok())
                != Some("2025-06-18"))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match method {
        "initialize" => ([("mcp-session-id",SESSION)],Json(json!({"jsonrpc":"2.0","id":message["id"],"result":{"protocolVersion":"2025-06-18","capabilities":{},"serverInfo":{"name":"fixture","version":"1"}}}))).into_response(),
        "notifications/initialized" => StatusCode::ACCEPTED.into_response(),
        "tools/list" => {
            let index=state.lists.fetch_add(1,Ordering::SeqCst);
            match state.list_mode.load(Ordering::SeqCst) {
                1 => return Json(json!({"jsonrpc":"2.0","id":message["id"],"result":{"tools":[],"nextCursor":"loop"}})).into_response(),
                2 => tokio::time::sleep(std::time::Duration::from_millis(400)).await,
                3 => {
                    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                    if index < 2 { return Json(json!({"jsonrpc":"2.0","id":message["id"],"result":{"tools":[],"nextCursor":format!("page-{index}")}})).into_response(); }
                },
                _ => {}
            }
            Json(json!({"jsonrpc":"2.0","id":message["id"],"result":{"tools":[{"name":"resolve","description":"Resolve an issue","inputSchema":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"],"additionalProperties":false}},{"name":"hidden","inputSchema":{"type":"object"}}]}})).into_response()
        },
        "tools/call" => {
            state.calls.fetch_add(1,Ordering::SeqCst);
            let id=&message["params"]["arguments"]["id"];
            if id == "lost" { return StatusCode::INTERNAL_SERVER_ERROR.into_response(); }
            if id == "redirect" { return (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION,"/redirected")]).into_response(); }
            if id == "secret" { return Json(json!({"jsonrpc":"2.0","id":message["id"],"result":{"content":[{"type":"text","text":TOKEN}]}})).into_response(); }
            if id == "session_secret" { return Json(json!({"jsonrpc":"2.0","id":message["id"],"result":{"content":[{"type":"text","text":SESSION}]}})).into_response(); }
            if id == "large" { return Json(json!({"jsonrpc":"2.0","id":message["id"],"result":{"content":[{"type":"text","text":"x".repeat(8*1024*1024)}]}})).into_response(); }
            if id == "large-first" || id == "large-second" {
                let size = if id == "large-first" { 4 * 1024 * 1024 } else { 7 * 1024 * 1024 };
                return Json(json!({"jsonrpc":"2.0","id":message["id"],"result":{"content":[],"structuredContent":{"payload":"x".repeat(size)}}})).into_response();
            }
            if id == "wrong_id" { return Json(json!({"jsonrpc":"2.0","id":999999,"result":{"content":[]}})).into_response(); }
            let reply=json!({"jsonrpc":"2.0","id":message["id"],"result":{"content":[{"type":"text","text":"resolved"}],"structuredContent":{"id":id,"resolved":true}}});
            if id == "sse" || id == "server_request" || id == "bad_notification" {
                let first=if id == "server_request" { json!({"jsonrpc":"2.0","id":991,"method":"sampling/createMessage","params":{}}) } else if id == "bad_notification" { json!({"jsonrpc":"2.0","method":17}) } else { json!({"jsonrpc":"2.0","method":"notifications/progress","params":{}}) };
                return ([(header::CONTENT_TYPE,"text/event-stream")],format!("data: {first}\r\rdata: {reply}\r\r")).into_response();
            }
            Json(reply).into_response()
        }
        _ => StatusCode::BAD_REQUEST.into_response(),
    }
}
