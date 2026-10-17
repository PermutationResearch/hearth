//! # hearth-agent-context
//!
//! Token-budgeted context management for the embeddable agent stack — the
//! adoption plan's Phase 3: nanocodex's budgeting mechanics merged UNDER the
//! Company OS LCM admission gate.
//!
//! Two classes of context reduction, with different authority requirements:
//!
//! 1. **Receipted truncation** (this crate decides): per-tool-output caps at
//!    record time, over-window tool-output rewriting, retained-message
//!    budgets. Always lossy-but-visible — every truncation leaves an explicit
//!    receipt (`…N tokens truncated…`, `[omitted N text items ...]`,
//!    [`manager::CONTEXT_WINDOW_TRUNCATED_OUTPUT_MESSAGE`]) in the transcript,
//!    which the LCM marker inventory can see and score.
//! 2. **Compaction** (the gate decides): replacing a window of history with a
//!    summary is destructive and self-serving if unchecked. Here it is
//!    plan → gate → apply: [`ContextManager::plan_compaction`] produces pure
//!    data, a [`CompactionGate`] (Company OS: the LCM semantic-quality gate)
//!    admits or refuses, and [`ContextManager::apply_compaction`] refuses to
//!    mutate without an admitted decision. Every applied compaction returns
//!    a [`CompactionReceipt`].
//!
//! Two window-shaped refinements sit under the same gate (evidence:
//! `docs/company-os/evidence/COMPACTION_WINDOW_BENCHMARK.md`):
//! **pinned sinks** — critical markers are re-injected verbatim as a
//! contextual block that survives every later compaction instead of being
//! trusted to a summary ([`ContextManager::pin_sinks`]); and
//! [`CompactionStrategy::EvictWithSinks`] — no summary at all, the window is
//! replaced by sinks, retained user messages, and an eviction receipt whose
//! rollback pointer is the recall handle.
//!
//! No I/O, no Postgres, no LLM calls: summarization text is produced by the
//! caller (the executor's model loop), and the gate binding lives in the
//! monolith (`src/lcm/`).

mod deferred;
mod estimate;
mod manager;
mod projection;
mod semantic_gate;
pub mod semantic_quality;
mod token_count;
mod transcript;

pub use deferred::{
    text_trajectory_misses, CompactionBoundary, CompactionEconomicReason, CompactionEconomics,
    CompactionEconomicsReport, CostAwareCompactionPolicy, DeferredCompactor, DeferredConfig,
    DeferredOutcome, ExtractiveSummaryProvider, SummaryProvider, ValidationMode, ValidationReport,
};
pub use estimate::{
    estimate_item_tokens, estimate_item_tokens_with, estimate_items_tokens,
    estimate_items_tokens_with, truncate_middle_with_token_budget,
};
pub use manager::{
    compose_installed_text, default_pinned_sink_kinds, eviction_receipt, pinned_block_lines,
    pinned_block_text, ClearPolicy, ClearedOutput, CompactionGate, CompactionPlan,
    CompactionReceipt, CompactionStrategy, ContextConfig, ContextManager, GateDecision, GateMarker,
    GateMarkerKind, GateProposal, MicrocompactionPlan, MicrocompactionPolicy,
    MicrocompactionReceipt, RestoreHint, CONTEXT_WINDOW_TRUNCATED_OUTPUT_MESSAGE,
    MICROCOMPACTED_OUTPUT_PREFIX, PINNED_EVIDENCE_END, PINNED_EVIDENCE_START,
};
pub use projection::{
    ConsumerReferences, ProjectionDecision, ProjectionFact, TranscriptProjection,
};
pub use semantic_gate::LcmCompactionGate;
#[cfg(feature = "hf-tokenizers")]
pub use token_count::HfTokenizerCounter;
pub use token_count::{
    approx_text_tokens, approx_tokens, ApproxTokenCounter, CalibratedTokenCounter,
    TokenCountSource, TokenCounter, TokenizerLoadError, APPROX_BYTES_PER_TOKEN,
    CALIBRATION_MIN_SAMPLES,
};
pub use transcript::{MessageRole, OutputPart, ReasoningItem, TranscriptItem};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ContextError {
    /// The admission gate refused the compaction; history is untouched.
    #[error("compaction refused by admission gate: {reason}")]
    CompactionRefused { reason: String },
    /// A restore named a call whose output was not cleared (or is gone).
    #[error("tool output for call `{call_id}` is not a cleared microcompaction stub")]
    OutputNotCleared { call_id: String },
}
