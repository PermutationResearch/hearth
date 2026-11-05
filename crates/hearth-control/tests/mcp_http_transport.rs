#![cfg(feature = "synthetic-provider")]
#[path = "support/mcp_http_fixture.rs"]
mod fixture;
#[path = "support/mcp_tls_fixture.rs"]
mod tls_fixture;
use hearth_control::threads::mcp_gateway::{McpGateway, McpTransport};
use hearth_control::threads::mcp_http::{McpHttpOptions, McpHttpTransport};
use hearth_control::threads::script_gateway::{GatewayOutcome, GatewayScope, ScriptGateway};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::Duration;
use uuid::Uuid;

#[tokio::test]
async fn https_gateway_verifies_ca_and_hostname_before_sending_credentials() {
    let server = fixture::Server::start().await;
    let tls = tls_fixture::TlsProxy::start(&server.endpoint).await;
    let endpoint = tls.endpoint.clone();
    let ca = tls.ca.clone();
    assert!(
        McpHttpTransport::connect(options(endpoint.clone()))
            .await
            .is_err()
    );
    assert!(
        McpHttpTransport::connect_https_for_tests(
            options(tls.wrong_hostname_endpoint.clone()),
            ca.clone()
        )
        .await
        .is_err()
    );
    assert_eq!(server.state.requests.load(Ordering::SeqCst), 0);
    let (transport, host) = McpHttpTransport::connect_https_for_tests(options(endpoint), ca)
        .await
        .unwrap_or_else(|_| panic!("trusted HTTPS discovery failed"));
    let scope = scope();
    let gateway = McpGateway::new(scope, host, transport).unwrap();
    assert!(matches!(
        dispatch(&gateway, scope, "tls", &json!({"id":"json"})).await,
        GatewayOutcome::Completed {
            is_error: false,
            ..
        }
    ));
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 1);
    assert!(
        !server
            .state
            .captured
            .lock()
            .unwrap()
            .iter()
            .any(|message| message.to_string().contains(fixture::TOKEN))
    );
    tls.close().await;
    server.close().await;
}

fn options(endpoint: String) -> McpHttpOptions {
    McpHttpOptions {
        server: "issues".into(),
        endpoint,
        bearer: Some(fixture::TOKEN.into()),
        tools: vec!["resolve".into()],
        timeout: Duration::from_secs(5),
    }
}
fn scope() -> GatewayScope {
    GatewayScope {
        team: Uuid::new_v4(),
        machine: Uuid::new_v4(),
        starter: Uuid::new_v4(),
    }
}
async fn gateway(server: &fixture::Server) -> (GatewayScope, McpGateway) {
    let (transport, host) =
        McpHttpTransport::connect_local_for_tests(options(server.endpoint.clone()))
            .await
            .unwrap_or_else(|_| panic!("fixture connection failed"));
    assert_eq!(host.available_definitions().len(), 1);
    let scope = scope();
    (scope, McpGateway::new(scope, host, transport).unwrap())
}

async fn dispatch(
    gateway: &McpGateway,
    scope: GatewayScope,
    id: &str,
    args: &serde_json::Value,
) -> GatewayOutcome {
    let name = "mcp__issues__resolve";
    let permit = gateway.reserve(scope, name).await.unwrap();
    gateway
        .dispatch(scope, Uuid::new_v4(), id, name, args, permit)
        .await
}

#[tokio::test]
async fn http_connect_requires_tls_outside_the_explicit_test_entrypoint() {
    let server = fixture::Server::start().await;
    assert!(
        McpHttpTransport::connect(options(server.endpoint.clone()))
            .await
            .is_err()
    );
    assert!(server.state.captured.lock().unwrap().is_empty());
    assert!(
        McpHttpTransport::connect_local_for_tests(options("http://192.0.2.1/mcp".into()))
            .await
            .is_err()
    );
    assert!(
        McpHttpTransport::connect_local_for_tests(options(format!(
            "{}?token=bad",
            server.endpoint
        )))
        .await
        .is_err()
    );
    assert!(server.state.captured.lock().unwrap().is_empty());
    server.close().await;
}

#[tokio::test]
async fn http_gateway_discovers_and_runs_json_and_sse_calls_with_session_headers() {
    let server = fixture::Server::start().await;
    let (scope, gateway) = gateway(&server).await;
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 0);
    for id in ["json", "sse"] {
        let result = dispatch(&gateway, scope, id, &json!({"id":id})).await;
        match result {
            GatewayOutcome::Completed { result, is_error } => {
                assert!(!is_error);
                assert_eq!(result["structuredContent"]["id"], id);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 2);
    let requests = server.state.captured.lock().unwrap().clone();
    assert_eq!(
        requests
            .iter()
            .map(|m| m["method"].as_str().unwrap())
            .collect::<Vec<_>>(),
        vec![
            "initialize",
            "notifications/initialized",
            "tools/list",
            "tools/call",
            "tools/call"
        ]
    );
    assert!(
        !requests
            .iter()
            .any(|m| m.to_string().contains(fixture::TOKEN))
    );
    server.close().await;
}

async fn rejected_call(id: &str) {
    let server = fixture::Server::start().await;
    let (scope, gateway) = gateway(&server).await;
    let args = json!({"id":id});
    assert!(matches!(
        dispatch(&gateway, scope, "first", &args).await,
        GatewayOutcome::Uncertain
    ));
    assert!(matches!(
        dispatch(&gateway, scope, "next", &args).await,
        GatewayOutcome::NotDispatched
    ));
    assert_eq!(
        server.state.calls.load(Ordering::SeqCst),
        1,
        "no automatic second dispatch"
    );
    assert_eq!(server.state.redirects.load(Ordering::SeqCst), 0);
    server.close().await;
}

#[tokio::test]
async fn http_gateway_fences_lost_response() {
    rejected_call("lost").await;
}
#[tokio::test]
async fn http_gateway_does_not_follow_redirects() {
    rejected_call("redirect").await;
}
#[tokio::test]
async fn http_gateway_refuses_a_secret_echo() {
    rejected_call("secret").await;
}
#[tokio::test]
async fn http_gateway_refuses_server_initiated_requests() {
    rejected_call("server_request").await;
}
#[tokio::test]
async fn http_gateway_refuses_session_id_echo() {
    rejected_call("session_secret").await;
}
#[tokio::test]
async fn http_gateway_refuses_oversized_response() {
    rejected_transport_response("large").await;
}
#[tokio::test]
async fn http_gateway_refuses_wrong_response_id() {
    rejected_transport_response("wrong_id").await;
}

async fn rejected_transport_response(id: &str) {
    let server = fixture::Server::start().await;
    let (transport, mut host) =
        McpHttpTransport::connect_local_for_tests(options(server.endpoint.clone()))
            .await
            .unwrap_or_else(|_| panic!("fixture connection failed"));
    let request = host
        .tool_call_request(
            "mcp__issues__resolve",
            json!({"id":id}).as_object().unwrap().clone(),
        )
        .unwrap();
    assert!(
        transport
            .send(&request.server, request.message)
            .await
            .is_err()
    );
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 1);
    server.close().await;
}
#[tokio::test]
async fn http_gateway_refuses_malformed_sse_notification() {
    rejected_call("bad_notification").await;
}

#[tokio::test]
async fn http_discovery_stops_on_pagination_limit() {
    let server = fixture::Server::start().await;
    server.state.list_mode.store(1, Ordering::SeqCst);
    assert!(
        McpHttpTransport::connect_local_for_tests(options(server.endpoint.clone()))
            .await
            .is_err()
    );
    assert_eq!(server.state.lists.load(Ordering::SeqCst), 32);
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 0);
    server.close().await;
}

#[tokio::test]
async fn http_discovery_has_a_total_deadline() {
    let server = fixture::Server::start().await;
    server.state.list_mode.store(3, Ordering::SeqCst);
    let mut opts = options(server.endpoint.clone());
    opts.timeout = Duration::from_millis(350);
    assert!(
        McpHttpTransport::connect_local_for_tests(opts)
            .await
            .is_err()
    );
    assert_eq!(server.state.calls.load(Ordering::SeqCst), 0);
    server.close().await;
}
