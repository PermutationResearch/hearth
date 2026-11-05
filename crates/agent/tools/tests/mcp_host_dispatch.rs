#![cfg(feature = "mcp")]

use hearth_agent_tools::mcp_config::{McpBuilder, McpServer};
use hearth_agent_tools::mcp_host::{LazyMcpHost, McpHostError};
use serde_json::{json, Map};

fn discovered() -> LazyMcpHost {
    let servers = McpBuilder::default()
        .server("one", McpServer::stdio("fixture"))
        .server("two", McpServer::stdio("fixture"))
        .build()
        .unwrap();
    let mut host = LazyMcpHost::new(servers, "2025-06-18", "test", "1");
    for request in host.discover().unwrap() {
        let server = request.server;
        host.accept_initialize(&server, &json!({"jsonrpc":"2.0", "id":request.message["id"], "result":{"protocolVersion":"2025-06-18"}})).unwrap();
        let list = host.tools_list_request(&server, None).unwrap();
        host.accept_tools_page(&server, &json!({"jsonrpc":"2.0", "id":list["id"], "result":{"tools":[{"name":"lookup", "description":"lookup", "inputSchema":{"type":"object"}}]}})).unwrap();
    }
    host
}

#[test]
fn only_activated_canonical_tool_can_be_prepared_on_its_own_server() {
    let mut host = discovered();
    assert!(matches!(
        host.tool_call_request("mcp__one__lookup", Map::new()),
        Err(McpHostError::ToolNotActive(_))
    ));
    host.search("mcp__one__lookup", Some(1)).unwrap();
    assert!(matches!(
        host.tool_call_request("mcp__two__lookup", Map::new()),
        Err(McpHostError::ToolNotActive(_))
    ));
    let request = host
        .tool_call_request(
            "mcp__one__lookup",
            json!({"query":"open"}).as_object().unwrap().clone(),
        )
        .unwrap();
    assert_eq!(request.server, "one");
    assert_eq!(request.message["method"], "tools/call");
    assert_eq!(
        request.message["params"],
        json!({"name":"lookup", "arguments":{"query":"open"}})
    );
    assert!(
        host.tool_call_request("mcp__one__lookup", Map::new())
            .is_err(),
        "one session cannot have two in-flight calls"
    );
    let result = json!({"content":[{"type":"text","text":"found"}], "structuredContent":{"count":1}, "_meta":{"trace":"kept"}});
    let response = json!({"jsonrpc":"2.0", "id":request.message["id"], "result":result});
    assert!(
        host.accept_tool_call("two", &response).is_err(),
        "another server cannot consume the reply"
    );
    let wrong_id = json!({"jsonrpc":"2.0", "id":99999, "result":result});
    assert!(
        host.accept_tool_call("one", &wrong_id).is_err(),
        "a wrong id cannot consume the reply"
    );
    let accepted = host.accept_tool_call("one", &response).unwrap();
    assert_eq!(accepted.raw, result);
    assert_eq!(accepted.parsed.text, "found");
    assert_eq!(accepted.parsed.structured_content, Some(json!({"count":1})));
    assert!(!accepted.parsed.is_error);
    assert!(
        host.accept_tool_call("one", &response).is_err(),
        "a reply cannot be consumed twice"
    );
}

fn host_for_schema(schema: serde_json::Value) -> LazyMcpHost {
    let servers = McpBuilder::default()
        .server("schema", McpServer::stdio("fixture"))
        .build()
        .unwrap();
    let mut host = LazyMcpHost::new(servers, "2025-06-18", "test", "1");
    let init = host.discover().unwrap().pop().unwrap();
    host.accept_initialize("schema", &json!({"jsonrpc":"2.0", "id":init.message["id"], "result":{"protocolVersion":"2025-06-18"}})).unwrap();
    let list = host.tools_list_request("schema", None).unwrap();
    host.accept_tools_page("schema", &json!({"jsonrpc":"2.0", "id":list["id"], "result":{"tools":[{"name":"run", "description":"run", "inputSchema":schema}]}})).unwrap();
    host.search("mcp__schema__run", Some(1)).unwrap();
    host
}

#[test]
fn schema_validation_refuses_invalid_arguments_before_consuming_session() {
    let mut host = host_for_schema(json!({"type":"object", "properties":{
        "mode":{"enum":["safe","fast"]}, "count":{"type":"integer","minimum":1,"maximum":10}
    }, "required":["mode","count"], "additionalProperties":false}));
    for args in [
        json!({"mode":"safe"}),
        json!({"mode":"unsafe","count":1}),
        json!({"mode":"safe","count":11}),
        json!({"mode":"safe","count":1,"extra":true}),
    ] {
        assert!(matches!(
            host.tool_call_request("mcp__schema__run", args.as_object().unwrap().clone()),
            Err(McpHostError::InvalidArguments)
        ));
    }
    let request = host
        .tool_call_request(
            "mcp__schema__run",
            json!({"mode":"fast","count":2})
                .as_object()
                .unwrap()
                .clone(),
        )
        .unwrap();
    assert_eq!(
        request.message["params"]["arguments"],
        json!({"mode":"fast","count":2})
    );
}

#[test]
fn schema_validation_resolves_local_refs_and_refuses_external_refs() {
    let local = json!({"type":"object", "properties":{"count":{"$ref":"#/$defs/count"}}, "required":["count"], "$defs":{"count":{"type":"integer","minimum":1}}});
    let mut host = host_for_schema(local);
    assert!(matches!(
        host.validate_tool_arguments("mcp__schema__run", json!({"count":0}).as_object().unwrap()),
        Err(McpHostError::InvalidArguments)
    ));
    assert!(host
        .validate_tool_arguments("mcp__schema__run", json!({"count":1}).as_object().unwrap())
        .is_ok());
    for reference in ["https://example.invalid/schema", "file:///etc/passwd"] {
        let mut host =
            host_for_schema(json!({"type":"object", "properties":{"x":{"$ref":reference}}}));
        assert!(matches!(
            host.tool_call_request("mcp__schema__run", Map::new()),
            Err(McpHostError::InvalidInputSchema)
        ));
    }
}

#[test]
fn schema_validation_rejects_unsupported_backtracking_patterns_even_under_not() {
    let mut host =
        host_for_schema(json!({"type":"object", "properties":{"x":{"not":{"pattern":"(?=a)a"}}}}));
    assert!(matches!(
        host.tool_call_request(
            "mcp__schema__run",
            json!({"x":"a"}).as_object().unwrap().clone()
        ),
        Err(McpHostError::InvalidInputSchema)
    ));
}

#[test]
fn schema_validation_enforces_composition_and_conditionals() {
    let schema = json!({"type":"object", "properties":{"kind":{"enum":["issue","person"]},"id":{"type":"integer"},"email":{"type":"string"}},
        "required":["kind"], "if":{"properties":{"kind":{"const":"issue"}}},
        "then":{"required":["id"],"not":{"required":["email"]}},
        "else":{"required":["email"],"not":{"required":["id"]}}, "additionalProperties":false});
    let mut host = host_for_schema(schema);
    for bad in [
        json!({"kind":"issue"}),
        json!({"kind":"person","id":2}),
        json!({"kind":"issue","id":1,"email":"x"}),
    ] {
        assert!(matches!(
            host.validate_tool_arguments("mcp__schema__run", bad.as_object().unwrap()),
            Err(McpHostError::InvalidArguments)
        ));
    }
    assert!(host
        .validate_tool_arguments(
            "mcp__schema__run",
            json!({"kind":"issue","id":1}).as_object().unwrap()
        )
        .is_ok());
    assert!(host
        .validate_tool_arguments(
            "mcp__schema__run",
            json!({"kind":"person","email":"x"}).as_object().unwrap()
        )
        .is_ok());
}

#[test]
fn schema_validation_rejects_oversized_tool_schema() {
    let mut host = host_for_schema(json!({"type":"object", "description":"x".repeat(1024 * 1024)}));
    assert!(matches!(
        host.tool_call_request("mcp__schema__run", Map::new()),
        Err(McpHostError::InvalidInputSchema)
    ));
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config {
        cases: 256,
        rng_seed: proptest::test_runner::RngSeed::Fixed(384529),
        ..proptest::test_runner::Config::default()
    })]
    #[test]
    fn schema_range_matches_an_independent_rust_model(value in -1000_i64..=1000, extra in proptest::bool::ANY) {
        let mut host = host_for_schema(json!({"type":"object", "properties":{"count":{"type":"integer","minimum":-5,"maximum":5}}, "required":["count"], "additionalProperties":false}));
        let mut args = json!({"count":value}).as_object().unwrap().clone();
        if extra { args.insert("extra".into(), json!(true)); }
        let actual = host.validate_tool_arguments("mcp__schema__run", &args).is_ok();
        proptest::prop_assert_eq!(actual, (-5..=5).contains(&value) && !extra);
    }
}

#[test]
fn schema_validation_defaults_to_2020_12_and_honors_explicit_drafts() {
    let mut modern = host_for_schema(json!({"type":"object", "dependentRequired":{"a":["b"]}}));
    assert!(matches!(
        modern.validate_tool_arguments("mcp__schema__run", json!({"a":1}).as_object().unwrap()),
        Err(McpHostError::InvalidArguments)
    ));
    assert!(modern
        .validate_tool_arguments(
            "mcp__schema__run",
            json!({"a":1,"b":2}).as_object().unwrap()
        )
        .is_ok());
    let mut older = host_for_schema(
        json!({"$schema":"http://json-schema.org/draft-07/schema#", "type":"object", "dependencies":{"a":["b"]}}),
    );
    assert!(matches!(
        older.validate_tool_arguments("mcp__schema__run", json!({"a":1}).as_object().unwrap()),
        Err(McpHostError::InvalidArguments)
    ));
    assert!(older
        .validate_tool_arguments(
            "mcp__schema__run",
            json!({"a":1,"b":2}).as_object().unwrap()
        )
        .is_ok());
}
