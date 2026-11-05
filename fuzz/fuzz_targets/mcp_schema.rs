#![no_main]
use hearth_agent_tools::mcp_config::{McpBuilder, McpServer};
use hearth_agent_tools::mcp_host::LazyMcpHost;
use libfuzzer_sys::fuzz_target;
use serde_json::{json, Value};

fuzz_target!(|bytes: &[u8]| {
    if bytes.len() > 4096 {
        return;
    }
    let Ok(input) = serde_json::from_slice::<Value>(bytes) else {
        return;
    };
    let (Some(schema), Some(args)) = (
        input.get("schema").and_then(Value::as_object),
        input.get("args").and_then(Value::as_object),
    ) else {
        return;
    };
    let servers = McpBuilder::default()
        .server("fuzz", McpServer::stdio("fixture"))
        .build()
        .unwrap();
    let mut host = LazyMcpHost::new(servers, "2025-06-18", "fuzz", "1");
    let init = host.discover().unwrap().pop().unwrap();
    host.accept_initialize("fuzz", &json!({"jsonrpc":"2.0", "id":init.message["id"], "result":{"protocolVersion":"2025-06-18"}})).unwrap();
    let list = host.tools_list_request("fuzz", None).unwrap();
    host.accept_tools_page("fuzz", &json!({"jsonrpc":"2.0", "id":list["id"], "result":{"tools":[{"name":"run", "inputSchema":schema}]}})).unwrap();
    host.search("mcp__fuzz__run", Some(1)).unwrap();
    let validated = host.validate_tool_arguments("mcp__fuzz__run", args);
    let prepared = host.tool_call_request("mcp__fuzz__run", args.clone());
    assert_eq!(
        validated.is_ok(),
        prepared.is_ok(),
        "validation and request admission must agree"
    );
    if let Ok(request) = prepared {
        assert_eq!(request.server, "fuzz");
        assert_eq!(
            request.message["params"]["arguments"],
            Value::Object(args.clone())
        );
        let id = request.message["id"].as_u64().unwrap();
        let wrong = json!({"jsonrpc":"2.0", "id":id + 1,
            "result":input.get("result").cloned().unwrap_or_else(|| json!({"content":[]}))});
        assert!(host.accept_tool_call("fuzz", &wrong).is_err());
        let valid = json!({"jsonrpc":"2.0", "id":id, "result":{"content":[]}});
        assert!(
            host.accept_tool_call("fuzz", &valid).is_ok(),
            "a mismatched reply must not consume the pending call"
        );
    }
});
