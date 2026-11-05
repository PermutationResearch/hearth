#![cfg(feature = "mcp")]
use hearth_agent_tools::mcp_types::{generate_tool_types, DeclarationError};
use hearth_agent_tools::ToolDefinition;
use serde_json::{json, Value};

fn tool(name: &str, input: Value, output: Option<Value>) -> ToolDefinition {
    let mut definition = ToolDefinition::function(name, "", input);
    definition.output_schema = output;
    definition
}

#[test]
fn nested_schema_and_optional_fields_become_tool_types() {
    let declaration = generate_tool_types(&[tool("search", json!({"type":"object", "properties":{"query":{"type":"string"}, "limit":{"type":"integer"}}, "required":["query"], "additionalProperties":false}), Some(json!({"type":"object", "properties":{"rows":{"type":"array", "items":{"type":"string"}}}, "required":["rows"], "additionalProperties":false})))]).unwrap();
    assert_eq!(declaration, "declare const tools: {\n  readonly \"search\": (input: { \"limit\"?: number; \"query\": string; }) => Promise<{ \"rows\": Array<string>; }>;\n};\n");
}

#[test]
fn required_keys_without_property_schemas_are_still_required() {
    let definition = tool(
        "lookup",
        json!({"type":"object", "properties":{"query":{"type":"string"}}, "required":["id", "query"]}),
        None,
    );
    let declaration = generate_tool_types(&[definition]).unwrap();
    assert!(declaration.contains("\"id\": unknown;"), "{declaration}");
    assert!(declaration.contains("\"query\": string;"), "{declaration}");
}

#[test]
fn tool_and_property_names_are_escaped_and_unknown_output_is_explicit() {
    let declaration = generate_tool_types(&[tool("x\"; evil() //", json!({"type":"object", "properties":{"line\nname":{"enum":["a", "b"]}}, "additionalProperties":false}), None)]).unwrap();
    assert_eq!(declaration, "declare const tools: {\n  readonly \"x\\\"; evil() //\": (input: { \"line\\nname\"?: \"a\" | \"b\"; }) => Promise<unknown>;\n};\n");
}

#[test]
fn unresolved_references_and_duplicate_names_fail_safely() {
    let item = tool("search", json!({"$ref":"#/definitions/Search"}), None);
    assert!(generate_tool_types(std::slice::from_ref(&item))
        .unwrap()
        .contains("(input: unknown)"));
    assert_eq!(
        generate_tool_types(&[item.clone(), item]).unwrap_err(),
        DeclarationError::DuplicateName
    );
}

#[test]
fn complex_schemas_are_bounded_even_with_boolean_variants() {
    let item = tool("search", json!({"anyOf": vec![true; 16_385]}), None);
    assert!(
        matches!(
            generate_tool_types(&[item]),
            Err(DeclarationError::SchemaTooComplex)
        ),
        "a large boolean union must be rejected"
    );
}

#[test]
fn union_and_nullable_schemas_render_as_unions() {
    let item = tool(
        "search",
        json!({"type": ["string", "null"]}),
        Some(json!({"anyOf":[{"const":"ok"},{"type":"number"}]})),
    );
    assert_eq!(generate_tool_types(&[item]).unwrap(), "declare const tools: {\n  readonly \"search\": (input: string | null) => Promise<(\"ok\") | (number)>;\n};\n");
}
