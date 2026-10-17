use std::sync::Arc;

use hearth_agent_runtime::spawn_agent;
use hearth_agent_tools::{Tool, ToolContext, ToolExecution, ToolInput, Tools};
use hearth_agent_transport::{
    compare_observation_projection_policies, MemorySpillStore, ObservationProjectionPolicy,
    RecoveryCapability,
};

use super::{double, executor, ok, tool_call, RecordingToolJournal, ScriptedProvider};

struct VerboseBuildLog;

#[async_trait::async_trait]
impl Tool for VerboseBuildLog {
    fn name(&self) -> &str {
        "verbose_build_log"
    }

    fn definition(&self) -> hearth_agent_tools::ToolDefinition {
        hearth_agent_tools::ToolDefinition::function(
            self.name(),
            "Returns a verbose build log fixture.",
            serde_json::json!({"type": "object"}),
        )
    }

    async fn execute(&self, _input: ToolInput, _context: ToolContext<'_>) -> ToolExecution {
        let filler = "compiling dependency without diagnostics\n".repeat(80);
        ToolExecution::text(format!(
            "{filler}warning: unused import `Clock`\nerror[E0425]: cannot find value `deadline` in this scope\ntest result: FAILED. 17 passed; 1 failed\n"
        ))
    }
}

fn tool_result<'a>(messages: &'a [hearth_agent_transport::ChatMessage], call_id: &str) -> &'a str {
    messages
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some(call_id))
        .map(|message| message.content.as_str())
        .expect("tool result is visible to the continuation")
}

#[tokio::test]
async fn grace_projection_shows_full_result_twice_then_uses_the_governed_preview() {
    let provider = ScriptedProvider::new(vec![
        tool_call("call-primary", "double", r#"{"value":21}"#),
        tool_call("call-second", "double", r#"{"value":1}"#),
        tool_call("call-third", "double", r#"{"value":1}"#),
        ok("done"),
    ]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let spill = Arc::new(MemorySpillStore::default());
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(Arc::new(RecordingToolJournal::default()))
        .spill_store(spill.clone(), 1)
        .observation_projection_policy(ObservationProjectionPolicy::FullForModelCalls { calls: 2 })
        .max_model_calls(4);
    let (agent, _events) = spawn_agent(executor).unwrap();

    agent
        .prompt("double repeatedly")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();

    let seen = provider.seen();
    assert_eq!(tool_result(&seen[1].2, "call-primary"), "42");
    assert_eq!(tool_result(&seen[2].2, "call-primary"), "42");
    let compact = tool_result(&seen[3].2, "call-primary");
    assert!(compact.starts_with('4'));
    assert!(compact.contains("hsm-spill://"));
    assert_eq!(
        spill.len(),
        1,
        "the oversized primary result remains durable"
    );
}

#[tokio::test]
async fn verified_receipt_projects_exact_build_evidence_and_a_recall_locator() {
    let provider = ScriptedProvider::new(vec![
        tool_call("call-build", "verbose_build_log", "{}"),
        ok("diagnosed"),
    ]);
    let tools = Tools::builder().tool(VerboseBuildLog).build().unwrap();
    let spill = Arc::new(MemorySpillStore::default());
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(Arc::new(RecordingToolJournal::default()))
        .spill_store(spill.clone(), 512)
        .observation_projection_policy(ObservationProjectionPolicy::VerifiedEvidenceReceipt {
            max_quote_lines: 4,
        });
    let (agent, _events) = spawn_agent(executor).unwrap();

    agent
        .prompt("run the build")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();

    let seen = provider.seen();
    let receipt = tool_result(&seen[1].2, "call-build");
    assert!(receipt.contains("hsm.evidence_receipt.v1"));
    assert!(receipt.contains("sha256:"));
    assert!(receipt.contains("hsm-spill://"));
    assert!(receipt.contains("warning: unused import `Clock`"));
    assert!(receipt.contains("error[E0425]: cannot find value `deadline` in this scope"));
    assert!(receipt.contains("test result: FAILED. 17 passed; 1 failed"));
    assert!(!receipt.contains("compiling dependency without diagnostics"));

    let receipt_json: serde_json::Value = serde_json::from_str(receipt).unwrap();
    let locator = receipt_json["locator"].as_str().unwrap();
    let exact = spill
        .get(locator)
        .expect("exact result remains recoverable");
    assert!(exact.contains("compiling dependency without diagnostics"));
    assert!(receipt.len() < exact.len());
}

#[test]
fn comparison_report_measures_all_three_projection_policies() {
    let source = format!(
        "{}warning: cache miss\nerror: build stopped\ntest result: FAILED. 3 passed; 1 failed\n",
        "ordinary progress line\n".repeat(100)
    );
    let report = compare_observation_projection_policies(&source, 512, false, 3);

    assert_eq!(report.schema, "hsm.observation_projection_comparison.v1");
    assert_eq!(report.source_bytes, source.len());
    assert_eq!(report.policies.len(), 3);

    let immediate = &report.policies[0];
    let grace = &report.policies[1];
    let receipt = &report.policies[2];
    assert_eq!(immediate.policy, "immediate_preview");
    assert_eq!(grace.policy, "full_for_two_model_calls");
    assert_eq!(receipt.policy, "verified_evidence_receipt");
    assert_eq!(grace.continuation_bytes[..2], [source.len(), source.len()]);
    assert_eq!(grace.continuation_bytes[2], immediate.continuation_bytes[2]);
    assert!(receipt.verified_receipt);
    assert_eq!(receipt.exact_quote_count, 3);
    assert!(receipt.total_visible_bytes < grace.total_visible_bytes);
}

#[test]
fn credential_bearing_diagnostics_fall_back_to_the_bounded_preview() {
    let source = format!(
        "{}error: Authorization: Bearer super-secret-token\n{}",
        "ordinary prefix line\n".repeat(60),
        "ordinary suffix line\n".repeat(60)
    );
    let report = compare_observation_projection_policies(&source, 128, false, 2);
    let receipt = &report.policies[2];

    assert!(!receipt.verified_receipt);
    assert_eq!(receipt.exact_quote_count, 0);
    assert!(receipt.compact_bytes < source.len());
}
