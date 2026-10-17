//! Per-tool microcompaction through the real executor loop: a tool that
//! declares its outputs re-runnable sees its stale output stubbed before a
//! later model call; an undeclared tool's output is left alone.

use std::sync::Arc;

use hearth_agent_context::{MicrocompactionPolicy, MICROCOMPACTED_OUTPUT_PREFIX};
use hearth_agent_runtime::spawn_agent;
use hearth_agent_tools::{Tool, ToolCompaction, ToolContext, ToolExecution, ToolInput, Tools};
use hearth_agent_transport::RecoveryCapability;

use super::{executor, ok, tool_call, RecordingToolJournal, ScriptedProvider};

struct BigOutput {
    name: &'static str,
    compaction: Option<ToolCompaction>,
}

#[async_trait::async_trait]
impl Tool for BigOutput {
    fn name(&self) -> &str {
        self.name
    }

    fn definition(&self) -> hearth_agent_tools::ToolDefinition {
        let definition = hearth_agent_tools::ToolDefinition::function(
            self.name,
            "Returns a large output.",
            serde_json::json!({"type": "object"}),
        );
        match self.compaction {
            Some(compaction) => definition.with_compaction(compaction),
            None => definition,
        }
    }

    async fn execute(&self, _input: ToolInput, context: ToolContext<'_>) -> ToolExecution {
        ToolExecution::text(format!("{}:{}", context.call_id, "y".repeat(3_000)))
    }
}

#[tokio::test]
async fn microcompaction_stubs_stale_clearable_outputs_before_a_later_model_call() {
    // Turn 1: clearable c1 + pinned c2; turn 2: nothing; turn 3: model sees
    // c1 stubbed and c2 intact.
    let provider = ScriptedProvider::new(vec![
        tool_call("c1", "clearable_read", "{}"),
        tool_call("c2", "pinned_write", "{}"),
        ok("turn 1 done"),
        ok("turn 2 done"),
        ok("turn 3 done"),
    ]);
    let tools = Tools::builder()
        .tool(BigOutput {
            name: "clearable_read",
            compaction: Some(ToolCompaction::RERUNNABLE),
        })
        .tool(BigOutput {
            name: "pinned_write",
            compaction: None,
        })
        .build()
        .unwrap();
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(Arc::new(RecordingToolJournal::default()))
        .microcompaction(MicrocompactionPolicy {
            min_age_turns: 2,
            min_output_bytes: 512,
        });
    let (agent, _events) = spawn_agent(executor).unwrap();

    for prompt in ["one", "two", "three"] {
        agent.prompt(prompt).await.unwrap().result().await.unwrap();
    }

    let seen = provider.seen();
    let third_turn = &seen[4].2;
    let c1 = third_turn
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("c1"))
        .expect("c1 output present");
    assert!(
        c1.content.starts_with(MICROCOMPACTED_OUTPUT_PREFIX),
        "stale clearable output is stubbed: {}",
        &c1.content[..80.min(c1.content.len())]
    );
    assert!(c1.content.contains("restore=re_run"));
    let c2 = third_turn
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("c2"))
        .expect("c2 output present");
    assert!(c2.content.starts_with("c2:"), "undeclared output untouched");

    // Turn 2 was too recent for c1 to be cleared (age 1 < min_age_turns 2).
    let second_turn = &seen[3].2;
    let c1_then = second_turn
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("c1"))
        .unwrap();
    assert!(c1_then.content.starts_with("c1:"));
}

#[tokio::test]
async fn without_a_policy_nothing_is_cleared() {
    let provider = ScriptedProvider::new(vec![
        tool_call("c1", "clearable_read", "{}"),
        ok("turn 1 done"),
        ok("turn 2 done"),
        ok("turn 3 done"),
    ]);
    let tools = Tools::builder()
        .tool(BigOutput {
            name: "clearable_read",
            compaction: Some(ToolCompaction::RERUNNABLE),
        })
        .build()
        .unwrap();
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(Arc::new(RecordingToolJournal::default()));
    let (agent, _events) = spawn_agent(executor).unwrap();
    for prompt in ["one", "two", "three"] {
        agent.prompt(prompt).await.unwrap().result().await.unwrap();
    }
    let third_turn = &provider.seen()[3].2;
    let c1 = third_turn
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("c1"))
        .unwrap();
    assert!(c1.content.starts_with("c1:"));
}
