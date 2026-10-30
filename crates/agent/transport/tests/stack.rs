//! End-to-end behavior of the capability-gated transport stack, driven
//! through the real `hearth-agent-core` lifecycle (no mocked layers between the
//! agent handle and the base service).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use hearth_agent_core::{AgentError, AgentEventKind};
use hearth_agent_runtime::spawn_agent;
use hearth_agent_tools::{
    tool, Tool, ToolContext, ToolExecution, ToolInput, ToolPolicyDecision, ToolProjectionFact,
    Tools,
};
use hearth_agent_transport::MemorySpillStore;
use hearth_agent_transport::{
    ChatResponse, ChatRole, DurableTurnCursor, EventDetail, OutputStop, ProviderAttempt,
    ProviderToolCall, ProviderTurnExecutor, ReasoningItem, RecoveryCapability, ToolAdmission,
    ToolExecutionJournal, TransportError,
};
use tower::Service;

/// What the scripted provider saw: idempotency key, attempt, messages.
type SeenCalls = Vec<(String, u32, Vec<hearth_agent_transport::ChatMessage>)>;

#[path = "stack/cost_aware_compaction.rs"]
mod cost_aware_compaction;
#[path = "stack/detach.rs"]
mod detach;
#[path = "stack/execution_contract.rs"]
mod execution_contract;
#[path = "stack/microcompaction.rs"]
mod microcompaction;
#[path = "stack/observation_projection.rs"]
mod observation_projection;

/// Scripted base provider service: pops one result per call and records what
/// each dispatch actually carried.
#[derive(Clone)]
struct ScriptedProvider {
    script: Arc<Mutex<VecDeque<Result<ChatResponse, TransportError>>>>,
    seen: Arc<Mutex<SeenCalls>>,
    seen_tools: Arc<Mutex<Vec<Vec<hearth_agent_tools::ToolDefinition>>>>,
}

impl ScriptedProvider {
    fn new(script: Vec<Result<ChatResponse, TransportError>>) -> Self {
        Self {
            script: Arc::new(Mutex::new(script.into())),
            seen: Arc::new(Mutex::new(Vec::new())),
            seen_tools: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn seen(&self) -> SeenCalls {
        self.seen.lock().unwrap().clone()
    }

    fn seen_tools(&self) -> Vec<Vec<hearth_agent_tools::ToolDefinition>> {
        self.seen_tools.lock().unwrap().clone()
    }
}

impl Service<ProviderAttempt> for ScriptedProvider {
    type Response = ChatResponse;
    type Error = TransportError;
    type Future = std::future::Ready<Result<ChatResponse, TransportError>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, attempt: ProviderAttempt) -> Self::Future {
        self.seen_tools.lock().unwrap().push(attempt.tools.clone());
        self.seen.lock().unwrap().push((
            attempt.idempotency_key.clone(),
            attempt.attempt,
            attempt.messages,
        ));
        let result = self
            .script
            .lock()
            .unwrap()
            .pop_front()
            .expect("scripted provider called more times than scripted");
        std::future::ready(result)
    }
}

fn ok(message: &str) -> Result<ChatResponse, TransportError> {
    Ok(ChatResponse {
        message: message.to_owned(),
        tool_calls: Vec::new(),
        total_tokens: None,
        provider_usage: None,
        time_to_first_token_ms: None,
        reasoning: Vec::new(),
        usage: Default::default(),
        output_truncated: false,
        output_stop: None,
    })
}

fn tool_call(id: &str, name: &str, arguments: &str) -> Result<ChatResponse, TransportError> {
    Ok(ChatResponse {
        message: String::new(),
        tool_calls: vec![ProviderToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments: arguments.to_owned(),
        }],
        total_tokens: None,
        provider_usage: None,
        time_to_first_token_ms: None,
        reasoning: Vec::new(),
        usage: Default::default(),
        output_truncated: false,
        output_stop: None,
    })
}

#[tokio::test]
async fn reasoning_items_survive_a_tool_continuation_without_becoming_visible_text() {
    let provider = ScriptedProvider::new(vec![
        Ok(ChatResponse {
            message: String::new(),
            tool_calls: vec![ProviderToolCall {
                id: "reason-call".into(),
                name: "double".into(),
                arguments: r#"{"value":21}"#.into(),
            }],
            total_tokens: None,
            provider_usage: None,
            time_to_first_token_ms: None,
            reasoning: vec![ReasoningItem {
                provider: "anthropic".into(),
                kind: "thinking".into(),
                content: "private continuation".into(),
                signature: Some("sig".into()),
            }],
            usage: Default::default(),
            output_truncated: false,
            output_stop: None,
        }),
        ok("done"),
    ]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal);
    let (agent, _events) = spawn_agent(executor).unwrap();

    let result = agent
        .prompt("calculate")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();

    assert_eq!(result.final_message, "done");
    let seen = provider.seen();
    let assistant = seen[1]
        .2
        .iter()
        .find(|message| !message.reasoning.is_empty())
        .expect("reasoning is attached to the assistant tool-call message");
    assert_eq!(assistant.content, "");
    assert_eq!(assistant.reasoning[0].content, "private continuation");
}

#[test]
fn token_counter_survives_a_later_context_config() {
    #[derive(Debug)]
    struct Fixed;
    impl hearth_agent_context::TokenCounter for Fixed {
        fn count_text(&self, _text: &str) -> usize {
            7
        }
        fn source(&self) -> hearth_agent_context::TokenCountSource {
            hearth_agent_context::TokenCountSource::Tokenizer {
                name: "fixed".into(),
            }
        }
    }
    let executor = ProviderTurnExecutor::new(
        ScriptedProvider::new(Vec::new()),
        RecoveryCapability::ReconcileOnly,
        DurableTurnCursor::fresh(),
    )
    .token_counter(Arc::new(Fixed))
    .context_config(hearth_agent_context::ContextConfig::default())
    .minimal_limits();
    assert_eq!(
        executor.context().token_counter().source(),
        hearth_agent_context::TokenCountSource::Tokenizer {
            name: "fixed".into()
        },
        "replacing the context config must keep the route's counter"
    );
}

#[test]
fn overhead_fixture_measures_the_exact_initial_prompt_and_deferred_schema() {
    let empty = ProviderTurnExecutor::new(
        ScriptedProvider::new(Vec::new()),
        RecoveryCapability::ReconcileOnly,
        DurableTurnCursor::fresh(),
    )
    .overhead_measurement();
    assert_eq!(empty.system_prompt_bytes, 0);
    assert_eq!(empty.tool_count, 0);
    assert_eq!(empty.tool_schema_bytes, 0);

    let tools = Tools::builder().tool(double).build().unwrap();
    let deferred = ProviderTurnExecutor::new(
        ScriptedProvider::new(Vec::new()),
        RecoveryCapability::ReconcileOnly,
        DurableTurnCursor::fresh(),
    )
    .system_prompt("four")
    .tools(tools)
    .overhead_measurement();
    assert_eq!(deferred.system_prompt_bytes, 4);
    assert_eq!(deferred.tool_count, 1);
    assert_eq!(
        deferred.tool_schema_bytes, 720,
        "one native-source tool_search definition serialized as a JSON array"
    );
    assert_eq!(deferred.total_bytes, 724);
}

#[tool(description = "Doubles an integer.")]
async fn double(value: i64) -> Result<i64, String> {
    Ok(value * 2)
}

struct VersionedRead;

struct RegistryPolicyTool;

#[async_trait::async_trait]
impl Tool for VersionedRead {
    fn name(&self) -> &str {
        "versioned_read"
    }

    fn definition(&self) -> hearth_agent_tools::ToolDefinition {
        hearth_agent_tools::ToolDefinition::function(
            self.name(),
            "Reads an explicitly versioned resource.",
            serde_json::json!({"type": "object"}),
        )
    }

    async fn execute(&self, input: ToolInput, _context: ToolContext<'_>) -> ToolExecution {
        let arguments: serde_json::Value = input.decode_json().unwrap();
        let resource_key = arguments["resource_key"].as_str().unwrap().to_owned();
        let generation = arguments["generation"].as_u64().unwrap();
        ToolExecution::text(format!("{resource_key}@{generation}")).with_projection_fact(
            ToolProjectionFact::VersionedRead {
                resource_key,
                generation,
            },
        )
    }
}

#[async_trait::async_trait]
impl Tool for RegistryPolicyTool {
    fn name(&self) -> &str {
        "registry_policy"
    }

    fn definition(&self) -> hearth_agent_tools::ToolDefinition {
        hearth_agent_tools::ToolDefinition::function(
            self.name(),
            "Returns policy evidence resolved by the host registry.",
            serde_json::json!({"type": "object"}),
        )
    }

    async fn execute(&self, _input: ToolInput, _context: ToolContext<'_>) -> ToolExecution {
        ToolExecution::text("registry result").with_tool_policy(ToolPolicyDecision::allow(
            "test.registry",
            "registry_admitted",
            "the registry admitted the exact call",
        ))
    }
}

fn executor(
    provider: ScriptedProvider,
    capability: RecoveryCapability,
) -> ProviderTurnExecutor<ScriptedProvider> {
    ProviderTurnExecutor::new(provider, capability, DurableTurnCursor::fresh())
        .deferred_tool_discovery(false)
}

#[derive(Default)]
struct RecordingToolJournal {
    admissions: Mutex<Vec<(String, u64, String)>>,
    completions: Mutex<Vec<(String, u64, String, ToolExecution)>>,
    next_admission: Mutex<Option<ToolAdmission>>,
    fail_complete: bool,
}

#[async_trait::async_trait]
impl ToolExecutionJournal for RecordingToolJournal {
    async fn admit(
        &self,
        session_id: &str,
        turn: u64,
        call: &ProviderToolCall,
        _trace: &hearth_agent_transport::TraceContext,
    ) -> Result<ToolAdmission, String> {
        self.admissions
            .lock()
            .unwrap()
            .push((session_id.to_owned(), turn, call.id.clone()));
        Ok(self
            .next_admission
            .lock()
            .unwrap()
            .take()
            .unwrap_or(ToolAdmission::Execute))
    }

    async fn complete(
        &self,
        session_id: &str,
        turn: u64,
        call: &ProviderToolCall,
        result: &ToolExecution,
        _trace: &hearth_agent_transport::TraceContext,
    ) -> Result<(), String> {
        if self.fail_complete {
            return Err("durable result store unavailable".to_owned());
        }
        self.completions.lock().unwrap().push((
            session_id.to_owned(),
            turn,
            call.id.clone(),
            result.clone(),
        ));
        Ok(())
    }
}

#[tokio::test]
async fn pre_dispatch_failures_retry_even_for_reconcile_only() {
    let provider = ScriptedProvider::new(vec![
        Err(TransportError::not_dispatched("connect refused")),
        ok("recovered"),
    ]);
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly);
    let (agent, _events) = spawn_agent(executor).unwrap();
    let result = agent.prompt("hi").await.unwrap().result().await.unwrap();
    assert_eq!(result.final_message, "recovered");
    let seen = provider.seen();
    assert_eq!(seen.len(), 2);
    // Same idempotency key on both attempts; attempt counter advanced.
    assert_eq!(seen[0].0, seen[1].0);
    assert_eq!((seen[0].1, seen[1].1), (1, 2));
}

#[tokio::test]
async fn ambiguous_failure_fails_closed_for_reconcile_only() {
    let provider = ScriptedProvider::new(vec![Err(TransportError::ambiguous(
        "stream ended without finish marker",
    ))]);
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly);
    let (agent, _events) = spawn_agent(executor).unwrap();
    let outcome = agent.prompt("hi").await.unwrap().result().await;
    // Typed fail-closed error — NOT a retryable Turn error.
    assert!(matches!(
        outcome,
        Err(AgentError::ReconciliationRequired(_))
    ));
    // Exactly one dispatch: the stack must not have retried behind our back.
    assert_eq!(provider.seen().len(), 1);
}

#[tokio::test]
async fn ambiguous_failure_retries_with_same_key_for_idempotency_capable() {
    let provider = ScriptedProvider::new(vec![
        Err(TransportError::ambiguous("send interrupted")),
        ok("deduplicated"),
    ]);
    let executor = executor(
        provider.clone(),
        RecoveryCapability::IdempotencyAndRetrieval,
    );
    let (agent, _events) = spawn_agent(executor).unwrap();
    let result = agent.prompt("hi").await.unwrap().result().await.unwrap();
    assert_eq!(result.final_message, "deduplicated");
    let seen = provider.seen();
    assert_eq!(seen.len(), 2);
    // The reused key is what makes this retry safe at all.
    assert_eq!(seen[0].0, seen[1].0);
}

#[tokio::test]
async fn permanent_rejection_is_never_retried() {
    let provider = ScriptedProvider::new(vec![Err(TransportError::provider_rejected(
        "401 invalid api key",
        true,
    ))]);
    let executor = executor(
        provider.clone(),
        RecoveryCapability::IdempotencyAndRetrieval,
    );
    let (agent, _events) = spawn_agent(executor).unwrap();
    let outcome = agent.prompt("hi").await.unwrap().result().await;
    assert!(matches!(outcome, Err(AgentError::Turn(_))));
    assert_eq!(provider.seen().len(), 1);
}

#[tokio::test]
async fn durable_cursor_prevents_key_reuse_after_same_session_restart() {
    use hearth_agent_core::{EventSink, Prompt, TurnCancellation, TurnExecutor};

    let provider = ScriptedProvider::new(vec![ok("before restart"), ok("after restart")]);
    let (events, _stream) = EventSink::channel("durable-session".to_owned());

    let mut first = ProviderTurnExecutor::new(
        provider.clone(),
        RecoveryCapability::IdempotencyAndRetrieval,
        DurableTurnCursor::from_last_allocated(40),
    );
    first
        .execute(Prompt::from("one"), &events, TurnCancellation::new())
        .await
        .unwrap();

    // Reconstruct the executor for the same session using the high-water mark
    // loaded from durable dispatch evidence written by the first execution.
    let mut restarted = ProviderTurnExecutor::new(
        provider.clone(),
        RecoveryCapability::IdempotencyAndRetrieval,
        DurableTurnCursor::from_last_allocated(41),
    );
    restarted
        .execute(Prompt::from("two"), &events, TurnCancellation::new())
        .await
        .unwrap();

    let seen = provider.seen();
    assert_eq!(seen[0].0, "durable-session:41");
    assert_eq!(seen[1].0, "durable-session:42");
    assert_ne!(seen[0].0, seen[1].0);
}

#[tokio::test]
async fn attempt_budget_is_exhausted_then_surfaced() {
    let provider = ScriptedProvider::new(vec![
        Err(TransportError::provider_rejected("500", false)),
        Err(TransportError::provider_rejected("500", false)),
        Err(TransportError::provider_rejected("500", false)),
    ]);
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly).max_attempts(3);
    let (agent, _events) = spawn_agent(executor).unwrap();
    let outcome = agent.prompt("hi").await.unwrap().result().await;
    assert!(matches!(outcome, Err(AgentError::Turn(_))));
    assert_eq!(provider.seen().len(), 3);
}

#[tokio::test]
async fn history_accumulates_across_turns_and_skips_failed_turns() {
    let provider = ScriptedProvider::new(vec![
        ok("first answer"),
        Err(TransportError::provider_rejected("401", true)),
        ok("second answer"),
    ]);
    let executor =
        executor(provider.clone(), RecoveryCapability::ReconcileOnly).system_prompt("be brief");
    let (agent, _events) = spawn_agent(executor).unwrap();

    let first = agent.prompt("one").await.unwrap().result().await.unwrap();
    assert_eq!(first.final_message, "first answer");
    let failed = agent.prompt("two").await.unwrap().result().await;
    assert!(failed.is_err());
    let third = agent.prompt("three").await.unwrap().result().await.unwrap();
    assert_eq!(third.final_message, "second answer");

    let seen = provider.seen();
    // Turn 1: system + user            = 2 messages.
    // Turn 2: system + 2 history + user = 4 messages.
    // Turn 3: still 4 — the failed turn must leave no history residue.
    assert_eq!(
        seen.iter()
            .map(|(_, _, messages)| messages.len())
            .collect::<Vec<_>>(),
        vec![2, 4, 4]
    );
    // Distinct turns use distinct idempotency keys (session:turn format).
    assert_ne!(seen[0].0, seen[1].0);
    assert_ne!(seen[1].0, seen[2].0);
    assert!(seen[0].0.ends_with(":1"));
    assert!(seen[2].0.ends_with(":3"));
}

#[tokio::test]
async fn retry_and_call_lifecycle_events_are_emitted_in_order() {
    let provider = ScriptedProvider::new(vec![
        Err(TransportError::provider_rejected("503", false)),
        ok("done"),
    ]);
    let executor = executor(provider, RecoveryCapability::ReconcileOnly);
    let (agent, mut events) = spawn_agent(executor).unwrap();
    agent.prompt("hi").await.unwrap().result().await.unwrap();
    let mut kinds = Vec::new();
    while let Some(event) = events.recv().await {
        let terminal = event.kind.is_terminal();
        kinds.push(event.kind);
        if terminal {
            break;
        }
    }
    assert_eq!(
        kinds,
        vec![
            AgentEventKind::RunStarted,
            AgentEventKind::ModelCallStarted,
            AgentEventKind::ModelAttemptRetrying,
            AgentEventKind::ModelCallCompleted,
            AgentEventKind::RunCompleted,
        ]
    );
}

#[tokio::test]
async fn compact_event_detail_omits_duplicate_model_payloads() {
    let provider = ScriptedProvider::new(vec![ok("done")]);
    let executor =
        executor(provider, RecoveryCapability::ReconcileOnly).event_detail(EventDetail::Compact);
    let (agent, mut events) = spawn_agent(executor).unwrap();
    agent
        .prompt("a prompt that should not be copied into the event")
        .await
        .unwrap();

    let mut started = None;
    let mut completed = None;
    while let Some(event) = events.recv().await {
        match event.kind {
            AgentEventKind::ModelCallStarted => {
                started = Some(event.decode_payload::<serde_json::Value>().unwrap())
            }
            AgentEventKind::ModelCallCompleted => {
                completed = Some(event.decode_payload::<serde_json::Value>().unwrap())
            }
            kind if kind.is_terminal() => break,
            _ => {}
        }
    }

    let started = started.expect("model start event");
    assert_eq!(started["event_detail"], "compact");
    assert_eq!(started["message_count"], 1);
    assert!(started.get("input").is_none());
    let completed = completed.expect("model completion event");
    assert_eq!(completed["event_detail"], "compact");
    assert_eq!(completed["message_bytes"], 4);
    assert!(completed.get("response").is_none());
}

#[tokio::test]
async fn minimal_limits_reject_an_oversized_prompt_before_dispatch() {
    let provider = ScriptedProvider::new(vec![ok("must not dispatch")]);
    let seen = provider.clone();
    let executor = executor(provider, RecoveryCapability::ReconcileOnly).minimal_limits();
    let (agent, _events) = spawn_agent(executor).unwrap();
    let outcome = agent
        .prompt("x".repeat(256 * 1024 + 1))
        .await
        .unwrap()
        .result()
        .await;

    assert!(matches!(outcome, Err(AgentError::Turn(message)) if message.contains("262144")));
    assert!(seen.seen().is_empty());
}

#[tokio::test]
async fn executor_threads_history_and_reported_tokens_through_context_manager() {
    use hearth_agent_core::{EventSink, Prompt, TurnCancellation, TurnExecutor};
    let provider = ScriptedProvider::new(vec![
        Ok(ChatResponse {
            message: "first".to_owned(),
            tool_calls: Vec::new(),
            total_tokens: Some(1_234),
            provider_usage: None,
            time_to_first_token_ms: None,
            reasoning: Vec::new(),
            usage: Default::default(),
            output_truncated: false,
            output_stop: None,
        }),
        Ok(ChatResponse {
            message: "second".to_owned(),
            tool_calls: Vec::new(),
            total_tokens: None,
            provider_usage: None,
            time_to_first_token_ms: None,
            reasoning: Vec::new(),
            usage: Default::default(),
            output_truncated: false,
            output_stop: None,
        }),
    ]);
    let mut executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly);
    let (events, _stream) = EventSink::channel("ctx-session".to_owned());

    executor
        .execute(Prompt::from("one"), &events, TurnCancellation::new())
        .await
        .unwrap();
    // Success recorded user+assistant into the managed transcript and the
    // provider-reported total flowed into token accounting.
    assert_eq!(executor.context().items().len(), 2);
    assert_eq!(executor.context().active_context_tokens(), 1_234);

    executor
        .execute(Prompt::from("two"), &events, TurnCancellation::new())
        .await
        .unwrap();
    assert_eq!(executor.context().items().len(), 4);
    // Second call reported nothing: prior total plus estimated local tail.
    assert!(executor.context().active_context_tokens() >= 1_234);
    // The dispatched second call contained the first exchange (history len 3:
    // user one, assistant first, user two — no system prompt configured).
    let seen = provider.seen();
    assert_eq!(seen[1].2.len(), 3);
}

#[tokio::test]
async fn registered_tool_result_is_correlated_into_the_continuation_request() {
    let provider = ScriptedProvider::new(vec![
        tool_call("call-1", "double", r#"{"value":21}"#),
        ok("the result is 42"),
    ]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal.clone());
    let (agent, mut events) = spawn_agent(executor).unwrap();

    let result = agent
        .prompt("double 21")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(result.final_message, "the result is 42");

    let mut kinds = Vec::new();
    let mut tool_result = None;
    while let Some(event) = events.recv().await {
        if event.kind == AgentEventKind::ToolResult {
            tool_result = Some(event.decode_payload::<serde_json::Value>().unwrap());
        }
        let terminal = event.kind.is_terminal();
        kinds.push(event.kind);
        if terminal {
            break;
        }
    }
    assert_eq!(
        kinds,
        vec![
            AgentEventKind::RunStarted,
            AgentEventKind::ModelCallStarted,
            AgentEventKind::ModelCallCompleted,
            AgentEventKind::ToolCall,
            AgentEventKind::ToolResult,
            AgentEventKind::ModelCallStarted,
            AgentEventKind::ModelCallCompleted,
            AgentEventKind::RunCompleted,
        ]
    );
    assert_eq!(tool_result.unwrap()["call_id"], "call-1");

    let seen = provider.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1].2.len(), 3);
    assert_eq!(seen[1].2[1].role, ChatRole::Assistant);
    assert_eq!(seen[1].2[1].tool_calls[0].id, "call-1");
    assert_eq!(seen[1].2[2].role, ChatRole::Tool);
    assert_eq!(seen[1].2[2].tool_call_id.as_deref(), Some("call-1"));
    assert_eq!(seen[1].2[2].content, "42");
    assert_eq!(journal.admissions.lock().unwrap().len(), 1);
    let completions = journal.completions.lock().unwrap();
    assert_eq!(completions.len(), 1);
    assert_eq!(
        completions[0]
            .3
            .tool_policy
            .as_ref()
            .expect("durable completion carries the resolved typed policy")
            .disposition,
        hearth_agent_tools::ToolPolicyDisposition::Allow
    );
}

#[tokio::test]
async fn committed_versioned_reads_are_projected_on_later_turns_with_event_receipts() {
    use hearth_agent_core::{EventSink, Prompt, TurnCancellation, TurnExecutor};

    let provider = ScriptedProvider::new(vec![
        tool_call(
            "read-1",
            "versioned_read",
            r#"{"resource_key":"account:42","generation":1}"#,
        ),
        ok("first read complete"),
        tool_call(
            "read-2",
            "versioned_read",
            r#"{"resource_key":"account:42","generation":2}"#,
        ),
        ok("second read complete"),
        ok("used latest history"),
    ]);
    let tools = Tools::builder().tool(VersionedRead).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let mut executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal);
    let (events, mut stream) = EventSink::channel("projection-session".to_owned());

    for prompt in ["read once", "read again", "use the latest"] {
        executor
            .execute(Prompt::from(prompt), &events, TurnCancellation::new())
            .await
            .unwrap();
    }

    let raw = executor.context().items();
    assert!(raw.iter().any(
        |item| matches!(item, hearth_agent_context::TranscriptItem::ToolCall { call_id, .. } if call_id == "read-1")
    ));
    assert!(raw.iter().any(
        |item| matches!(item, hearth_agent_context::TranscriptItem::ToolCall { call_id, .. } if call_id == "read-2")
    ));

    let seen = provider.seen();
    let final_messages = &seen[4].2;
    assert!(!final_messages.iter().any(|message| {
        message.tool_call_id.as_deref() == Some("read-1")
            || message.tool_calls.iter().any(|call| call.id == "read-1")
    }));
    assert!(final_messages.iter().any(|message| {
        message.tool_call_id.as_deref() == Some("read-2")
            || message.tool_calls.iter().any(|call| call.id == "read-2")
    }));

    drop(executor);
    drop(events);
    let mut starts = Vec::new();
    while let Some(event) = stream.recv().await {
        if event.kind == AgentEventKind::ModelCallStarted {
            starts.push(event.decode_payload::<serde_json::Value>().unwrap());
        }
    }
    let final_start = starts.last().unwrap();
    assert_eq!(final_start["projection"]["superseded_read_count"], 1);
    assert_eq!(final_start["projection"]["elided_result_count"], 0);
    assert_eq!(
        final_start["projection"]["decisions"][0]["call_id"],
        "read-1"
    );
}

#[tokio::test]
async fn trusted_complete_consumer_inventory_elides_an_ephemeral_result_on_later_turns() {
    use hearth_agent_context::{ConsumerReferences, ProjectionFact, TranscriptItem};
    use hearth_agent_core::{EventSink, Prompt, TurnCancellation, TurnExecutor};

    let provider = ScriptedProvider::new(vec![
        tool_call("probe-1", "double", r#"{"value":21}"#),
        ok("probe complete"),
        ok("continued without the useless probe"),
    ]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let mut executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal);
    let (events, _stream) = EventSink::noop("elision-session".to_owned());

    executor
        .execute(
            Prompt::from("run a temporary probe"),
            &events,
            TurnCancellation::new(),
        )
        .await
        .unwrap();
    assert!(
        executor.record_trusted_projection_fact(ProjectionFact::ResultDisposition {
            call_id: "probe-1".to_owned(),
            ephemeral: true,
            consumers: ConsumerReferences::Complete(vec![]),
        })
    );
    executor
        .execute(Prompt::from("continue"), &events, TurnCancellation::new())
        .await
        .unwrap();

    assert!(executor.context().items().iter().any(
        |item| matches!(item, TranscriptItem::ToolCall { call_id, .. } if call_id == "probe-1")
    ));
    assert!(!provider.seen()[2].2.iter().any(|message| {
        message.tool_call_id.as_deref() == Some("probe-1")
            || message.tool_calls.iter().any(|call| call.id == "probe-1")
    }));
}

#[tokio::test]
async fn identical_tool_loop_is_refused_before_a_fourth_effect() {
    let provider = ScriptedProvider::new(vec![
        tool_call("loop-1", "double", r#"{"value":21}"#),
        tool_call("loop-2", "double", r#"{"value":21}"#),
        tool_call("loop-3", "double", r#"{"value":21}"#),
        tool_call("loop-4", "double", r#"{"value":21}"#),
    ]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal.clone());
    let (agent, _events) = spawn_agent(executor).unwrap();

    let outcome = agent.prompt("loop").await.unwrap().result().await;
    assert!(
        matches!(outcome, Err(AgentError::Turn(message)) if message.contains("tool loop detected"))
    );
    assert_eq!(
        provider.seen().len(),
        4,
        "four model calls requested the loop"
    );
    assert_eq!(
        journal.admissions.lock().unwrap().len(),
        3,
        "the fourth effect must be refused before durable admission"
    );
    assert_eq!(journal.completions.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn typed_prompt_decision_refuses_execution_before_durable_tool_admission() {
    let provider = ScriptedProvider::new(vec![
        tool_call("prompt-1", "double", r#"{"value":21}"#),
        ok("I need approval before doubling."),
    ]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal.clone())
        .tool_policy(|name: &str, _arguments: &serde_json::Value| {
            ToolPolicyDecision::prompt(
                "test.run_contract",
                "approval_required",
                format!("{name} requires approval"),
                "approval-1",
            )
        });
    let (agent, _events) = spawn_agent(executor).unwrap();

    let outcome = agent.prompt("double").await.unwrap().result().await;
    assert_eq!(
        outcome
            .expect("a policy refusal is an observation, not a turn failure")
            .final_message,
        "I need approval before doubling."
    );
    assert!(journal.admissions.lock().unwrap().is_empty());
    assert!(journal.completions.lock().unwrap().is_empty());
    let seen = provider.seen();
    assert_eq!(seen.len(), 2, "the model is called again with the refusal");
    let refusal = seen[1]
        .2
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some("prompt-1"))
        .expect("the refused call receives a tool result");
    assert!(
        refusal.content.contains("was not executed"),
        "{}",
        refusal.content
    );
    assert!(
        refusal.content.contains("approval_required"),
        "{}",
        refusal.content
    );
    assert!(
        refusal.content.contains("approval-1"),
        "{}",
        refusal.content
    );
}

fn truncated(
    response: Result<ChatResponse, TransportError>,
) -> Result<ChatResponse, TransportError> {
    response.map(|response| ChatResponse {
        output_truncated: true,
        output_stop: None,
        ..response
    })
}

#[tokio::test]
async fn a_truncated_final_answer_is_marked_instead_of_passing_as_complete() {
    let provider = ScriptedProvider::new(vec![truncated(ok("The three steps are: first"))]);
    let (agent, _events) =
        spawn_agent(executor(provider, RecoveryCapability::ReconcileOnly)).unwrap();

    let result = agent
        .prompt("steps?")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();
    assert!(
        result
            .final_message
            .starts_with("The three steps are: first"),
        "{}",
        result.final_message
    );
    assert!(
        result.final_message.contains("[response truncated"),
        "a cut-off answer must say so: {}",
        result.final_message
    );
}

#[tokio::test]
async fn tool_calls_from_a_truncated_response_are_not_admitted() {
    let provider = ScriptedProvider::new(vec![
        truncated(tool_call("cut-1", "double", r#"{"value":21}"#)),
        ok("retrying later"),
    ]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal.clone());
    let (agent, _events) = spawn_agent(executor).unwrap();

    let result = agent
        .prompt("double")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(result.final_message, "retrying later");
    assert!(
        journal.admissions.lock().unwrap().is_empty(),
        "a call whose arguments may be cut off must never reach admission"
    );
    let seen = provider.seen();
    let refusal = seen[1]
        .2
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some("cut-1"))
        .expect("the cut-off call receives a tool result");
    assert!(
        refusal.content.contains("was not executed"),
        "{}",
        refusal.content
    );
    assert!(
        refusal.content.contains("output-token limit"),
        "{}",
        refusal.content
    );
}

fn stopped(
    response: Result<ChatResponse, TransportError>,
    stop: OutputStop,
) -> Result<ChatResponse, TransportError> {
    response.map(|response| ChatResponse {
        output_stop: Some(stop),
        ..response
    })
}

#[tokio::test]
async fn an_interrupted_reply_fails_the_turn_and_none_of_it_is_used() {
    let provider = ScriptedProvider::new(vec![stopped(
        tool_call("lost-1", "double", r#"{"value":21}"#),
        OutputStop::Interrupted("insufficient_system_resource".into()),
    )]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let executor = executor(provider, RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal.clone());
    let (agent, _events) = spawn_agent(executor).unwrap();

    let error = agent
        .prompt("double")
        .await
        .unwrap()
        .result()
        .await
        .expect_err("an interrupted reply is not an answer");
    assert!(
        error.to_string().contains("interrupted")
            && error.to_string().contains("insufficient_system_resource"),
        "{error}"
    );
    assert!(
        journal.admissions.lock().unwrap().is_empty(),
        "a call from an interrupted reply must never reach admission"
    );
}

#[tokio::test]
async fn a_filtered_answer_is_marked_and_its_tool_calls_are_not_admitted() {
    let provider = ScriptedProvider::new(vec![
        stopped(
            tool_call("filtered-1", "double", r#"{"value":21}"#),
            OutputStop::Filtered,
        ),
        stopped(ok("The part that came through"), OutputStop::Filtered),
    ]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal.clone());
    let (agent, _events) = spawn_agent(executor).unwrap();

    let result = agent
        .prompt("double")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();
    assert!(
        journal.admissions.lock().unwrap().is_empty(),
        "a call from a filtered reply must never reach admission"
    );
    let seen = provider.seen();
    let refusal = seen[1]
        .2
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some("filtered-1"))
        .expect("the filtered call receives a tool result");
    assert!(
        refusal.content.contains("was not executed") && refusal.content.contains("content filter"),
        "{}",
        refusal.content
    );
    assert!(
        result
            .final_message
            .starts_with("The part that came through")
            && result.final_message.contains("[response filtered"),
        "a filtered answer must say so: {}",
        result.final_message
    );
}

#[tokio::test]
async fn typed_deny_decision_is_returned_to_the_model_without_admission() {
    let provider = ScriptedProvider::new(vec![
        tool_call("deny-1", "double", r#"{"value":21}"#),
        ok("That tool is not allowed here."),
    ]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal.clone())
        .tool_policy(|name: &str, _arguments: &serde_json::Value| {
            ToolPolicyDecision::deny(
                "test.run_contract",
                "tool_denied",
                format!("{name} is denied"),
            )
        });
    let (agent, _events) = spawn_agent(executor).unwrap();

    let outcome = agent.prompt("double").await.unwrap().result().await;
    assert!(outcome.is_ok(), "deny must not abort the turn: {outcome:?}");
    assert!(journal.admissions.lock().unwrap().is_empty());
    let seen = provider.seen();
    let refusal = seen[1]
        .2
        .iter()
        .find(|message| message.tool_call_id.as_deref() == Some("deny-1"))
        .expect("the refused call receives a tool result");
    assert!(
        refusal.content.contains("policy decision `deny`"),
        "{}",
        refusal.content
    );
    assert!(
        refusal.content.contains("Do not retry"),
        "{}",
        refusal.content
    );
}

#[tokio::test]
async fn policy_refusal_emits_exactly_one_blocked_tool_result() {
    let provider = ScriptedProvider::new(vec![
        tool_call("deny-once", "double", r#"{"value":21}"#),
        ok("That tool is not allowed here."),
    ]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let executor = executor(provider, RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal)
        .tool_policy(|name: &str, _arguments: &serde_json::Value| {
            ToolPolicyDecision::deny(
                "test.run_contract",
                "tool_denied",
                format!("{name} is denied"),
            )
        });
    let (agent, mut events) = spawn_agent(executor).unwrap();

    let outcome = agent.prompt("double").await.unwrap().result().await;
    assert!(outcome.is_ok(), "deny must not abort the turn: {outcome:?}");
    let mut statuses = Vec::new();
    while let Some(event) = events.recv().await {
        if event.kind == AgentEventKind::ToolResult {
            let payload = event.decode_payload::<serde_json::Value>().unwrap();
            assert_eq!(payload["call_id"], "deny-once");
            statuses.push(payload["status"].as_str().unwrap_or_default().to_owned());
        }
        if event.kind.is_terminal() {
            break;
        }
    }
    assert_eq!(
        statuses,
        vec!["blocked"],
        "a refused call must have one result, not a blocked and a failed one"
    );
}

#[tokio::test]
async fn outer_and_registry_tool_policy_evidence_are_composed_before_journaling() {
    let provider = ScriptedProvider::new(vec![
        tool_call("policy-1", "registry_policy", r#"{}"#),
        ok("done"),
    ]);
    let tools = Tools::builder().tool(RegistryPolicyTool).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let executor = executor(provider, RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal.clone())
        .tool_policy(|_name: &str, _arguments: &serde_json::Value| {
            ToolPolicyDecision::allow(
                "test.outer",
                "outer_admitted",
                "the run contract admitted the exact call",
            )
        });
    let (agent, _events) = spawn_agent(executor).unwrap();

    agent
        .prompt("exercise policy composition")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();
    let completions = journal.completions.lock().unwrap();
    let decision = completions[0]
        .3
        .tool_policy
        .as_ref()
        .expect("composed policy is durable");
    assert_eq!(
        decision
            .evidence
            .iter()
            .map(|evidence| evidence.source.as_str())
            .collect::<Vec<_>>(),
        vec!["test.outer", "test.registry"]
    );
}

#[tokio::test]
async fn native_tool_schemas_are_deferred_until_tool_search_activates_them() {
    let provider = ScriptedProvider::new(vec![
        tool_call("search-1", "tool_search", r#"{"query":"double number"}"#),
        tool_call("call-1", "double", r#"{"value":21}"#),
        ok("42"),
    ]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let executor = ProviderTurnExecutor::new(
        provider.clone(),
        RecoveryCapability::ReconcileOnly,
        DurableTurnCursor::fresh(),
    )
    .tools(tools)
    .tool_journal(journal);
    let (agent, _events) = spawn_agent(executor).unwrap();

    let result = agent
        .prompt("find and use the doubling tool")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(result.final_message, "42");

    let visible = provider.seen_tools();
    assert_eq!(
        visible[0]
            .iter()
            .map(|definition| definition.name.as_str())
            .collect::<Vec<_>>(),
        vec!["tool_search"]
    );
    assert!(visible[1]
        .iter()
        .any(|definition| definition.name == "double"));
    assert!(visible[2]
        .iter()
        .any(|definition| definition.name == "double"));
}

#[tokio::test]
async fn oversized_tool_result_is_journaled_and_continuation_receives_spill_locator() {
    let provider = ScriptedProvider::new(vec![
        tool_call("call-spill", "double", r#"{"value":21}"#),
        ok("used bounded result"),
    ]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let spill = Arc::new(MemorySpillStore::default());
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal)
        .spill_store(spill.clone(), 1);
    let (agent, _events) = spawn_agent(executor).unwrap();
    agent
        .prompt("double")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();
    let seen = provider.seen();
    assert!(seen[1].2[2].content.starts_with("4"));
    assert!(seen[1].2[2].content.contains("hsm-spill://"));
    assert_eq!(spill.len(), 1);
    let locator = seen[1].2[2]
        .content
        .split("\n\n[complete result available at ")
        .nth(1)
        .and_then(|tail| tail.split(';').next())
        .expect("locator in continuation");
    assert_eq!(spill.get(locator).as_deref(), Some("42"));
}

#[tokio::test]
async fn registered_tools_fail_before_provider_dispatch_without_durable_journal() {
    let provider = ScriptedProvider::new(vec![ok("must remain unused")]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly).tools(tools);
    let (agent, _events) = spawn_agent(executor).unwrap();

    let outcome = agent.prompt("double 21").await.unwrap().result().await;
    assert!(
        matches!(outcome, Err(AgentError::Turn(message)) if message.contains("durable execution journal"))
    );
    assert!(provider.seen().is_empty());
}

#[tokio::test]
async fn durable_tool_result_replays_without_reexecuting_or_recompleting() {
    let provider = ScriptedProvider::new(vec![
        tool_call("call-replay", "double", r#"{"value":21}"#),
        ok("used replay"),
    ]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal {
        next_admission: Mutex::new(Some(ToolAdmission::Replay(ToolExecution::text("84")))),
        ..RecordingToolJournal::default()
    });
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal.clone());
    let (agent, _events) = spawn_agent(executor).unwrap();

    let result = agent
        .prompt("double")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(result.final_message, "used replay");
    assert_eq!(provider.seen()[1].2[2].content, "84");
    assert!(journal.completions.lock().unwrap().is_empty());
}

#[tokio::test]
async fn tool_effect_with_unjournaled_result_requires_reconciliation() {
    let provider = ScriptedProvider::new(vec![tool_call(
        "call-ambiguous",
        "double",
        r#"{"value":21}"#,
    )]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal {
        fail_complete: true,
        ..RecordingToolJournal::default()
    });
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal);
    let (agent, _events) = spawn_agent(executor).unwrap();

    let outcome = agent.prompt("double").await.unwrap().result().await;
    assert!(
        matches!(outcome, Err(AgentError::ReconciliationRequired(message)) if message.contains("could not be journaled"))
    );
    assert_eq!(
        provider.seen().len(),
        1,
        "provider continuation must not run"
    );
}

#[tokio::test]
async fn unsupported_tool_becomes_a_failed_result_and_the_turn_can_continue() {
    let provider = ScriptedProvider::new(vec![
        tool_call("missing-1", "not_registered", "{}"),
        ok("continued after refusal"),
    ]);
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly);
    let (agent, _events) = spawn_agent(executor).unwrap();

    let result = agent
        .prompt("try it")
        .await
        .unwrap()
        .result()
        .await
        .unwrap();
    assert_eq!(result.final_message, "continued after refusal");
    let seen = provider.seen();
    assert_eq!(seen[1].2[2].role, ChatRole::Tool);
    assert!(seen[1].2[2].content.contains("is not registered"));
}

#[tokio::test(start_paused = true)]
async fn server_requested_delay_precedes_retry_and_clone_is_value_identical() {
    let provider = ScriptedProvider::new(vec![
        Err(TransportError::provider_rejected("429", false)
            .with_server_delay(std::time::Duration::from_secs(30))),
        ok("after delay"),
    ]);
    let executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly);
    let (agent, _events) = spawn_agent(executor).unwrap();
    let started = tokio::time::Instant::now();

    let result = agent.prompt("wait").await.unwrap().result().await.unwrap();
    assert_eq!(result.final_message, "after delay");
    assert!(started.elapsed() >= std::time::Duration::from_secs(30));
    let seen = provider.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].0, seen[1].0);
    assert_eq!(seen[0].2, seen[1].2);
}

#[tokio::test]
async fn deferred_compaction_lane_installs_and_emits_receipt_event() {
    use hearth_agent_context::{
        CompactionGate, CompactionPlan, ContextConfig, DeferredConfig, GateDecision, GateMarker,
        GateProposal, SummaryProvider, TranscriptItem,
    };
    use hearth_agent_core::{EventSink, Prompt, TurnCancellation, TurnExecutor};
    use hearth_agent_transport::DeferredCompactionLane;

    struct AdmitAll;
    impl CompactionGate for AdmitAll {
        fn admit(&self, _markers: &[GateMarker], _proposal: &GateProposal) -> GateDecision {
            GateDecision {
                admitted: true,
                refusal_reason: None,
                receipt: serde_json::json!({ "gate": "admit-all" }),
            }
        }
    }
    struct FixedSummary;
    impl SummaryProvider for FixedSummary {
        fn summarize(&self, _plan: &CompactionPlan) -> String {
            "deferred summary".to_owned()
        }
        fn inventory(&self, _plan: &CompactionPlan) -> Vec<GateMarker> {
            Vec::new()
        }
        fn rollback_pointer(&self, _plan: &CompactionPlan) -> String {
            "leaf-1".to_owned()
        }
    }

    let provider = ScriptedProvider::new((1..=5).map(|i| ok(&format!("answer {i}"))).collect());
    let mut turn_executor = executor(provider, RecoveryCapability::ReconcileOnly)
        // compact_at_percent 0 => the soft threshold is always crossed while
        // the real window stays far away (no forced path in this test).
        .context_config(ContextConfig {
            compact_at_percent: 0,
            ..ContextConfig::default()
        })
        .deferred_compaction(DeferredCompactionLane::new(
            DeferredConfig::default(),
            Arc::new(AdmitAll),
            Arc::new(FixedSummary),
        ));
    let (events, mut stream) = EventSink::channel("deferred-session".to_owned());

    for i in 1..=5 {
        turn_executor
            .execute(
                Prompt::from(format!("question {i}")),
                &events,
                TurnCancellation::new(),
            )
            .await
            .unwrap();
    }

    // The committed history contains the gate-admitted compaction summary,
    // and the turns recorded during observation survived installation.
    let items = turn_executor.context().items();
    assert!(items
        .iter()
        .any(|item| matches!(item, TranscriptItem::Compaction { .. })));

    drop(events);
    let mut lifecycle = Vec::new();
    while let Some(event) = stream.recv().await {
        if matches!(event.kind, AgentEventKind::ContextCompaction) {
            let payload: serde_json::Value = serde_json::from_str(event.payload.get()).unwrap();
            lifecycle.push(payload["outcome"].as_str().unwrap_or_default().to_owned());
            if payload["outcome"] == "installed" {
                assert_eq!(payload["phase"], "turn_commit");
                assert!(payload["receipt"]["gate"]["admitted"].as_bool().unwrap());
                assert_eq!(payload["validation"]["mode"], "deferred");
                assert!(payload["validation"]["misses"]
                    .as_array()
                    .unwrap()
                    .is_empty());
            }
        }
    }
    assert_eq!(
        lifecycle,
        vec!["planned".to_owned(), "installed".to_owned()]
    );
}

/// A pause requested before the executor reaches its first boundary parks it
/// there with no provider call made; resume continues the same turn and it
/// completes normally, with the pause and resume visible in the event stream.
#[tokio::test]
async fn pause_parks_at_the_next_boundary_and_resume_continues_the_same_turn() {
    use hearth_agent_core::{EventSink, Prompt, TurnCancellation, TurnExecutor};
    let provider = ScriptedProvider::new(vec![
        tool_call("call-1", "double", r#"{"value":21}"#),
        ok("done"),
    ]);
    let tools = Tools::builder().tool(double).build().unwrap();
    let journal = Arc::new(RecordingToolJournal::default());
    let mut executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly)
        .tools(tools)
        .tool_journal(journal);
    let (events, mut stream) = EventSink::channel("pause-session".into());
    let cancellation = TurnCancellation::new();
    assert!(
        cancellation.pause(),
        "first pause request transitions to paused"
    );
    assert!(!cancellation.pause(), "a repeat pause is not a transition");

    let control = cancellation.clone();
    let turn = tokio::spawn(async move {
        executor
            .execute(Prompt::from("go"), &events, cancellation)
            .await
    });
    // Let the executor reach the boundary and park.
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(provider.seen().is_empty(), "no provider call while parked");
    assert!(control.is_paused());

    assert!(control.resume());
    let result = turn.await.unwrap().unwrap();
    assert_eq!(result, "done");
    assert_eq!(
        provider.seen().len(),
        2,
        "the parked turn ran to completion"
    );

    let mut kinds = Vec::new();
    while let Ok(Some(event)) =
        tokio::time::timeout(std::time::Duration::from_millis(50), stream.recv()).await
    {
        kinds.push(event.kind);
    }
    let paused = kinds
        .iter()
        .position(|kind| *kind == AgentEventKind::TurnPaused)
        .expect("turn.paused emitted");
    let resumed = kinds
        .iter()
        .position(|kind| *kind == AgentEventKind::TurnResumed)
        .expect("turn.resumed emitted");
    let first_model_call = kinds
        .iter()
        .position(|kind| *kind == AgentEventKind::ModelCallStarted)
        .expect("model call after resume");
    assert!(paused < resumed && resumed < first_model_call);
}

/// Cancellation wins over a pause: a parked turn ends as `Cancelled` with no
/// provider call and nothing committed.
#[tokio::test]
async fn cancel_while_paused_ends_the_parked_turn_without_a_provider_call() {
    use hearth_agent_core::{EventSink, Prompt, TurnCancellation, TurnExecutor};
    let provider = ScriptedProvider::new(vec![ok("never")]);
    let mut executor = executor(provider.clone(), RecoveryCapability::ReconcileOnly);
    let (events, _stream) = EventSink::channel("pause-cancel-session".into());
    let cancellation = TurnCancellation::new();
    assert!(cancellation.pause());
    let control = cancellation.clone();
    let turn = tokio::spawn(async move {
        executor
            .execute(Prompt::from("go"), &events, cancellation)
            .await
    });
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(control.cancel());
    let result = turn.await.unwrap();
    assert!(matches!(result, Err(AgentError::Cancelled)), "{result:?}");
    assert!(provider.seen().is_empty());
    assert!(!control.pause(), "a cancelled turn cannot be paused");
}
