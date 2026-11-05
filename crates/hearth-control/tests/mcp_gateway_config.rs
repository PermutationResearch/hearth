#![cfg(feature = "synthetic-provider")]

#[path = "support/mcp_http_fixture.rs"]
mod fixture;

use hearth_control::config::Config;
use hearth_control::threads::script_gateway::{GatewayOutcome, GatewayScope, ScriptGateway};
use serde_json::json;
use std::sync::atomic::Ordering;
use uuid::Uuid;

fn config(endpoint: &str, bearer_file: &std::path::Path, scope: GatewayScope) -> Config {
    toml::from_str(&format!(
        r#"state_dir = "/tmp/hearth-test"
database_url = "fixture"
[mcp_gateway]
server = "issues"
endpoint = {endpoint:?}
bearer_file = {path:?}
tools = ["resolve"]
team = "{team}"
machine = "{machine}"
starter = "{starter}"
"#,
        path = bearer_file.to_str().unwrap(),
        team = scope.team,
        machine = scope.machine,
        starter = scope.starter,
    ))
    .unwrap()
}

fn scope() -> GatewayScope {
    GatewayScope {
        team: Uuid::new_v4(),
        machine: Uuid::new_v4(),
        starter: Uuid::new_v4(),
    }
}

#[tokio::test]
async fn configured_gateway_loads_a_secret_and_enforces_the_exact_scope() {
    let server = fixture::Server::start().await;
    let file = std::env::temp_dir().join(format!("hearth-mcp-token-{}", Uuid::new_v4()));
    std::fs::write(&file, format!("{}\n", fixture::TOKEN)).unwrap();
    let scope = scope();
    let config = config(&server.endpoint, &file, scope);
    let settings = config.mcp_gateway.unwrap();
    assert!(!format!("{settings:?}").contains(&server.endpoint));
    let gateway = settings
        .connect_local_for_tests()
        .await
        .unwrap_or_else(|_| panic!("configuration failed"));
    std::fs::remove_file(&file).unwrap();
    let other = GatewayScope {
        starter: Uuid::new_v4(),
        ..scope
    };
    assert!(gateway.catalog(other).is_empty());
    assert_eq!(gateway.catalog(scope).len(), 1);
    let permit = gateway
        .reserve(scope, "mcp__issues__resolve")
        .await
        .unwrap();
    assert!(matches!(
        gateway
            .dispatch(
                scope,
                Uuid::new_v4(),
                "call",
                "mcp__issues__resolve",
                &json!({"id":"json"}),
                permit
            )
            .await,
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
            .any(|item| item.to_string().contains(fixture::TOKEN))
    );
    server.close().await;
}

#[tokio::test]
async fn configured_gateway_fails_before_connecting_if_secret_file_is_missing_or_too_large() {
    let server = fixture::Server::start().await;
    let file = std::env::temp_dir().join(format!("hearth-mcp-token-{}", Uuid::new_v4()));
    let settings = config(&server.endpoint, &file, scope())
        .mcp_gateway
        .unwrap();
    assert!(settings.connect_local_for_tests().await.is_err());
    std::fs::write(&file, vec![b'x'; 8195]).unwrap();
    assert!(settings.connect_local_for_tests().await.is_err());
    std::fs::remove_file(&file).unwrap();
    assert_eq!(server.state.requests.load(Ordering::SeqCst), 0);
    assert!(server.state.captured.lock().unwrap().is_empty());
    server.close().await;
}
