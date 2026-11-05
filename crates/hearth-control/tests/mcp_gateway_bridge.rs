#![cfg(feature = "script-exec")]
use hearth_agent_tools::mcp_config::{McpBuilder, McpServer};
use hearth_agent_tools::mcp_host::LazyMcpHost;
use hearth_control::threads::mcp_gateway::{McpGateway, McpTransport, McpTransportError};
use hearth_control::threads::script_gateway::{
    GatewayOutcome, GatewayPermit, GatewayScope, ScriptGateway,
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Default)]
struct FakeTransport {
    sent: Mutex<Vec<Value>>,
    fail: AtomicBool,
    calls: AtomicUsize,
}
#[async_trait::async_trait]
impl McpTransport for FakeTransport {
    async fn send(&self, server: &str, message: Value) -> Result<Value, McpTransportError> {
        assert_eq!(server, "issues");
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.sent.lock().unwrap().push(message.clone());
        if self.fail.load(Ordering::SeqCst) {
            return Err(McpTransportError);
        }
        Ok(
            json!({"jsonrpc":"2.0","id":message["id"],"result":{"content":[{"type":"text","text":"archived"}],"structuredContent":{"id":message["params"]["arguments"]["id"]},"_meta":{"trace":"retained"}}}),
        )
    }
}
fn host(schema: Value) -> LazyMcpHost {
    let servers = McpBuilder::default()
        .server("issues", McpServer::stdio("fixture"))
        .build()
        .unwrap();
    let mut host = LazyMcpHost::new(servers, "2025-06-18", "hearth", "1");
    let init = host.discover().unwrap().pop().unwrap();
    host.accept_initialize(
        "issues",
        &json!({"jsonrpc":"2.0","id":init.message["id"],"result":{"protocolVersion":"2025-06-18"}}),
    )
    .unwrap();
    let list = host.tools_list_request("issues", None).unwrap();
    host.accept_tools_page("issues",&json!({"jsonrpc":"2.0","id":list["id"],"result":{"tools":[{"name":"archive","description":"archive issue","inputSchema":schema}]}})).unwrap();
    host.search("mcp__issues__archive", Some(1)).unwrap();
    host
}
fn scope() -> GatewayScope {
    GatewayScope {
        team: Uuid::new_v4(),
        machine: Uuid::new_v4(),
        starter: Uuid::new_v4(),
    }
}
fn schema() -> Value {
    json!({"type":"object","properties":{"id":{"type":"string"}},"required":["id"],"additionalProperties":false})
}

#[test]
fn required_untyped_mcp_argument_appears_in_agent_types_and_is_enforced() {
    let scope = scope();
    let gateway = McpGateway::new(
        scope,
        host(json!({"type":"object", "required":["id"]})),
        Arc::new(FakeTransport::default()),
    )
    .unwrap();
    let definitions = gateway.catalog(scope);
    let types = hearth_agent_tools::mcp_types::generate_tool_types(&definitions).unwrap();
    assert!(types.contains("\"id\": unknown;"), "{types}");
    assert!(!gateway.validate(scope, "mcp__issues__archive", &json!({})));
    assert!(gateway.validate(scope, "mcp__issues__archive", &json!({"id":"123"})));
}

async fn call(
    bridge: &McpGateway,
    scope: GatewayScope,
    id: &str,
    arguments: &Value,
) -> GatewayOutcome {
    let name = "mcp__issues__archive";
    let Some(permit) = bridge.reserve(scope, name).await else {
        return GatewayOutcome::NotDispatched;
    };
    bridge
        .dispatch(scope, Uuid::new_v4(), id, name, arguments, permit)
        .await
}

#[derive(Default)]
struct PausedTransport {
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
    calls: AtomicUsize,
}

#[async_trait::async_trait]
impl McpTransport for PausedTransport {
    async fn send(&self, _server: &str, message: Value) -> Result<Value, McpTransportError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            self.started.notify_one();
            self.release.notified().await;
        }
        Ok(json!({"jsonrpc":"2.0", "id":message["id"], "result":{"content":[]}}))
    }
}

#[tokio::test]
async fn concurrent_calls_wait_for_the_protocol_session() {
    let scope = scope();
    let transport = Arc::new(PausedTransport::default());
    let bridge = Arc::new(McpGateway::new(scope, host(schema()), transport.clone()).unwrap());
    let first_bridge = bridge.clone();
    let first =
        tokio::spawn(async move { call(&first_bridge, scope, "first", &json!({"id":"1"})).await });
    transport.started.notified().await;
    let args = json!({"id":"2"});
    let mut second = Box::pin(call(&bridge, scope, "second", &args));
    let early = futures_util::poll!(second.as_mut());
    transport.release.notify_one();
    let first_result = first.await.unwrap();
    let second_result = match early {
        std::task::Poll::Ready(result) => result,
        std::task::Poll::Pending => second.await,
    };
    assert!(matches!(first_result, GatewayOutcome::Completed { .. }));
    assert!(
        matches!(second_result, GatewayOutcome::Completed { .. }),
        "second call was {second_result:?}"
    );
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn cancelling_a_queued_reservation_does_not_dispatch_it() {
    let scope = scope();
    let transport = Arc::new(PausedTransport::default());
    let bridge = Arc::new(McpGateway::new(scope, host(schema()), transport.clone()).unwrap());
    let first_bridge = bridge.clone();
    let first =
        tokio::spawn(async move { call(&first_bridge, scope, "first", &json!({"id":"1"})).await });
    transport.started.notified().await;
    let args = json!({"id":"2"});
    let mut queued = Box::pin(call(&bridge, scope, "queued", &args));
    let waiting = futures_util::poll!(queued.as_mut()).is_pending();
    drop(queued);
    transport.release.notify_one();
    let first_result = first.await.unwrap();
    let next = call(&bridge, scope, "next", &json!({"id":"3"})).await;
    assert!(waiting, "second call must wait before dispatch");
    assert!(matches!(first_result, GatewayOutcome::Completed { .. }));
    assert!(matches!(next, GatewayOutcome::Completed { .. }));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn bridge_validates_scope_and_schema_and_preserves_mcp_result() {
    let scope = scope();
    let transport = Arc::new(FakeTransport::default());
    let bridge = McpGateway::new(scope, host(schema()), transport.clone()).unwrap();
    let other = GatewayScope {
        starter: Uuid::new_v4(),
        ..scope
    };
    assert!(bridge.catalog(other).is_empty());
    assert!(!bridge.validate(other, "mcp__issues__archive", &json!({"id":"1"})));
    assert!(!bridge.validate(scope, "mcp__issues__archive", &json!({"id":1})));
    assert!(matches!(
        call(&bridge, scope, "bad", &json!({"id":1})).await,
        GatewayOutcome::NotDispatched
    ));
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    let result = call(&bridge, scope, "good", &json!({"id":"1"})).await;
    match result {
        GatewayOutcome::Completed { result, is_error } => {
            assert!(!is_error);
            assert_eq!(result["structuredContent"]["id"], "1");
            assert_eq!(result["_meta"]["trace"], "retained");
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        transport.sent.lock().unwrap()[0]["params"],
        json!({"name":"archive","arguments":{"id":"1"}})
    );
}

#[tokio::test]
async fn bridge_fences_a_session_after_an_uncertain_transport_failure() {
    let scope = scope();
    let transport = Arc::new(FakeTransport::default());
    transport.fail.store(true, Ordering::SeqCst);
    let bridge = McpGateway::new(scope, host(schema()), transport.clone()).unwrap();
    let args = json!({"id":"1"});
    assert!(matches!(
        call(&bridge, scope, "first", &args).await,
        GatewayOutcome::Uncertain
    ));
    transport.fail.store(false, Ordering::SeqCst);
    assert!(matches!(
        call(&bridge, scope, "second", &args).await,
        GatewayOutcome::NotDispatched
    ));
    assert_eq!(
        transport.calls.load(Ordering::SeqCst),
        1,
        "uncertain call must not be sent again"
    );
}

#[tokio::test]
async fn bridge_refuses_an_unbound_or_foreign_reservation() {
    let scope = scope();
    let transport = Arc::new(FakeTransport::default());
    let bridge = McpGateway::new(scope, host(schema()), transport.clone()).unwrap();
    let other = McpGateway::new(scope, host(schema()), Arc::new(FakeTransport::default())).unwrap();
    let name = "mcp__issues__archive";
    let foreign = other.reserve(scope, name).await.unwrap();
    for permit in [GatewayPermit::new(()), foreign] {
        let outcome = bridge
            .dispatch(
                scope,
                Uuid::new_v4(),
                "call",
                name,
                &json!({"id":"1"}),
                permit,
            )
            .await;
        assert!(matches!(outcome, GatewayOutcome::NotDispatched));
    }
    assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
}

#[test]
fn bridge_rejects_unusable_schema_at_construction() {
    let bad =
        json!({"type":"object","properties":{"id":{"$ref":"https://example.invalid/schema"}}});
    assert!(McpGateway::new(scope(), host(bad), Arc::new(FakeTransport::default())).is_err());
}
