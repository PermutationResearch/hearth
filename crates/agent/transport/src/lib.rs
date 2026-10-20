//! # hearth-agent-transport
//!
//! Composable Tower transport for [`hearth_agent_core`] turn execution — the
//! adoption plan's Phase 2.
//!
//! The stack, outermost first:
//!
//! ```text
//! ProviderTurnExecutor            (implements hearth_agent_core::TurnExecutor;
//!    │                             owns history + idempotency keys)
//!    ▼
//! tower::retry::Retry<ProviderRetryPolicy, S>
//!    │                            (backoff + capability-gated retry)
//!    ▼
//! S: Service<ProviderAttempt>     (base provider adapter: HTTP client in the
//!                                  monolith, fakes in tests)
//! ```
//!
//! The load-bearing difference from upstream nanocodex: retries are bound to
//! the Company OS provider-recovery contract. A failure whose outcome is
//! [`BoundaryOutcome::Ambiguous`] — the request may have crossed the provider
//! boundary — is retried only by a transport attesting
//! [`RecoveryCapability::IdempotencyAndRetrieval`], reusing the exact
//! idempotency key. A [`RecoveryCapability::ReconcileOnly`] transport fails
//! closed with the typed `AgentError::ReconciliationRequired` instead of
//! risking a duplicate side effect. Upstream retries such failures blindly,
//! which is safe only because upstream replay has no external side effects.
//!
//! This crate has no Postgres, no tenancy, and no provider SDK; the base
//! service supplies provider specifics, and the tool-cycle journal binding
//! lands with the monolith adapter.

pub mod attempt;
pub mod cache_identity;
pub mod detach;
pub mod executor;
pub mod model;
pub mod replay;
pub mod retry;
pub mod route;
pub mod spill;
pub mod tool_loop;

/// Re-exported so base-service implementors compile against the exact tower
/// version this crate's `Retry` stack uses; the monolith pins tower 0.4 for
/// its HTTP middleware, and implementing `Service` from the wrong major
/// version fails with a confusing trait-mismatch error.
pub use tower;

pub use attempt::{
    BoundaryOutcome, ChatMessage, ChatResponse, ChatRole, OutputStop, ProviderAttempt,
    ProviderToolCall, ProviderUsage, ReasoningItem, TokenUsage, ToolChoice, TraceContext,
    TransportError,
};
pub use cache_identity::CacheRequestIdentity;
pub use detach::{
    detached_stub, DetachRequestError, DetachedWork, DetachedWorkHost, LandedResult,
    MemoryDetachHost, RunningDetachedCall,
};
pub use executor::{
    filtered_call, DeferredCompactionLane, DurableTurnCursor, EventDetail, OverheadMeasurement,
    ProviderResumeState, ProviderTurnExecutor, ToolAdmission, ToolExecutionJournal,
    FILTERED_RESPONSE_MARKER,
};
pub use model::Model;
pub use replay::{
    ReplayChatResponse, ReplayError, ReplayFault, ReplayFrame, ReplayOverride, ReplayOverrides,
    ReplayProvider, ReplayRecording, ReplayResponse,
};
pub use retry::{ProviderRetryPolicy, RecoveryCapability};
pub use route::{ProviderRouteError, ProviderRoutePolicy, ProviderRouter, ReversionPolicy};
pub use spill::{
    compare_observation_projection_policies, recall_tool_result, spill_tool_result,
    DeterministicEvidenceReducer, EvidenceReducer, EvidenceReduction, MemorySpillStore,
    ObservationProjectionComparison, ObservationProjectionMeasurement, ObservationProjectionPolicy,
    RecallError, RecallStore, SpillError, SpillScope, SpillStore, SpilledToolResult,
};
pub use tool_loop::{ToolLoopError, ToolLoopGuard, ToolLoopPolicy, ToolLoopToken};
