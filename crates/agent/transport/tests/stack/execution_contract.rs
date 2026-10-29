//! Tool evidence across the real agent driver, journal and provider continuation.
use super::*;
use hearth_agent_core::{Agent, AgentRuntime, DriverFuture, TurnResult};
use hearth_agent_tools::{CleanupStatus, ToolOutcome};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Runtime boundary which retains and joins the real driver rather than
/// abandoning it at test completion.
#[derive(Clone, Default)]
struct JoinedRuntime(Arc<Mutex<Option<tokio::task::JoinHandle<()>>>>);

impl AgentRuntime for JoinedRuntime {
    type Delay = tokio::time::Sleep;

    fn spawn(&self, driver: DriverFuture) -> Result<(), AgentError> {
        assert!(self
            .0
            .lock()
            .unwrap()
            .replace(tokio::spawn(driver))
            .is_none());
        Ok(())
    }

    fn delay(&self, duration: Duration) -> Self::Delay {
        tokio::time::sleep(duration)
    }
}

async fn run_joined(
    executor: ProviderTurnExecutor<ScriptedProvider>,
) -> Result<TurnResult, AgentError> {
    let runtime = JoinedRuntime::default();
    let (agent, _events) = Agent::new(executor, runtime.clone()).unwrap();
    let result = agent
        .prompt("perform the external action")
        .await
        .unwrap()
        .result()
        .await;
    drop(agent);
    let driver = runtime.0.lock().unwrap().take().unwrap();
    driver.await.expect("agent driver joined");
    result
}

/// External effect boundary: the tool's remote service has a scripted result.
struct ExternalAction {
    executions: Arc<AtomicUsize>,
    result: ToolExecution,
}

#[async_trait::async_trait]
impl Tool for ExternalAction {
    fn name(&self) -> &str {
        "external_action"
    }

    fn definition(&self) -> hearth_agent_tools::ToolDefinition {
        hearth_agent_tools::ToolDefinition::function(
            self.name(),
            "Perform an external action",
            serde_json::json!({"type":"object"}),
        )
    }

    async fn execute(&self, _: ToolInput, _: ToolContext<'_>) -> ToolExecution {
        self.executions.fetch_add(1, Ordering::SeqCst);
        self.result.clone()
    }
}

fn external_tools(result: ToolExecution, executions: &Arc<AtomicUsize>) -> Tools {
    Tools::builder()
        .tool(ExternalAction {
            executions: executions.clone(),
            result,
        })
        .build()
        .unwrap()
}

struct PanickingAction(Arc<AtomicUsize>);

#[async_trait::async_trait]
impl Tool for PanickingAction {
    fn name(&self) -> &str {
        "external_action"
    }

    fn definition(&self) -> hearth_agent_tools::ToolDefinition {
        hearth_agent_tools::ToolDefinition::function(
            self.name(),
            "Perform an external action",
            serde_json::json!({"type":"object"}),
        )
    }

    async fn execute(&self, _: ToolInput, _: ToolContext<'_>) -> ToolExecution {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("the tool terminated after its effect");
    }
}

#[tokio::test]
async fn spawned_tool_panic_requires_reconciliation_before_continuing() {
    let provider = ScriptedProvider::new(vec![
        tool_call("panic-after-effect", "external_action", "{}"),
        ok("must not continue"),
    ]);
    let effects = Arc::new(AtomicUsize::new(0));
    let tools = Tools::builder()
        .tool(PanickingAction(effects.clone()))
        .build()
        .unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let outcome = run_joined(
        executor(provider.clone(), RecoveryCapability::ReconcileOnly)
            .tools(tools)
            .detach_host(Arc::new(hearth_agent_transport::MemoryDetachHost::new()))
            .tool_journal(journal.clone()),
    )
    .await;
    assert!(
        matches!(outcome, Err(AgentError::ReconciliationRequired(_))),
        "{outcome:?}"
    );
    assert_eq!(effects.load(Ordering::SeqCst), 1);
    assert_eq!(
        provider.seen().len(),
        1,
        "the model must not continue after an uncertain effect"
    );
    let completions = journal.completions.lock().unwrap();
    assert_eq!(completions.len(), 1);
    assert_eq!(completions[0].3.outcome, ToolOutcome::Unknown);
    assert_eq!(completions[0].3.cleanup, CleanupStatus::Unconfirmed);
}

#[tokio::test]
async fn successful_effect_with_unconfirmed_cleanup_is_journaled_but_not_continued() {
    let provider = ScriptedProvider::new(vec![
        tool_call("cleanup-pending", "external_action", "{}"),
        ok("must not continue"),
    ]);
    let executions = Arc::new(AtomicUsize::new(0));
    let journal = Arc::new(RecordingToolJournal::default());
    let spill = Arc::new(MemorySpillStore::default());
    let outcome = run_joined(
        executor(provider.clone(), RecoveryCapability::ReconcileOnly)
            .tools(external_tools(
                ToolExecution::text("payment submitted").with_cleanup(CleanupStatus::Unconfirmed),
                &executions,
            ))
            .tool_journal(journal.clone())
            .spill_store(spill.clone(), 1),
    )
    .await;

    assert!(
        matches!(outcome, Err(AgentError::ReconciliationRequired(_))),
        "{outcome:?}"
    );
    assert_eq!(
        provider.seen().len(),
        1,
        "success cannot override required cleanup"
    );
    assert_eq!(executions.load(Ordering::SeqCst), 1);
    let completions = journal.completions.lock().unwrap();
    assert_eq!(completions.len(), 1);
    assert_eq!(completions[0].3.outcome, ToolOutcome::Succeeded);
    assert_eq!(completions[0].3.cleanup, CleanupStatus::Unconfirmed);
    assert_eq!(
        spill.len(),
        1,
        "spill must retain cleanup evidence for the gate"
    );
}

#[tokio::test]
async fn unknown_external_outcome_is_journaled_then_stops_even_after_spill() {
    let provider = ScriptedProvider::new(vec![
        tool_call("ambiguous", "external_action", "{}"),
        ok("must not continue"),
    ]);
    let executions = Arc::new(AtomicUsize::new(0));
    let journal = Arc::new(RecordingToolJournal::default());
    let spill = Arc::new(MemorySpillStore::default());
    let evidence = ToolExecution::unknown("remote accepted bytes but response was lost")
        .with_cleanup(CleanupStatus::Confirmed);
    let outcome = run_joined(
        executor(provider.clone(), RecoveryCapability::ReconcileOnly)
            .tools(external_tools(evidence.clone(), &executions))
            .tool_journal(journal.clone())
            .spill_store(spill.clone(), 1),
    )
    .await;

    assert!(
        matches!(outcome, Err(AgentError::ReconciliationRequired(_))),
        "{outcome:?}"
    );
    assert_eq!(
        provider.seen().len(),
        1,
        "no provider continuation after unknown external effect"
    );
    assert_eq!(executions.load(Ordering::SeqCst), 1);
    let completions = journal.completions.lock().unwrap();
    assert_eq!(
        completions.len(),
        1,
        "evidence journaled before returning reconciliation"
    );
    assert_eq!(completions[0].3.outcome, ToolOutcome::Unknown);
    assert_eq!(completions[0].3.cleanup, CleanupStatus::Confirmed);
    assert_eq!(
        completions[0].3.output, evidence.output,
        "journal owns the complete output"
    );
    assert!(completions[0]
        .3
        .tool_policy
        .as_ref()
        .unwrap()
        .is_executable());
    assert_eq!(
        spill.len(),
        1,
        "spill path must preserve evidence used by the gate"
    );
}

#[tokio::test]
async fn unresolved_serialized_journal_replay_stops_without_reexecution_or_recompletion() {
    let receipts = [
        // Exact versioned unknown result, as stored by a durable journal.
        serde_json::json!({
            "schema": "hsm.tool-execution.v1", "output": "response lost",
            "outcome": {"status": "unknown"}, "cleanup": "confirmed",
            "success": false, "tool_policy": null, "projection_facts": []
        }),
        serde_json::json!({
            "schema": "hsm.tool-execution.v1", "output": "effect completed",
            "outcome": {"status": "succeeded"}, "cleanup": "unconfirmed",
            "success": true, "tool_policy": null, "projection_facts": []
        }),
        // Old boolean-only records cannot be upgraded to execution certainty.
        serde_json::json!({"output": "old success", "success": true}),
    ];
    for receipt in receipts {
        let evidence: ToolExecution = serde_json::from_value(receipt.clone()).unwrap();
        let provider = ScriptedProvider::new(vec![
            tool_call("replay", "external_action", "{}"),
            ok("must not continue"),
        ]);
        let executions = Arc::new(AtomicUsize::new(0));
        let journal = Arc::new(RecordingToolJournal {
            next_admission: Mutex::new(Some(ToolAdmission::Replay(evidence))),
            ..RecordingToolJournal::default()
        });
        let outcome = run_joined(
            executor(provider.clone(), RecoveryCapability::ReconcileOnly)
                .tools(external_tools(
                    ToolExecution::text("would repeat effect"),
                    &executions,
                ))
                .tool_journal(journal.clone()),
        )
        .await;

        assert!(
            matches!(outcome, Err(AgentError::ReconciliationRequired(_))),
            "{receipt}: {outcome:?}"
        );
        assert_eq!(
            executions.load(Ordering::SeqCst),
            0,
            "replay must not repeat external effects"
        );
        assert!(
            journal.completions.lock().unwrap().is_empty(),
            "replay must not write a new completion"
        );
        assert_eq!(
            provider.seen().len(),
            1,
            "unresolved replay must stop the model continuation"
        );
    }
}
