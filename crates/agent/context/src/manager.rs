//! Token-budgeted context manager with gate-controlled compaction.
//!
//! ## Provenance (Apache-2.0 §4)
//!
//! Derived from nanocodex `crates/nanocodex/src/model/context_manager.rs` and
//! `compaction.rs`, pinned at commit
//! `81386c9885c96c91fba235d634e391b198e660f1`
//! (<https://github.com/gakonst/nanocodex>, `MIT OR Apache-2.0`,
//! Copyright (c) 2026 Nanocodex Contributors). Vendored reference source
//! lives at `third_party/nanocodex/`; see its `PROVENANCE.md`.
//!
//! **Modifications from upstream (the Phase 3 merge, adoption plan §2):**
//! - Compaction is not self-authorizing. Upstream installs a compacted
//!   history directly; here [`ContextManager::apply_compaction`] requires an
//!   explicit [`GateDecision`] from a [`CompactionGate`] — Company OS binds
//!   this to the LCM semantic-quality admission gate, so compaction that
//!   would erase constraints or proof is refused and the history is left
//!   untouched. Every applied compaction returns a receipt.
//! - The model's context window is configuration, not a hardcoded model-name
//!   lookup (upstream special-cases `gpt-5.6-sol`).
//! - One call-id namespace (function/custom/tool-search collapse to our
//!   single `ToolCall`/`ToolOutput` pair).
//! - No reasoning-item token accounting — no reasoning items exist in this
//!   transcript model yet.
//!
//! Ported unchanged: tool-output truncation at record time (12k default,
//! image-preserving, `[omitted N text items ...]` receipts), back-to-front
//! over-window tool-output rewriting, retained-user-message truncation
//! (64k default, newest-first), user-turn boundary detection with
//! contextual-message markers, and missing/orphan call-pair prompt repair.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::estimate::{
    self, estimate_item_tokens_with, estimate_items_tokens_with, message_text_token_count,
    truncate_middle_with_token_budget,
};
use crate::projection::{self, ProjectionFact, TranscriptProjection};
use crate::token_count::{ApproxTokenCounter, TokenCounter};
use crate::transcript::{MessageRole, OutputPart, TranscriptItem};
use crate::ContextError;

/// Message rewritten over a trimmed tool output (ported verbatim).
pub const CONTEXT_WINDOW_TRUNCATED_OUTPUT_MESSAGE: &str =
    "Output exceeded the available model context and was truncated";

#[derive(Clone, Debug)]
pub struct ContextConfig {
    /// Model context window, in tokens.
    pub context_window_tokens: u64,
    /// Fraction of the window (percent) at which compaction should trigger.
    pub compact_at_percent: u64,
    /// Per-tool-output token cap applied at record time.
    pub tool_output_token_limit: usize,
    /// Budget for retained user messages when a compaction is installed.
    pub retained_message_token_budget: usize,
    /// Recent user turns a compaction plan must leave untouched. Zero allows
    /// the plan to summarize the entire history.
    pub min_preserved_recent_turns: usize,
    /// `(start, end)` marker pairs identifying contextual (re-injectable)
    /// user messages that are NOT conversation turns.
    pub contextual_markers: Vec<(String, String)>,
    /// How an admitted compaction replaces the summarized window.
    pub compaction_strategy: CompactionStrategy,
    /// Marker kinds pinned verbatim as attention sinks: their evidence is
    /// re-injected as a contextual message that survives every later
    /// compaction instead of being trusted to a summary. Empty disables
    /// pinning.
    pub pinned_sink_kinds: Vec<GateMarkerKind>,
    /// Estimated-token ceiling for the pinned sink block; oldest evidence
    /// wins when the budget is exceeded (sinks are never rotated out).
    pub pinned_sink_token_budget: usize,
}

/// How an admitted compaction replaces the summarized window.
///
/// `Summarize` trusts a host-produced summary to carry the window (plus any
/// pinned sinks). `EvictWithSinks` produces no summary at all: the window is
/// replaced by the pinned sinks, the retained user messages, and an
/// eviction receipt naming the rollback pointer as the recall handle. The
/// second strategy is the agent-runtime analogue of sliding-window attention
/// with sink tokens (arXiv:2608.28444): keep the recent window verbatim,
/// keep a few never-evicted anchors, and re-fetch the rest by handle rather
/// than compressing it into a fixed-size state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionStrategy {
    #[default]
    Summarize,
    EvictWithSinks,
}

/// Start marker of the pinned-evidence contextual block.
pub const PINNED_EVIDENCE_START: &str = "<pinned_evidence>";
/// End marker of the pinned-evidence contextual block.
pub const PINNED_EVIDENCE_END: &str = "</pinned_evidence>";

/// Marker kinds pinned by default: exactly the gate's critical set, so an
/// eviction that keeps every sink can never lose critical evidence.
pub fn default_pinned_sink_kinds() -> Vec<GateMarkerKind> {
    vec![
        GateMarkerKind::TaskObjective,
        GateMarkerKind::Decision,
        GateMarkerKind::Constraint,
        GateMarkerKind::GovernanceReceipt,
        GateMarkerKind::Approval,
        GateMarkerKind::TruncationReceipt,
        GateMarkerKind::HashlineAnchor,
    ]
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            context_window_tokens: 272_000,
            compact_at_percent: 90,
            tool_output_token_limit: 12_000,
            retained_message_token_budget: 64_000,
            min_preserved_recent_turns: 2,
            contextual_markers: contextual_markers(),
            compaction_strategy: CompactionStrategy::Summarize,
            pinned_sink_kinds: default_pinned_sink_kinds(),
            pinned_sink_token_budget: 4_096,
        }
    }
}

impl ContextConfig {
    /// Conservative limits for a constrained embeddable process. Product
    /// runtimes keep [`Default`] for compatibility; the native headless
    /// adapter opts into this profile explicitly.
    #[must_use]
    pub fn minimal() -> Self {
        Self {
            context_window_tokens: 32_000,
            compact_at_percent: 85,
            tool_output_token_limit: 4_096,
            retained_message_token_budget: 8_192,
            min_preserved_recent_turns: 2,
            contextual_markers: contextual_markers(),
            compaction_strategy: CompactionStrategy::Summarize,
            pinned_sink_kinds: default_pinned_sink_kinds(),
            pinned_sink_token_budget: 1_024,
        }
    }

    pub fn auto_compact_token_limit(&self) -> u64 {
        self.context_window_tokens
            .saturating_mul(self.compact_at_percent)
            / 100
    }
}

fn contextual_markers() -> Vec<(String, String)> {
    vec![
        (
            "# AGENTS.md instructions".to_owned(),
            "</INSTRUCTIONS>".to_owned(),
        ),
        (
            "<environment_context>".to_owned(),
            "</environment_context>".to_owned(),
        ),
        (
            PINNED_EVIDENCE_START.to_owned(),
            PINNED_EVIDENCE_END.to_owned(),
        ),
    ]
}

/// Renders pinned evidence lines as the contextual sink block.
#[must_use]
pub fn pinned_block_text(lines: &[String]) -> String {
    let mut text = String::from(PINNED_EVIDENCE_START);
    for line in lines {
        text.push_str("\n- ");
        text.push_str(line);
    }
    text.push('\n');
    text.push_str(PINNED_EVIDENCE_END);
    text
}

/// Parses a pinned sink block back into its evidence lines; `None` when
/// the item is not a pinned block.
#[must_use]
pub fn pinned_block_lines(item: &TranscriptItem) -> Option<Vec<String>> {
    let TranscriptItem::Message {
        role: MessageRole::User,
        content,
        ..
    } = item
    else {
        return None;
    };
    if !matches_marked_text(PINNED_EVIDENCE_START, PINNED_EVIDENCE_END, content) {
        return None;
    }
    Some(
        content
            .trim()
            .lines()
            .filter_map(|line| line.trim().strip_prefix("- "))
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

fn is_unresolved_effect_handoff(evidence: &str) -> bool {
    evidence
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("handoff: unresolved effect")
}

/// The text a compaction leaves in the model's view: the pinned sink block
/// (when any) followed by the summary or eviction receipt. This is what the
/// admission gate scores, because it is exactly what survives.
#[must_use]
pub fn compose_installed_text(pinned_evidence: &[String], summary: &str) -> String {
    if pinned_evidence.is_empty() {
        summary.to_owned()
    } else {
        format!("{}\n{summary}", pinned_block_text(pinned_evidence))
    }
}

/// Eviction receipt for [`CompactionStrategy::EvictWithSinks`]: no summary
/// claims are made; the receipt names what was dropped and the handle by
/// which the verbatim history can be recalled. Earlier receipts in the
/// window are carried forward verbatim so recall handles chain.
#[must_use]
pub fn eviction_receipt(plan: &CompactionPlan, rollback_pointer: &str) -> String {
    let user_turns = plan
        .summarized
        .iter()
        .filter(|item| item.is_user_message())
        .count();
    let tool_outputs = plan
        .summarized
        .iter()
        .filter(|item| matches!(item, TranscriptItem::ToolOutput { .. }))
        .count();
    let mut receipt = format!(
        "[evicted {} item(s) ({user_turns} user message(s), {tool_outputs} tool output(s)) \
         ahead of the {} preserved recent turn(s); pinned evidence and retained user \
         messages precede this receipt; verbatim history is recoverable by recall handle {}]",
        plan.summarized.len(),
        plan.preserved_recent_turns,
        rollback_pointer.trim(),
    );
    for item in &plan.summarized {
        if let TranscriptItem::Compaction { summary } = item {
            receipt.push('\n');
            receipt.push_str(summary);
        }
    }
    receipt
}

/// Marker inventoried from the window a compaction would summarize. Kinds
/// mirror [`crate::semantic_quality::MarkerKind`] serde names exactly (the
/// gate binding round-trips them by name; both sides pin this with tests).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateMarkerKind {
    TaskObjective,
    FileReference,
    HashlineAnchor,
    Decision,
    Constraint,
    ToolResult,
    GovernanceReceipt,
    Approval,
    HandoffFact,
    Interruption,
    TruncationReceipt,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GateMarker {
    pub kind: GateMarkerKind,
    pub evidence: String,
}

/// What the gate is asked to admit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GateProposal {
    /// The summary text that would replace the summarized window.
    pub summary: String,
    /// How many recent user turns the plan preserves verbatim.
    pub preserved_recent_turns: usize,
    /// Number of items the summary replaces.
    pub summarized_items: usize,
    /// Opaque rollback pointer to the pre-compaction state (journal leaf,
    /// snapshot id, …) minted by the integration layer.
    pub rollback_pointer: String,
}

/// The gate's decision — an admission receipt or a refusal with reason.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GateDecision {
    pub admitted: bool,
    pub refusal_reason: Option<String>,
    /// Opaque receipt payload from the gate (loss report, verdict, …),
    /// carried into the compaction receipt verbatim.
    pub receipt: serde_json::Value,
}

/// Admission gate for compaction. Company OS implements this over the LCM
/// semantic-quality gate; tests implement it directly.
pub trait CompactionGate {
    fn admit(&self, markers: &[GateMarker], proposal: &GateProposal) -> GateDecision;
}

/// A planned (not yet applied) compaction: pure data, no mutation.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactionPlan {
    /// Items the summary would replace (the summarized window).
    pub summarized: Vec<TranscriptItem>,
    /// Contextual user messages to re-inject after the retained window.
    pub canonical_context: Vec<TranscriptItem>,
    /// User messages retained verbatim (already budget-truncated).
    pub retained: Vec<TranscriptItem>,
    /// Recent items after the cut that stay untouched.
    pub recent: Vec<TranscriptItem>,
    pub preserved_recent_turns: usize,
    /// Evidence lines pinned verbatim as sinks (merged across compactions;
    /// rendered as the first canonical-context item). Empty until
    /// [`ContextManager::pin_sinks`] runs or when pinning is disabled.
    pub pinned_evidence: Vec<String>,
}

/// Receipt for one applied compaction.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompactionReceipt {
    pub items_before: usize,
    pub items_after: usize,
    pub estimated_tokens_before: u64,
    pub estimated_tokens_after: u64,
    pub preserved_recent_turns: usize,
    pub gate: GateDecision,
}

/// Typed model-visible transcript with token accounting.
pub struct ContextManager {
    config: ContextConfig,
    items: Vec<TranscriptItem>,
    /// Total tokens last reported by the provider, if any.
    reported_total_tokens: Option<u64>,
    /// Trusted metadata used to derive prompt projections. Raw transcript
    /// items remain the immutable evidence source.
    projection_facts: Vec<ProjectionFact>,
    /// Outputs replaced by microcompaction stubs and not yet restored.
    cleared_outputs: Vec<ClearedOutput>,
    /// Counts budget and receipt tokens for the model route this transcript
    /// is sent to. Byte-capped receipted truncation stays bytes ÷ 4.
    token_counter: Arc<dyn TokenCounter>,
}

/// Prefix of the stub left where a clearable tool output was removed.
pub const MICROCOMPACTED_OUTPUT_PREFIX: &str = "[microcompacted tool output";

/// How a cleared output can come back, as the context layer sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreHint {
    None,
    ReRun,
    FromReceipt,
}

/// A tool's declaration as consulted by [`ContextManager::plan_microcompaction`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClearPolicy {
    pub clearable: bool,
    pub restore: RestoreHint,
}

/// When an output is stale enough, and large enough, to clear.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MicrocompactionPolicy {
    /// Outputs inside the newest N user turns are never cleared.
    pub min_age_turns: usize,
    /// Outputs smaller than this (bytes of text) are not worth a stub.
    pub min_output_bytes: usize,
}

impl Default for MicrocompactionPolicy {
    fn default() -> Self {
        Self {
            min_age_turns: 2,
            min_output_bytes: 512,
        }
    }
}

/// One output selected for, or already replaced by, a stub.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearedOutput {
    pub call_id: String,
    pub tool_name: String,
    pub bytes_cleared: usize,
    pub restore: RestoreHint,
}

/// A planned microcompaction: pure data, no mutation.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct MicrocompactionPlan {
    pub cleared: Vec<ClearedOutput>,
}

/// Receipt for one applied microcompaction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicrocompactionReceipt {
    pub cleared: Vec<ClearedOutput>,
    pub estimated_tokens_before: u64,
    pub estimated_tokens_after: u64,
}

fn microcompacted_stub(cleared: &ClearedOutput) -> String {
    let restore = match cleared.restore {
        RestoreHint::None => "none",
        RestoreHint::ReRun => "re_run",
        RestoreHint::FromReceipt => "from_receipt",
    };
    format!(
        "{MICROCOMPACTED_OUTPUT_PREFIX} call_id={} tool={} bytes={} restore={restore}] The full \
         output was cleared from context as stale; call the tool again if it is needed.",
        cleared.call_id, cleared.tool_name, cleared.bytes_cleared
    )
}

impl ContextManager {
    pub fn new(config: ContextConfig) -> Self {
        Self {
            config,
            items: Vec::new(),
            reported_total_tokens: None,
            projection_facts: Vec::new(),
            cleared_outputs: Vec::new(),
            token_counter: Arc::new(ApproxTokenCounter),
        }
    }

    /// Counts tokens with `counter` instead of bytes ÷ 4.
    pub fn set_token_counter(&mut self, counter: Arc<dyn TokenCounter>) {
        self.token_counter = counter;
    }

    pub fn token_counter(&self) -> &Arc<dyn TokenCounter> {
        &self.token_counter
    }

    /// Estimated tokens for `items` under this manager's counter.
    pub fn estimate_tokens(&self, items: &[TranscriptItem]) -> u64 {
        estimate_items_tokens_with(self.token_counter.as_ref(), items)
    }

    pub fn items(&self) -> &[TranscriptItem] {
        &self.items
    }

    pub fn config(&self) -> &ContextConfig {
        &self.config
    }

    /// Records items, applying the per-tool-output token cap at entry.
    pub fn record_items(&mut self, items: impl IntoIterator<Item = TranscriptItem>) {
        let limit = self.config.tool_output_token_limit;
        for item in items {
            self.items.push(truncate_tool_output(item, limit));
        }
    }

    /// Records one trusted projection fact without rewriting transcript
    /// evidence. Unknown and ambiguous facts fail closed during projection.
    pub fn record_projection_fact(&mut self, fact: ProjectionFact) -> bool {
        if self.items.iter().any(|item| {
            matches!(item, TranscriptItem::ToolCall { call_id, .. } if call_id == fact.call_id())
        }) {
            self.projection_facts.push(fact);
            true
        } else {
            false
        }
    }

    /// Records trusted projection facts without rewriting transcript evidence,
    /// returning the number bound to a call in the current transcript.
    pub fn record_projection_facts(
        &mut self,
        facts: impl IntoIterator<Item = ProjectionFact>,
    ) -> usize {
        let mut recorded = 0;
        for fact in facts {
            recorded += usize::from(self.record_projection_fact(fact));
        }
        recorded
    }

    /// Updates the provider-reported token total after a model call.
    pub fn update_reported_tokens(&mut self, total_tokens: Option<u64>) {
        if let Some(total) = total_tokens {
            self.reported_total_tokens = Some(total);
        }
    }

    /// Active context estimate: provider-reported total plus the estimated
    /// local tail recorded after the last model-generated item.
    pub fn active_context_tokens(&self) -> u64 {
        let reported = self.reported_total_tokens.unwrap_or(0);
        let tail_start = self
            .items
            .iter()
            .rposition(estimate::is_model_generated)
            .map_or(0, |index| index + 1);
        let local_tail = self.estimate_tokens(&self.items[tail_start..]);
        if self.reported_total_tokens.is_none() {
            // Nothing reported yet: estimate everything.
            self.estimate_tokens(&self.items)
        } else {
            reported.saturating_add(local_tail)
        }
    }

    pub fn should_compact(&self) -> bool {
        self.active_context_tokens() >= self.config.auto_compact_token_limit()
    }

    /// Plans a microcompaction: stale, large outputs of tools that declared
    /// themselves clearable are selected for replacement by a stub. Pure
    /// data, no mutation. `lookup` maps a tool name to its declared policy;
    /// a tool without a declaration is never cleared.
    ///
    /// Age is measured in user turns after the output: the newest
    /// `policy.min_age_turns` turns are never touched, so the model always
    /// keeps the outputs it is currently working from.
    pub fn plan_microcompaction(
        &self,
        policy: &MicrocompactionPolicy,
        lookup: impl Fn(&str) -> Option<ClearPolicy>,
    ) -> MicrocompactionPlan {
        let tool_names: std::collections::HashMap<&str, &str> = self
            .items
            .iter()
            .filter_map(|item| match item {
                TranscriptItem::ToolCall { call_id, name, .. } => {
                    Some((call_id.as_str(), name.as_str()))
                }
                _ => None,
            })
            .collect();
        let boundaries: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| self.is_user_turn_boundary(item))
            .map(|(index, _)| index)
            .collect();
        let mut cleared = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            let TranscriptItem::ToolOutput { call_id, parts } = item else {
                continue;
            };
            let Some(tool_name) = tool_names.get(call_id.as_str()) else {
                continue;
            };
            let Some(clear) = lookup(tool_name) else {
                continue;
            };
            if !clear.clearable {
                continue;
            }
            let age = boundaries.iter().filter(|b| **b > index).count();
            if age < policy.min_age_turns {
                continue;
            }
            let text: String = parts
                .iter()
                .filter_map(|part| match part {
                    OutputPart::Text { text } => Some(text.as_str()),
                    OutputPart::Image { .. } | OutputPart::Encrypted { .. } => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            if text.starts_with(MICROCOMPACTED_OUTPUT_PREFIX)
                || text == CONTEXT_WINDOW_TRUNCATED_OUTPUT_MESSAGE
                || text.len() < policy.min_output_bytes
            {
                continue;
            }
            cleared.push(ClearedOutput {
                call_id: call_id.clone(),
                tool_name: (*tool_name).to_owned(),
                bytes_cleared: text.len(),
                restore: clear.restore,
            });
        }
        MicrocompactionPlan { cleared }
    }

    /// Applies a microcompaction plan: each selected output becomes a stub
    /// that names the call, the tool, the bytes removed, and the restore
    /// policy. The receipt records what was cleared; raw items are the
    /// only thing rewritten, and projection facts stay bound to their calls.
    pub fn apply_microcompaction(&mut self, plan: &MicrocompactionPlan) -> MicrocompactionReceipt {
        let before = self.estimate_tokens(&self.items);
        let mut applied = Vec::with_capacity(plan.cleared.len());
        for cleared in &plan.cleared {
            let Some(item) = self.items.iter_mut().find(|item| {
                matches!(item, TranscriptItem::ToolOutput { call_id, .. } if call_id == &cleared.call_id)
            }) else {
                continue;
            };
            if let TranscriptItem::ToolOutput { parts, .. } = item {
                *parts = vec![OutputPart::Text {
                    text: microcompacted_stub(cleared),
                }];
            }
            self.cleared_outputs.push(cleared.clone());
            applied.push(cleared.clone());
        }
        MicrocompactionReceipt {
            cleared: applied,
            estimated_tokens_before: before,
            estimated_tokens_after: self.estimate_tokens(&self.items),
        }
    }

    /// Outputs cleared by microcompaction and not yet restored, oldest first.
    pub fn cleared_outputs(&self) -> &[ClearedOutput] {
        &self.cleared_outputs
    }

    /// Puts a cleared output back (after the host re-ran the call or
    /// recalled it from its receipt). Refuses when the call was not cleared,
    /// so a restore can never overwrite a live output.
    pub fn restore_cleared(
        &mut self,
        call_id: &str,
        parts: Vec<OutputPart>,
    ) -> Result<ClearedOutput, ContextError> {
        let Some(position) = self
            .cleared_outputs
            .iter()
            .position(|cleared| cleared.call_id == call_id)
        else {
            return Err(ContextError::OutputNotCleared {
                call_id: call_id.to_owned(),
            });
        };
        let Some(item) = self.items.iter_mut().find(
            |item| matches!(item, TranscriptItem::ToolOutput { call_id: id, .. } if id == call_id),
        ) else {
            // Compacted away since it was cleared: nothing to restore into.
            let cleared = self.cleared_outputs.remove(position);
            return Err(ContextError::OutputNotCleared {
                call_id: cleared.call_id,
            });
        };
        let limit = self.config.tool_output_token_limit;
        *item = truncate_tool_output(
            TranscriptItem::ToolOutput {
                call_id: call_id.to_owned(),
                parts,
            },
            limit,
        );
        Ok(self.cleared_outputs.remove(position))
    }

    /// Rewrites trailing tool outputs (newest first) with an explicit
    /// truncation message until the estimate fits the window. Returns how
    /// many outputs were rewritten. Lossy but receipted: every rewrite
    /// leaves [`CONTEXT_WINDOW_TRUNCATED_OUTPUT_MESSAGE`] in place.
    pub fn trim_tool_outputs_to_fit_window(&mut self) -> usize {
        let window = self.config.context_window_tokens;
        let mut estimated = self.active_context_tokens();
        let mut rewritten = 0usize;
        let counter = Arc::clone(&self.token_counter);
        for item in self.items.iter_mut().rev() {
            if estimated <= window {
                break;
            }
            // Match upstream's trailing-output rule: once a non-tool item is
            // reached, older outputs belong to an earlier turn and must not be
            // rewritten to make the current tail fit.
            if !matches!(item, TranscriptItem::ToolOutput { .. }) {
                break;
            }
            let before = estimate_item_tokens_with(counter.as_ref(), item);
            if let TranscriptItem::ToolOutput { parts, .. } = item {
                *parts = vec![OutputPart::Text {
                    text: CONTEXT_WINDOW_TRUNCATED_OUTPUT_MESSAGE.to_owned(),
                }];
            }
            let after = estimate_item_tokens_with(counter.as_ref(), item);
            estimated = estimated.saturating_sub(before.saturating_sub(after));
            rewritten += 1;
        }
        rewritten
    }

    /// Prompt-ready projection plus an auditable receipt for every omitted
    /// completed call/output pair. Raw history is never mutated.
    pub fn prompt_projection(&self) -> TranscriptProjection {
        projection::project(&self.items, &self.projection_facts)
    }

    /// Compatibility view for callers that only need prompt-ready items.
    pub fn prompt_items(&self) -> Vec<TranscriptItem> {
        self.prompt_projection().items
    }

    /// True when this user message is contextual (instructions/environment)
    /// rather than a conversation turn.
    pub fn is_contextual_user_message(&self, item: &TranscriptItem) -> bool {
        let TranscriptItem::Message {
            role: MessageRole::User,
            content,
            ..
        } = item
        else {
            return false;
        };
        self.config
            .contextual_markers
            .iter()
            .any(|(start, end)| matches_marked_text(start, end, content))
    }

    fn is_user_turn_boundary(&self, item: &TranscriptItem) -> bool {
        item.is_user_message() && !self.is_contextual_user_message(item)
    }

    /// Plans a compaction that preserves the configured recent turns.
    /// Returns `None` when there are not enough turns to both summarize
    /// something and preserve the minimum — never a degenerate plan.
    pub fn plan_compaction(&self) -> Option<CompactionPlan> {
        let boundaries: Vec<usize> = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| self.is_user_turn_boundary(item))
            .map(|(index, _)| index)
            .collect();
        let preserved = self.config.min_preserved_recent_turns;
        if boundaries.len() <= preserved {
            return None;
        }
        // Cut at the boundary that leaves exactly `preserved` recent turns.
        let cut = if preserved == 0 {
            self.items.len()
        } else {
            boundaries[boundaries.len() - preserved]
        };
        if cut == 0 {
            return None;
        }
        let (window, recent) = self.items.split_at(cut);
        let canonical_context: Vec<TranscriptItem> = window
            .iter()
            .filter(|item| self.is_contextual_user_message(item))
            .cloned()
            .collect();
        let retained_raw: Vec<TranscriptItem> = window
            .iter()
            .filter(|item| self.is_user_turn_boundary(item))
            .cloned()
            .collect();
        let retained = truncate_retained_messages(
            self.token_counter.as_ref(),
            retained_raw,
            self.config.retained_message_token_budget,
        );
        let pinned_evidence = canonical_context
            .iter()
            .filter_map(pinned_block_lines)
            .flatten()
            .collect();
        Some(CompactionPlan {
            summarized: window.to_vec(),
            canonical_context,
            retained,
            recent: recent.to_vec(),
            preserved_recent_turns: preserved,
            pinned_evidence,
        })
    }

    /// Pins the sink-kind markers of `markers` verbatim into the plan:
    /// prior pinned lines already in the window are merged (oldest first),
    /// new evidence is appended, the configured token budget is applied,
    /// and the merged block becomes the first canonical-context item so it
    /// is installed ahead of the summary and survives every later
    /// compaction as contextual (non-turn) history. Tagged unresolved-effect
    /// handoffs are also pinned when pinning is enabled, after configured
    /// sink kinds so they cannot displace critical evidence. Returns the
    /// number of lines pinned.
    pub fn pin_sinks(&self, plan: &mut CompactionPlan, markers: &[GateMarker]) -> usize {
        let mut lines: Vec<String> = Vec::new();
        let mut unresolved_effects: Vec<String> = Vec::new();
        for line in plan
            .canonical_context
            .iter()
            .filter_map(pinned_block_lines)
            .flatten()
        {
            let supplemental = !self
                .config
                .pinned_sink_kinds
                .contains(&GateMarkerKind::HandoffFact)
                && is_unresolved_effect_handoff(&line);
            let destination = if supplemental {
                &mut unresolved_effects
            } else {
                &mut lines
            };
            if !destination.contains(&line) {
                destination.push(line);
            }
        }
        for marker in markers {
            let configured = self.config.pinned_sink_kinds.contains(&marker.kind);
            let supplemental = !configured
                && !self.config.pinned_sink_kinds.is_empty()
                && marker.kind == GateMarkerKind::HandoffFact
                && is_unresolved_effect_handoff(&marker.evidence);
            if !configured && !supplemental {
                continue;
            }
            let evidence = marker.evidence.trim();
            let destination = if supplemental {
                &mut unresolved_effects
            } else {
                &mut lines
            };
            if evidence.is_empty() || destination.iter().any(|line| line == evidence) {
                continue;
            }
            destination.push(evidence.to_owned());
        }
        unresolved_effects.retain(|line| !lines.contains(line));
        lines.extend(unresolved_effects);
        let mut budget = self.config.pinned_sink_token_budget;
        lines.retain(|line| {
            let tokens = self.token_counter.count_text(line).max(1);
            if tokens <= budget {
                budget -= tokens;
                true
            } else {
                budget = 0;
                false
            }
        });
        plan.canonical_context
            .retain(|item| pinned_block_lines(item).is_none());
        if !lines.is_empty() {
            plan.canonical_context
                .insert(0, TranscriptItem::user(pinned_block_text(&lines)));
        }
        plan.pinned_evidence = lines;
        plan.pinned_evidence.len()
    }

    /// Applies a gate-admitted compaction, replacing the summarized window
    /// with retained messages + canonical context + the summary item.
    ///
    /// # Errors
    ///
    /// [`ContextError::CompactionRefused`] when the decision is not admitted
    /// — the history is left completely untouched (fail closed).
    pub fn apply_compaction(
        &mut self,
        plan: &CompactionPlan,
        summary: &str,
        decision: GateDecision,
    ) -> Result<CompactionReceipt, ContextError> {
        if !decision.admitted {
            return Err(ContextError::CompactionRefused {
                reason: decision
                    .refusal_reason
                    .unwrap_or_else(|| "gate refused without a reason".to_owned()),
            });
        }
        let before_items = self.items.len();
        let before_tokens = self.estimate_tokens(&self.items);
        let mut installed = Vec::with_capacity(
            plan.retained.len() + plan.canonical_context.len() + plan.recent.len() + 1,
        );
        installed.extend(plan.retained.iter().cloned());
        installed.extend(plan.canonical_context.iter().cloned());
        installed.push(TranscriptItem::Compaction {
            summary: summary.to_owned(),
        });
        installed.extend(plan.recent.iter().cloned());
        self.items = installed;
        let retained_call_ids: std::collections::HashSet<&str> = self
            .items
            .iter()
            .filter_map(|item| match item {
                TranscriptItem::ToolCall { call_id, .. } => Some(call_id.as_str()),
                _ => None,
            })
            .collect();
        self.projection_facts
            .retain(|fact| retained_call_ids.contains(fact.call_id()));
        // Reported totals describe the pre-compaction transcript; estimates
        // take over until the next provider report.
        self.reported_total_tokens = None;
        Ok(CompactionReceipt {
            items_before: before_items,
            items_after: self.items.len(),
            estimated_tokens_before: before_tokens,
            estimated_tokens_after: self.estimate_tokens(&self.items),
            preserved_recent_turns: plan.preserved_recent_turns,
            gate: decision,
        })
    }
}

fn matches_marked_text(start: &str, end: &str, text: &str) -> bool {
    let text = text.trim();
    text.get(..start.len())
        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(start))
        && text
            .get(text.len().saturating_sub(end.len())..)
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(end))
}

/// Keeps the newest messages within `max_tokens`, truncating the straddling
/// message and dropping older ones (ported newest-first semantics).
fn truncate_retained_messages(
    counter: &dyn TokenCounter,
    items: Vec<TranscriptItem>,
    max_tokens: usize,
) -> Vec<TranscriptItem> {
    let mut remaining = max_tokens;
    let mut retained = Vec::with_capacity(items.len());
    for mut item in items.into_iter().rev() {
        if remaining == 0 {
            continue;
        }
        let tokens = message_text_token_count(counter, &item).max(1);
        if tokens <= remaining {
            retained.push(item);
            remaining -= tokens;
            continue;
        }
        if let TranscriptItem::Message { content, .. } = &mut item {
            *content = truncate_middle_with_token_budget(content, remaining);
            if !content.is_empty() {
                retained.push(item);
            }
        }
        remaining = 0;
    }
    retained.reverse();
    retained
}

/// Applies the per-output token cap: text parts truncate (middle, receipted),
/// images and encrypted parts pass through, fully-omitted text parts leave an
/// `[omitted N text items ...]` receipt.
fn truncate_tool_output(item: TranscriptItem, token_limit: usize) -> TranscriptItem {
    let TranscriptItem::ToolOutput { call_id, parts } = item else {
        return item;
    };
    let mut remaining = token_limit;
    let mut omitted = 0usize;
    let mut output = Vec::with_capacity(parts.len());
    for mut part in parts {
        let retained = match &mut part {
            OutputPart::Text { text } => truncate_text_output(text, &mut remaining),
            OutputPart::Image { .. } | OutputPart::Encrypted { .. } => true,
        };
        if retained {
            output.push(part);
        } else {
            omitted += 1;
        }
    }
    if omitted > 0 {
        output.push(OutputPart::Text {
            text: format!("[omitted {omitted} text items ...]"),
        });
    }
    TranscriptItem::ToolOutput {
        call_id,
        parts: output,
    }
}

fn truncate_text_output(text: &mut String, remaining: &mut usize) -> bool {
    if *remaining == 0 {
        return false;
    }
    let tokens = text.len().div_ceil(estimate::APPROX_BYTES_PER_TOKEN);
    if tokens <= *remaining {
        *remaining -= tokens;
        return true;
    }
    *text = truncate_middle_with_token_budget(text, *remaining);
    *remaining = 0;
    !text.is_empty()
}
