//! The whole lifted agent loop against the scripted server over HTTP: the
//! model asks for a tool, the loop runs it, sends the result back, and the
//! model's answer ends the turn.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use hearth_agent_provider_http::{
    AnthropicConfig, AnthropicModel, OpenAiCompatibleConfig, OpenAiCompatibleModel,
};
use hearth_agent_runtime::spawn_agent;
use hearth_agent_tools::{ToolExecution, Tools, tool};
use hearth_agent_transport::{
    DurableTurnCursor, ProviderToolCall, ProviderTurnExecutor, RecoveryCapability, ToolAdmission,
    ToolExecutionJournal, TraceContext,
};
use hearth_testmodel::{Reply, ScriptedModel};
use serde_json::json;

#[tool(description = "Doubles an integer.")]
async fn double(value: i64) -> Result<i64, String> {
    Ok(value * 2)
}

/// The chain refuses to run tools without a durable execution journal (the
/// seam Hearth's thread journal implements). This one lives in memory and
/// records what it was asked.
#[derive(Default)]
struct MemoryJournal {
    admitted: Mutex<Vec<String>>,
    completed: Mutex<Vec<(String, String)>>,
}

#[async_trait::async_trait]
impl ToolExecutionJournal for MemoryJournal {
    async fn admit(
        &self,
        _session: &str,
        _turn: u64,
        call: &ProviderToolCall,
        _trace: &TraceContext,
    ) -> Result<ToolAdmission, String> {
        self.admitted.lock().unwrap().push(call.id.clone());
        Ok(ToolAdmission::Execute)
    }

    async fn complete(
        &self,
        _session: &str,
        _turn: u64,
        call: &ProviderToolCall,
        result: &ToolExecution,
        _trace: &TraceContext,
    ) -> Result<(), String> {
        self.completed
            .lock()
            .unwrap()
            .push((call.id.clone(), format!("{result:?}")));
        Ok(())
    }
}

fn check_journal(journal: &MemoryJournal) {
    assert_eq!(
        *journal.admitted.lock().unwrap(),
        ["call-1"],
        "admitted once, before running"
    );
    let completed = journal.completed.lock().unwrap();
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].0, "call-1");
    assert!(
        completed[0].1.contains("42"),
        "the result is journaled: {}",
        completed[0].1
    );
}

fn script() -> Vec<Reply> {
    vec![
        Reply::tool("call-1", "double", json!({"value": 21})).expecting("what is 21 doubled"),
        // The second request must carry the tool's result.
        Reply::text("21 doubled is 42.").expecting("42"),
    ]
}

#[tokio::test]
async fn the_loop_runs_a_tool_over_the_openai_wire() {
    let server = ScriptedModel::start(script()).await.unwrap();
    let journal = Arc::new(MemoryJournal::default());
    let model = OpenAiCompatibleModel::new(OpenAiCompatibleConfig::new(
        server.base_url(),
        "local-model",
        Duration::from_secs(5),
    ))
    .unwrap();
    let executor = ProviderTurnExecutor::new(
        model,
        RecoveryCapability::ReconcileOnly,
        DurableTurnCursor::fresh(),
    )
    .deferred_tool_discovery(false)
    .tools(Tools::builder().tool(double).build().unwrap())
    .tool_journal(journal.clone());
    let (agent, _events) = spawn_agent(executor).unwrap();

    let result = agent
        .prompt("what is 21 doubled?")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();

    assert_eq!(result.final_message, "21 doubled is 42.");
    check_journal(&journal);
    let requests = server.requests();
    assert_eq!(requests.len(), 2, "one model call per step");
    assert_eq!(
        requests[0].body["tools"][0]["function"]["name"], "double",
        "the tool is offered"
    );
    let messages = requests[1].body["messages"].as_array().unwrap();
    let result_message = messages
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("the tool result goes back to the model");
    assert_eq!(result_message["tool_call_id"], "call-1");
    assert!(
        result_message["content"].as_str().unwrap().contains("42"),
        "{result_message}"
    );
}

#[tokio::test]
async fn the_loop_runs_a_tool_over_the_anthropic_wire() {
    let server = ScriptedModel::start(script()).await.unwrap();
    let journal = Arc::new(MemoryJournal::default());
    let model = AnthropicModel::new(AnthropicConfig::new(
        server.base_url(),
        "test-key",
        "claude-test",
        Duration::from_secs(5),
    ))
    .unwrap();
    let executor = ProviderTurnExecutor::new(
        model,
        RecoveryCapability::ReconcileOnly,
        DurableTurnCursor::fresh(),
    )
    .deferred_tool_discovery(false)
    .tools(Tools::builder().tool(double).build().unwrap())
    .tool_journal(journal.clone());
    let (agent, _events) = spawn_agent(executor).unwrap();

    let result = agent
        .prompt("what is 21 doubled?")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();

    assert_eq!(result.final_message, "21 doubled is 42.");
    check_journal(&journal);
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let messages = requests[1].body["messages"].as_array().unwrap();
    let tool_result = messages
        .iter()
        .flat_map(|m| m["content"].as_array().cloned().unwrap_or_default())
        .find(|block| block["type"] == "tool_result")
        .expect("the tool result goes back as a tool_result block");
    assert_eq!(tool_result["tool_use_id"], "call-1");
}
