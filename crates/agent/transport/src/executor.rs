//! `TurnExecutor` over a Tower provider stack.
//!
//! ## Provenance (Apache-2.0 §4)
//!
//! Derived from the driver/model-run split in nanocodex
//! `crates/nanocodex/src/agent.rs` and `crates/nanocodex-service/src/service.rs`,
//! pinned at commit `81386c9885c96c91fba235d634e391b198e660f1`
//! (<https://github.com/gakonst/nanocodex>, `MIT OR Apache-2.0`,
//! Copyright (c) 2026 Nanocodex Contributors). Vendored reference source lives
//! at `third_party/nanocodex/`; see its `PROVENANCE.md`.
//!
//! **Modifications from upstream:**
//! - Session continuity is retained history resent per call, not
//!   `previous_response_id` on a persistent WebSocket; upstream's
//!   reconnect-and-replay durability is deliberately not ported (adoption
//!   plan §2) — recovery belongs to the tool-cycle journal.
//! - Ambiguous transport failures surface as the typed
//!   `AgentError::ReconciliationRequired`, never as a retryable error.
//! - Idempotency keys are `{session_id}:{turn}` per the Company OS
//!   `CycleKey` contract.

use hearth_agent_context::{
    ClearPolicy, CompactionBoundary, CompactionEconomics, CompactionGate, ContextConfig,
    ContextManager, CostAwareCompactionPolicy, DeferredCompactor, DeferredConfig, DeferredOutcome,
    MessageRole, MicrocompactionPolicy, OutputPart, ProjectionFact, RestoreHint, SummaryProvider,
    TranscriptItem,
};
use hearth_agent_core::{
    AgentError, AgentEventKind, EventSink, Prompt, TurnCancellation, TurnExecutor,
};
use hearth_agent_tools::{
    CleanupStatus, ToolContext, ToolExecution, ToolInput, ToolPolicy, ToolPolicyDecision,
    ToolProjectionFact, Tools,
};
use std::collections::HashMap;
use std::sync::Arc;
use tower::retry::Retry;
use tower::{Service, ServiceExt};

use crate::attempt::{
    BoundaryOutcome, ChatMessage, ChatResponse, ChatRole, OutputStop, ProviderAttempt,
    ProviderToolCall, TraceContext, TransportError,
};
use crate::detach::{detached_stub, DetachedWork, DetachedWorkHost, LandedResult};
use crate::retry::{ProviderRetryPolicy, RecoveryCapability};
use crate::spill::{
    spill_tool_result, EvidenceReducer, ObservationProjectionPolicy, PendingObservationProjection,
    SpillStore,
};
use crate::tool_loop::{ToolLoopGuard, ToolLoopPolicy};

/// Default attempt budget per model call, matching upstream's max attempts.
const DEFAULT_MAX_ATTEMPTS: u32 = 3;
const DEFAULT_MAX_MODEL_CALLS: u32 = 32;
const MAX_TOOL_CALLS_PER_RESPONSE: usize = 64;
const MAX_PROMPT_BYTES: usize = 1024 * 1024;
const MINIMAL_MAX_MODEL_CALLS: u32 = 8;
const MINIMAL_MAX_TOOL_CALLS_PER_RESPONSE: usize = 8;
const MINIMAL_MAX_PROMPT_BYTES: usize = 256 * 1024;

/// Controls whether model/tool payloads are copied into lifecycle events.
///
/// Compact events are the default for the minimal headless path: the provider
/// still receives the complete request, but the event stream carries counts
/// and sizes instead of a second copy of the prompt, tool schemas, and tool
/// results. Full events remain available to ACP and diagnostic/replay hosts.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum EventDetail {
    Compact,
    #[default]
    Full,
}

/// Deterministic byte fixture for the prompt material owned by the transport
/// before provider-specific envelope fields are added.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct OverheadMeasurement {
    pub system_prompt_bytes: usize,
    pub tool_schema_bytes: usize,
    pub tool_count: usize,
    pub total_bytes: usize,
}

/// Complete transport-owned state required to continue a provider session.
/// Host-owned workspace, principal, policy, effects, and artifact metadata
/// belong in the surrounding `SessionCheckpoint`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProviderResumeState {
    pub transcript: Vec<TranscriptItem>,
    pub provider_turn_cursor: u64,
}

/// Durable high-water mark for provider model-call ids in one session.
///
/// Callers reconstructing an executor for an existing session must load the
/// last allocated turn from their durable dispatch journal and pass it to
/// [`ProviderTurnExecutor::new`]. A fresh durable session uses [`Self::fresh`].
/// The next provider call is allocated `last + 1`.
///
/// The wrapper makes the recovery boundary explicit at construction sites;
/// it does not itself persist. Persistence must happen before the provider
/// boundary is crossed (the Company OS adapter does this in its dispatch
/// journal).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DurableTurnCursor {
    last_allocated: u64,
}

/// Durable decision returned before a registered tool may execute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolAdmission {
    /// The journal durably claimed this fresh call; execution may begin.
    Execute,
    /// A durable result already exists; replay it without re-executing.
    Replay(ToolExecution),
    /// A prior claim has no durable result and cannot be proven safe to replay.
    ReconciliationRequired(String),
}

/// Crash-safe journal binding for model-requested registered tools.
///
/// `admit` must durably record/resolve the call before returning `Execute`.
/// `complete` must durably persist the exact result after execution. A failure
/// in either method stops the model loop; an effect is never silently retried.
#[async_trait::async_trait]
pub trait ToolExecutionJournal: Send + Sync {
    /// `trace` is the host identity the executor was built with. A journal
    /// that already holds a run scope should refuse a mismatch rather than
    /// trust the session id alone.
    async fn admit(
        &self,
        session_id: &str,
        turn: u64,
        call: &ProviderToolCall,
        trace: &TraceContext,
    ) -> Result<ToolAdmission, String>;

    async fn complete(
        &self,
        session_id: &str,
        turn: u64,
        call: &ProviderToolCall,
        result: &ToolExecution,
        trace: &TraceContext,
    ) -> Result<(), String>;

    /// Persists the real result of a call that was detached. `complete`
    /// already holds the stub the model saw as the tool result; this is the
    /// landing, delivered to the model as a later user message. Journals that
    /// do not track detached work keep the default no-op.
    async fn record_detached_result(
        &self,
        _session_id: &str,
        _landed: &LandedResult,
        _trace: &TraceContext,
    ) -> Result<(), String> {
        Ok(())
    }
}

impl DurableTurnCursor {
    /// Cursor for a new session whose durable journal contains no calls.
    #[must_use]
    pub const fn fresh() -> Self {
        Self { last_allocated: 0 }
    }

    /// Restores the high-water mark read from a durable dispatch journal.
    #[must_use]
    pub const fn from_last_allocated(last_allocated: u64) -> Self {
        Self { last_allocated }
    }

    /// Returns the durable provider-call high-water mark carried by this
    /// cursor. Resume hosts use it to fail closed when checkpoint state is
    /// ahead of the append-only provider journal and to avoid reusing turns
    /// allocated after the most recent successful checkpoint.
    #[must_use]
    pub const fn last_allocated(self) -> u64 {
        self.last_allocated
    }
}

/// The deferred-compaction lane injected into the executor: the crate-side
/// state machine plus the monolith-bound gate and summary provider. The
/// executor drives it at turn boundaries; the gate remains the authority.
pub struct DeferredCompactionLane {
    compactor: DeferredCompactor,
    gate: Arc<dyn CompactionGate + Send + Sync>,
    provider: Arc<dyn SummaryProvider + Send + Sync>,
    economics: Option<(CostAwareCompactionPolicy, CompactionEconomics)>,
}

impl DeferredCompactionLane {
    #[must_use]
    pub fn new(
        config: DeferredConfig,
        gate: Arc<dyn CompactionGate + Send + Sync>,
        provider: Arc<dyn SummaryProvider + Send + Sync>,
    ) -> Self {
        Self {
            compactor: DeferredCompactor::new(config),
            gate,
            provider,
            economics: None,
        }
    }

    /// Adds a cache-price/projected-savings gate to normal turn-boundary
    /// planning. Forced hard-window compaction still bypasses this economic
    /// preference and retains the semantic admission gate.
    #[must_use]
    pub fn cost_aware(
        mut self,
        policy: CostAwareCompactionPolicy,
        economics: CompactionEconomics,
    ) -> Self {
        self.economics = Some((policy, economics));
        self
    }
}

/// Turn executor dispatching through a capability-gated Tower retry stack.
///
/// `S` is the base provider service (an HTTP adapter, or a fake in tests). It
/// sees provider-agnostic [`ProviderAttempt`]s and maps them to its wire
/// format. The executor owns conversation history; the transport is stateless
/// across calls.
pub struct ProviderTurnExecutor<S>
where
    S: Service<ProviderAttempt, Response = ChatResponse, Error = TransportError>,
{
    service: Retry<ProviderRetryPolicy, S>,
    system_prompt: Option<String>,
    context: ContextManager,
    tools: Tools,
    deferred_tool_discovery: bool,
    deferred_catalog: Option<hearth_agent_tools::tool_search::DeferredCatalog>,
    tool_policy: Arc<dyn ToolPolicy>,
    tool_journal: Option<Arc<dyn ToolExecutionJournal>>,
    detach_host: Option<Arc<dyn DetachedWorkHost>>,
    microcompaction: Option<MicrocompactionPolicy>,
    deferred: Option<DeferredCompactionLane>,
    spill_store: Option<Arc<dyn SpillStore>>,
    spill_preview_bytes: usize,
    observation_projection_policy: ObservationProjectionPolicy,
    evidence_reducer: Option<Arc<dyn EvidenceReducer>>,
    turn: u64,
    max_attempts: u32,
    max_model_calls: u32,
    max_tool_calls_per_response: usize,
    max_prompt_bytes: usize,
    tool_loop_policy: ToolLoopPolicy,
    recovery_capability: RecoveryCapability,
    event_detail: EventDetail,
    trace: TraceContext,
}

impl<S> ProviderTurnExecutor<S>
where
    S: Service<ProviderAttempt, Response = ChatResponse, Error = TransportError>
        + Clone
        + Send
        + 'static,
    S::Future: Send,
{
    /// Wraps `service` in the retry stack gated on `capability`, restoring the
    /// session's mandatory durable provider-call cursor.
    ///
    /// `capability` must come from trusted provider configuration — never
    /// from a model or tool argument (tool_cycle_resume contract).
    #[must_use]
    pub fn new(
        service: S,
        capability: RecoveryCapability,
        durable_cursor: DurableTurnCursor,
    ) -> Self {
        let mut executor = Self {
            service: Retry::new(ProviderRetryPolicy::new(capability), service),
            system_prompt: None,
            context: ContextManager::new(ContextConfig::default()),
            tools: Tools::builder()
                .build()
                .expect("an empty tool registry is valid"),
            deferred_tool_discovery: true,
            deferred_catalog: None,
            tool_policy: Arc::new(|name: &str, _arguments: &serde_json::Value| {
                ToolPolicyDecision::allow(
                    "embeddable.registered_tools",
                    "registered_tool_admitted",
                    format!("registered host tool `{name}` is admitted"),
                )
            }),
            tool_journal: None,
            detach_host: None,
            microcompaction: None,
            deferred: None,
            spill_store: None,
            spill_preview_bytes: 12 * 1024,
            observation_projection_policy: ObservationProjectionPolicy::default(),
            evidence_reducer: None,
            turn: durable_cursor.last_allocated,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            max_model_calls: DEFAULT_MAX_MODEL_CALLS,
            max_tool_calls_per_response: MAX_TOOL_CALLS_PER_RESPONSE,
            max_prompt_bytes: MAX_PROMPT_BYTES,
            tool_loop_policy: ToolLoopPolicy::default(),
            recovery_capability: capability,
            event_detail: EventDetail::default(),
            trace: TraceContext::none(),
        };
        executor.rebuild_deferred_catalog();
        executor
    }

    /// The cooperative pause boundary. Called before every model call and
    /// every tool call: if a pause is requested the executor parks here with
    /// its pending state on the stack, emits `turn.paused`, and continues
    /// (emitting `turn.resumed`) when the pause is lifted. Cancellation while
    /// parked returns `Cancelled`, exactly as at any other boundary.
    ///
    /// Takes the executor's identity by value so no `&self` borrow lives
    /// across the park: `S` is not required to be `Sync`.
    fn park_if_paused<'a>(
        &self,
        events: &'a EventSink,
        cancellation: &'a TurnCancellation,
        boundary: &'static str,
    ) -> impl std::future::Future<Output = Result<(), AgentError>> + Send + 'a {
        let turn = self.turn;
        let trace = self.trace.to_json();
        async move {
            if !cancellation.is_paused() {
                return Ok(());
            }
            drop(events.emit_lazy(AgentEventKind::TurnPaused, || {
                serde_json::json!({
                    "turn": turn,
                    "boundary": boundary,
                    "trace": trace.clone(),
                })
            }));
            cancellation.wait_while_paused().await?;
            drop(events.emit_lazy(AgentEventKind::TurnResumed, || {
                serde_json::json!({
                    "turn": turn,
                    "boundary": boundary,
                    "trace": trace,
                })
            }));
            Ok(())
        }
    }

    /// Selects the payload detail copied into lifecycle events.
    #[must_use]
    pub fn event_detail(mut self, detail: EventDetail) -> Self {
        self.event_detail = detail;
        self
    }

    /// Binds the host identity every provider call and tool admission of this
    /// executor will carry. Set once at construction by the host; a model or
    /// tool argument can never change it.
    #[must_use]
    pub fn trace_context(mut self, trace: TraceContext) -> Self {
        self.trace = trace;
        self
    }

    /// The bound host identity.
    #[must_use]
    pub fn trace(&self) -> &TraceContext {
        &self.trace
    }

    /// Applies bounded defaults intended for the single-binary constrained
    /// harness. The broader product path keeps [`Self::new`] compatibility
    /// defaults and can opt into its own policy explicitly.
    #[must_use]
    pub fn minimal_limits(mut self) -> Self {
        self.replace_context_config(ContextConfig::minimal());
        self.max_model_calls = MINIMAL_MAX_MODEL_CALLS;
        self.max_tool_calls_per_response = MINIMAL_MAX_TOOL_CALLS_PER_RESPONSE;
        self.max_prompt_bytes = MINIMAL_MAX_PROMPT_BYTES;
        self
    }

    /// Replaces the context-management configuration (window size, caps).
    #[must_use]
    pub fn context_config(mut self, config: ContextConfig) -> Self {
        self.replace_context_config(config);
        self
    }

    /// Counts context tokens for this executor's model route with `counter`
    /// (bytes ÷ 4 by default). Survives a later [`Self::context_config`].
    #[must_use]
    pub fn token_counter(mut self, counter: Arc<dyn hearth_agent_context::TokenCounter>) -> Self {
        self.context.set_token_counter(counter);
        self
    }

    fn replace_context_config(&mut self, config: ContextConfig) {
        let counter = Arc::clone(self.context.token_counter());
        self.context = ContextManager::new(config);
        self.context.set_token_counter(counter);
    }

    /// Read access to the managed transcript and its token accounting.
    pub fn context(&self) -> &ContextManager {
        &self.context
    }

    /// Exports the committed provider transcript and durable call cursor after
    /// a terminal turn. Failed turns never append half-recorded transcript
    /// items, but their allocated cursor remains part of recovery identity.
    #[must_use]
    pub fn resume_state(&self) -> ProviderResumeState {
        ProviderResumeState {
            transcript: self.context.items().to_vec(),
            provider_turn_cursor: self.turn,
        }
    }

    /// Restores a validated checkpoint transcript before the executor enters
    /// the kernel driver. The durable turn cursor is supplied separately to
    /// [`Self::new`], keeping provider idempotency and transcript restoration
    /// explicit rather than inferred from each other.
    #[must_use]
    pub fn restored_transcript(mut self, items: Vec<TranscriptItem>) -> Self {
        self.context.record_items(items);
        self
    }

    /// Measures the exact system-prompt bytes and the JSON bytes of the tool
    /// definitions visible on the next model request. Token conversion remains
    /// a provider/tokenizer concern and is intentionally not guessed here.
    #[must_use]
    pub fn overhead_measurement(&self) -> OverheadMeasurement {
        let definitions = self.model_visible_tool_definitions();
        let system_prompt_bytes = self
            .system_prompt
            .as_deref()
            .map_or(0, |prompt| prompt.len());
        let tool_schema_bytes = if definitions.is_empty() {
            0
        } else {
            serde_json::to_vec(&definitions)
                .expect("validated tool definitions serialize")
                .len()
        };
        OverheadMeasurement {
            system_prompt_bytes,
            tool_schema_bytes,
            tool_count: definitions.len(),
            total_bytes: system_prompt_bytes.saturating_add(tool_schema_bytes),
        }
    }

    /// Records a projection fact established by trusted runtime evidence.
    ///
    /// This is the host seam for post-turn facts such as a complete consumer
    /// inventory. Tool output text and model messages are never parsed to
    /// manufacture projection authority.
    pub fn record_trusted_projection_fact(&mut self, fact: ProjectionFact) -> bool {
        self.context.record_projection_fact(fact)
    }

    /// Sets the stable system prompt sent as the first message of every call.
    #[must_use]
    pub fn system_prompt(mut self, prompt: impl Into<String>) -> Self {
        self.system_prompt = Some(prompt.into());
        self
    }

    /// Installs the validated heterogeneous registry used for model-requested
    /// function calls. Unknown calls become failed tool results returned to the
    /// model; they never bypass registry validation.
    #[must_use]
    pub fn tools(mut self, tools: Tools) -> Self {
        self.tools = tools;
        self.rebuild_deferred_catalog();
        self
    }

    /// Keeps native tool schemas out of provider requests until an admitted
    /// `tool_search` activates exact matches. Tool execution still crosses
    /// the ordinary typed policy and durable journal seams.
    #[must_use]
    pub fn deferred_tool_discovery(mut self, required: bool) -> Self {
        self.deferred_tool_discovery = required;
        self.rebuild_deferred_catalog();
        self
    }

    /// Installs the host's typed per-call policy adapter. Prompt and deny
    /// decisions stop before the durable execution journal is claimed.
    #[must_use]
    pub fn tool_policy(mut self, policy: impl ToolPolicy + 'static) -> Self {
        self.tool_policy = Arc::new(policy);
        self
    }

    /// Installs the mandatory durable admission/result journal for registered
    /// tool execution. Exposing registered tools without this seam fails
    /// before the provider is called.
    #[must_use]
    pub fn tool_journal(mut self, journal: Arc<dyn ToolExecutionJournal>) -> Self {
        self.tool_journal = Some(journal);
        self
    }

    /// Installs governed storage for oversized tool-result previews. The
    /// complete result is journaled first, then persisted to this store before
    /// the model receives a locator-bearing preview.
    /// Installs the host for detached tool work. With a host attached, every
    /// registered tool call is raced against a detach request for its exact
    /// call id; landed results are drained from the host before each model
    /// call. Without a host, tool calls block the loop as before.
    #[must_use]
    pub fn detach_host(mut self, host: Arc<dyn DetachedWorkHost>) -> Self {
        self.detach_host = Some(host);
        self
    }

    /// Enables per-tool microcompaction: before each model call, stale
    /// outputs of tools whose definition declares them clearable are
    /// replaced by stubs, which can avert a full compaction. Tools without
    /// a declaration are never touched.
    #[must_use]
    pub fn microcompaction(mut self, policy: MicrocompactionPolicy) -> Self {
        self.microcompaction = Some(policy);
        self
    }

    /// Runs the microcompaction pass against the declared tool policies.
    fn run_microcompaction(&mut self, events: &EventSink) {
        let Some(policy) = self.microcompaction.as_ref() else {
            return;
        };
        let declared: std::collections::HashMap<String, hearth_agent_tools::ToolCompaction> = self
            .tools
            .definitions()
            .into_iter()
            .filter_map(|definition| {
                definition
                    .compaction
                    .map(|compaction| (definition.name, compaction))
            })
            .collect();
        // The prompt being answered is not yet committed history, so it is
        // the newest turn the policy protects: count it here.
        let effective = MicrocompactionPolicy {
            min_age_turns: policy.min_age_turns.saturating_sub(1),
            min_output_bytes: policy.min_output_bytes,
        };
        let plan = self.context.plan_microcompaction(&effective, |name| {
            declared.get(name).map(|compaction| ClearPolicy {
                clearable: compaction.clearable,
                restore: match compaction.restore {
                    hearth_agent_tools::RestorePolicy::None => RestoreHint::None,
                    hearth_agent_tools::RestorePolicy::ReRun => RestoreHint::ReRun,
                    hearth_agent_tools::RestorePolicy::FromReceipt => RestoreHint::FromReceipt,
                },
            })
        });
        if plan.cleared.is_empty() {
            return;
        }
        let receipt = self.context.apply_microcompaction(&plan);
        if let Some(lane) = &mut self.deferred {
            lane.compactor.invalidate();
        }
        let turn = self.turn;
        drop(events.emit_lazy(AgentEventKind::ModelCallStarted, || {
            serde_json::json!({
                "turn": turn,
                "note": "microcompaction",
                "cleared": receipt.cleared,
                "estimated_tokens_before": receipt.estimated_tokens_before,
                "estimated_tokens_after": receipt.estimated_tokens_after,
            })
        }));
    }

    #[must_use]
    pub fn spill_store(mut self, store: Arc<dyn SpillStore>, preview_bytes: usize) -> Self {
        self.spill_store = Some(store);
        self.spill_preview_bytes = preview_bytes;
        self
    }

    /// Selects the model-visible projection for oversized results after the
    /// exact result has been persisted. This never changes journal or spill
    /// authority and defaults to [`ObservationProjectionPolicy::ImmediatePreview`].
    #[must_use]
    pub fn observation_projection_policy(mut self, policy: ObservationProjectionPolicy) -> Self {
        self.observation_projection_policy = policy;
        self
    }

    /// Installs the lower-cost receipt reducer. Its output is advisory: the
    /// transport still verifies exact source lines, digest, size, and locator.
    #[must_use]
    pub fn evidence_reducer(mut self, reducer: Arc<dyn EvidenceReducer>) -> Self {
        self.evidence_reducer = Some(reducer);
        self
    }

    /// Installs the deferred-compaction lane. Without it the executor never
    /// compacts — only the receipted truncation paths run.
    #[must_use]
    pub fn deferred_compaction(mut self, lane: DeferredCompactionLane) -> Self {
        self.deferred = Some(lane);
        self
    }

    /// Drives the deferred lane once and emits a `context.compaction` event
    /// for every significant outcome. Quiet states stay silent so the event
    /// stream carries lifecycle signal rather than polling noise.
    fn drive_deferred(&mut self, events: &EventSink, phase: &str, forced: bool) {
        let Some(lane) = &mut self.deferred else {
            return;
        };
        let outcome = if forced {
            lane.compactor.force(
                &mut self.context,
                lane.gate.as_ref(),
                lane.provider.as_ref(),
            )
        } else if let Some((policy, economics)) = lane.economics {
            lane.compactor.tick_cost_aware(
                &mut self.context,
                lane.gate.as_ref(),
                lane.provider.as_ref(),
                CompactionBoundary::Plan,
                &policy,
                economics,
            )
        } else {
            lane.compactor.tick(
                &mut self.context,
                lane.gate.as_ref(),
                lane.provider.as_ref(),
            )
        };
        let payload = match &outcome {
            DeferredOutcome::Idle
            | DeferredOutcome::Observing { .. }
            | DeferredOutcome::NotPlannable => None,
            DeferredOutcome::Planned => Some(serde_json::json!({ "outcome": "planned" })),
            DeferredOutcome::EconomicallyPlanned { report } => Some(serde_json::json!({
                "outcome": "economically_planned",
                "economics": report,
            })),
            DeferredOutcome::EconomicallyDeferred { report } => Some(serde_json::json!({
                "outcome": "economically_deferred",
                "economics": report,
            })),
            DeferredOutcome::Repaired { misses } => {
                Some(serde_json::json!({ "outcome": "repaired", "misses": misses }))
            }
            DeferredOutcome::Installed {
                receipt,
                validation,
            } => Some(serde_json::json!({
                "outcome": "installed",
                "receipt": receipt,
                "validation": validation,
            })),
            DeferredOutcome::Refused { reason } => {
                Some(serde_json::json!({ "outcome": "refused", "reason": reason }))
            }
            DeferredOutcome::Invalidated => Some(serde_json::json!({ "outcome": "invalidated" })),
        };
        if let Some(mut payload) = payload {
            payload["turn"] = serde_json::json!(self.turn);
            payload["phase"] = serde_json::json!(phase);
            drop(events.emit(AgentEventKind::ContextCompaction, payload));
        }
    }

    /// Overrides the per-call attempt budget.
    #[must_use]
    pub fn max_attempts(mut self, max_attempts: u32) -> Self {
        self.max_attempts = max_attempts.max(1);
        self
    }

    /// Bounds model → tool → model continuation so a provider cannot create an
    /// unending tool loop inside one accepted turn.
    #[must_use]
    pub fn max_model_calls(mut self, max_model_calls: u32) -> Self {
        self.max_model_calls = max_model_calls.max(1);
        self
    }

    /// Overrides the per-response model tool-call budget.
    #[must_use]
    pub fn max_tool_calls_per_response(mut self, maximum: usize) -> Self {
        self.max_tool_calls_per_response = maximum.max(1);
        self
    }

    /// Overrides the accepted prompt byte budget.
    #[must_use]
    pub fn max_prompt_bytes(mut self, maximum: usize) -> Self {
        self.max_prompt_bytes = maximum.max(1);
        self
    }

    /// Installs trusted repeated-call/cycle thresholds for one accepted turn.
    /// Exemptions are configuration, never model arguments.
    #[must_use]
    pub fn tool_loop_policy(mut self, policy: ToolLoopPolicy) -> Self {
        self.tool_loop_policy = policy;
        self
    }

    fn rebuild_deferred_catalog(&mut self) {
        if !self.deferred_tool_discovery {
            self.deferred_catalog = None;
            return;
        }
        let entries = self
            .tools
            .definitions()
            .into_iter()
            .map(hearth_agent_tools::tool_search::DeferredToolEntry::native)
            .collect();
        let mut catalog = hearth_agent_tools::tool_search::DeferredCatalog::new(1);
        catalog.complete_server("native", Ok(entries));
        self.deferred_catalog = Some(catalog);
    }

    fn model_visible_tool_definitions(&self) -> Vec<hearth_agent_tools::ToolDefinition> {
        if !self.deferred_tool_discovery {
            return self.tools.definitions();
        }
        if self.tools.definitions().is_empty() {
            return Vec::new();
        }
        let mut definitions = vec![hearth_agent_tools::tool_search::tool_search_definition(&[
            (
                "native".to_owned(),
                Some("in-process governed tools".to_owned()),
            ),
        ])];
        if let Some(catalog) = self.deferred_catalog.as_ref() {
            definitions.extend(catalog.available_definitions());
        }
        definitions
    }

    fn messages_for(
        &self,
        committed: &[TranscriptItem],
        pending: &[ChatMessage],
    ) -> Vec<ChatMessage> {
        let mut messages = Vec::with_capacity(committed.len() + pending.len() + 1);
        if let Some(system) = &self.system_prompt {
            messages.push(ChatMessage::text(ChatRole::System, system));
        }
        append_transcript_messages(&mut messages, committed);
        messages.extend_from_slice(pending);
        messages
    }
}

/// Provider-facing rendering of committed transcript history. Consecutive tool
/// calls are reconstructed as one assistant call batch so subsequent `tool`
/// messages remain valid OpenAI-compatible chat history.
fn append_transcript_messages(messages: &mut Vec<ChatMessage>, items: &[TranscriptItem]) {
    let mut index = 0;
    while index < items.len() {
        match &items[index] {
            TranscriptItem::Message {
                role,
                content,
                reasoning,
            } => messages.push(ChatMessage {
                role: match role {
                    MessageRole::System => ChatRole::System,
                    MessageRole::User => ChatRole::User,
                    MessageRole::Assistant => ChatRole::Assistant,
                },
                content: content.clone(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                reasoning: if *role == MessageRole::Assistant {
                    reasoning.clone()
                } else {
                    Vec::new()
                },
                cache_blocks: Vec::new(),
            }),
            TranscriptItem::Compaction { summary } => messages.push(ChatMessage::text(
                ChatRole::Assistant,
                format!("[conversation summary] {summary}"),
            )),
            TranscriptItem::ToolCall { .. } => {
                let mut calls = Vec::new();
                while let Some(TranscriptItem::ToolCall {
                    call_id,
                    name,
                    arguments,
                }) = items.get(index)
                {
                    calls.push(ProviderToolCall {
                        id: call_id.clone(),
                        name: name.clone(),
                        arguments: arguments.clone(),
                    });
                    index += 1;
                }
                messages.push(ChatMessage::assistant_tool_calls("", calls));
                continue;
            }
            TranscriptItem::ToolOutput { call_id, parts } => {
                let text = parts
                    .iter()
                    .filter_map(|part| match part {
                        OutputPart::Text { text } => Some(text.as_str()),
                        OutputPart::Image { .. } | OutputPart::Encrypted { .. } => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                messages.push(ChatMessage::tool_result(call_id, text));
            }
        }
        index += 1;
    }
}

impl<S> TurnExecutor for ProviderTurnExecutor<S>
where
    S: Service<ProviderAttempt, Response = ChatResponse, Error = TransportError>
        + Clone
        + Send
        + 'static,
    S::Future: Send,
{
    #[allow(
        clippy::excessive_nesting,
        reason = "the provider/tool-cycle state machine keeps each failure receipt beside its transition"
    )]
    async fn execute(
        &mut self,
        prompt: Prompt,
        events: &EventSink,
        cancellation: TurnCancellation,
    ) -> Result<String, AgentError> {
        if !self.tools.definitions().is_empty() && self.tool_journal.is_none() {
            return Err(AgentError::Turn(
                "registered provider tools require a durable execution journal".to_owned(),
            ));
        }
        if prompt.instruction.len() > self.max_prompt_bytes {
            return Err(AgentError::Turn(format!(
                "prompt exceeds {} bytes",
                self.max_prompt_bytes
            )));
        }
        let mut tool_loop = ToolLoopGuard::new(self.tool_loop_policy.clone())
            .map_err(|error| AgentError::Turn(format!("invalid tool-loop policy: {error}")))?;
        let mut pending_messages = vec![ChatMessage::text(ChatRole::User, &prompt.instruction)];
        let mut pending_transcript = vec![TranscriptItem::user(prompt.instruction)];
        let mut pending_projection_facts = Vec::new();
        let mut pending_observations = HashMap::new();

        for model_call in 1..=self.max_model_calls {
            if cancellation.is_cancelled() {
                return Err(AgentError::Cancelled);
            }
            self.park_if_paused(events, &cancellation, "model_call")
                .await?;
            let landed_call_ids = deliver_landed_results(
                self.detach_host.clone(),
                self.tool_journal.clone(),
                self.trace.clone(),
                self.event_detail,
                events,
                &mut pending_messages,
                &mut pending_transcript,
            )
            .await?;
            self.turn += 1;
            // Cheap, per-tool clearing first: it may avert the full
            // compaction and the lossy trim below.
            self.run_microcompaction(events);
            if self.context.active_context_tokens() >= self.context.config().context_window_tokens {
                self.drive_deferred(events, "pre_call", true);
            }
            // Budgeting governs the committed history. Pending calls/results
            // belong to this atomic turn and are never rewritten before the
            // provider has consumed them.
            let trimmed = self.context.trim_tool_outputs_to_fit_window();
            if trimmed > 0 {
                if let Some(lane) = &mut self.deferred {
                    lane.compactor.invalidate();
                }
                drop(events.emit_lazy(AgentEventKind::ModelCallStarted, || {
                    serde_json::json!({
                        "turn": self.turn,
                        "note": "context trim",
                        "tool_outputs_rewritten": trimmed,
                    })
                }));
            }
            let projection = self.context.prompt_projection();
            let projected_pending =
                project_pending_observations(&pending_messages, &mut pending_observations);
            let attempt = ProviderAttempt {
                messages: self.messages_for(&projection.items, &projected_pending),
                detached_call_ids: landed_call_ids.clone(),
                tool_choice: crate::ToolChoice::Auto,
                tools: self.model_visible_tool_definitions(),
                recovery_capability: self.recovery_capability,
                idempotency_key: format!("{}:{}", events.session_id(), self.turn),
                attempt: 1,
                max_attempts: self.max_attempts,
                events: events.clone(),
                trace: self.trace.clone(),
            };
            drop(events.emit_lazy(AgentEventKind::ModelCallStarted, || {
                let mut model_started = serde_json::json!({
                    "turn": self.turn,
                    "model_call": model_call,
                    "trace": self.trace.to_json(),
                    "max_attempts": self.max_attempts,
                    "event_detail": match self.event_detail {
                        EventDetail::Compact => "compact",
                        EventDetail::Full => "full",
                    },
                    "message_count": attempt.messages.len(),
                    "tool_count": attempt.tools.len(),
                    "projection": {
                        "superseded_read_count": projection.superseded_read_count(),
                        "elided_result_count": projection.elided_result_count(),
                    },
                });
                if self.event_detail == EventDetail::Full {
                    model_started["input"] = serde_json::json!({
                        "messages": attempt.messages.clone(),
                        "tools": attempt.tools.clone(),
                    });
                    model_started["projection"]["decisions"] =
                        serde_json::json!(projection.decisions);
                }
                model_started
            }));
            let outcome = self
                .service
                .ready()
                .await
                .map_err(map_transport_error)?
                .call(attempt)
                .await;
            let response = match outcome {
                Ok(response) => response,
                Err(error) => {
                    drop(events.emit_lazy(AgentEventKind::ModelCallFailed, || {
                        serde_json::json!({
                            "turn": self.turn,
                            "model_call": model_call,
                            "error": error.message,
                            "reconciliation_required":
                                matches!(error.boundary, BoundaryOutcome::Ambiguous),
                        })
                    }));
                    return Err(map_transport_error(error));
                }
            };
            // The provider service owns durable dispatch/accepted-response
            // persistence. Until it accepts this request, the host retains
            // every landing so a failed receipt or dispatch cannot lose it.
            if let Some(host) = &self.detach_host {
                host.acknowledge_landed(events.session_id(), &landed_call_ids)
                    .await
                    .map_err(|error| {
                        AgentError::ReconciliationRequired(format!(
                            "detached result acknowledgement failed: {error}"
                        ))
                    })?;
            }
            drop(events.emit_lazy(AgentEventKind::ModelCallCompleted, || {
                let mut model_completed = serde_json::json!({
                    "turn": self.turn,
                    "model_call": model_call,
                    "event_detail": match self.event_detail {
                        EventDetail::Compact => "compact",
                        EventDetail::Full => "full",
                    },
                    "message_bytes": response.message.len(),
                    "tool_call_count": response.tool_calls.len(),
                    "output_truncated": response.output_truncated,
                    "total_tokens": response.total_tokens,
                    "provider_usage": response.provider_usage.clone(),
                    "time_to_first_token_ms": response.time_to_first_token_ms,
                });
                if !response.usage.is_empty() {
                    model_completed["usage"] = serde_json::json!(response.usage);
                }
                if self.event_detail == EventDetail::Full {
                    model_completed["response"] = serde_json::json!(response.clone());
                }
                model_completed
            }));
            self.context.update_reported_tokens(response.total_tokens);

            if let Some(OutputStop::Interrupted(reason)) = &response.output_stop {
                // An interrupted reply is not a reply: none of its text is an
                // answer and none of its calls may run.
                return Err(AgentError::Turn(format!(
                    "provider interrupted the reply ({reason}); nothing it returned was used"
                )));
            }
            let response_filtered = response.output_stop == Some(OutputStop::Filtered);
            if response.tool_calls.is_empty() {
                if response.message.is_empty() {
                    return Err(AgentError::Turn(
                        if response_filtered {
                            "provider's content filter withheld the whole reply"
                        } else if response.output_truncated {
                            "provider hit its output-token limit before producing any content"
                        } else {
                            "provider returned neither assistant content nor tool calls"
                        }
                        .to_owned(),
                    ));
                }
                let mut response = response;
                if response.output_truncated {
                    // A cut-off answer must not pass as a complete one.
                    response.message.push_str(TRUNCATED_RESPONSE_MARKER);
                } else if response_filtered {
                    // Nor may one the provider's filter cut into.
                    response.message.push_str(FILTERED_RESPONSE_MARKER);
                }
                pending_transcript.push(TranscriptItem::assistant_with_reasoning(
                    response.message.clone(),
                    response.reasoning,
                ));
                // History advances only after a final response. Any provider or
                // tool-loop failure leaves no half-recorded exchange behind.
                self.context.record_items(pending_transcript);
                let _ = self
                    .context
                    .record_projection_facts(pending_projection_facts);
                self.drive_deferred(events, "turn_commit", false);
                return Ok(response.message);
            }
            if response.tool_calls.len() > self.max_tool_calls_per_response {
                return Err(AgentError::Turn(format!(
                    "provider requested {} tools in one response; limit is {}",
                    response.tool_calls.len(),
                    self.max_tool_calls_per_response
                )));
            }

            let response_truncated = response.output_truncated;
            let calls = response.tool_calls;
            pending_messages.push(ChatMessage::assistant_response(
                response.message.clone(),
                calls.clone(),
                response.reasoning.clone(),
            ));
            if !response.message.is_empty() {
                pending_transcript.push(TranscriptItem::assistant_with_reasoning(
                    response.message,
                    response.reasoning,
                ));
            } else if !response.reasoning.is_empty() {
                pending_transcript.push(TranscriptItem::assistant_with_reasoning(
                    "",
                    response.reasoning,
                ));
            }
            for call in calls {
                if cancellation.is_cancelled() {
                    return Err(AgentError::Cancelled);
                }
                self.park_if_paused(events, &cancellation, "tool_call")
                    .await?;
                drop(events.emit_lazy(AgentEventKind::ToolCall, || {
                    let mut tool_call = serde_json::json!({
                        "call_id": call.id,
                        "name": call.name,
                        "event_detail": match self.event_detail {
                            EventDetail::Compact => "compact",
                            EventDetail::Full => "full",
                        },
                        "argument_bytes": call.arguments.len(),
                    });
                    if self.event_detail == EventDetail::Full {
                        tool_call["arguments"] = serde_json::json!(call.arguments.clone());
                    }
                    tool_call
                }));
                let loop_token = match tool_loop.admit(&call.name, &call.arguments) {
                    Ok(token) => token,
                    Err(error) => {
                        drop(events.emit_lazy(AgentEventKind::ToolResult, || {
                            serde_json::json!({
                                "call_id": call.id,
                                "name": call.name,
                                "status": "blocked",
                                "reason_code": "tool_loop_detected",
                                "reason": error.to_string(),
                            })
                        }));
                        return Err(AgentError::Turn(error.to_string()));
                    }
                };
                pending_transcript.push(TranscriptItem::ToolCall {
                    call_id: call.id.clone(),
                    name: call.name.clone(),
                    arguments: call.arguments.clone(),
                });

                // A policy refusal already emitted its one `blocked` result.
                let mut policy_refused = false;
                let execution = if response_truncated {
                    // The provider stopped mid-response, so this call's
                    // arguments may be incomplete. It never reaches admission.
                    hearth_agent_tools::ToolExecution::not_started(format!(
                        "tool `{}` was not executed: the response that requested it was cut off \
                         at the output-token limit, so its arguments may be incomplete. \
                         Re-issue the call in a shorter response if it is still needed.",
                        call.name
                    ))
                } else if response_filtered {
                    // The provider's filter cut into the response: the same.
                    hearth_agent_tools::ToolExecution::not_started(filtered_call(&call.name))
                } else if self.deferred_tool_discovery
                    && call.name == hearth_agent_tools::tool_search::TOOL_SEARCH_NAME
                {
                    match serde_json::from_str::<hearth_agent_tools::tool_search::SearchInput>(
                        &call.arguments,
                    ) {
                        Ok(search) => {
                            let arguments = serde_json::to_value(&search).unwrap_or_default();
                            let decision = self.tool_policy.decide(&call.name, &arguments);
                            if !decision.is_executable() {
                                hearth_agent_tools::ToolExecution::error(
                                    "tool_search was refused by the typed tool policy",
                                )
                            } else {
                                match self
                                    .deferred_catalog
                                    .as_mut()
                                    .expect("deferred mode owns a catalog")
                                    .search(&search.query, search.limit)
                                {
                                    Ok(response) => {
                                        hearth_agent_tools::ToolExecution::json(&response)
                                    }
                                    Err(error) => hearth_agent_tools::ToolExecution::error(error),
                                }
                            }
                        }
                        Err(error) => hearth_agent_tools::ToolExecution::error(format!(
                            "invalid tool_search arguments: {error}"
                        )),
                    }
                } else if self.deferred_tool_discovery
                    && self
                        .deferred_catalog
                        .as_ref()
                        .and_then(|catalog| catalog.active_entry(&call.name))
                        .is_none()
                {
                    hearth_agent_tools::ToolExecution::error(format!(
                        "deferred tool `{}` was not activated by tool_search",
                        call.name
                    ))
                } else if let Some(tool) = self.tools.get(&call.name) {
                    match serde_json::from_str(&call.arguments) {
                        Ok(arguments) => match ToolInput::function(&arguments) {
                            Ok(input) => {
                                let decision = self.tool_policy.decide(&call.name, &arguments);
                                if !decision.is_executable() {
                                    let reason_code = decision
                                        .decisive_evidence()
                                        .first()
                                        .map(|evidence| evidence.reason_code.as_str())
                                        .unwrap_or("tool_policy_refused");
                                    let disposition = match decision.disposition {
                                        hearth_agent_tools::ToolPolicyDisposition::Allow => "allow",
                                        hearth_agent_tools::ToolPolicyDisposition::Prompt => {
                                            "prompt"
                                        }
                                        hearth_agent_tools::ToolPolicyDisposition::Deny => "deny",
                                    };
                                    drop(events.emit_lazy(AgentEventKind::ToolResult, || {
                                        serde_json::json!({
                                            "call_id": call.id,
                                            "name": call.name,
                                            "status": "blocked",
                                            "reason_code": reason_code,
                                            "tool_policy": decision,
                                        })
                                    }));
                                    // A refusal is an observation, not a turn
                                    // failure: the call never reaches durable
                                    // admission, and the model sees why so it
                                    // can adapt instead of losing the turn.
                                    policy_refused = true;
                                    hearth_agent_tools::ToolExecution::not_started(
                                        policy_refusal_text(&call.name, disposition, &decision),
                                    )
                                    .with_tool_policy(decision)
                                } else {
                                    match self
                                        .tool_journal
                                        .as_ref()
                                        .expect("registered tools checked above")
                                        .admit(events.session_id(), self.turn, &call, &self.trace)
                                        .await
                                        .map_err(|error| {
                                            AgentError::Turn(format!(
                                                "tool admission could not be journaled: {error}"
                                            ))
                                        })? {
                                        ToolAdmission::Execute => {
                                            let (mut result, detached) = execute_or_detach(
                                                self.detach_host.clone(),
                                                self.turn,
                                                Arc::clone(tool),
                                                input,
                                                events.session_id().to_owned(),
                                                &call,
                                            )
                                            .await;
                                            if detached {
                                                drop(events.emit_lazy(
                                                    AgentEventKind::ToolResult,
                                                    || {
                                                        serde_json::json!({
                                                            "call_id": call.id,
                                                            "name": call.name,
                                                            "status": "detached",
                                                            "detached": true,
                                                        })
                                                    },
                                                ));
                                            }
                                            result.tool_policy =
                                                Some(match result.tool_policy.take() {
                                                    Some(registry_decision) => {
                                                        ToolPolicyDecision::compose([
                                                            decision.clone(),
                                                            registry_decision,
                                                        ])
                                                    }
                                                    None => decision.clone(),
                                                });
                                            self.tool_journal
                                        .as_ref()
                                        .expect("registered tools checked above")
                                        .complete(
                                            events.session_id(),
                                            self.turn,
                                            &call,
                                            &result,
                                            &self.trace,
                                        )
                                        .await
                                        .map_err(|error| {
                                            AgentError::ReconciliationRequired(format!(
                                                "tool result could not be journaled after execution: {error}"
                                            ))
                                        })?;
                                            if let Some(store) = self.spill_store.as_ref() {
                                                let spilled = spill_tool_result(
                                                    Arc::clone(store),
                                                    events.session_id(),
                                                    self.turn,
                                                    &call.id,
                                                    &result.output,
                                                    self.spill_preview_bytes,
                                                )
                                                .await
                                                .map_err(|error| {
                                                    AgentError::ReconciliationRequired(format!(
                                                "tool result spill could not be persisted: {error}"
                                            ))
                                                })?;
                                                let observation = PendingObservationProjection::from_spilled_with_reducer(
                                                self.observation_projection_policy,
                                                result.output.clone(),
                                                &spilled,
                                                result.success(),
                                                self.evidence_reducer.as_deref(),
                                            )
                                            .await;
                                                let compact = observation.compact_text().to_owned();
                                                pending_observations
                                                    .insert(call.id.clone(), observation);
                                                ToolExecution {
                                                    output: compact,
                                                    ..result
                                                }
                                            } else {
                                                result
                                            }
                                        }
                                        ToolAdmission::Replay(result) => result,
                                        ToolAdmission::ReconciliationRequired(reason) => {
                                            return Err(AgentError::ReconciliationRequired(reason));
                                        }
                                    }
                                }
                            }
                            Err(error) => hearth_agent_tools::ToolExecution::error(format!(
                                "invalid tool arguments: {error}"
                            )),
                        },
                        Err(error) => hearth_agent_tools::ToolExecution::error(format!(
                            "invalid tool arguments: {error}"
                        )),
                    }
                } else {
                    hearth_agent_tools::ToolExecution::error(format!(
                        "tool `{}` is not registered",
                        call.name
                    ))
                };
                // Both fresh durable results (including spilled previews) and
                // journal replays pass this gate. Unknown effects must never
                // become an ordinary model-visible failure and be repeated.
                if execution.requires_reconciliation() {
                    drop(events.emit_lazy(AgentEventKind::ToolResult, || {
                        serde_json::json!({
                            "call_id": call.id,
                            "name": call.name,
                            "status": "reconciliation_required",
                            "reason_code": "tool_execution_unresolved",
                            "outcome": execution.outcome,
                            "cleanup": execution.cleanup,
                            "tool_policy": execution.tool_policy,
                        })
                    }));
                    return Err(AgentError::ReconciliationRequired(format!(
                        "tool `{}` call `{}` has unresolved execution or cleanup evidence",
                        call.name, call.id
                    )));
                }
                let status = if execution.success() {
                    "completed"
                } else {
                    "failed"
                };
                tool_loop.complete(loop_token, execution.success(), &execution.output);
                if execution.success() {
                    pending_projection_facts.extend(
                        execution
                            .projection_facts
                            .iter()
                            .cloned()
                            .map(|fact| projection_fact_for_call(&call.id, fact)),
                    );
                }
                if !policy_refused {
                    drop(events.emit_lazy(AgentEventKind::ToolResult, || {
                        let mut tool_result = serde_json::json!({
                            "call_id": call.id,
                            "name": call.name,
                            "status": status,
                            "outcome": execution.outcome,
                            "cleanup": execution.cleanup,
                            "event_detail": match self.event_detail {
                                EventDetail::Compact => "compact",
                                EventDetail::Full => "full",
                            },
                            "result_bytes": execution.output.len(),
                        });
                        if self.event_detail == EventDetail::Full {
                            tool_result["result"] = serde_json::json!(execution.output.clone());
                        }
                        tool_result
                    }));
                }
                pending_transcript.push(TranscriptItem::tool_output_text(
                    call.id.clone(),
                    execution.output.clone(),
                ));
                pending_messages.push(ChatMessage::tool_result(call.id, execution.output));
            }
        }

        Err(AgentError::Turn(format!(
            "model/tool loop exceeded {} model calls",
            self.max_model_calls
        )))
    }
}

fn project_pending_observations(
    pending: &[ChatMessage],
    observations: &mut HashMap<String, PendingObservationProjection>,
) -> Vec<ChatMessage> {
    let mut projected = pending.to_vec();
    for message in &mut projected {
        let Some(call_id) = message.tool_call_id.as_deref() else {
            continue;
        };
        if let Some(observation) = observations.get_mut(call_id) {
            message.content = observation.next_text();
        }
    }
    projected
}

/// Delivers detached results that landed since the last model call as
/// user-role messages, journaling each landing first. A landing that cannot
/// be journaled stops the loop: the model must never act on a result the
/// durable record does not hold.
///
/// A free function taking owned handles: the executor's base service is not
/// required to be `Sync`, so no `&self` may live across these awaits.
async fn deliver_landed_results(
    host: Option<Arc<dyn DetachedWorkHost>>,
    journal: Option<Arc<dyn ToolExecutionJournal>>,
    trace: TraceContext,
    event_detail: EventDetail,
    events: &EventSink,
    pending_messages: &mut Vec<ChatMessage>,
    pending_transcript: &mut Vec<TranscriptItem>,
) -> Result<Vec<String>, AgentError> {
    let Some(host) = host else {
        return Ok(Vec::new());
    };
    let landed = host
        .pending_landed(events.session_id())
        .await
        .map_err(|error| {
            AgentError::ReconciliationRequired(format!(
                "detached results could not be recovered: {error}"
            ))
        })?;
    let mut call_ids = Vec::with_capacity(landed.len());
    for result in landed {
        if let Some(journal) = journal.as_ref() {
            journal
                .record_detached_result(events.session_id(), &result, &trace)
                .await
                .map_err(|error| {
                    AgentError::ReconciliationRequired(format!(
                        "detached tool result could not be journaled: {error}"
                    ))
                })?;
        }
        // The same stop gate as a foreground result (L03): an unresolved
        // effect is journaled above, never shown to the model as ordinary
        // output, and stays unacknowledged for reconciliation.
        if result.result.requires_reconciliation() {
            drop(events.emit_lazy(AgentEventKind::ToolResult, || {
                serde_json::json!({
                    "call_id": result.call_id,
                    "name": result.tool_name,
                    "status": "reconciliation_required",
                    "reason_code": "tool_execution_unresolved",
                    "detached": true,
                    "outcome": result.result.outcome,
                    "cleanup": result.result.cleanup,
                })
            }));
            return Err(AgentError::ReconciliationRequired(format!(
                "detached tool `{}` call `{}` has unresolved execution or cleanup evidence",
                result.tool_name, result.call_id
            )));
        }
        drop(events.emit_lazy(AgentEventKind::ToolResult, || {
            let mut tool_result = serde_json::json!({
                "call_id": result.call_id,
                "name": result.tool_name,
                "status": "landed",
                "detached": true,
                "outcome": result.result.outcome,
                "cleanup": result.result.cleanup,
                "result_bytes": result.result.output.len(),
            });
            if event_detail == EventDetail::Full {
                tool_result["result"] = serde_json::json!(result.result.output.clone());
            }
            tool_result
        }));
        let text = result.model_text();
        pending_transcript.push(TranscriptItem::user(text.clone()));
        pending_messages.push(ChatMessage::text(ChatRole::User, text));
        call_ids.push(result.call_id);
    }
    Ok(call_ids)
}

/// Runs one admitted tool call. With a detach host, the call is spawned and
/// raced against a detach request for its exact id: if the detach wins, the
/// running work goes to the host and the model receives the permanent stub.
/// Returns the result and whether the call was detached.
async fn execute_or_detach(
    host: Option<Arc<dyn DetachedWorkHost>>,
    turn: u64,
    tool: Arc<dyn hearth_agent_tools::Tool>,
    input: ToolInput,
    session_id: String,
    call: &ProviderToolCall,
) -> (ToolExecution, bool) {
    let Some(host) = host else {
        let result = tool
            .execute(
                input,
                ToolContext {
                    session_id: &session_id,
                    call_id: &call.id,
                },
            )
            .await;
        return (result, false);
    };
    let spawned_session = session_id.clone();
    let spawned_call = call.id.clone();
    // Dropping a tokio JoinHandle detaches the task. If this future is
    // dropped (turn cancelled, request dropped), the tool must stop with it
    // rather than keep running with no journaled result, so the handle is
    // aborted on drop until it is explicitly handed to the detach host.
    let mut guard = AbortOnDrop(Some(tokio::spawn(async move {
        tool.execute(
            input,
            ToolContext {
                session_id: &spawned_session,
                call_id: &spawned_call,
            },
        )
        .await
    })));
    enum Raced {
        Joined(Result<ToolExecution, tokio::task::JoinError>),
        Detach(String),
    }
    let raced = tokio::select! {
        joined = guard.handle_mut() => Raced::Joined(joined),
        reason = host.detach_requested(&session_id, &call.id) => Raced::Detach(reason),
    };
    match raced {
        Raced::Joined(Ok(result)) => (result, false),
        Raced::Joined(Err(error)) => (
            ToolExecution::unknown(format!(
                "tool task terminated before completing: {error}; effects and cleanup are unconfirmed"
            ))
            .with_cleanup(CleanupStatus::Unconfirmed),
            false,
        ),
        Raced::Detach(reason) => {
            host.accept(DetachedWork {
                session_id,
                turn,
                call_id: call.id.clone(),
                tool_name: call.name.clone(),
                reason: reason.clone(),
                handle: guard.release(),
            });
            (detached_stub(&call.id, &call.name, &reason), true)
        }
    }
}

/// Owns a spawned tool task and aborts it when dropped, unless ownership was
/// transferred with [`AbortOnDrop::release`].
struct AbortOnDrop(Option<tokio::task::JoinHandle<ToolExecution>>);

impl AbortOnDrop {
    fn handle_mut(&mut self) -> &mut tokio::task::JoinHandle<ToolExecution> {
        self.0
            .as_mut()
            .expect("the handle is present until released")
    }

    fn release(mut self) -> tokio::task::JoinHandle<ToolExecution> {
        self.0.take().expect("the handle is released exactly once")
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

/// Appended to a final answer the provider cut off at its output-token limit.
const TRUNCATED_RESPONSE_MARKER: &str =
    "\n\n[response truncated: the model reached its output-token limit before finishing]";

/// Appended to a final answer the provider's content filter cut into.
pub const FILTERED_RESPONSE_MARKER: &str =
    "\n\n[response filtered: the provider's content filter withheld some of this answer]";

/// What the model is told about a call from a filtered reply. Nothing ran.
#[must_use]
pub fn filtered_call(tool: &str) -> String {
    format!(
        "tool `{tool}` was not executed: the provider's content filter withheld part of the \
         response that requested it, so its arguments may be incomplete."
    )
}

/// Model-visible text for a call the typed policy refused before admission.
/// It states that nothing ran, so the model cannot mistake it for a partial
/// effect, and carries the decisive reason and any approval reference.
fn policy_refusal_text(tool: &str, disposition: &str, decision: &ToolPolicyDecision) -> String {
    let decisive = decision.decisive_evidence();
    let reasons = decisive
        .iter()
        .map(|evidence| format!("{} ({})", evidence.reason_code, evidence.detail))
        .collect::<Vec<_>>()
        .join("; ");
    let approval = decisive
        .iter()
        .find_map(|evidence| evidence.approval_request_id.as_deref());
    let mut text = format!(
        "tool `{tool}` was not executed: policy decision `{disposition}`. Reason: {}.",
        if reasons.is_empty() {
            "tool_policy_refused"
        } else {
            reasons.as_str()
        }
    );
    match (disposition, approval) {
        ("prompt", Some(reference)) => text.push_str(&format!(
            " Human approval is required (approval reference `{reference}`); do not retry until it is granted."
        )),
        ("prompt", None) => text.push_str(" Human approval is required; do not retry until it is granted."),
        _ => text.push_str(" Do not retry this call; continue without it or explain what is blocked."),
    }
    text
}

fn projection_fact_for_call(call_id: &str, fact: ToolProjectionFact) -> ProjectionFact {
    match fact {
        ToolProjectionFact::VersionedRead {
            resource_key,
            generation,
        } => ProjectionFact::VersionedRead {
            call_id: call_id.to_owned(),
            resource_key,
            generation,
        },
    }
}

fn map_transport_error(error: TransportError) -> AgentError {
    match error.boundary {
        // An ambiguous outcome that survived the retry policy means the
        // transport could not prove it either way: fail closed, typed.
        BoundaryOutcome::Ambiguous => AgentError::ReconciliationRequired(error.message),
        BoundaryOutcome::NotDispatched | BoundaryOutcome::ProviderRejected { .. } => {
            AgentError::Turn(error.message)
        }
    }
}
