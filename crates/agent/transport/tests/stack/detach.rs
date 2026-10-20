//! Detach/undetach of in-flight tool calls through the real executor loop.
//!
//! A detached call leaves a permanent stub as its tool result; the turn keeps
//! going; the real result lands as a later user-role message carrying the
//! call id, never as a second `tool_result` for the same id.

use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

use hearth_agent_core::AgentEventKind;
use hearth_agent_runtime::spawn_agent;
use hearth_agent_tools::{Tool, ToolContext, ToolExecution, ToolInput, Tools};
use hearth_agent_transport::{
    ChatRole, DetachedWorkHost, LandedResult, MemoryDetachHost, RecoveryCapability,
    ToolExecutionJournal,
};

use super::{executor, ok, tool_call, RecordingToolJournal, ScriptedProvider};

/// A tool that blocks until released, so the test controls when it lands.
struct SlowTool {
    release: Arc<tokio::sync::Notify>,
    started: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl Tool for SlowTool {
    fn name(&self) -> &str {
        "slow"
    }

    fn definition(&self) -> hearth_agent_tools::ToolDefinition {
        hearth_agent_tools::ToolDefinition::function(
            self.name(),
            "Blocks until released.",
            serde_json::json!({"type": "object"}),
        )
    }

    async fn execute(&self, _input: ToolInput, context: ToolContext<'_>) -> ToolExecution {
        self.started.fetch_add(1, Ordering::SeqCst);
        self.release.notified().await;
        ToolExecution::text(format!("slow finished for {}", context.call_id))
    }
}

/// Journal that also records landings, to prove the landing is journaled
/// before the model sees it.
#[derive(Default)]
struct LandingJournal {
    inner: RecordingToolJournal,
    landings: std::sync::Mutex<Vec<LandedResult>>,
    refuse_landing: bool,
}

impl LandingJournal {
    /// The session id the executor used, taken from the first admission.
    fn session_id(&self) -> String {
        self.inner.admissions.lock().unwrap()[0].0.clone()
    }
}

#[async_trait::async_trait]
impl ToolExecutionJournal for LandingJournal {
    async fn admit(
        &self,
        session_id: &str,
        turn: u64,
        call: &hearth_agent_transport::ProviderToolCall,
        trace: &hearth_agent_transport::TraceContext,
    ) -> Result<hearth_agent_transport::ToolAdmission, String> {
        self.inner.admit(session_id, turn, call, trace).await
    }

    async fn complete(
        &self,
        session_id: &str,
        turn: u64,
        call: &hearth_agent_transport::ProviderToolCall,
        result: &ToolExecution,
        trace: &hearth_agent_transport::TraceContext,
    ) -> Result<(), String> {
        self.inner
            .complete(session_id, turn, call, result, trace)
            .await
    }

    async fn record_detached_result(
        &self,
        _session_id: &str,
        landed: &LandedResult,
        _trace: &hearth_agent_transport::TraceContext,
    ) -> Result<(), String> {
        if self.refuse_landing {
            return Err("landing store unavailable".to_owned());
        }
        self.landings.lock().unwrap().push(landed.clone());
        Ok(())
    }
}

/// Like [`SlowTool`], but its effects are unknown when it finishes (say, the
/// connection dropped mid-write).
struct UncertainTool {
    release: Arc<tokio::sync::Notify>,
    started: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl Tool for UncertainTool {
    fn name(&self) -> &str {
        "slow"
    }

    fn definition(&self) -> hearth_agent_tools::ToolDefinition {
        hearth_agent_tools::ToolDefinition::function(
            self.name(),
            "Blocks until released, then cannot say what it did.",
            serde_json::json!({"type": "object"}),
        )
    }

    async fn execute(&self, _input: ToolInput, _context: ToolContext<'_>) -> ToolExecution {
        self.started.fetch_add(1, Ordering::SeqCst);
        self.release.notified().await;
        ToolExecution::unknown("the connection dropped mid-write")
    }
}

fn slow_tools(release: &Arc<tokio::sync::Notify>, started: &Arc<AtomicUsize>) -> Tools {
    Tools::builder()
        .tool(SlowTool {
            release: Arc::clone(release),
            started: Arc::clone(started),
        })
        .build()
        .unwrap()
}

async fn wait_until_started(started: &AtomicUsize) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while started.load(Ordering::SeqCst) == 0 {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the slow tool never started"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn detached_tool_call_leaves_a_stub_and_the_turn_continues() {
    let provider = ScriptedProvider::new(vec![tool_call("c1", "slow", "{}"), ok("moved on")]);
    let release = Arc::new(tokio::sync::Notify::new());
    let started = Arc::new(AtomicUsize::new(0));
    let host = Arc::new(MemoryDetachHost::new());
    let journal = Arc::new(LandingJournal::default());
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(slow_tools(&release, &started))
        .tool_journal(Arc::clone(&journal) as Arc<dyn ToolExecutionJournal>)
        .detach_host(Arc::clone(&host) as Arc<dyn DetachedWorkHost>);
    let (agent, mut events) = spawn_agent(executor).unwrap();

    let turn = agent.prompt("go").await.unwrap();
    wait_until_started(&started).await;
    let session_id = journal.session_id();
    host.request_detach(&session_id, "c1", "operator: too slow")
        .unwrap();

    let result = tokio::time::timeout(Duration::from_secs(5), turn.result())
        .await
        .expect("the turn must not wait on the detached call")
        .unwrap();
    assert_eq!(result.final_message, "moved on");

    // The model saw the stub as the tool result of c1.
    let seen = provider.seen();
    let second_call = &seen[1].2;
    let stub = second_call
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("c1"))
        .expect("stub tool_result for c1");
    assert!(
        stub.content.contains("\"status\":\"detached\""),
        "{}",
        stub.content
    );
    assert!(stub.content.contains("call_id=c1"));
    assert!(stub.content.contains("[detached result call_id=c1]"));

    // The stub is what the durable journal holds for c1.
    {
        let completions = journal.inner.completions.lock().unwrap();
        assert_eq!(completions.len(), 1);
        assert!(completions[0].3.output.contains("\"status\":\"detached\""));
    }
    assert_eq!(host.running(&session_id), vec!["c1".to_owned()]);

    // The detach is visible in the event stream.
    drop(agent);
    let mut saw_detached = false;
    while let Some(event) = events.recv().await {
        if event.kind == AgentEventKind::ToolResult {
            let payload: serde_json::Value = event.decode_payload().unwrap();
            if payload["status"] == "detached" && payload["call_id"] == "c1" {
                saw_detached = true;
            }
        }
        if event.kind.is_terminal() {
            break;
        }
    }
    assert!(saw_detached, "a detached tool_result event was emitted");
    release.notify_waiters();
}

#[tokio::test]
async fn a_landed_detached_result_joins_on_the_same_call_id() {
    let provider = ScriptedProvider::new(vec![
        tool_call("c1", "slow", "{}"),
        ok("first turn done"),
        ok("second turn done"),
    ]);
    let release = Arc::new(tokio::sync::Notify::new());
    let started = Arc::new(AtomicUsize::new(0));
    let host = Arc::new(MemoryDetachHost::new());
    let journal = Arc::new(LandingJournal::default());
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(slow_tools(&release, &started))
        .tool_journal(Arc::clone(&journal) as Arc<dyn ToolExecutionJournal>)
        .detach_host(Arc::clone(&host) as Arc<dyn DetachedWorkHost>);
    let (agent, _events) = spawn_agent(executor).unwrap();

    let turn = agent.prompt("go").await.unwrap();
    wait_until_started(&started).await;
    let session_id = journal.session_id();
    host.request_detach(&session_id, "c1", "slow").unwrap();
    turn.result().await.unwrap();

    // Let the detached work land, then run another turn.
    release.notify_waiters();
    host.await_landed(&session_id, "c1").await;
    let second = agent
        .prompt("anything new?")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(second.final_message, "second turn done");

    // The landing was journaled before the model saw it.
    {
        let landings = journal.landings.lock().unwrap();
        assert_eq!(landings.len(), 1);
        assert_eq!(landings[0].call_id, "c1");
        assert_eq!(landings[0].result.output, "slow finished for c1");
    }

    // The third provider call carries the landed result as a user message
    // tagged with the call id, and exactly one tool_result for c1 (the stub).
    let seen = provider.seen();
    let third_call = &seen[2].2;
    let tool_results = third_call
        .iter()
        .filter(|m| m.tool_call_id.as_deref() == Some("c1"))
        .count();
    assert_eq!(
        tool_results, 1,
        "never a second tool_result for the same id"
    );
    let landed_message = third_call
        .iter()
        .find(|m| m.role == ChatRole::User && m.content.contains("[detached result call_id=c1"))
        .expect("landed result delivered as a user message");
    assert!(landed_message.content.contains("slow finished for c1"));
    assert!(host.running(&session_id).is_empty());
}

#[tokio::test]
async fn a_landing_that_cannot_be_journaled_stops_the_loop() {
    let provider = ScriptedProvider::new(vec![
        tool_call("c1", "slow", "{}"),
        ok("first turn done"),
        ok("never reached"),
    ]);
    let release = Arc::new(tokio::sync::Notify::new());
    let started = Arc::new(AtomicUsize::new(0));
    let host = Arc::new(MemoryDetachHost::new());
    let journal = Arc::new(LandingJournal {
        refuse_landing: true,
        ..LandingJournal::default()
    });
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(slow_tools(&release, &started))
        .tool_journal(Arc::clone(&journal) as Arc<dyn ToolExecutionJournal>)
        .detach_host(Arc::clone(&host) as Arc<dyn DetachedWorkHost>);
    let (agent, _events) = spawn_agent(executor).unwrap();

    let turn = agent.prompt("go").await.unwrap();
    wait_until_started(&started).await;
    let session_id = journal.session_id();
    host.request_detach(&session_id, "c1", "slow").unwrap();
    turn.result().await.unwrap();
    release.notify_waiters();
    host.await_landed(&session_id, "c1").await;

    let second = agent.prompt("again").await.unwrap().result().await;
    assert!(
        matches!(
            second,
            Err(hearth_agent_core::AgentError::ReconciliationRequired(_))
        ),
        "an unjournaled landing must fail closed, got {second:?}"
    );
    assert_eq!(provider.seen().len(), 2, "the model was not called again");
    assert!(
        host.knows(&session_id, "c1"),
        "a failed landing receipt must leave the result available for retry"
    );
}

#[tokio::test]
async fn a_failed_provider_dispatch_retains_landing_for_retry() {
    let provider = ScriptedProvider::new(vec![
        tool_call("c1", "slow", "{}"),
        ok("first turn done"),
        Err(hearth_agent_transport::TransportError::provider_rejected(
            "401", true,
        )),
        ok("received after retry"),
    ]);
    let release = Arc::new(tokio::sync::Notify::new());
    let started = Arc::new(AtomicUsize::new(0));
    let host = Arc::new(MemoryDetachHost::new());
    let journal = Arc::new(LandingJournal::default());
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(slow_tools(&release, &started))
        .tool_journal(Arc::clone(&journal) as Arc<dyn ToolExecutionJournal>)
        .detach_host(Arc::clone(&host) as Arc<dyn DetachedWorkHost>);
    let (agent, _events) = spawn_agent(executor).unwrap();

    let first = agent.prompt("go").await.unwrap();
    wait_until_started(&started).await;
    let session_id = journal.session_id();
    host.request_detach(&session_id, "c1", "slow").unwrap();
    first.result().await.unwrap();
    release.notify_waiters();
    host.await_landed(&session_id, "c1").await;

    assert!(agent
        .prompt("receive")
        .await
        .unwrap()
        .result()
        .await
        .is_err());
    assert!(
        host.knows(&session_id, "c1"),
        "failed provider dispatch must not consume its input"
    );
    let retried = agent.prompt("retry").await.unwrap().result().await.unwrap();
    assert_eq!(retried.final_message, "received after retry");
    assert!(
        !host.knows(&session_id, "c1"),
        "accepted delivery acknowledges the result"
    );
    assert!(provider.seen()[3].2.iter().any(|message| message
        .content
        .contains("[detached result call_id=c1")
        && message.content.contains("slow finished for c1")));
    assert_eq!(
        started.load(Ordering::SeqCst),
        1,
        "retry delivery never re-executes the tool"
    );
}

#[tokio::test]
async fn without_a_detach_host_the_tool_call_blocks_the_turn() {
    let provider = ScriptedProvider::new(vec![tool_call("c1", "slow", "{}"), ok("done")]);
    let release = Arc::new(tokio::sync::Notify::new());
    let started = Arc::new(AtomicUsize::new(0));
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(slow_tools(&release, &started))
        .tool_journal(Arc::new(RecordingToolJournal::default()));
    let (agent, _events) = spawn_agent(executor).unwrap();

    let turn = agent.prompt("go").await.unwrap();
    wait_until_started(&started).await;
    let blocked = tokio::time::timeout(Duration::from_millis(100), turn.result()).await;
    assert!(blocked.is_err(), "the inline tool call blocks the turn");
    assert_eq!(
        provider.seen().len(),
        1,
        "no second model call while blocked"
    );
    release.notify_waiters();
}

/// A tool that runs until its future is dropped, and records that drop.
struct RunsUntilDropped {
    started: Arc<AtomicUsize>,
    dropped: Arc<tokio::sync::Notify>,
}

struct NotifyOnDrop(Arc<tokio::sync::Notify>);

impl Drop for NotifyOnDrop {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}

#[async_trait::async_trait]
impl Tool for RunsUntilDropped {
    fn name(&self) -> &str {
        "runs_until_dropped"
    }

    fn definition(&self) -> hearth_agent_tools::ToolDefinition {
        hearth_agent_tools::ToolDefinition::function(
            self.name(),
            "Runs until cancelled.",
            serde_json::json!({"type": "object"}),
        )
    }

    async fn execute(&self, _input: ToolInput, _context: ToolContext<'_>) -> ToolExecution {
        let _drop_signal = NotifyOnDrop(Arc::clone(&self.dropped));
        self.started.fetch_add(1, Ordering::SeqCst);
        std::future::pending::<()>().await;
        ToolExecution::text("unreachable")
    }
}

#[tokio::test]
async fn cancelling_the_turn_stops_a_spawned_tool_instead_of_orphaning_it() {
    let provider = ScriptedProvider::new(vec![tool_call("c1", "runs_until_dropped", "{}")]);
    let started = Arc::new(AtomicUsize::new(0));
    let dropped = Arc::new(tokio::sync::Notify::new());
    let tools = Tools::builder()
        .tool(RunsUntilDropped {
            started: Arc::clone(&started),
            dropped: Arc::clone(&dropped),
        })
        .build()
        .unwrap();
    let host = Arc::new(MemoryDetachHost::new());
    let journal = Arc::new(LandingJournal::default());
    let executor = executor(provider, RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(Arc::clone(&journal) as Arc<dyn ToolExecutionJournal>)
        .detach_host(Arc::clone(&host) as Arc<dyn DetachedWorkHost>);
    let (agent, _events) = spawn_agent(executor).unwrap();

    let turn = agent.prompt("go").await.unwrap();
    wait_until_started(&started).await;
    assert!(turn.cancel());
    let outcome = tokio::time::timeout(Duration::from_secs(5), turn.result())
        .await
        .expect("a cancelled turn resolves");
    assert!(matches!(
        outcome,
        Err(hearth_agent_core::AgentError::Cancelled)
    ));
    tokio::time::timeout(Duration::from_secs(5), dropped.notified())
        .await
        .expect("the in-flight tool must be aborted with its turn, not left running");
    assert!(
        host.running(&journal.session_id()).is_empty(),
        "an aborted call is not handed to the detach host"
    );
}

/// L03: a detached result whose effects are unresolved passes the same stop
/// gate as a foreground one. It is journaled, then the loop stops before the
/// model can act on it or repeat the call.
#[tokio::test]
async fn a_landed_result_with_unknown_effects_stops_before_the_model() {
    let provider = ScriptedProvider::new(vec![
        tool_call("c1", "slow", "{}"),
        ok("first turn done"),
        ok("never reached"),
    ]);
    let release = Arc::new(tokio::sync::Notify::new());
    let started = Arc::new(AtomicUsize::new(0));
    let host = Arc::new(MemoryDetachHost::new());
    let journal = Arc::new(LandingJournal::default());
    let tools = Tools::builder()
        .tool(UncertainTool {
            release: Arc::clone(&release),
            started: Arc::clone(&started),
        })
        .build()
        .unwrap();
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(Arc::clone(&journal) as Arc<dyn ToolExecutionJournal>)
        .detach_host(Arc::clone(&host) as Arc<dyn DetachedWorkHost>);
    let (agent, _events) = spawn_agent(executor).unwrap();

    let turn = agent.prompt("go").await.unwrap();
    wait_until_started(&started).await;
    let session_id = journal.session_id();
    host.request_detach(&session_id, "c1", "slow").unwrap();
    turn.result().await.unwrap();
    release.notify_waiters();
    host.await_landed(&session_id, "c1").await;

    let second = agent.prompt("anything new?").await.unwrap().result().await;
    assert!(
        matches!(
            second,
            Err(hearth_agent_core::AgentError::ReconciliationRequired(_))
        ),
        "an unresolved detached result must stop the loop, got {second:?}"
    );
    assert_eq!(
        provider.seen().len(),
        2,
        "the model never saw the unresolved result"
    );
    assert_eq!(
        journal.landings.lock().unwrap().len(),
        1,
        "the landing is journaled before the stop"
    );
    assert!(
        host.knows(&session_id, "c1"),
        "the landing stays for reconciliation, not acknowledged as delivered"
    );
}
