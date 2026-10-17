#![cfg(feature = "schema")]

//! Behavioral tests: #[tool] expansion (schema derivation, decode, execute,
//! error paths) and registry build-time validation.

use hearth_agent_tools::{
    tool, Tool, ToolContext, ToolDefinition, ToolExecution, ToolInput, Tools, ToolsBuildError,
    MAX_MODEL_VISIBLE_TOOLS,
};
use serde_json::json;

struct NamedTool(String);

#[async_trait::async_trait]
impl Tool for NamedTool {
    fn name(&self) -> &str {
        &self.0
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition::function(
            self.0.clone(),
            "Constitutional ceiling fixture",
            json!({ "type": "object", "properties": {} }),
        )
    }

    async fn execute(&self, _input: ToolInput, _context: ToolContext<'_>) -> ToolExecution {
        ToolExecution::text("ok")
    }
}

#[tool(description = "Adds two integers.")]
async fn add(a: i64, b: i64) -> Result<i64, String> {
    Ok(a + b)
}

#[tool(description = "Greets someone.", name = "greeter")]
async fn greet(name: String, excited: Option<bool>) -> Result<String, String> {
    if name.is_empty() {
        return Err("name must not be empty".to_owned());
    }
    Ok(if excited.unwrap_or(false) {
        format!("Hello, {name}!")
    } else {
        format!("Hello, {name}.")
    })
}

fn context<'a>() -> ToolContext<'a> {
    ToolContext {
        session_id: "s",
        call_id: "c",
    }
}

#[tokio::test]
async fn macro_derives_schema_from_fn_signature() {
    let definition = add.definition();
    assert_eq!(definition.name, "add");
    assert_eq!(definition.description, "Adds two integers.");
    let schema = &definition.parameters;
    assert_eq!(schema["properties"]["a"]["type"], "integer");
    assert_eq!(schema["properties"]["b"]["type"], "integer");
    let required: Vec<&str> = schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert_eq!(required, vec!["a", "b"]);
    // deny_unknown_fields surfaces as additionalProperties: false.
    assert_eq!(schema["additionalProperties"], false);
    // Output schema derived from the Result Ok type.
    assert!(definition.output_schema.is_some());
}

#[tokio::test]
async fn optional_args_are_not_required_and_name_override_works() {
    let definition = greet.definition();
    assert_eq!(definition.name, "greeter");
    let required: Vec<&str> = definition.parameters["required"]
        .as_array()
        .map(|values| values.iter().filter_map(|value| value.as_str()).collect())
        .unwrap_or_default();
    assert!(required.contains(&"name"));
    assert!(!required.contains(&"excited"));
}

#[tokio::test]
async fn execute_decodes_awaits_and_serializes() {
    let input = ToolInput::function(&json!({"a": 20, "b": 22})).unwrap();
    let execution = add.execute(input, context()).await;
    assert!(execution.success());
    assert_eq!(execution.output, "42");
}

#[tokio::test]
async fn unknown_fields_and_bad_types_are_decode_errors_not_panics() {
    for bad in [json!({"a": 1, "b": 2, "c": 3}), json!({"a": "one", "b": 2})] {
        let input = ToolInput::function(&bad).unwrap();
        let execution = add.execute(input, context()).await;
        assert!(!execution.success(), "accepted: {bad}");
        assert!(execution.output.contains("invalid tool arguments"));
    }
}

#[tokio::test]
async fn handler_errors_become_failed_executions() {
    let input = ToolInput::function(&json!({"name": ""})).unwrap();
    let execution = greet.execute(input, context()).await;
    assert!(!execution.success());
    assert_eq!(execution.output, "name must not be empty");
}

#[tokio::test]
async fn freeform_input_to_a_function_tool_fails_closed() {
    let execution = add
        .execute(ToolInput::Freeform("2+2".to_owned()), context())
        .await;
    assert!(!execution.success());
}

#[test]
fn registry_validates_names_at_build_time() {
    let tools = Tools::builder()
        .without_defaults()
        .tool(add)
        .tool(greet)
        .build()
        .unwrap();
    assert_eq!(tools.len(), 2);
    assert!(tools.get("add").is_some());
    assert!(tools.get("greeter").is_some());
    assert!(tools.get("greet").is_none());

    let duplicate = Tools::builder().tool(add).tool(add).build();
    assert!(matches!(duplicate, Err(ToolsBuildError::DuplicateName(name)) if &*name == "add"));
}

#[test]
fn harness_constitution_registry_rejects_more_than_forty_model_visible_tools() {
    let mut builder = Tools::builder();
    for index in 0..=MAX_MODEL_VISIBLE_TOOLS {
        builder = builder.tool(NamedTool(format!("tool_{index}")));
    }
    let result = builder.build();
    assert!(matches!(
        result,
        Err(ToolsBuildError::TooManyTools {
            registered: 41,
            maximum: 40
        })
    ));
}

#[tool(description = "Reads a file.", compaction = "rerun")]
async fn rerunnable_read(path: String) -> Result<String, String> {
    Ok(path)
}

#[tool(description = "Writes a file.", compaction = "pinned")]
async fn pinned_write(path: String) -> Result<String, String> {
    Ok(path)
}

#[tokio::test]
async fn compaction_attribute_round_trips_into_the_definition_but_not_the_wire() {
    let read = rerunnable_read.definition();
    assert_eq!(
        read.compaction,
        Some(hearth_agent_tools::ToolCompaction::RERUNNABLE)
    );
    let write = pinned_write.definition();
    assert_eq!(
        write.compaction,
        Some(hearth_agent_tools::ToolCompaction::PINNED)
    );
    assert_eq!(
        add.definition().compaction,
        None,
        "undeclared tools carry no policy"
    );
    // The serialized definition (what the provider sees) never mentions it.
    let wire = serde_json::to_value(&read).unwrap();
    assert!(wire.get("compaction").is_none());
    assert_eq!(wire["name"], "rerunnable_read");
}
