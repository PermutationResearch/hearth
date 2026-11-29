//! The transport against scripted HTTP servers: the handshake and headers it
//! sends, and each reply it must refuse.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use hearth_agent_tools::mcp_protocol::McpProtocolError;
use hearth_mcp_http::{Bearer, Endpoint, McpHttpClient, McpHttpError, PROTOCOL_VERSION};
use serde_json::{Map, Value, json};

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef";

/// One request the server saw.
#[derive(Clone, Debug)]
struct Seen {
    method: String,
    authorization: Option<String>,
    accept: Option<String>,
    protocol_version: Option<String>,
    session_id: Option<String>,
}

type Script = Arc<dyn Fn(&Value) -> Response + Send + Sync>;

/// Serve `/mcp` with `script`, recording every request.
async fn serve(script: Script) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let app = Router::new().route(
        "/mcp",
        post(move |headers: HeaderMap, body: Bytes| {
            let script = script.clone();
            let record = record.clone();
            async move {
                let message: Value = serde_json::from_slice(&body).unwrap();
                let get = |name: &str| headers.get(name).map(|v| v.to_str().unwrap().to_owned());
                record.lock().unwrap().push(Seen {
                    method: message["method"].as_str().unwrap_or("").to_owned(),
                    authorization: get("authorization"),
                    accept: get("accept"),
                    protocol_version: get("mcp-protocol-version"),
                    session_id: get("mcp-session-id"),
                });
                script(&message)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/mcp"), seen)
}

fn reply(message: &Value, result: Value) -> Response {
    axum::Json(json!({"jsonrpc": "2.0", "id": message["id"], "result": result})).into_response()
}

/// A well-behaved server: answers initialize, accepts the notification,
/// and answers `tools/call` with `call`.
fn server_with(call: impl Fn(&Value) -> Response + Send + Sync + 'static) -> Script {
    Arc::new(move |message: &Value| match message["method"].as_str() {
        Some("initialize") => {
            let mut response = reply(
                message,
                json!({"protocolVersion": PROTOCOL_VERSION, "capabilities": {"tools": {}}}),
            );
            response
                .headers_mut()
                .insert("mcp-session-id", HeaderValue::from_static("session-7"));
            response
        }
        Some("notifications/initialized") => StatusCode::ACCEPTED.into_response(),
        Some("tools/call") => call(message),
        Some("tools/list") => reply(
            message,
            json!({"tools": [{"name": "compare_venue_prices", "description": "Compare",
                              "inputSchema": {"type": "object"}}]}),
        ),
        _ => StatusCode::BAD_REQUEST.into_response(),
    })
}

fn client(url: &str) -> McpHttpClient {
    let endpoint = Endpoint::new(url, false)
        .unwrap()
        .with_bearer(Bearer::new(TOKEN).unwrap())
        .with_timeout(Duration::from_secs(5));
    McpHttpClient::new(endpoint, "hearth-test", "1").unwrap()
}

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

#[tokio::test]
async fn a_call_shakes_hands_then_calls_with_the_right_headers() {
    let (url, seen) = serve(server_with(|message| {
        assert_eq!(message["params"]["name"], "compare_venue_prices");
        assert_eq!(message["params"]["arguments"]["question"], "BTC?");
        reply(
            message,
            json!({"content": [{"type": "text", "text": "{\"saved\":true}"}],
                   "structuredContent": {"saved": true}, "isError": false}),
        )
    }))
    .await;
    let result = client(&url)
        .call_tool("compare_venue_prices", args(json!({"question": "BTC?"})))
        .await
        .unwrap();
    assert!(!result.is_error);
    assert_eq!(result.text, "{\"saved\":true}");
    assert_eq!(result.structured_content, Some(json!({"saved": true})));

    let seen = seen.lock().unwrap().clone();
    let methods: Vec<_> = seen.iter().map(|s| s.method.as_str()).collect();
    assert_eq!(
        methods,
        ["initialize", "notifications/initialized", "tools/call"]
    );
    for request in &seen {
        assert_eq!(
            request.authorization.as_deref(),
            Some(format!("Bearer {TOKEN}").as_str())
        );
        assert_eq!(
            request.accept.as_deref(),
            Some("application/json, text/event-stream")
        );
    }
    assert_eq!(
        seen[0].protocol_version, None,
        "initialize carries no version header"
    );
    assert_eq!(seen[0].session_id, None);
    for later in &seen[1..] {
        assert_eq!(later.protocol_version.as_deref(), Some(PROTOCOL_VERSION));
        assert_eq!(
            later.session_id.as_deref(),
            Some("session-7"),
            "the session id is echoed"
        );
    }
}

#[tokio::test]
async fn a_tool_error_is_a_result_not_a_failure() {
    let (url, _) = serve(server_with(|message| {
        reply(
            message,
            json!({"content": [{"type": "text", "text": "busy"}], "isError": true}),
        )
    }))
    .await;
    let result = client(&url)
        .call_tool("compare_venue_prices", Map::new())
        .await
        .unwrap();
    assert!(result.is_error);
    assert_eq!(result.text, "busy");
}

#[tokio::test]
async fn a_json_rpc_error_is_a_protocol_error() {
    let (url, _) = serve(server_with(|message| {
        axum::Json(json!({"jsonrpc": "2.0", "id": message["id"],
                          "error": {"code": -32602, "message": "unknown argument \"order\""}}))
        .into_response()
    }))
    .await;
    let err = client(&url)
        .call_tool("compare_venue_prices", Map::new())
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            McpHttpError::Protocol(McpProtocolError::ErrorResponse { code: -32602, .. })
        ),
        "{err}"
    );
}

#[tokio::test]
async fn tools_are_listed() {
    let (url, _) = serve(server_with(|_| StatusCode::BAD_REQUEST.into_response())).await;
    let tools = client(&url).list_tools().await.unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "compare_venue_prices");
}

#[tokio::test]
async fn refused_credentials_are_named() {
    let (url, _) = serve(Arc::new(|_| StatusCode::UNAUTHORIZED.into_response())).await;
    let err = client(&url).list_tools().await.unwrap_err();
    assert!(matches!(err, McpHttpError::Unauthorized(401)), "{err}");
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let (url, seen) = serve(Arc::new(|_| {
        (
            StatusCode::TEMPORARY_REDIRECT,
            [(header::LOCATION, "http://127.0.0.1:9/elsewhere")],
        )
            .into_response()
    }))
    .await;
    let err = client(&url).list_tools().await.unwrap_err();
    assert!(matches!(err, McpHttpError::Status(307)), "{err}");
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn event_stream_returns_the_matching_response_after_a_notification() {
    let (url, _) = serve(server_with(|message| {
        let result = json!({"content": [{"type": "text", "text": "ok"}], "isError": false});
        let event = json!({"jsonrpc":"2.0", "id":message["id"], "result":result});
        ([(header::CONTENT_TYPE, "text/event-stream")], format!(": keepalive\r\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}}\r\n\r\ndata: {event}\r\n\r\n")).into_response()
    })).await;
    let result = client(&url)
        .call_tool("compare_venue_prices", args(json!({"question":"BTC?"})))
        .await
        .unwrap();
    assert_eq!(result.text, "ok");
}

#[tokio::test]
async fn an_oversized_reply_is_refused() {
    let (url, _) = serve(server_with(|message| {
        reply(
            message,
            json!({"content": [{"type": "text", "text": "x".repeat(4096)}]}),
        )
    }))
    .await;
    let endpoint = Endpoint::new(&url, false)
        .unwrap()
        .with_max_response_bytes(2048);
    let err = McpHttpClient::new(endpoint, "hearth-test", "1")
        .unwrap()
        .call_tool("compare_venue_prices", Map::new())
        .await
        .unwrap_err();
    assert!(matches!(err, McpHttpError::TooLarge(2048)), "{err}");
}

#[tokio::test]
async fn a_server_that_negotiates_another_version_is_refused() {
    let (url, _) = serve(Arc::new(|message: &Value| {
        reply(message, json!({"protocolVersion": "2024-11-05"}))
    }))
    .await;
    let err = client(&url).list_tools().await.unwrap_err();
    assert!(
        matches!(
            err,
            McpHttpError::Protocol(McpProtocolError::ProtocolVersionMismatch { .. })
        ),
        "{err}"
    );
}

#[tokio::test]
async fn a_slow_server_hits_the_call_deadline() {
    let app = Router::new().route(
        "/mcp",
        post(|| async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            StatusCode::OK
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let endpoint = Endpoint::new(&format!("http://{addr}/mcp"), false)
        .unwrap()
        .with_timeout(Duration::from_secs(1));
    let started = std::time::Instant::now();
    let err = McpHttpClient::new(endpoint, "hearth-test", "1")
        .unwrap()
        .list_tools()
        .await
        .unwrap_err();
    assert!(
        matches!(err, McpHttpError::Timeout(_) | McpHttpError::Transport(_)),
        "{err}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn endpoints_refuse_plain_http_off_loopback_and_credentials_in_the_url() {
    assert!(Endpoint::new("http://127.0.0.1:8131/mcp", false).is_ok());
    assert!(Endpoint::new("http://localhost:8131/mcp", false).is_ok());
    assert!(Endpoint::new("http://[::1]:8131/mcp", false).is_ok());
    assert!(Endpoint::new("https://research.example/mcp", false).is_ok());
    assert!(matches!(
        Endpoint::new("http://host.lima.internal:8131/mcp", false),
        Err(McpHttpError::Endpoint(_))
    ));
    assert!(Endpoint::new("http://host.lima.internal:8131/mcp", true).is_ok());
    assert!(matches!(
        Endpoint::new("http://user:pw@127.0.0.1/mcp", false),
        Err(McpHttpError::Endpoint(_))
    ));
    assert!(matches!(
        Endpoint::new("ftp://127.0.0.1/mcp", true),
        Err(McpHttpError::Endpoint(_))
    ));
    assert!(matches!(
        Endpoint::new("not a url", true),
        Err(McpHttpError::Endpoint(_))
    ));
}

#[test]
fn a_bearer_is_long_printable_and_never_printed() {
    assert!(matches!(Bearer::new("short"), Err(McpHttpError::Bearer(_))));
    assert!(matches!(
        Bearer::new(format!("{} x", "a".repeat(40))),
        Err(McpHttpError::Bearer(_))
    ));
    let bearer = Bearer::new(TOKEN).unwrap();
    let endpoint = Endpoint::new("http://127.0.0.1/mcp", false)
        .unwrap()
        .with_bearer(bearer);
    let printed = format!("{endpoint:?}");
    assert!(!printed.contains(TOKEN), "{printed}");
    assert!(printed.contains("<redacted>"));
}

/// A reply with no `Content-Length` (chunked) is bounded while it streams,
/// not only by its declared length.
#[tokio::test]
async fn a_streamed_reply_without_a_length_is_bounded_too() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = vec![0u8; 65_536];
            let _ = socket.read(&mut request).await;
            let body = format!(
                "{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"protocolVersion\":\"{PROTOCOL_VERSION}\",\"pad\":\"{}\"}}}}",
                "x".repeat(4096)
            );
            let mut reply = String::from(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            );
            for chunk in body.as_bytes().chunks(1024) {
                reply.push_str(&format!(
                    "{:x}\r\n{}\r\n",
                    chunk.len(),
                    std::str::from_utf8(chunk).unwrap()
                ));
            }
            reply.push_str("0\r\n\r\n");
            let _ = socket.write_all(reply.as_bytes()).await;
        }
    });
    let endpoint = Endpoint::new(&format!("http://{addr}/mcp"), false)
        .unwrap()
        .with_max_response_bytes(2048);
    let err = McpHttpClient::new(endpoint, "hearth-test", "1")
        .unwrap()
        .list_tools()
        .await
        .unwrap_err();
    assert!(matches!(err, McpHttpError::TooLarge(2048)), "{err}");
}

/// The deadline covers the whole call: three requests that each finish well
/// inside it still fail together when their sum does not.
#[tokio::test]
async fn the_deadline_covers_the_whole_call_not_each_request() {
    let app = Router::new().route(
        "/mcp",
        post(|body: Bytes| async move {
            tokio::time::sleep(Duration::from_millis(600)).await;
            let message: Value = serde_json::from_slice(&body).unwrap();
            match message["method"].as_str() {
                Some("initialize") => reply(&message, json!({"protocolVersion": PROTOCOL_VERSION})),
                Some("notifications/initialized") => StatusCode::ACCEPTED.into_response(),
                _ => reply(&message, json!({"tools": []})),
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let endpoint = Endpoint::new(&format!("http://{addr}/mcp"), false)
        .unwrap()
        .with_timeout(Duration::from_secs(1));
    let err = McpHttpClient::new(endpoint, "hearth-test", "1")
        .unwrap()
        .list_tools()
        .await
        .unwrap_err();
    assert!(matches!(err, McpHttpError::Timeout(_)), "{err}");
}

/// SSE replies that must fail: too large, ended without the response, or a
/// server-initiated request inside the stream.
#[tokio::test]
async fn an_oversized_event_stream_is_refused() {
    let (url, _) = serve(server_with(|message| {
        let event = json!({"jsonrpc": "2.0", "id": message["id"],
                           "result": {"content": [{"type": "text", "text": "x".repeat(4096)}]}});
        (
            [(header::CONTENT_TYPE, "text/event-stream")],
            format!("data: {event}\n\n"),
        )
            .into_response()
    }))
    .await;
    let endpoint = Endpoint::new(&url, false)
        .unwrap()
        .with_max_response_bytes(2048);
    let err = McpHttpClient::new(endpoint, "hearth-test", "1")
        .unwrap()
        .call_tool("compare_venue_prices", Map::new())
        .await
        .unwrap_err();
    assert!(matches!(err, McpHttpError::TooLarge(2048)), "{err}");
}

#[tokio::test]
async fn an_event_stream_that_ends_without_the_response_is_no_reply() {
    let (url, _) = serve(server_with(|_| {
        (
            [(header::CONTENT_TYPE, "text/event-stream")],
            "data: {\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}\n\n",
        )
            .into_response()
    }))
    .await;
    let err = client(&url)
        .call_tool("compare_venue_prices", Map::new())
        .await
        .unwrap_err();
    assert!(matches!(err, McpHttpError::NoReply), "{err}");
}

#[tokio::test]
async fn a_server_initiated_request_in_the_stream_is_refused() {
    let (url, _) = serve(server_with(|_| {
        (
            [(header::CONTENT_TYPE, "text/event-stream")],
            "data: {\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"sampling/createMessage\",\"params\":{}}\n\n",
        )
            .into_response()
    }))
    .await;
    let err = client(&url)
        .call_tool("compare_venue_prices", Map::new())
        .await
        .unwrap_err();
    assert!(
        matches!(&err, McpHttpError::Transport(why) if why.contains("server-initiated")),
        "{err}"
    );
}

/// An event split across network chunks still parses.
#[tokio::test]
async fn an_event_split_across_chunks_parses() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let mut id = 0u64;
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = vec![0u8; 65_536];
            let n = socket.read(&mut request).await.unwrap_or(0);
            let text = String::from_utf8_lossy(&request[..n]).to_string();
            let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
            let message: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            if message["method"] == "notifications/initialized" {
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                continue;
            }
            id += 1;
            let result = if message["method"] == "initialize" {
                json!({"protocolVersion": PROTOCOL_VERSION})
            } else {
                json!({"content": [{"type": "text", "text": "split ok"}]})
            };
            let event = format!(
                "data: {}\n\n",
                json!({"jsonrpc": "2.0", "id": message["id"], "result": result})
            );
            let (a, b) = event.split_at(event.len() / 2);
            let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").await;
            for part in [a, b] {
                let _ = socket
                    .write_all(format!("{:x}\r\n{part}\r\n", part.len()).as_bytes())
                    .await;
                let _ = socket.flush().await;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let _ = socket.write_all(b"0\r\n\r\n").await;
            let _ = id;
        }
    });
    let result = client(&format!("http://{addr}/mcp"))
        .call_tool("compare_venue_prices", Map::new())
        .await
        .unwrap();
    assert_eq!(result.text, "split ok");
}
