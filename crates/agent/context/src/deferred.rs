//! Deferred (trajectory-grounded) compaction: plan at the soft threshold,
//! keep executing on the original context, validate the candidate summary
//! against the agent's actual next steps, then install through the gate.
//!
//! Design: `claudedocs/DEFERRED_VALIDATION_AND_ACON_COMPACTION_DESIGN.md`
//! (bead `hsm-lcm-frontier-compaction-08o5.1`). The literature analogue is
//! Slipstream-style asynchronous compaction with post-hoc validation; the
//! validator here is deliberately deterministic — no judge model.
//!
//! State machine (driven by the host between model steps):
//!
//! ```text
//! Idle → (should_compact) → Pending → (K observed steps) → validate
//!   validate: clean → gate admit → install   (ValidationMode::Deferred)
//!             miss  → repair once → Pending  (re-validated next tick)
//!             miss after repair   → Refused  (candidate dropped)
//! force(): plan-if-needed, repair best-effort, install (ValidationMode::Forced)
//! ```
//!
//! Authority is unchanged: a validation pass never bypasses the
//! [`CompactionGate`], and [`ContextManager::apply_compaction`] still fails
//! closed on a refused decision. Validation evidence travels next to the
//! [`CompactionReceipt`] in [`DeferredOutcome::Installed`]; the integration
//! layer persists both in the ledger receipt.
//!
//! The validator's miss test: a reference (path-like token) that the agent's
//! observed steps actually used, which occurs in the to-be-summarized window
//! but in none of what would survive installation *as planned* (summary,
//! retained messages, canonical context, the recent tail snapshotted at plan
//! time). Observed steps are excluded from that corpus on purpose — they had
//! the full window available; the question is whether the summary alone
//! would have supported them.

use serde::{Deserialize, Serialize};

use crate::{
    estimate::is_model_generated,
    manager::{
        compose_installed_text, eviction_receipt, CompactionGate, CompactionPlan,
        CompactionReceipt, CompactionStrategy, ContextManager, GateMarker, GateProposal,
    },
    transcript::{OutputPart, TranscriptItem},
};

/// Zero-model-cost summary provider for live Company OS compaction. It keeps
/// every deterministically inventoried marker verbatim, while the deferred
/// trajectory validator repairs any path evidence actually used after the
/// plan. The rollback pointer is supplied by the host and should identify the
/// durable run/journal that still owns the uncompacted evidence.
#[derive(Clone, Debug)]
pub struct ExtractiveSummaryProvider {
    rollback_prefix: String,
}

impl ExtractiveSummaryProvider {
    #[must_use]
    pub fn new(rollback_prefix: impl Into<String>) -> Self {
        Self {
            rollback_prefix: rollback_prefix.into(),
        }
    }

    fn markers(plan: &CompactionPlan) -> Vec<GateMarker> {
        let turns = plan.summarized.iter().map(|item| match item {
            TranscriptItem::Message { role, content, .. } => {
                let role = match role {
                    crate::MessageRole::System => "system",
                    crate::MessageRole::User => "user",
                    crate::MessageRole::Assistant => "assistant",
                };
                (role, content.as_str())
            }
            TranscriptItem::ToolCall {
                name, arguments, ..
            } => (
                "assistant",
                if arguments.is_empty() {
                    name.as_str()
                } else {
                    arguments.as_str()
                },
            ),
            TranscriptItem::ToolOutput { parts, .. } => {
                let text = parts.iter().find_map(|part| match part {
                    OutputPart::Text { text } => Some(text.as_str()),
                    _ => None,
                });
                ("tool", text.unwrap_or_default())
            }
            TranscriptItem::Compaction { summary } => ("assistant", summary.as_str()),
        });
        crate::semantic_quality::inventory_markers(turns)
            .into_iter()
            .map(|marker| GateMarker {
                kind: serde_json::from_value(
                    serde_json::to_value(marker.kind).expect("marker kind serializes"),
                )
                .expect("marker kinds share the same serde vocabulary"),
                evidence: marker.evidence,
            })
            .collect()
    }
}

impl SummaryProvider for ExtractiveSummaryProvider {
    fn summarize(&self, plan: &CompactionPlan) -> String {
        let markers = Self::markers(plan);
        let mut summary = String::from("[deterministic extractive compaction]");
        for marker in markers {
            summary.push_str("\n- ");
            summary.push_str(&marker.evidence);
        }
        summary
    }

    fn inventory(&self, plan: &CompactionPlan) -> Vec<GateMarker> {
        Self::markers(plan)
    }

    fn rollback_pointer(&self, plan: &CompactionPlan) -> String {
        format!("{}:items-{}", self.rollback_prefix, plan.summarized.len())
    }
}

/// Configuration for the deferred lane.
#[derive(Clone, Debug)]
pub struct DeferredConfig {
    /// Model-generated items (assistant messages or tool calls) that must be
    /// observed after planning before validation runs.
    pub validation_observation_turns: usize,
}

/// Boundary at which a normal (non-forced) compaction decision is evaluated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionBoundary {
    /// A committed plan/turn boundary where history may be rewritten safely.
    Plan,
    /// Any intermediate point inside an in-flight plan or tool cycle.
    InFlight,
}

/// Frozen economic thresholds for admitting normal deferred compaction.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CostAwareCompactionPolicy {
    /// Required net savings after paying the compaction cost.
    pub min_projected_net_savings_usd: f64,
    /// Required absolute reduction in estimated input tokens.
    pub min_projected_token_savings: u64,
    /// Required fractional reduction in the current input context.
    pub min_token_savings_ratio: f64,
}

/// Immutable pricing and reuse assumptions for one boundary decision.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompactionEconomics {
    /// Expected future model calls that would reuse the compacted context.
    pub projected_future_model_calls: u32,
    /// Provider price for uncached input tokens, in USD per million tokens.
    pub uncached_input_usd_per_million: f64,
    /// Provider price for cached input tokens, in USD per million tokens.
    pub cached_input_usd_per_million: f64,
    /// Expected cache-hit ratio for the removed prefix, in `[0, 1]`.
    pub projected_cache_hit_ratio: f64,
    /// One-time cost of producing and validating the compacted form.
    pub compaction_cost_usd: f64,
}

/// Reason-coded result of the economic admission check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionEconomicReason {
    Proceed,
    NotPlanBoundary,
    InvalidEconomics,
    NoProjectedModelCalls,
    TokenSavingsBelowFloor,
    TokenSavingsRatioBelowFloor,
    NetSavingsBelowFloor,
}

/// Auditable economics for one compaction decision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CompactionEconomicsReport {
    pub reason: CompactionEconomicReason,
    pub proceed: bool,
    pub estimated_tokens_before: u64,
    pub estimated_tokens_after: u64,
    pub projected_token_savings: u64,
    pub projected_token_savings_ratio: f64,
    pub projected_future_model_calls: u32,
    pub blended_input_usd_per_million: f64,
    pub projected_gross_savings_usd: f64,
    pub compaction_cost_usd: f64,
    pub projected_net_savings_usd: f64,
}

impl Default for DeferredConfig {
    fn default() -> Self {
        Self {
            validation_observation_turns: 2,
        }
    }
}

/// Host-supplied synthesis for a planned compaction. Summaries stay outside
/// this crate (no LLM calls here); Company OS binds this to the LCM
/// deterministic summarizer and marker inventory.
pub trait SummaryProvider {
    /// Deterministic summary text for the plan's summarized window.
    fn summarize(&self, plan: &CompactionPlan) -> String;
    /// Evidence markers the gate must see (LCM: `inventory_markers`).
    fn inventory(&self, plan: &CompactionPlan) -> Vec<GateMarker>;
    /// Opaque rollback pointer minted by the integration layer.
    fn rollback_pointer(&self, plan: &CompactionPlan) -> String;
}

/// How the installed compaction was validated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValidationMode {
    /// Installed after the configured observation window.
    Deferred,
    /// Installed by [`DeferredCompactor::force`] (hard threshold).
    Forced,
}

/// Validation evidence carried alongside the compaction receipt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ValidationReport {
    pub mode: ValidationMode,
    /// Model-generated items observed between planning and installation.
    pub observed_turns: usize,
    /// Misses found by the last validation pass (empty on a clean install).
    pub misses: Vec<String>,
    /// Whether a targeted repair widened the summary before installation.
    pub repaired: bool,
    /// Economic admission evidence for cost-aware candidates.
    pub economics: Option<CompactionEconomicsReport>,
}

/// One tick's outcome. `Installed` and `Refused` terminate the candidate;
/// `Planned`/`Observing`/`Repaired` leave it pending.
#[derive(Clone, Debug, PartialEq)]
pub enum DeferredOutcome {
    /// Below the compaction threshold and nothing pending.
    Idle,
    /// Threshold crossed but the manager cannot produce a plan yet.
    NotPlannable,
    /// A candidate was planned this tick; execution continues uncompacted.
    Planned,
    /// A candidate passed the plan-boundary economic gate and was planned.
    EconomicallyPlanned { report: CompactionEconomicsReport },
    /// Planning was skipped because its projected economics missed a frozen
    /// gate. History is untouched and no candidate remains pending.
    EconomicallyDeferred { report: CompactionEconomicsReport },
    /// Candidate pending; not enough observed model steps to validate.
    Observing { observed_turns: usize },
    /// Validation found misses; the summary was widened once. Still pending.
    Repaired { misses: Vec<String> },
    /// Gate-admitted and installed. History now contains the summary.
    Installed {
        receipt: CompactionReceipt,
        validation: ValidationReport,
    },
    /// Candidate dropped: gate refusal or a post-repair validation failure.
    /// History is untouched.
    Refused { reason: String },
    /// Candidate dropped because the planned window no longer matches the
    /// live history. History is untouched; the next tick re-plans.
    Invalidated,
}

struct PendingCandidate {
    plan: CompactionPlan,
    summary: String,
    markers: Vec<GateMarker>,
    planned_at_item_count: usize,
    rollback_pointer: String,
    repaired: bool,
    economics: Option<CompactionEconomicsReport>,
}

/// Driver for the deferred lane. Owns only the pending candidate; the
/// transcript stays in the [`ContextManager`].
#[derive(Default)]
pub struct DeferredCompactor {
    config: DeferredConfig,
    candidate: Option<PendingCandidate>,
}

impl DeferredCompactor {
    pub fn new(config: DeferredConfig) -> Self {
        Self {
            config,
            candidate: None,
        }
    }

    pub fn has_pending(&self) -> bool {
        self.candidate.is_some()
    }

    /// Drops the pending candidate. Hosts call this after any external
    /// history mutation (e.g. `trim_tool_outputs_to_fit_window`).
    pub fn invalidate(&mut self) {
        self.candidate = None;
    }

    /// Normal drive: plan at the threshold, observe, validate, install.
    pub fn tick(
        &mut self,
        manager: &mut ContextManager,
        gate: &dyn CompactionGate,
        provider: &dyn SummaryProvider,
    ) -> DeferredOutcome {
        if self.candidate.is_none() {
            if !manager.should_compact() {
                return DeferredOutcome::Idle;
            }
            return self.plan(manager, provider);
        }
        let Some(observed_turns) = self.check_pending(manager) else {
            return DeferredOutcome::Invalidated;
        };
        if observed_turns < self.config.validation_observation_turns {
            return DeferredOutcome::Observing { observed_turns };
        }
        self.validate_and_settle(manager, gate, ValidationMode::Deferred, observed_turns)
    }

    /// Normal drive with a plan-boundary and cache-aware savings gate. A
    /// pending candidate continues through the existing validation path; the
    /// economic decision is made only once, before a new candidate is kept.
    pub fn tick_cost_aware(
        &mut self,
        manager: &mut ContextManager,
        gate: &dyn CompactionGate,
        provider: &dyn SummaryProvider,
        boundary: CompactionBoundary,
        policy: &CostAwareCompactionPolicy,
        economics: CompactionEconomics,
    ) -> DeferredOutcome {
        if self.candidate.is_some() {
            return self.tick(manager, gate, provider);
        }
        if !manager.should_compact() {
            return DeferredOutcome::Idle;
        }
        if boundary != CompactionBoundary::Plan {
            return DeferredOutcome::EconomicallyDeferred {
                report: boundary_refusal_report(manager, economics),
            };
        }
        let Some(mut candidate) = Self::build_candidate(manager, provider) else {
            return DeferredOutcome::NotPlannable;
        };
        let report = evaluate_compaction_economics(manager, &candidate, policy, economics);
        if !report.proceed {
            return DeferredOutcome::EconomicallyDeferred { report };
        }
        candidate.economics = Some(report.clone());
        self.candidate = Some(candidate);
        DeferredOutcome::EconomicallyPlanned { report }
    }

    /// Hard-threshold drive: plan if needed, repair best-effort, install now.
    pub fn force(
        &mut self,
        manager: &mut ContextManager,
        gate: &dyn CompactionGate,
        provider: &dyn SummaryProvider,
    ) -> DeferredOutcome {
        if self.candidate.is_none() {
            match self.plan(manager, provider) {
                DeferredOutcome::Planned => {}
                other => return other,
            }
        }
        let Some(observed_turns) = self.check_pending(manager) else {
            return DeferredOutcome::Invalidated;
        };
        self.validate_and_settle(manager, gate, ValidationMode::Forced, observed_turns)
    }

    fn plan(
        &mut self,
        manager: &ContextManager,
        provider: &dyn SummaryProvider,
    ) -> DeferredOutcome {
        let Some(candidate) = Self::build_candidate(manager, provider) else {
            return DeferredOutcome::NotPlannable;
        };
        self.candidate = Some(candidate);
        DeferredOutcome::Planned
    }

    fn build_candidate(
        manager: &ContextManager,
        provider: &dyn SummaryProvider,
    ) -> Option<PendingCandidate> {
        let mut plan = manager.plan_compaction()?;
        let markers = provider.inventory(&plan);
        let rollback_pointer = provider.rollback_pointer(&plan);
        // Sinks are pinned before the summary is produced so an
        // evidence-preserving summarizer sees the plan it will actually
        // install next to.
        manager.pin_sinks(&mut plan, &markers);
        let summary = match manager.config().compaction_strategy {
            CompactionStrategy::Summarize => provider.summarize(&plan),
            CompactionStrategy::EvictWithSinks => eviction_receipt(&plan, &rollback_pointer),
        };
        Some(PendingCandidate {
            planned_at_item_count: manager.items().len(),
            plan,
            summary,
            markers,
            rollback_pointer,
            repaired: false,
            economics: None,
        })
    }

    /// Verifies the planned window still prefixes the live history and
    /// returns the observed model-step count. `None` means the candidate
    /// drifted and was dropped — the caller reports `Invalidated`.
    fn check_pending(&mut self, manager: &ContextManager) -> Option<usize> {
        let candidate = self
            .candidate
            .as_ref()
            .expect("candidate checked by caller");
        let cut = candidate.plan.summarized.len();
        let items = manager.items();
        if items.len() < candidate.planned_at_item_count
            || items[..cut] != candidate.plan.summarized[..]
        {
            self.candidate = None;
            return None;
        }
        let observed = &items[candidate.planned_at_item_count..];
        Some(
            observed
                .iter()
                .filter(|item| is_model_generated(item))
                .count(),
        )
    }

    fn validate_and_settle(
        &mut self,
        manager: &mut ContextManager,
        gate: &dyn CompactionGate,
        mode: ValidationMode,
        observed_turns: usize,
    ) -> DeferredOutcome {
        let candidate = self
            .candidate
            .as_mut()
            .expect("candidate checked by caller");
        let observed = &manager.items()[candidate.planned_at_item_count..];
        let misses = trajectory_misses(&candidate.plan, &candidate.summary, observed);

        if !misses.is_empty() {
            if candidate.repaired && mode == ValidationMode::Deferred {
                self.candidate = None;
                return DeferredOutcome::Refused {
                    reason: format!(
                        "validation failed after repair; missed: {}",
                        misses.join(", ")
                    ),
                };
            }
            candidate.summary.push_str("\n[Recovered evidence]");
            for miss in &misses {
                candidate.summary.push_str("\n- ");
                candidate.summary.push_str(miss);
            }
            candidate.repaired = true;
            if mode == ValidationMode::Deferred {
                return DeferredOutcome::Repaired { misses };
            }
            // Forced: the repair is best-effort; fall through and install.
        }

        let candidate = self.candidate.take().expect("candidate present");
        let proposal = GateProposal {
            // The gate scores what survives: pinned sinks plus the summary
            // (or eviction receipt), never the summary alone.
            summary: compose_installed_text(&candidate.plan.pinned_evidence, &candidate.summary),
            preserved_recent_turns: candidate.plan.preserved_recent_turns,
            summarized_items: candidate.plan.summarized.len(),
            rollback_pointer: candidate.rollback_pointer.clone(),
        };
        let decision = gate.admit(&candidate.markers, &proposal);
        if !decision.admitted {
            return DeferredOutcome::Refused {
                reason: decision
                    .refusal_reason
                    .unwrap_or_else(|| "gate refused without a reason".to_owned()),
            };
        }
        // Refresh the recent tail so items recorded during observation
        // survive installation; the plan's snapshot predates them.
        let mut plan = candidate.plan;
        let cut = plan.summarized.len();
        plan.recent = manager.items()[cut..].to_vec();
        match manager.apply_compaction(&plan, &candidate.summary, decision) {
            Ok(receipt) => DeferredOutcome::Installed {
                receipt,
                validation: ValidationReport {
                    mode,
                    observed_turns,
                    misses,
                    repaired: candidate.repaired,
                    economics: candidate.economics,
                },
            },
            Err(err) => DeferredOutcome::Refused {
                reason: err.to_string(),
            },
        }
    }
}

fn boundary_refusal_report(
    manager: &ContextManager,
    economics: CompactionEconomics,
) -> CompactionEconomicsReport {
    let before = manager.estimate_tokens(manager.items());
    CompactionEconomicsReport {
        reason: CompactionEconomicReason::NotPlanBoundary,
        proceed: false,
        estimated_tokens_before: before,
        estimated_tokens_after: before,
        projected_token_savings: 0,
        projected_token_savings_ratio: 0.0,
        projected_future_model_calls: economics.projected_future_model_calls,
        blended_input_usd_per_million: 0.0,
        projected_gross_savings_usd: 0.0,
        compaction_cost_usd: finite_nonnegative(economics.compaction_cost_usd).unwrap_or(0.0),
        projected_net_savings_usd: 0.0,
    }
}

fn evaluate_compaction_economics(
    manager: &ContextManager,
    candidate: &PendingCandidate,
    policy: &CostAwareCompactionPolicy,
    economics: CompactionEconomics,
) -> CompactionEconomicsReport {
    let before = manager.estimate_tokens(manager.items());
    let mut installed = Vec::with_capacity(
        candidate.plan.retained.len()
            + candidate.plan.canonical_context.len()
            + candidate.plan.recent.len()
            + 1,
    );
    installed.extend(candidate.plan.retained.iter().cloned());
    installed.extend(candidate.plan.canonical_context.iter().cloned());
    installed.push(TranscriptItem::Compaction {
        summary: candidate.summary.clone(),
    });
    installed.extend(candidate.plan.recent.iter().cloned());
    let after = manager.estimate_tokens(&installed);
    let token_savings = before.saturating_sub(after);
    let savings_ratio = if before == 0 {
        0.0
    } else {
        token_savings as f64 / before as f64
    };

    let valid = finite_nonnegative(policy.min_projected_net_savings_usd).is_some()
        && finite_nonnegative(policy.min_token_savings_ratio).is_some_and(|value| value <= 1.0)
        && finite_nonnegative(economics.uncached_input_usd_per_million).is_some()
        && finite_nonnegative(economics.cached_input_usd_per_million).is_some()
        && finite_nonnegative(economics.projected_cache_hit_ratio)
            .is_some_and(|value| value <= 1.0)
        && finite_nonnegative(economics.compaction_cost_usd).is_some();
    let cache_hit_ratio = finite_nonnegative(economics.projected_cache_hit_ratio)
        .filter(|value| *value <= 1.0)
        .unwrap_or(0.0);
    let uncached_price =
        finite_nonnegative(economics.uncached_input_usd_per_million).unwrap_or(0.0);
    let cached_price = finite_nonnegative(economics.cached_input_usd_per_million).unwrap_or(0.0);
    let compaction_cost = finite_nonnegative(economics.compaction_cost_usd).unwrap_or(0.0);
    let blended_price =
        uncached_price.mul_add(1.0 - cache_hit_ratio, cached_price * cache_hit_ratio);
    let gross_savings =
        token_savings as f64 * f64::from(economics.projected_future_model_calls) * blended_price
            / 1_000_000.0;
    let net_savings = gross_savings - compaction_cost;
    let reason = if !valid {
        CompactionEconomicReason::InvalidEconomics
    } else if economics.projected_future_model_calls == 0 {
        CompactionEconomicReason::NoProjectedModelCalls
    } else if token_savings < policy.min_projected_token_savings {
        CompactionEconomicReason::TokenSavingsBelowFloor
    } else if savings_ratio < policy.min_token_savings_ratio {
        CompactionEconomicReason::TokenSavingsRatioBelowFloor
    } else if net_savings < policy.min_projected_net_savings_usd {
        CompactionEconomicReason::NetSavingsBelowFloor
    } else {
        CompactionEconomicReason::Proceed
    };

    CompactionEconomicsReport {
        reason,
        proceed: reason == CompactionEconomicReason::Proceed,
        estimated_tokens_before: before,
        estimated_tokens_after: after,
        projected_token_savings: token_savings,
        projected_token_savings_ratio: savings_ratio,
        projected_future_model_calls: economics.projected_future_model_calls,
        blended_input_usd_per_million: blended_price,
        projected_gross_savings_usd: gross_savings,
        compaction_cost_usd: compaction_cost,
        projected_net_savings_usd: net_savings,
    }
}

fn finite_nonnegative(value: f64) -> Option<f64> {
    (value.is_finite() && value >= 0.0).then_some(value)
}

/// Path-like references used by the observed steps that occur in the
/// summarized window but in none of what would survive installation as
/// planned. Deterministic; deduplicated in first-seen order.
fn trajectory_misses(
    plan: &CompactionPlan,
    summary: &str,
    observed: &[TranscriptItem],
) -> Vec<String> {
    let window_text = items_text(&plan.summarized);
    let mut corpus = String::new();
    corpus.push_str(summary);
    corpus.push('\n');
    corpus.push_str(&items_text(&plan.retained));
    corpus.push_str(&items_text(&plan.canonical_context));
    corpus.push_str(&items_text(&plan.recent));
    text_trajectory_misses(&window_text, &corpus, &items_text(observed))
}

/// Text-level core of the trajectory validator, reusable by other compaction
/// lanes (the monolith's LCM DAG lane drives it with node text). A miss is a
/// path-like token the observed trajectory used that occurs in the
/// to-be-summarized window text but not in the preserved corpus.
/// Deterministic; deduplicated in first-seen order.
pub fn text_trajectory_misses(
    window_text: &str,
    preserved_corpus: &str,
    observed_text: &str,
) -> Vec<String> {
    let mut misses: Vec<String> = Vec::new();
    for token in path_tokens(observed_text) {
        if window_text.contains(&token)
            && !preserved_corpus.contains(&token)
            && !misses.iter().any(|m| m == &token)
        {
            misses.push(token);
        }
    }
    misses
}

fn items_text(items: &[TranscriptItem]) -> String {
    let mut text = String::new();
    for item in items {
        text.push_str(&item_text(item));
        text.push('\n');
    }
    text
}

fn item_text(item: &TranscriptItem) -> String {
    match item {
        TranscriptItem::Message { content, .. } => content.clone(),
        TranscriptItem::ToolCall {
            name, arguments, ..
        } => format!("{name} {arguments}"),
        TranscriptItem::ToolOutput { parts, .. } => parts
            .iter()
            .filter_map(|part| match part {
                OutputPart::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        TranscriptItem::Compaction { summary } => summary.clone(),
    }
}

/// Whitespace-split tokens, trimmed of surrounding punctuation, that look
/// like path references (contain `/`, at least 3 chars).
fn path_tokens(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|raw| raw.trim_matches(|c: char| "\"'`,()[]{}<>:;!?".contains(c)))
        .filter(|token| token.len() >= 3 && token.contains('/'))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::{ContextConfig, GateDecision, GateMarkerKind};

    struct AdmitAll;
    impl CompactionGate for AdmitAll {
        fn admit(&self, _markers: &[GateMarker], _proposal: &GateProposal) -> GateDecision {
            GateDecision {
                admitted: true,
                refusal_reason: None,
                receipt: serde_json::json!({"gate": "admit-all"}),
            }
        }
    }

    struct RefuseAll;
    impl CompactionGate for RefuseAll {
        fn admit(&self, _markers: &[GateMarker], _proposal: &GateProposal) -> GateDecision {
            GateDecision {
                admitted: false,
                refusal_reason: Some("test refusal".into()),
                receipt: serde_json::Value::Null,
            }
        }
    }

    /// Fixed summary text; the tests choose it to include or omit window
    /// references deliberately.
    struct FixedSummary(&'static str);
    impl SummaryProvider for FixedSummary {
        fn summarize(&self, _plan: &CompactionPlan) -> String {
            self.0.to_owned()
        }
        fn inventory(&self, _plan: &CompactionPlan) -> Vec<GateMarker> {
            Vec::new()
        }
        fn rollback_pointer(&self, _plan: &CompactionPlan) -> String {
            "test-leaf".to_owned()
        }
    }

    /// Window is always over budget so `should_compact` is immediately true.
    fn eager_config() -> ContextConfig {
        ContextConfig {
            context_window_tokens: 1,
            compact_at_percent: 1,
            ..ContextConfig::default()
        }
    }

    fn manager_with_turns(turns: usize) -> ContextManager {
        let mut manager = ContextManager::new(eager_config());
        let mut items = Vec::new();
        for index in 0..turns {
            items.push(TranscriptItem::user(format!("question {index}")));
            items.push(TranscriptItem::assistant(format!("answer {index}")));
        }
        manager.record_items(items);
        manager
    }

    fn contains_compaction(manager: &ContextManager) -> bool {
        manager
            .items()
            .iter()
            .any(|item| matches!(item, TranscriptItem::Compaction { .. }))
    }

    #[test]
    fn extractive_provider_preserves_inventory_verbatim_and_mints_rollback_pointer() {
        let plan = CompactionPlan {
            summarized: vec![
                TranscriptItem::user("Objective: ship the governed adapter"),
                TranscriptItem::assistant("Decision: keep authority host-minted"),
                TranscriptItem::tool_output_text("tests", "tests: 12 passed"),
            ],
            canonical_context: Vec::new(),
            retained: Vec::new(),
            recent: Vec::new(),
            preserved_recent_turns: 0,
            pinned_evidence: Vec::new(),
        };
        let provider = ExtractiveSummaryProvider::new("run:abc123");

        let markers = provider.inventory(&plan);
        let summary = provider.summarize(&plan);

        assert!(!markers.is_empty(), "tagged evidence must be inventoried");
        for marker in &markers {
            assert!(
                summary.contains(&marker.evidence),
                "extractive summary dropped {:?}: {}",
                marker.kind,
                marker.evidence
            );
        }
        assert_eq!(provider.rollback_pointer(&plan), "run:abc123:items-3");
    }

    #[test]
    fn plan_boundary_defers_when_projected_net_savings_miss_the_floor() {
        let mut manager = manager_with_turns(5);
        let before = manager.items().to_vec();
        let mut compactor = DeferredCompactor::default();
        let provider = FixedSummary("compact summary");
        let policy = CostAwareCompactionPolicy {
            min_projected_net_savings_usd: 0.01,
            min_projected_token_savings: 1,
            min_token_savings_ratio: 0.0,
        };
        let economics = CompactionEconomics {
            projected_future_model_calls: 1,
            uncached_input_usd_per_million: 1.0,
            cached_input_usd_per_million: 0.1,
            projected_cache_hit_ratio: 1.0,
            compaction_cost_usd: 0.0,
        };

        let outcome = compactor.tick_cost_aware(
            &mut manager,
            &AdmitAll,
            &provider,
            CompactionBoundary::Plan,
            &policy,
            economics,
        );
        let DeferredOutcome::EconomicallyDeferred { report } = outcome else {
            panic!("expected economic deferral, got {outcome:?}");
        };

        assert_eq!(
            report.reason,
            CompactionEconomicReason::NetSavingsBelowFloor
        );
        assert!(report.estimated_tokens_before > report.estimated_tokens_after);
        assert!(report.projected_net_savings_usd < policy.min_projected_net_savings_usd);
        assert_eq!(
            manager.items(),
            before.as_slice(),
            "history must stay untouched"
        );
        assert!(
            !compactor.has_pending(),
            "a deferred plan must not stay pending"
        );
    }

    #[test]
    fn profitable_plan_boundary_keeps_semantic_validation_and_receipts_economics() {
        let mut manager = manager_with_turns(5);
        let mut compactor = DeferredCompactor::default();
        let provider = FixedSummary("compact summary");
        let policy = CostAwareCompactionPolicy {
            min_projected_net_savings_usd: 0.0,
            min_projected_token_savings: 1,
            min_token_savings_ratio: 0.0,
        };
        let economics = CompactionEconomics {
            projected_future_model_calls: 10,
            uncached_input_usd_per_million: 1_000.0,
            cached_input_usd_per_million: 100.0,
            projected_cache_hit_ratio: 0.5,
            compaction_cost_usd: 0.0,
        };

        let planned = compactor.tick_cost_aware(
            &mut manager,
            &AdmitAll,
            &provider,
            CompactionBoundary::Plan,
            &policy,
            economics,
        );
        let DeferredOutcome::EconomicallyPlanned { report } = planned else {
            panic!("expected economic admission, got {planned:?}");
        };
        assert!(report.proceed);
        assert_eq!(report.reason, CompactionEconomicReason::Proceed);

        manager.record_items([
            TranscriptItem::assistant("working"),
            TranscriptItem::assistant("done"),
        ]);
        let installed = compactor.tick_cost_aware(
            &mut manager,
            &AdmitAll,
            &provider,
            CompactionBoundary::Plan,
            &policy,
            economics,
        );
        let DeferredOutcome::Installed { validation, .. } = installed else {
            panic!("expected semantic-gate installation, got {installed:?}");
        };
        assert_eq!(validation.economics, Some(report));
        assert!(contains_compaction(&manager));
    }

    #[test]
    fn plans_observes_then_installs_clean_candidate() {
        let mut manager = manager_with_turns(5);
        let mut compactor = DeferredCompactor::default();
        let provider = FixedSummary("clean summary");

        assert_eq!(
            compactor.tick(&mut manager, &AdmitAll, &provider),
            DeferredOutcome::Planned
        );
        assert!(!contains_compaction(&manager), "planning must not install");
        assert_eq!(
            compactor.tick(&mut manager, &AdmitAll, &provider),
            DeferredOutcome::Observing { observed_turns: 0 }
        );

        manager.record_items([
            TranscriptItem::assistant("working on it"),
            TranscriptItem::assistant("done"),
        ]);
        let outcome = compactor.tick(&mut manager, &AdmitAll, &provider);
        let DeferredOutcome::Installed { validation, .. } = outcome else {
            panic!("expected install, got {outcome:?}");
        };
        assert_eq!(validation.mode, ValidationMode::Deferred);
        assert_eq!(validation.observed_turns, 2);
        assert!(validation.misses.is_empty());
        assert!(!validation.repaired);
        assert!(contains_compaction(&manager));
        // Items recorded during observation survive installation.
        assert!(manager
            .items()
            .iter()
            .any(|item| item_text(item).contains("working on it")));
    }

    #[test]
    fn miss_repairs_once_then_installs() {
        let mut manager = manager_with_turns(2);
        manager.record_items([
            TranscriptItem::user("go"),
            TranscriptItem::assistant("found the bug in src/alpha/beta.rs"),
            TranscriptItem::user("thanks"),
            TranscriptItem::assistant("ok"),
            TranscriptItem::user("and follow up"),
            TranscriptItem::assistant("will do"),
        ]);
        let mut compactor = DeferredCompactor::default();
        let provider = FixedSummary("a summary that forgot the file");

        assert_eq!(
            compactor.tick(&mut manager, &AdmitAll, &provider),
            DeferredOutcome::Planned
        );
        manager.record_items([
            TranscriptItem::assistant("editing src/alpha/beta.rs now"),
            TranscriptItem::assistant("done"),
        ]);
        let outcome = compactor.tick(&mut manager, &AdmitAll, &provider);
        assert_eq!(
            outcome,
            DeferredOutcome::Repaired {
                misses: vec!["src/alpha/beta.rs".to_owned()],
            }
        );
        assert!(!contains_compaction(&manager), "repair must not install");

        let outcome = compactor.tick(&mut manager, &AdmitAll, &provider);
        let DeferredOutcome::Installed { validation, .. } = outcome else {
            panic!("expected install after repair, got {outcome:?}");
        };
        assert!(validation.repaired);
        assert!(validation.misses.is_empty());
        // The recovered evidence is in the installed summary.
        let summary = manager
            .items()
            .iter()
            .find_map(|item| match item {
                TranscriptItem::Compaction { summary } => Some(summary.clone()),
                _ => None,
            })
            .expect("compaction installed");
        assert!(summary.contains("src/alpha/beta.rs"));
    }

    #[test]
    fn second_validation_failure_refuses_and_replans() {
        let mut manager = manager_with_turns(2);
        manager.record_items([
            TranscriptItem::user("go"),
            TranscriptItem::assistant("targets are src/alpha/beta.rs and src/gamma/delta.rs"),
            TranscriptItem::user("go"),
            TranscriptItem::assistant("ok"),
            TranscriptItem::user("continue"),
            TranscriptItem::assistant("sure"),
        ]);
        let mut compactor = DeferredCompactor::default();
        let provider = FixedSummary("summary omitting both files");

        assert_eq!(
            compactor.tick(&mut manager, &AdmitAll, &provider),
            DeferredOutcome::Planned
        );
        manager.record_items([
            TranscriptItem::assistant("editing src/alpha/beta.rs"),
            TranscriptItem::assistant("step"),
        ]);
        assert!(matches!(
            compactor.tick(&mut manager, &AdmitAll, &provider),
            DeferredOutcome::Repaired { .. }
        ));
        // A new observed step needs evidence the repaired summary still lacks.
        manager.record_items([TranscriptItem::assistant("now editing src/gamma/delta.rs")]);
        let outcome = compactor.tick(&mut manager, &AdmitAll, &provider);
        assert!(
            matches!(outcome, DeferredOutcome::Refused { ref reason }
                if reason.contains("src/gamma/delta.rs")),
            "expected refusal, got {outcome:?}"
        );
        assert!(!contains_compaction(&manager), "refusal must not install");
        assert!(!compactor.has_pending());
        // The lane recovers: the next tick re-plans from scratch.
        assert_eq!(
            compactor.tick(&mut manager, &AdmitAll, &provider),
            DeferredOutcome::Planned
        );
    }

    #[test]
    fn gate_refusal_fails_closed() {
        let mut manager = manager_with_turns(5);
        let before = manager.items().to_vec();
        let mut compactor = DeferredCompactor::default();
        let provider = FixedSummary("summary");

        compactor.tick(&mut manager, &RefuseAll, &provider);
        manager.record_items([
            TranscriptItem::assistant("a"),
            TranscriptItem::assistant("b"),
        ]);
        let outcome = compactor.tick(&mut manager, &RefuseAll, &provider);
        assert_eq!(
            outcome,
            DeferredOutcome::Refused {
                reason: "test refusal".into(),
            }
        );
        // Original window untouched (the two observed items were appended).
        assert_eq!(&manager.items()[..before.len()], before.as_slice());
        assert!(!contains_compaction(&manager));
    }

    #[test]
    fn drifted_window_invalidates_candidate() {
        let mut planned_manager = manager_with_turns(5);
        let mut compactor = DeferredCompactor::default();
        let provider = FixedSummary("summary");
        assert_eq!(
            compactor.tick(&mut planned_manager, &AdmitAll, &provider),
            DeferredOutcome::Planned
        );
        // Same shape, different early content: the planned window no longer
        // prefixes the live history.
        let mut other_manager = ContextManager::new(eager_config());
        other_manager.record_items((0..5).flat_map(|index| {
            [
                TranscriptItem::user(format!("different {index}")),
                TranscriptItem::assistant(format!("reply {index}")),
            ]
        }));
        assert_eq!(
            compactor.tick(&mut other_manager, &AdmitAll, &provider),
            DeferredOutcome::Invalidated
        );
        assert!(!compactor.has_pending());
    }

    #[test]
    fn force_installs_without_observation() {
        let mut manager = manager_with_turns(5);
        let mut compactor = DeferredCompactor::default();
        let provider = FixedSummary("summary");

        let outcome = compactor.force(&mut manager, &AdmitAll, &provider);
        let DeferredOutcome::Installed { validation, .. } = outcome else {
            panic!("expected forced install, got {outcome:?}");
        };
        assert_eq!(validation.mode, ValidationMode::Forced);
        assert_eq!(validation.observed_turns, 0);
        assert!(contains_compaction(&manager));
    }

    #[test]
    fn forced_miss_repairs_best_effort_and_installs() {
        let mut manager = manager_with_turns(2);
        manager.record_items([
            TranscriptItem::user("go"),
            TranscriptItem::assistant("the fix belongs in src/alpha/beta.rs"),
            TranscriptItem::user("go"),
            TranscriptItem::assistant("going"),
            TranscriptItem::user("more"),
            TranscriptItem::assistant("done"),
        ]);
        let mut compactor = DeferredCompactor::default();
        let provider = FixedSummary("summary omitting the file");
        assert_eq!(
            compactor.tick(&mut manager, &AdmitAll, &provider),
            DeferredOutcome::Planned
        );
        manager.record_items([TranscriptItem::assistant("editing src/alpha/beta.rs")]);
        let outcome = compactor.force(&mut manager, &AdmitAll, &provider);
        let DeferredOutcome::Installed { validation, .. } = outcome else {
            panic!("expected forced install, got {outcome:?}");
        };
        assert_eq!(validation.mode, ValidationMode::Forced);
        assert!(validation.repaired);
        assert_eq!(validation.misses, vec!["src/alpha/beta.rs".to_owned()]);
    }

    /// Inventories tagged `Decision:`/`Constraint:` lines like the LCM
    /// inventory does, so pinning has something to pin.
    struct TaggedInventory(&'static str);
    impl SummaryProvider for TaggedInventory {
        fn summarize(&self, _plan: &CompactionPlan) -> String {
            self.0.to_owned()
        }
        fn inventory(&self, plan: &CompactionPlan) -> Vec<GateMarker> {
            let mut markers = Vec::new();
            for item in &plan.summarized {
                let TranscriptItem::Message { content, .. } = item else {
                    continue;
                };
                for line in content.lines() {
                    let kind = if line.starts_with("Decision:") {
                        GateMarkerKind::Decision
                    } else if line.starts_with("Constraint:") {
                        GateMarkerKind::Constraint
                    } else if line.starts_with("Note:") {
                        GateMarkerKind::HandoffFact
                    } else {
                        continue;
                    };
                    markers.push(GateMarker {
                        kind,
                        evidence: line.to_owned(),
                    });
                }
            }
            markers
        }
        fn rollback_pointer(&self, _plan: &CompactionPlan) -> String {
            "leaf-9".to_owned()
        }
    }

    /// A gate that admits only when every critical marker is contained in
    /// the proposal text — the LCM scoring rule, minus the monolith.
    struct CriticalContainment;
    impl CompactionGate for CriticalContainment {
        fn admit(&self, markers: &[GateMarker], proposal: &GateProposal) -> GateDecision {
            let lost: Vec<&str> = markers
                .iter()
                .filter(|m| {
                    matches!(
                        m.kind,
                        GateMarkerKind::Decision
                            | GateMarkerKind::Constraint
                            | GateMarkerKind::TaskObjective
                    ) && !proposal.summary.contains(m.evidence.trim())
                })
                .map(|m| m.evidence.as_str())
                .collect();
            GateDecision {
                admitted: lost.is_empty(),
                refusal_reason: (!lost.is_empty()).then(|| format!("lost: {}", lost.join("; "))),
                receipt: serde_json::Value::Null,
            }
        }
    }

    fn pinned_lines(manager: &ContextManager) -> Vec<String> {
        manager
            .items()
            .iter()
            .filter_map(crate::manager::pinned_block_lines)
            .flatten()
            .collect()
    }

    fn compaction_summary(manager: &ContextManager) -> String {
        manager
            .items()
            .iter()
            .find_map(|item| match item {
                TranscriptItem::Compaction { summary } => Some(summary.clone()),
                _ => None,
            })
            .expect("compaction installed")
    }

    #[test]
    fn pinned_sinks_carry_critical_markers_a_forgetful_summary_drops() {
        let mut manager = ContextManager::new(eager_config());
        manager.record_items([
            TranscriptItem::user("go"),
            TranscriptItem::assistant(
                "Decision: ship behind the flag
Constraint: no prod writes",
            ),
            TranscriptItem::user("next"),
            TranscriptItem::assistant("ok"),
            TranscriptItem::user("more"),
            TranscriptItem::assistant("sure"),
        ]);
        let mut compactor = DeferredCompactor::default();
        let provider = TaggedInventory("summary that forgot everything");

        let outcome = compactor.force(&mut manager, &CriticalContainment, &provider);
        assert!(
            matches!(outcome, DeferredOutcome::Installed { .. }),
            "sinks must make the forgetful summary admissible, got {outcome:?}"
        );
        let pinned = pinned_lines(&manager);
        assert_eq!(
            pinned,
            vec![
                "Decision: ship behind the flag".to_owned(),
                "Constraint: no prod writes".to_owned()
            ]
        );
        // The pinned block is installed ahead of the summary.
        let pinned_index = manager
            .items()
            .iter()
            .position(|item| crate::manager::pinned_block_lines(item).is_some())
            .unwrap();
        let summary_index = manager
            .items()
            .iter()
            .position(|item| matches!(item, TranscriptItem::Compaction { .. }))
            .unwrap();
        assert!(pinned_index < summary_index);
    }

    #[test]
    fn forgetful_summary_without_pinning_is_refused() {
        let mut manager = ContextManager::new(ContextConfig {
            pinned_sink_kinds: Vec::new(),
            ..eager_config()
        });
        manager.record_items([
            TranscriptItem::user("go"),
            TranscriptItem::assistant("Decision: ship behind the flag"),
            TranscriptItem::user("next"),
            TranscriptItem::assistant("ok"),
            TranscriptItem::user("more"),
            TranscriptItem::assistant("sure"),
        ]);
        let mut compactor = DeferredCompactor::default();
        let provider = TaggedInventory("summary that forgot everything");
        let outcome = compactor.force(&mut manager, &CriticalContainment, &provider);
        assert!(
            matches!(outcome, DeferredOutcome::Refused { ref reason } if reason.contains("ship behind")),
            "expected refusal, got {outcome:?}"
        );
        assert!(!contains_compaction(&manager));
    }

    #[test]
    fn sinks_survive_a_second_compaction_and_merge_new_evidence() {
        let mut manager = ContextManager::new(eager_config());
        manager.record_items([
            TranscriptItem::user("go"),
            TranscriptItem::assistant("Decision: ship behind the flag"),
            TranscriptItem::user("next"),
            TranscriptItem::assistant("ok"),
            TranscriptItem::user("more"),
            TranscriptItem::assistant("sure"),
        ]);
        let mut compactor = DeferredCompactor::default();
        let provider = TaggedInventory("summary v1");
        assert!(matches!(
            compactor.force(&mut manager, &CriticalContainment, &provider),
            DeferredOutcome::Installed { .. }
        ));
        // Keep going: a new constraint appears, then enough turns to compact
        // again. The first summary is now inside the window to be compacted.
        manager.record_items([
            TranscriptItem::assistant("Constraint: one transaction per op"),
            TranscriptItem::user("again"),
            TranscriptItem::assistant("fine"),
            TranscriptItem::user("and again"),
            TranscriptItem::assistant("done"),
        ]);
        let provider = TaggedInventory("summary v2 forgetting the decision");
        assert!(matches!(
            compactor.force(&mut manager, &CriticalContainment, &provider),
            DeferredOutcome::Installed { .. }
        ));
        assert_eq!(
            pinned_lines(&manager),
            vec![
                "Decision: ship behind the flag".to_owned(),
                "Constraint: one transaction per op".to_owned()
            ],
            "sinks merge oldest-first and never rotate out"
        );
        // Exactly one pinned block exists after two compactions.
        let blocks = manager
            .items()
            .iter()
            .filter(|item| crate::manager::pinned_block_lines(item).is_some())
            .count();
        assert_eq!(blocks, 1);
    }

    #[test]
    fn pinned_sink_budget_keeps_oldest_evidence() {
        let mut manager = ContextManager::new(ContextConfig {
            // 40-char first line = 10 estimated tokens fits; the 50-char
            // second line would need 13 more and is dropped.
            pinned_sink_token_budget: 12,
            ..eager_config()
        });
        manager.record_items([
            TranscriptItem::user("go"),
            TranscriptItem::assistant(
                "Decision: first and oldest decision line
Decision: second decision line that exceeds the budget",
            ),
            TranscriptItem::user("next"),
            TranscriptItem::assistant("ok"),
            TranscriptItem::user("more"),
            TranscriptItem::assistant("sure"),
        ]);
        let mut compactor = DeferredCompactor::default();
        let provider = TaggedInventory(
            "Decision: first and oldest decision line
Decision: second decision line that exceeds the budget",
        );
        assert!(matches!(
            compactor.force(&mut manager, &CriticalContainment, &provider),
            DeferredOutcome::Installed { .. }
        ));
        assert_eq!(
            pinned_lines(&manager),
            vec!["Decision: first and oldest decision line".to_owned()]
        );
    }

    #[test]
    fn non_sink_kinds_are_not_pinned() {
        let mut manager = ContextManager::new(eager_config());
        manager.record_items([
            TranscriptItem::user("go"),
            TranscriptItem::assistant(
                "Note: a handoff fact
Decision: pinned",
            ),
            TranscriptItem::user("next"),
            TranscriptItem::assistant("ok"),
            TranscriptItem::user("more"),
            TranscriptItem::assistant("sure"),
        ]);
        let mut compactor = DeferredCompactor::default();
        let provider = TaggedInventory("s");
        assert!(matches!(
            compactor.force(&mut manager, &CriticalContainment, &provider),
            DeferredOutcome::Installed { .. }
        ));
        assert_eq!(pinned_lines(&manager), vec!["Decision: pinned".to_owned()]);
    }

    #[test]
    fn evict_with_sinks_installs_a_receipt_naming_the_recall_handle() {
        let mut manager = ContextManager::new(ContextConfig {
            compaction_strategy: CompactionStrategy::EvictWithSinks,
            ..eager_config()
        });
        manager.record_items([
            TranscriptItem::user("go"),
            TranscriptItem::assistant("Decision: ship behind the flag"),
            TranscriptItem::tool_output_text("c1", "big tool output"),
            TranscriptItem::user("next"),
            TranscriptItem::assistant("ok"),
            TranscriptItem::user("more"),
            TranscriptItem::assistant("sure"),
        ]);
        let mut compactor = DeferredCompactor::default();
        // The summarizer is never consulted under eviction.
        let provider = TaggedInventory("THIS SUMMARY MUST NOT APPEAR");
        assert!(matches!(
            compactor.force(&mut manager, &CriticalContainment, &provider),
            DeferredOutcome::Installed { .. }
        ));
        let receipt = compaction_summary(&manager);
        assert!(!receipt.contains("MUST NOT APPEAR"));
        assert!(receipt.contains("recall handle leaf-9"), "{receipt}");
        assert!(receipt.contains("1 tool output(s)"), "{receipt}");
        assert_eq!(
            pinned_lines(&manager),
            vec!["Decision: ship behind the flag".to_owned()]
        );
        // The evicted tool output is gone from the model view.
        assert!(!manager
            .items()
            .iter()
            .any(|item| matches!(item, TranscriptItem::ToolOutput { .. })));
    }

    #[test]
    fn eviction_receipts_chain_across_compactions() {
        let mut manager = ContextManager::new(ContextConfig {
            compaction_strategy: CompactionStrategy::EvictWithSinks,
            ..eager_config()
        });
        manager.record_items([
            TranscriptItem::user("go"),
            TranscriptItem::assistant("Decision: one"),
            TranscriptItem::user("next"),
            TranscriptItem::assistant("ok"),
            TranscriptItem::user("more"),
            TranscriptItem::assistant("sure"),
        ]);
        let mut compactor = DeferredCompactor::default();
        let provider = TaggedInventory("unused");
        assert!(matches!(
            compactor.force(&mut manager, &CriticalContainment, &provider),
            DeferredOutcome::Installed { .. }
        ));
        let first = compaction_summary(&manager);
        manager.record_items([
            TranscriptItem::user("again"),
            TranscriptItem::assistant("fine"),
            TranscriptItem::user("and again"),
            TranscriptItem::assistant("done"),
        ]);
        assert!(matches!(
            compactor.force(&mut manager, &CriticalContainment, &provider),
            DeferredOutcome::Installed { .. }
        ));
        let second = compaction_summary(&manager);
        assert_ne!(first, second);
        assert!(
            second.contains(&first),
            "the second receipt must carry the first so recall handles chain"
        );
    }

    #[test]
    fn below_threshold_is_idle_and_thin_history_not_plannable() {
        let mut roomy = ContextManager::new(ContextConfig::default());
        roomy.record_items([TranscriptItem::user("hi"), TranscriptItem::assistant("hey")]);
        let mut compactor = DeferredCompactor::default();
        let provider = FixedSummary("summary");
        assert_eq!(
            compactor.tick(&mut roomy, &AdmitAll, &provider),
            DeferredOutcome::Idle
        );

        let mut thin = manager_with_turns(2);
        assert_eq!(
            compactor.tick(&mut thin, &AdmitAll, &provider),
            DeferredOutcome::NotPlannable
        );
    }
}
