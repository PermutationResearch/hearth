#![cfg(feature = "mcp")]

use hearth_agent_tools::mcp_protocol::{McpClientSession, McpProtocolError};
use serde_json::{json, Map};

fn ready() -> McpClientSession {
    let mut session = McpClientSession::new("version", "client", "1").unwrap();
    let request = session.initialize_request().unwrap();
    session
        .accept_initialize(
            &json!({"jsonrpc":"2.0", "id":request["id"], "result":{"protocolVersion":"version"}}),
        )
        .unwrap();
    session.initialized_notification().unwrap();
    session
}

#[test]
fn malformed_tool_error_flag_is_rejected_without_consuming_the_request() {
    let mut session = ready();
    let request = session.tool_call_request("tool", Map::new()).unwrap();
    let id = &request["id"];
    let malformed = json!({"jsonrpc":"2.0", "id":id, "result":{"content":[], "isError":"true"}});
    assert!(matches!(
        session.accept_tool_call(&malformed),
        Err(McpProtocolError::MalformedResult(_))
    ));
    let corrected = json!({"jsonrpc":"2.0", "id":id, "result":{"content":[], "isError":true}});
    assert!(session.accept_tool_call(&corrected).unwrap().is_error);
}

#[test]
fn malformed_list_can_be_corrected_and_remote_errors_end_the_request() {
    let mut session = ready();
    let request = session.tools_list_request(None).unwrap();
    let id = &request["id"];
    assert!(session
        .accept_tools_list(&json!({"jsonrpc":"2.0", "id":id, "result":{}}))
        .is_err());
    assert!(session
        .accept_tools_list(&json!({"jsonrpc":"2.0", "id":id, "result":{"tools":[]}}))
        .is_ok());

    let request = session.tools_list_request(None).unwrap();
    assert!(matches!(
        session.accept_tools_list(
            &json!({"jsonrpc":"2.0", "id":request["id"], "error":{"code":-1,"message":"failed"}})
        ),
        Err(McpProtocolError::ErrorResponse { .. })
    ));
    assert!(session.tools_list_request(None).is_ok());
}
