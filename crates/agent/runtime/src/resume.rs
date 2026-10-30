//! Persisted tool-cycle checkpoints and transient resume (Task 12).
//!
//! After a provider/network failure, an agent loop must resume WITHOUT
//! replaying completed side effects. This module defines the checkpoint
//! journal — each boundary persisted separately — and the resume planner that
//! decides, per tool call, whether to reuse a completed result, re-execute a
//! safe in-flight claim, or stop for human reconciliation on an ambiguous
//! provider or destructive-tool outcome.
//!
//! Contract highlights (clean-room from HSM requirements):
//! * idempotency keys are stable per (session, turn) and are REUSED on retry;
//! * a completed tool result is never removed or re-executed;
//! * a stream EOF without a provider finish marker is incomplete, not success;
//! * after process loss, a provider start without a durable terminal result is
//!   externally ambiguous until an idempotency/retrieval-capable broker proves
//!   otherwise, so it must reconcile rather than blindly retry;
//! * every resume emits a receipt describing what was decided and why.

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Stable idempotency key for one provider request cycle.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CycleKey {
    pub session_id: String,
    pub turn: u64,
}

impl CycleKey {
    pub fn as_idempotency_key(&self) -> String {
        format!("{}:{}", self.session_id, self.turn)
    }
}

/// The only provider recovery capabilities that a broker may attest for one
/// outbound operation. Capability is stored in the private journal and must
/// come from trusted provider configuration, never a model/tool argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderRecoveryCapability {
    /// The provider cannot prove the outcome of a request after a crash.
    /// Recovery must stop for reconciliation.
    ReconcileOnly,
    /// The provider broker can submit the exact private idempotency key and
    /// retrieve or deduplicate the original operation's accepted result.
    IdempotencyAndRetrieval,
}

/// Provider-operation decision for a recovered cycle. This is deliberately
/// separate from tool-call decisions: outbound provider work is a distributed
/// side effect and cannot be inferred from local start/finish markers alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ProviderResumeDecision {
    /// No provider operation was journaled for this cycle.
    NoOperation,
    /// Reconstruct the agent loop from this encrypted accepted response.
    ReplayAcceptedResponse { operation_id: String },
    /// Ask the trusted broker to retrieve/deduplicate this exact operation.
    /// Only `IdempotencyAndRetrieval` can produce this decision.
    RetrieveOrRetry { operation_id: String },
    /// The external outcome cannot be safely inferred or recovered.
    RequiresReconciliation,
}

/// One persisted checkpoint record. Each boundary is journaled separately so
/// a crash between any two leaves an unambiguous record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CheckpointRecord {
    /// The user's turn content was persisted.
    UserTurn { key: CycleKey },
    /// The assistant requested a tool call (complete final arguments).
    AssistantToolCall {
        key: CycleKey,
        call_id: String,
        tool_name: String,
        arguments: serde_json::Value,
    },
    /// Execution of a tool call was claimed (about to run).
    ToolClaim {
        key: CycleKey,
        call_id: String,
        /// Whether the tool can mutate external state.
        destructive: bool,
    },
    /// A tool call finished; the result is durable.
    ToolResult {
        key: CycleKey,
        call_id: String,
        tool_name: String,
        status: String,
        duration_ms: u64,
        output: serde_json::Value,
    },
    /// A provider request was started for this cycle.
    ProviderRequestStart { key: CycleKey },
    /// A trusted provider broker persisted a private dispatch intent before it
    /// crossed the provider boundary. The opaque operation ID, idempotency
    /// key, and exact retry payload are encrypted; only a capability confirmed
    /// by broker configuration can ever authorize retrieval/retry after a
    /// crash. `recovery_payload` is deliberately opaque to the resume planner:
    /// a certified transport must understand it and must reuse the exact bytes
    /// when its documented recovery protocol requires re-submission.
    ProviderDispatchIntent {
        key: CycleKey,
        operation_id: String,
        provider_idempotency_key: String,
        #[serde(default)]
        recovery_payload: String,
        recovery_capability: ProviderRecoveryCapability,
    },
    /// An explicit-terminal provider response accepted by the broker. The
    /// complete response is encrypted so recovery can replay it without a
    /// second provider request.
    ProviderAcceptedResponse {
        key: CycleKey,
        operation_id: String,
        response: String,
    },
    /// One bounded private receipt for a recovered provider operation. The
    /// public projection contains only its action; session idempotency and all
    /// counts remain encrypted with the record.
    ProviderResumeReceipt {
        key: CycleKey,
        receipt: ResumeReceipt,
        provider_decision: ProviderResumeDecision,
    },
    /// The provider stream reported its explicit finish marker.
    ProviderFinish { key: CycleKey },
}

impl CheckpointRecord {
    pub fn key(&self) -> &CycleKey {
        match self {
            Self::UserTurn { key }
            | Self::AssistantToolCall { key, .. }
            | Self::ToolClaim { key, .. }
            | Self::ToolResult { key, .. }
            | Self::ProviderRequestStart { key }
            | Self::ProviderDispatchIntent { key, .. }
            | Self::ProviderAcceptedResponse { key, .. }
            | Self::ProviderResumeReceipt { key, .. }
            | Self::ProviderFinish { key } => key,
        }
    }
}

/// Per-tool-call resume decision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum CallDecision {
    /// A durable result exists: return it verbatim; never re-execute.
    ReuseCompletedResult { call_id: String },
    /// Claimed but unfinished, tool is non-destructive: safe to re-execute
    /// under the same idempotency key.
    ReExecuteSafe { call_id: String },
    /// Claimed but unfinished AND destructive: ambiguous — a human or a
    /// reconciliation job must decide. Resume must not proceed past this.
    RequiresReconciliation { call_id: String },
    /// Requested by the assistant but never claimed: execute normally.
    ExecuteFresh { call_id: String },
}

/// Whole-cycle resume plan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResumePlan {
    pub key: CycleKey,
    pub idempotency_key: String,
    pub calls: Vec<CallDecision>,
    /// True only when a provider broker has proven that this exact request can
    /// be retried. A raw provider-start marker alone never establishes that
    /// proof: the process could die after remote completion but before it
    /// persisted the response.
    pub retry_provider_request: bool,
    /// A durable provider start without a finish is an ambiguous external
    /// outcome. Do not issue another request unless a provider broker can
    /// retrieve/deduplicate the original request under the same key.
    pub provider_reconciliation_required: bool,
    /// Exact provider-operation handling for a recovered cycle.
    pub provider_decision: ProviderResumeDecision,
    /// True when any call requires reconciliation; execution must pause.
    pub blocked_on_reconciliation: bool,
}

/// Receipt emitted for every resume, describing the decisions taken.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeReceipt {
    pub schema: String,
    pub idempotency_key: String,
    pub reused_results: usize,
    pub reexecuted_safe: usize,
    pub fresh_executions: usize,
    pub reconciliations_required: usize,
    pub provider_request_retried: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ResumeError {
    /// Records from a different cycle were mixed into the journal slice.
    MixedCycleKeys,
    /// A result exists for a call that was never requested — journal corrupt.
    ResultWithoutRequest { call_id: String },
    /// An accepted provider response did not match a trusted private dispatch
    /// intent, so it cannot be replayed.
    ProviderResponseWithoutIntent { operation_id: String },
    /// A provider intent is malformed and cannot be sent to a broker.
    InvalidProviderOperation { reason: String },
}

fn valid_provider_operation_id(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

fn valid_provider_idempotency_key(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 256
        && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn valid_provider_recovery_payload(value: &str) -> bool {
    !value.is_empty() && value.len() <= 512_000
}

/// Compute the resume plan for one cycle from its journal, in append order.
pub fn plan_resume(
    key: &CycleKey,
    journal: &[CheckpointRecord],
) -> Result<ResumePlan, ResumeError> {
    if journal.iter().any(|r| r.key() != key) {
        return Err(ResumeError::MixedCycleKeys);
    }

    let requested: Vec<&str> = journal
        .iter()
        .filter_map(|r| match r {
            CheckpointRecord::AssistantToolCall { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect();
    let claimed: Vec<(&str, bool)> = journal
        .iter()
        .filter_map(|r| match r {
            CheckpointRecord::ToolClaim {
                call_id,
                destructive,
                ..
            } => Some((call_id.as_str(), *destructive)),
            _ => None,
        })
        .collect();
    let completed: Vec<&str> = journal
        .iter()
        .filter_map(|r| match r {
            CheckpointRecord::ToolResult { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect();

    for call_id in &completed {
        if !requested.contains(call_id) {
            return Err(ResumeError::ResultWithoutRequest {
                call_id: call_id.to_string(),
            });
        }
    }

    let mut calls = Vec::new();
    let mut blocked = false;
    for call_id in &requested {
        let decision = if completed.contains(call_id) {
            CallDecision::ReuseCompletedResult {
                call_id: call_id.to_string(),
            }
        } else if let Some((_, destructive)) = claimed.iter().find(|(id, _)| id == call_id) {
            if *destructive {
                blocked = true;
                CallDecision::RequiresReconciliation {
                    call_id: call_id.to_string(),
                }
            } else {
                CallDecision::ReExecuteSafe {
                    call_id: call_id.to_string(),
                }
            }
        } else {
            CallDecision::ExecuteFresh {
                call_id: call_id.to_string(),
            }
        };
        calls.push(decision);
    }

    let provider_intents = journal
        .iter()
        .filter_map(|record| match record {
            CheckpointRecord::ProviderDispatchIntent {
                operation_id,
                provider_idempotency_key,
                recovery_payload,
                recovery_capability,
                ..
            } => Some((
                operation_id.as_str(),
                provider_idempotency_key.as_str(),
                recovery_payload.as_str(),
                *recovery_capability,
            )),
            _ => None,
        })
        .collect::<Vec<_>>();
    for (operation_id, idempotency_key, recovery_payload, _) in &provider_intents {
        if !valid_provider_operation_id(operation_id)
            || !valid_provider_idempotency_key(idempotency_key)
            || (!recovery_payload.is_empty() && !valid_provider_recovery_payload(recovery_payload))
        {
            return Err(ResumeError::InvalidProviderOperation {
                reason:
                    "provider dispatch intent has an invalid opaque operation, idempotency key, or recovery payload"
                        .to_string(),
            });
        }
    }
    let provider_responses = journal
        .iter()
        .filter_map(|record| match record {
            CheckpointRecord::ProviderAcceptedResponse {
                operation_id,
                response,
                ..
            } => Some((operation_id.as_str(), response.as_str())),
            _ => None,
        })
        .collect::<Vec<_>>();
    for (operation_id, response) in &provider_responses {
        if !valid_provider_operation_id(operation_id)
            || response.is_empty()
            || response.len() > 512_000
        {
            return Err(ResumeError::InvalidProviderOperation {
                reason: "provider accepted response has invalid operation identity or size"
                    .to_string(),
            });
        }
        if !provider_intents
            .iter()
            .any(|(intent_id, _, _, _)| intent_id == operation_id)
        {
            return Err(ResumeError::ProviderResponseWithoutIntent {
                operation_id: operation_id.to_string(),
            });
        }
    }
    let legacy_started = journal
        .iter()
        .any(|r| matches!(r, CheckpointRecord::ProviderRequestStart { .. }));
    let legacy_finished = journal
        .iter()
        .any(|r| matches!(r, CheckpointRecord::ProviderFinish { .. }));
    let provider_decision =
        if let Some((operation_id, _, recovery_payload, capability)) = provider_intents.last() {
            if provider_responses
                .iter()
                .any(|(response_id, _)| response_id == operation_id)
            {
                ProviderResumeDecision::ReplayAcceptedResponse {
                    operation_id: (*operation_id).to_string(),
                }
            } else if *capability == ProviderRecoveryCapability::IdempotencyAndRetrieval
                && valid_provider_recovery_payload(recovery_payload)
            {
                ProviderResumeDecision::RetrieveOrRetry {
                    operation_id: (*operation_id).to_string(),
                }
            } else {
                ProviderResumeDecision::RequiresReconciliation
            }
        } else if legacy_started || legacy_finished {
            // Legacy start/finish rows never carried an accepted encrypted response
            // nor a broker capability. A process may have died at any boundary.
            ProviderResumeDecision::RequiresReconciliation
        } else {
            ProviderResumeDecision::NoOperation
        };
    let provider_reconciliation_required = matches!(
        provider_decision,
        ProviderResumeDecision::RequiresReconciliation
    );
    let retry_provider_request = matches!(
        provider_decision,
        ProviderResumeDecision::RetrieveOrRetry { .. }
    );

    Ok(ResumePlan {
        key: key.clone(),
        idempotency_key: key.as_idempotency_key(),
        calls,
        retry_provider_request,
        provider_reconciliation_required,
        provider_decision,
        blocked_on_reconciliation: blocked || provider_reconciliation_required,
    })
}

/// Build the receipt for an executed resume plan.
pub fn resume_receipt(plan: &ResumePlan) -> ResumeReceipt {
    let count = |f: fn(&CallDecision) -> bool| plan.calls.iter().filter(|c| f(c)).count();
    ResumeReceipt {
        schema: "company_os.tool_cycle_resume_receipt.v1".to_string(),
        idempotency_key: plan.idempotency_key.clone(),
        reused_results: count(|c| matches!(c, CallDecision::ReuseCompletedResult { .. })),
        reexecuted_safe: count(|c| matches!(c, CallDecision::ReExecuteSafe { .. })),
        fresh_executions: count(|c| matches!(c, CallDecision::ExecuteFresh { .. })),
        reconciliations_required: count(|c| {
            matches!(c, CallDecision::RequiresReconciliation { .. })
        }) + usize::from(plan.provider_reconciliation_required),
        provider_request_retried: plan.retry_provider_request,
    }
}

pub const SESSION_CHECKPOINT_SCHEMA: &str = "hsm.agent.session_checkpoint.v1";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ArtifactLocator {
    pub id: String,
    pub digest: String,
    pub locator: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceFingerprint {
    pub git_head: String,
    pub dirty_paths: Vec<String>,
    pub worktree_id: String,
    pub digest: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PrincipalScope {
    pub company_id: String,
    pub principal: String,
    pub capabilities: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CompactionCheckpoint {
    pub generation: u64,
    pub source_item_count: usize,
    pub retained_item_count: usize,
    pub dropped_digest: String,
    pub recall_artifacts: Vec<ArtifactLocator>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum EffectState {
    Requested,
    Claimed { destructive: bool },
    Completed { result_id: String },
    RequiresReconciliation { reason: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EffectCheckpoint {
    pub call_id: String,
    pub tool_name: String,
    pub arguments_digest: String,
    pub state: EffectState,
}

impl EffectCheckpoint {
    #[must_use]
    pub fn completed(
        call_id: impl Into<String>,
        tool_name: impl Into<String>,
        arguments_digest: impl Into<String>,
        result_id: impl Into<String>,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            tool_name: tool_name.into(),
            arguments_digest: arguments_digest.into(),
            state: EffectState::Completed {
                result_id: result_id.into(),
            },
        }
    }

    #[must_use]
    pub fn claimed(
        call_id: impl Into<String>,
        tool_name: impl Into<String>,
        arguments_digest: impl Into<String>,
        destructive: bool,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            tool_name: tool_name.into(),
            arguments_digest: arguments_digest.into(),
            state: EffectState::Claimed { destructive },
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CheckpointParent {
    pub session_id: String,
    pub generation: u64,
    pub checkpoint_digest: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionCheckpoint {
    pub schema: String,
    pub session_id: String,
    pub generation: u64,
    pub parent: Option<CheckpointParent>,
    pub transcript: Vec<serde_json::Value>,
    pub provider_turn_cursor: u64,
    pub workspace: WorkspaceFingerprint,
    pub principal_scope: PrincipalScope,
    pub policy_digest: String,
    pub compaction: CompactionCheckpoint,
    pub effects: Vec<EffectCheckpoint>,
    pub checkpoint_digest: String,
}

#[derive(Debug, thiserror::Error, Eq, PartialEq)]
pub enum CheckpointError {
    #[error("checkpoint {field} is missing or invalid")]
    InvalidField { field: &'static str },
    #[error("checkpoint contains duplicate {kind} identity `{id}`")]
    DuplicateIdentity { kind: &'static str, id: String },
    #[error("checkpoint digest does not match its canonical content")]
    DigestMismatch,
    #[error("checkpoint continuation does not advance the provider turn cursor")]
    ProviderCursorRegression,
}

fn is_digest(value: &str) -> bool {
    value
        .strip_prefix("sha256:")
        .is_some_and(|hex| hex.len() == 64 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn nonempty_bounded(value: &str, maximum: usize) -> bool {
    !value.trim().is_empty() && value.len() <= maximum
}

impl SessionCheckpoint {
    #[allow(
        clippy::too_many_arguments,
        reason = "lifted API; newer clippy than Company OS used"
    )]
    pub fn new(
        session_id: impl Into<String>,
        transcript: Vec<serde_json::Value>,
        provider_turn_cursor: u64,
        mut workspace: WorkspaceFingerprint,
        mut principal_scope: PrincipalScope,
        policy_digest: impl Into<String>,
        mut compaction: CompactionCheckpoint,
        effects: Vec<EffectCheckpoint>,
    ) -> Result<Self, CheckpointError> {
        workspace.dirty_paths.sort();
        workspace.dirty_paths.dedup();
        principal_scope.capabilities.sort();
        principal_scope.capabilities.dedup();
        compaction
            .recall_artifacts
            .sort_by(|left, right| left.id.cmp(&right.id));
        let mut checkpoint = Self {
            schema: SESSION_CHECKPOINT_SCHEMA.to_owned(),
            session_id: session_id.into(),
            generation: 1,
            parent: None,
            transcript,
            provider_turn_cursor,
            workspace,
            principal_scope,
            policy_digest: policy_digest.into(),
            compaction,
            effects,
            checkpoint_digest: String::new(),
        };
        checkpoint.reseal()?;
        Ok(checkpoint)
    }

    pub fn validate(&self) -> Result<(), CheckpointError> {
        if self.schema != SESSION_CHECKPOINT_SCHEMA {
            return Err(CheckpointError::InvalidField { field: "schema" });
        }
        if !nonempty_bounded(&self.session_id, 256) || self.generation == 0 {
            return Err(CheckpointError::InvalidField {
                field: "session_identity",
            });
        }
        if self.transcript.len() > 1_000_000 {
            return Err(CheckpointError::InvalidField {
                field: "transcript",
            });
        }
        if !nonempty_bounded(&self.workspace.git_head, 256)
            || !nonempty_bounded(&self.workspace.worktree_id, 512)
            || !is_digest(&self.workspace.digest)
            || self.workspace.dirty_paths.iter().any(|path| {
                !nonempty_bounded(path, 4096) || path.starts_with('/') || path.contains("..")
            })
        {
            return Err(CheckpointError::InvalidField { field: "workspace" });
        }
        if !nonempty_bounded(&self.principal_scope.company_id, 256)
            || !nonempty_bounded(&self.principal_scope.principal, 256)
            || self.principal_scope.capabilities.is_empty()
            || self
                .principal_scope
                .capabilities
                .iter()
                .any(|capability| !nonempty_bounded(capability, 256))
            || !is_digest(&self.policy_digest)
        {
            return Err(CheckpointError::InvalidField {
                field: "principal_or_policy",
            });
        }
        if self.compaction.retained_item_count > self.compaction.source_item_count
            || !is_digest(&self.compaction.dropped_digest)
        {
            return Err(CheckpointError::InvalidField {
                field: "compaction",
            });
        }
        if let Some(parent) = &self.parent {
            if !nonempty_bounded(&parent.session_id, 256)
                || parent.generation == 0
                || !is_digest(&parent.checkpoint_digest)
            {
                return Err(CheckpointError::InvalidField { field: "parent" });
            }
        }
        let mut artifacts = HashSet::new();
        for artifact in &self.compaction.recall_artifacts {
            if !nonempty_bounded(&artifact.id, 256)
                || !is_digest(&artifact.digest)
                || !nonempty_bounded(&artifact.locator, 4096)
            {
                return Err(CheckpointError::InvalidField {
                    field: "recall_artifact",
                });
            }
            if !artifacts.insert(artifact.id.clone()) {
                return Err(CheckpointError::DuplicateIdentity {
                    kind: "artifact",
                    id: artifact.id.clone(),
                });
            }
        }
        let mut calls = HashSet::new();
        for effect in &self.effects {
            if !nonempty_bounded(&effect.call_id, 256)
                || !nonempty_bounded(&effect.tool_name, 256)
                || !is_digest(&effect.arguments_digest)
            {
                return Err(CheckpointError::InvalidField { field: "effect" });
            }
            validate_effect_state(&effect.state)?;
            if !calls.insert(effect.call_id.clone()) {
                return Err(CheckpointError::DuplicateIdentity {
                    kind: "effect",
                    id: effect.call_id.clone(),
                });
            }
        }
        if self.canonical_digest() != self.checkpoint_digest {
            return Err(CheckpointError::DigestMismatch);
        }
        Ok(())
    }

    fn canonical_digest(&self) -> String {
        let mut unsigned = self.clone();
        unsigned.checkpoint_digest.clear();
        let bytes = serde_json::to_vec(&unsigned).expect("session checkpoint serializes");
        format!("sha256:{:x}", Sha256::digest(bytes))
    }

    pub fn reseal(&mut self) -> Result<(), CheckpointError> {
        self.checkpoint_digest.clear();
        self.checkpoint_digest = self.canonical_digest();
        self.validate()
    }

    pub fn continue_with(
        &self,
        transcript_tail: Vec<serde_json::Value>,
        provider_turn_cursor: u64,
        new_effects: Vec<EffectCheckpoint>,
    ) -> Result<Self, CheckpointError> {
        self.validate()?;
        if provider_turn_cursor < self.provider_turn_cursor {
            return Err(CheckpointError::ProviderCursorRegression);
        }
        let mut next = self.clone();
        next.parent = Some(CheckpointParent {
            session_id: self.session_id.clone(),
            generation: self.generation,
            checkpoint_digest: self.checkpoint_digest.clone(),
        });
        next.generation = self.generation.saturating_add(1);
        next.transcript.extend(transcript_tail);
        next.provider_turn_cursor = provider_turn_cursor;
        next.effects.extend(new_effects);
        next.reseal()?;
        Ok(next)
    }

    pub fn fork(&self, session_id: impl Into<String>) -> Result<Self, CheckpointError> {
        self.validate()?;
        let mut fork = self.clone();
        fork.session_id = session_id.into();
        fork.generation = 1;
        fork.parent = Some(CheckpointParent {
            session_id: self.session_id.clone(),
            generation: self.generation,
            checkpoint_digest: self.checkpoint_digest.clone(),
        });
        fork.reseal()?;
        Ok(fork)
    }

    pub fn recovery_plan(&self) -> Result<SessionRecoveryPlan, CheckpointError> {
        self.validate()?;
        let effects = self
            .effects
            .iter()
            .map(|effect| EffectRecovery {
                call_id: effect.call_id.clone(),
                result_id: match &effect.state {
                    EffectState::Completed { result_id } => Some(result_id.clone()),
                    _ => None,
                },
                disposition: match effect.state {
                    EffectState::Requested => EffectDisposition::ExecuteFresh,
                    EffectState::Claimed { destructive: false } => EffectDisposition::ReExecuteSafe,
                    EffectState::Claimed { destructive: true }
                    | EffectState::RequiresReconciliation { .. } => {
                        EffectDisposition::RequiresReconciliation
                    }
                    EffectState::Completed { .. } => EffectDisposition::ReplayCompleted,
                },
            })
            .collect::<Vec<_>>();
        Ok(SessionRecoveryPlan {
            session_id: self.session_id.clone(),
            generation: self.generation,
            checkpoint_digest: self.checkpoint_digest.clone(),
            blocked_on_reconciliation: effects
                .iter()
                .any(|effect| effect.disposition == EffectDisposition::RequiresReconciliation),
            effects,
        })
    }
}

fn validate_effect_state(state: &EffectState) -> Result<(), CheckpointError> {
    match state {
        EffectState::Completed { result_id } if !nonempty_bounded(result_id, 512) => {
            Err(CheckpointError::InvalidField {
                field: "effect_result",
            })
        }
        EffectState::RequiresReconciliation { reason } if !nonempty_bounded(reason, 1024) => {
            Err(CheckpointError::InvalidField {
                field: "effect_reconciliation",
            })
        }
        _ => Ok(()),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectDisposition {
    ExecuteFresh,
    ReExecuteSafe,
    ReplayCompleted,
    RequiresReconciliation,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EffectRecovery {
    pub call_id: String,
    pub result_id: Option<String>,
    pub disposition: EffectDisposition,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SessionRecoveryPlan {
    pub session_id: String,
    pub generation: u64,
    pub checkpoint_digest: String,
    pub effects: Vec<EffectRecovery>,
    pub blocked_on_reconciliation: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ResumeClaim {
    pub session_id: String,
    pub generation: u64,
    pub checkpoint_digest: String,
    pub consumer_id: String,
    pub lease_generation: u64,
    pub lease_expires_at_ms: u64,
    pub consume_once_token: String,
}

pub const DEFAULT_RESUME_LEASE_DURATION: Duration = Duration::from_secs(60);
const MAX_RESUME_LEASE_DURATION: Duration = Duration::from_secs(24 * 60 * 60);

/// Store-owned time source for durable resume leases.
///
/// Production stores use [`SystemResumeClock`]. Tests may inject a controlled
/// clock at this system boundary so expiry and takeover do not depend on sleeps.
pub trait ResumeClock: Send + Sync + std::fmt::Debug {
    fn now_ms(&self) -> u64;
}

#[derive(Debug)]
pub struct SystemResumeClock;

impl ResumeClock for SystemResumeClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX)
    }
}

#[derive(Clone, Debug)]
pub struct ResumeLeasePolicy {
    duration: Duration,
    clock: Arc<dyn ResumeClock>,
}

impl ResumeLeasePolicy {
    pub fn new(duration: Duration) -> Result<Self, ResumeStoreError> {
        Self::with_clock(duration, Arc::new(SystemResumeClock))
    }

    pub fn with_clock(
        duration: Duration,
        clock: Arc<dyn ResumeClock>,
    ) -> Result<Self, ResumeStoreError> {
        if duration.as_millis() == 0 || duration > MAX_RESUME_LEASE_DURATION {
            return Err(ResumeStoreError::InvalidLeasePolicy);
        }
        Ok(Self { duration, clock })
    }

    #[must_use]
    pub fn duration(&self) -> Duration {
        self.duration
    }

    fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    fn expires_at_ms(&self, now_ms: u64) -> Option<u64> {
        let duration_ms: u64 = self.duration.as_millis().try_into().ok()?;
        now_ms.checked_add(duration_ms)
    }
}

impl Default for ResumeLeasePolicy {
    fn default() -> Self {
        Self::new(DEFAULT_RESUME_LEASE_DURATION).expect("default resume lease policy is valid")
    }
}

#[derive(Debug, thiserror::Error, Eq, PartialEq)]
pub enum ResumeClaimError {
    #[error("resume session `{session_id}` does not exist")]
    NotFound { session_id: String },
    #[error(
        "resume session `{session_id}` generation mismatch: expected {expected}, got {actual}"
    )]
    GenerationMismatch {
        session_id: String,
        expected: u64,
        actual: u64,
    },
    #[error("resume generation is already claimed by `{consumer_id}`")]
    AlreadyClaimed { consumer_id: String },
    #[error("resume claim is stale or does not match the current lease")]
    InvalidClaim,
    #[error("resume claim lease has expired")]
    LeaseExpired,
    #[error("resume consumer identity is invalid")]
    InvalidConsumer,
    #[error("resume store lock is poisoned")]
    StoreUnavailable,
}

#[derive(Debug, thiserror::Error)]
pub enum ResumeStoreError {
    #[error(transparent)]
    InvalidCheckpoint(#[from] CheckpointError),
    #[error("checkpoint compare-and-swap failed: expected {expected:?}, actual {actual:?}")]
    StaleGeneration {
        expected: Option<u64>,
        actual: Option<u64>,
    },
    #[error("resume claim is stale or does not match the current checkpoint")]
    InvalidClaim,
    #[error("resume claim lease has expired")]
    LeaseExpired,
    #[error("resume checkpoint has an active claim")]
    ClaimActive,
    #[error("resume lease policy must be between 1 millisecond and 24 hours")]
    InvalidLeasePolicy,
    #[error("resume continuation is not the direct child of the claimed checkpoint")]
    InvalidContinuation,
    #[error("resume store lock is poisoned")]
    StoreUnavailable,
}

#[async_trait]
pub trait ResumeStore: Send + Sync {
    async fn save(
        &self,
        checkpoint: SessionCheckpoint,
        expected_generation: Option<u64>,
    ) -> Result<(), ResumeStoreError>;
    async fn load(&self, session_id: &str) -> Result<Option<SessionCheckpoint>, ResumeStoreError>;
    async fn claim(
        &self,
        session_id: &str,
        generation: u64,
        consumer_id: &str,
    ) -> Result<ResumeClaim, ResumeClaimError>;
    async fn renew(&self, claim: &ResumeClaim) -> Result<ResumeClaim, ResumeClaimError>;
    async fn release(&self, claim: &ResumeClaim) -> Result<(), ResumeStoreError>;
    async fn complete(
        &self,
        claim: &ResumeClaim,
        checkpoint: SessionCheckpoint,
    ) -> Result<(), ResumeStoreError>;
    fn lease_duration(&self) -> Duration;
}

#[derive(Default)]
struct InMemoryResumeState {
    checkpoints: HashMap<String, SessionCheckpoint>,
    claims: HashMap<(String, u64), ResumeClaim>,
}

/// Cross-process file-backed resume store for headless/ACP hosts.
///
/// A separate advisory lock serializes load/claim/complete across processes.
/// State is written to a same-directory temporary file, fsynced, and atomically
/// renamed, so process loss cannot expose a partially truncated checkpoint.
#[derive(Clone, Debug)]
pub struct FileResumeStore {
    path: PathBuf,
    lock_path: PathBuf,
    lease_policy: ResumeLeasePolicy,
}

#[derive(Default, Serialize, Deserialize)]
struct FileResumeState {
    checkpoints: Vec<SessionCheckpoint>,
    claims: Vec<ResumeClaim>,
}

impl FileResumeStore {
    pub fn new(path: impl Into<PathBuf>) -> Result<Self, ResumeStoreError> {
        Self::with_lease_policy(path, ResumeLeasePolicy::default())
    }

    pub fn with_lease_policy(
        path: impl Into<PathBuf>,
        lease_policy: ResumeLeasePolicy,
    ) -> Result<Self, ResumeStoreError> {
        let path = path.into();
        if path.as_os_str().is_empty() || path.file_name().is_none() {
            return Err(ResumeStoreError::StoreUnavailable);
        }
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent).map_err(|_| ResumeStoreError::StoreUnavailable)?;
        }
        let lock_path = path.with_extension(format!(
            "{}lock",
            path.extension()
                .and_then(|value| value.to_str())
                .map_or(String::new(), |value| format!("{value}."))
        ));
        Ok(Self {
            path,
            lock_path,
            lease_policy,
        })
    }

    fn open_locked(&self) -> std::io::Result<(File, InMemoryResumeState)> {
        let lock = secure_open(&self.lock_path)?;
        lock.lock_exclusive()?;
        let disk = if self.path.exists() {
            let mut file = File::open(&self.path)?;
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            if bytes.is_empty() {
                return Err(std::io::Error::other("empty resume state"));
            }
            serde_json::from_slice(&bytes).map_err(std::io::Error::other)?
        } else {
            FileResumeState::default()
        };
        let mut checkpoints = HashMap::new();
        for checkpoint in disk.checkpoints {
            checkpoint.validate().map_err(std::io::Error::other)?;
            if checkpoints
                .insert(checkpoint.session_id.clone(), checkpoint)
                .is_some()
            {
                return Err(std::io::Error::other("duplicate checkpoint session"));
            }
        }
        let mut claims = HashMap::new();
        for claim in disk.claims {
            let key = (claim.session_id.clone(), claim.generation);
            if claims.insert(key, claim).is_some() {
                return Err(std::io::Error::other("duplicate resume claim"));
            }
        }
        for ((session_id, generation), claim) in &claims {
            let checkpoint = checkpoints
                .get(session_id)
                .ok_or_else(|| std::io::Error::other("resume claim has no checkpoint"))?;
            if *generation != checkpoint.generation
                || claim.checkpoint_digest != checkpoint.checkpoint_digest
                || !nonempty_bounded(&claim.consumer_id, 256)
                || claim.lease_generation == 0
                || claim.lease_expires_at_ms == 0
                || claim.consume_once_token
                    != claim_token(
                        checkpoint,
                        &claim.consumer_id,
                        claim.lease_generation,
                        claim.lease_expires_at_ms,
                    )
            {
                return Err(std::io::Error::other(
                    "resume claim does not match its checkpoint",
                ));
            }
        }
        Ok((
            lock,
            InMemoryResumeState {
                checkpoints,
                claims,
            },
        ))
    }

    fn persist(&self, state: &InMemoryResumeState) -> std::io::Result<()> {
        let mut checkpoints = state.checkpoints.values().cloned().collect::<Vec<_>>();
        checkpoints.sort_by(|left, right| left.session_id.cmp(&right.session_id));
        let mut claims = state.claims.values().cloned().collect::<Vec<_>>();
        claims.sort_by(|left, right| {
            (&left.session_id, left.generation).cmp(&(&right.session_id, right.generation))
        });
        let bytes = serde_json::to_vec(&FileResumeState {
            checkpoints,
            claims,
        })?;
        let temporary = self.path.with_extension(format!(
            "tmp-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let result = (|| {
            let mut file = secure_create_new(&temporary)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            std::fs::rename(&temporary, &self.path)?;
            if let Some(parent) = self
                .path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
            {
                File::open(parent)?.sync_all()?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result
    }

    fn save_sync(
        &self,
        checkpoint: SessionCheckpoint,
        expected_generation: Option<u64>,
    ) -> Result<(), ResumeStoreError> {
        let (_lock, mut state) = self
            .open_locked()
            .map_err(|_| ResumeStoreError::StoreUnavailable)?;
        save_transition(
            &mut state,
            checkpoint,
            expected_generation,
            self.lease_policy.now_ms(),
        )?;
        self.persist(&state)
            .map_err(|_| ResumeStoreError::StoreUnavailable)
    }

    fn load_sync(&self, session_id: &str) -> Result<Option<SessionCheckpoint>, ResumeStoreError> {
        let (_lock, state) = self
            .open_locked()
            .map_err(|_| ResumeStoreError::StoreUnavailable)?;
        Ok(state.checkpoints.get(session_id).cloned())
    }

    fn claim_sync(
        &self,
        session_id: &str,
        generation: u64,
        consumer_id: &str,
    ) -> Result<ResumeClaim, ResumeClaimError> {
        let (_lock, mut state) = self
            .open_locked()
            .map_err(|_| ResumeClaimError::StoreUnavailable)?;
        let claim = claim_transition(
            &mut state,
            &self.lease_policy,
            session_id,
            generation,
            consumer_id,
        )?;
        self.persist(&state)
            .map_err(|_| ResumeClaimError::StoreUnavailable)?;
        Ok(claim)
    }

    fn renew_sync(&self, claim: &ResumeClaim) -> Result<ResumeClaim, ResumeClaimError> {
        let (_lock, mut state) = self
            .open_locked()
            .map_err(|_| ResumeClaimError::StoreUnavailable)?;
        let renewed = renew_transition(&mut state, &self.lease_policy, claim)?;
        self.persist(&state)
            .map_err(|_| ResumeClaimError::StoreUnavailable)?;
        Ok(renewed)
    }

    fn release_sync(&self, claim: &ResumeClaim) -> Result<(), ResumeStoreError> {
        let (_lock, mut state) = self
            .open_locked()
            .map_err(|_| ResumeStoreError::StoreUnavailable)?;
        release_transition(&mut state, claim)?;
        self.persist(&state)
            .map_err(|_| ResumeStoreError::StoreUnavailable)
    }

    fn complete_sync(
        &self,
        claim: &ResumeClaim,
        checkpoint: SessionCheckpoint,
    ) -> Result<(), ResumeStoreError> {
        let (_lock, mut state) = self
            .open_locked()
            .map_err(|_| ResumeStoreError::StoreUnavailable)?;
        complete_transition(&mut state, &self.lease_policy, claim, checkpoint)?;
        self.persist(&state)
            .map_err(|_| ResumeStoreError::StoreUnavailable)
    }
}

fn secure_open(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn secure_create_new(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

pub struct InMemoryResumeStore {
    state: Mutex<InMemoryResumeState>,
    lease_policy: ResumeLeasePolicy,
}

impl InMemoryResumeStore {
    #[must_use]
    pub fn with_lease_policy(lease_policy: ResumeLeasePolicy) -> Self {
        Self {
            state: Mutex::new(InMemoryResumeState::default()),
            lease_policy,
        }
    }
}

impl Default for InMemoryResumeStore {
    fn default() -> Self {
        Self::with_lease_policy(ResumeLeasePolicy::default())
    }
}

fn claim_token(
    checkpoint: &SessionCheckpoint,
    consumer_id: &str,
    lease_generation: u64,
    lease_expires_at_ms: u64,
) -> String {
    let input = format!(
        "{}:{}:{}:{}:{}:{}",
        checkpoint.session_id,
        checkpoint.generation,
        checkpoint.checkpoint_digest,
        consumer_id,
        lease_generation,
        lease_expires_at_ms,
    );
    format!("sha256:{:x}", Sha256::digest(input.as_bytes()))
}

fn new_resume_claim(
    checkpoint: &SessionCheckpoint,
    consumer_id: &str,
    lease_generation: u64,
    lease_expires_at_ms: u64,
) -> ResumeClaim {
    ResumeClaim {
        session_id: checkpoint.session_id.clone(),
        generation: checkpoint.generation,
        checkpoint_digest: checkpoint.checkpoint_digest.clone(),
        consumer_id: consumer_id.to_owned(),
        lease_generation,
        lease_expires_at_ms,
        consume_once_token: claim_token(
            checkpoint,
            consumer_id,
            lease_generation,
            lease_expires_at_ms,
        ),
    }
}

fn save_transition(
    state: &mut InMemoryResumeState,
    checkpoint: SessionCheckpoint,
    expected_generation: Option<u64>,
    now_ms: u64,
) -> Result<(), ResumeStoreError> {
    checkpoint.validate()?;
    let current = state.checkpoints.get(&checkpoint.session_id).cloned();
    let actual = current.as_ref().map(|value| value.generation);
    if current
        .as_ref()
        .is_some_and(|value| value.checkpoint_digest == checkpoint.checkpoint_digest)
    {
        return Ok(());
    }
    if actual != expected_generation {
        return Err(ResumeStoreError::StaleGeneration {
            expected: expected_generation,
            actual,
        });
    }
    if let Some(current) = current {
        let parent_matches = checkpoint.parent.as_ref().is_some_and(|parent| {
            parent.session_id == current.session_id
                && parent.generation == current.generation
                && parent.checkpoint_digest == current.checkpoint_digest
        });
        if checkpoint.generation != current.generation.saturating_add(1) || !parent_matches {
            return Err(ResumeStoreError::InvalidContinuation);
        }
        let claim_key = (current.session_id.clone(), current.generation);
        if let Some(claim) = state.claims.get(&claim_key) {
            if claim.lease_expires_at_ms > now_ms {
                return Err(ResumeStoreError::ClaimActive);
            }
            state.claims.remove(&claim_key);
        }
    } else if checkpoint.generation != 1 {
        return Err(ResumeStoreError::InvalidContinuation);
    }
    state
        .checkpoints
        .insert(checkpoint.session_id.clone(), checkpoint);
    Ok(())
}

fn claim_transition(
    state: &mut InMemoryResumeState,
    lease_policy: &ResumeLeasePolicy,
    session_id: &str,
    generation: u64,
    consumer_id: &str,
) -> Result<ResumeClaim, ResumeClaimError> {
    if !nonempty_bounded(consumer_id, 256) {
        return Err(ResumeClaimError::InvalidConsumer);
    }
    let checkpoint =
        state
            .checkpoints
            .get(session_id)
            .cloned()
            .ok_or_else(|| ResumeClaimError::NotFound {
                session_id: session_id.to_owned(),
            })?;
    if checkpoint.generation != generation {
        return Err(ResumeClaimError::GenerationMismatch {
            session_id: session_id.to_owned(),
            expected: checkpoint.generation,
            actual: generation,
        });
    }
    let now_ms = lease_policy.now_ms();
    let lease_expires_at_ms = lease_policy
        .expires_at_ms(now_ms)
        .ok_or(ResumeClaimError::StoreUnavailable)?;
    let key = (session_id.to_owned(), generation);
    let lease_generation = if let Some(existing) = state.claims.get(&key) {
        if existing.lease_expires_at_ms > now_ms {
            if existing.consumer_id == consumer_id {
                return Ok(existing.clone());
            }
            return Err(ResumeClaimError::AlreadyClaimed {
                consumer_id: existing.consumer_id.clone(),
            });
        }
        existing
            .lease_generation
            .checked_add(1)
            .ok_or(ResumeClaimError::StoreUnavailable)?
    } else {
        1
    };
    let claim = new_resume_claim(
        &checkpoint,
        consumer_id,
        lease_generation,
        lease_expires_at_ms,
    );
    state.claims.insert(key, claim.clone());
    Ok(claim)
}

fn renew_transition(
    state: &mut InMemoryResumeState,
    lease_policy: &ResumeLeasePolicy,
    claim: &ResumeClaim,
) -> Result<ResumeClaim, ResumeClaimError> {
    let key = (claim.session_id.clone(), claim.generation);
    if state.claims.get(&key) != Some(claim) {
        return Err(ResumeClaimError::InvalidClaim);
    }
    let checkpoint = state
        .checkpoints
        .get(&claim.session_id)
        .ok_or(ResumeClaimError::InvalidClaim)?;
    if checkpoint.generation != claim.generation
        || checkpoint.checkpoint_digest != claim.checkpoint_digest
    {
        return Err(ResumeClaimError::InvalidClaim);
    }
    let now_ms = lease_policy.now_ms();
    if claim.lease_expires_at_ms <= now_ms {
        return Err(ResumeClaimError::LeaseExpired);
    }
    let lease_generation = claim
        .lease_generation
        .checked_add(1)
        .ok_or(ResumeClaimError::StoreUnavailable)?;
    let lease_expires_at_ms = lease_policy
        .expires_at_ms(now_ms)
        .ok_or(ResumeClaimError::StoreUnavailable)?;
    let renewed = new_resume_claim(
        checkpoint,
        &claim.consumer_id,
        lease_generation,
        lease_expires_at_ms,
    );
    state.claims.insert(key, renewed.clone());
    Ok(renewed)
}

fn release_transition(
    state: &mut InMemoryResumeState,
    claim: &ResumeClaim,
) -> Result<(), ResumeStoreError> {
    let key = (claim.session_id.clone(), claim.generation);
    if state.claims.get(&key) != Some(claim) {
        return Err(ResumeStoreError::InvalidClaim);
    }
    state.claims.remove(&key);
    Ok(())
}

fn complete_transition(
    state: &mut InMemoryResumeState,
    lease_policy: &ResumeLeasePolicy,
    claim: &ResumeClaim,
    checkpoint: SessionCheckpoint,
) -> Result<(), ResumeStoreError> {
    checkpoint.validate()?;
    let key = (claim.session_id.clone(), claim.generation);
    if state.claims.get(&key) != Some(claim) {
        return Err(ResumeStoreError::InvalidClaim);
    }
    if claim.lease_expires_at_ms <= lease_policy.now_ms() {
        return Err(ResumeStoreError::LeaseExpired);
    }
    let current = state
        .checkpoints
        .get(&claim.session_id)
        .ok_or(ResumeStoreError::InvalidClaim)?;
    if current.generation != claim.generation
        || current.checkpoint_digest != claim.checkpoint_digest
    {
        return Err(ResumeStoreError::InvalidClaim);
    }
    let parent_matches = checkpoint.parent.as_ref().is_some_and(|parent| {
        parent.session_id == current.session_id
            && parent.generation == current.generation
            && parent.checkpoint_digest == current.checkpoint_digest
    });
    if checkpoint.session_id != claim.session_id
        || checkpoint.generation != claim.generation.saturating_add(1)
        || !parent_matches
    {
        return Err(ResumeStoreError::InvalidContinuation);
    }
    state.claims.remove(&key);
    state
        .checkpoints
        .insert(checkpoint.session_id.clone(), checkpoint);
    Ok(())
}

#[async_trait]
impl ResumeStore for FileResumeStore {
    async fn save(
        &self,
        checkpoint: SessionCheckpoint,
        expected_generation: Option<u64>,
    ) -> Result<(), ResumeStoreError> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.save_sync(checkpoint, expected_generation))
            .await
            .map_err(|_| ResumeStoreError::StoreUnavailable)?
    }

    async fn load(&self, session_id: &str) -> Result<Option<SessionCheckpoint>, ResumeStoreError> {
        let store = self.clone();
        let session_id = session_id.to_owned();
        tokio::task::spawn_blocking(move || store.load_sync(&session_id))
            .await
            .map_err(|_| ResumeStoreError::StoreUnavailable)?
    }

    async fn claim(
        &self,
        session_id: &str,
        generation: u64,
        consumer_id: &str,
    ) -> Result<ResumeClaim, ResumeClaimError> {
        let store = self.clone();
        let session_id = session_id.to_owned();
        let consumer_id = consumer_id.to_owned();
        tokio::task::spawn_blocking(move || store.claim_sync(&session_id, generation, &consumer_id))
            .await
            .map_err(|_| ResumeClaimError::StoreUnavailable)?
    }

    async fn renew(&self, claim: &ResumeClaim) -> Result<ResumeClaim, ResumeClaimError> {
        let store = self.clone();
        let claim = claim.clone();
        tokio::task::spawn_blocking(move || store.renew_sync(&claim))
            .await
            .map_err(|_| ResumeClaimError::StoreUnavailable)?
    }

    async fn release(&self, claim: &ResumeClaim) -> Result<(), ResumeStoreError> {
        let store = self.clone();
        let claim = claim.clone();
        tokio::task::spawn_blocking(move || store.release_sync(&claim))
            .await
            .map_err(|_| ResumeStoreError::StoreUnavailable)?
    }

    async fn complete(
        &self,
        claim: &ResumeClaim,
        checkpoint: SessionCheckpoint,
    ) -> Result<(), ResumeStoreError> {
        let store = self.clone();
        let claim = claim.clone();
        tokio::task::spawn_blocking(move || store.complete_sync(&claim, checkpoint))
            .await
            .map_err(|_| ResumeStoreError::StoreUnavailable)?
    }

    fn lease_duration(&self) -> Duration {
        self.lease_policy.duration()
    }
}

#[async_trait]
impl ResumeStore for InMemoryResumeStore {
    async fn save(
        &self,
        checkpoint: SessionCheckpoint,
        expected_generation: Option<u64>,
    ) -> Result<(), ResumeStoreError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| ResumeStoreError::StoreUnavailable)?;
        save_transition(
            &mut state,
            checkpoint,
            expected_generation,
            self.lease_policy.now_ms(),
        )
    }

    async fn load(&self, session_id: &str) -> Result<Option<SessionCheckpoint>, ResumeStoreError> {
        let state = self
            .state
            .lock()
            .map_err(|_| ResumeStoreError::StoreUnavailable)?;
        Ok(state.checkpoints.get(session_id).cloned())
    }

    async fn claim(
        &self,
        session_id: &str,
        generation: u64,
        consumer_id: &str,
    ) -> Result<ResumeClaim, ResumeClaimError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| ResumeClaimError::StoreUnavailable)?;
        claim_transition(
            &mut state,
            &self.lease_policy,
            session_id,
            generation,
            consumer_id,
        )
    }

    async fn renew(&self, claim: &ResumeClaim) -> Result<ResumeClaim, ResumeClaimError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| ResumeClaimError::StoreUnavailable)?;
        renew_transition(&mut state, &self.lease_policy, claim)
    }

    async fn release(&self, claim: &ResumeClaim) -> Result<(), ResumeStoreError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| ResumeStoreError::StoreUnavailable)?;
        release_transition(&mut state, claim)
    }

    async fn complete(
        &self,
        claim: &ResumeClaim,
        checkpoint: SessionCheckpoint,
    ) -> Result<(), ResumeStoreError> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| ResumeStoreError::StoreUnavailable)?;
        complete_transition(&mut state, &self.lease_policy, claim, checkpoint)
    }

    fn lease_duration(&self) -> Duration {
        self.lease_policy.duration()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key() -> CycleKey {
        CycleKey {
            session_id: "sess-1".into(),
            turn: 7,
        }
    }

    fn call(call_id: &str) -> CheckpointRecord {
        CheckpointRecord::AssistantToolCall {
            key: key(),
            call_id: call_id.into(),
            tool_name: "bash".into(),
            arguments: json!({"cmd": "ls"}),
        }
    }

    fn claim(call_id: &str, destructive: bool) -> CheckpointRecord {
        CheckpointRecord::ToolClaim {
            key: key(),
            call_id: call_id.into(),
            destructive,
        }
    }

    fn result(call_id: &str) -> CheckpointRecord {
        CheckpointRecord::ToolResult {
            key: key(),
            call_id: call_id.into(),
            tool_name: "bash".into(),
            status: "ok".into(),
            duration_ms: 12,
            output: json!("done"),
        }
    }

    fn provider_intent(capability: ProviderRecoveryCapability) -> CheckpointRecord {
        CheckpointRecord::ProviderDispatchIntent {
            key: key(),
            operation_id: "provider-op-7".into(),
            provider_idempotency_key: "private-provider-key-7".into(),
            recovery_payload: "exact private provider request".into(),
            recovery_capability: capability,
        }
    }

    fn accepted_provider_response() -> CheckpointRecord {
        CheckpointRecord::ProviderAcceptedResponse {
            key: key(),
            operation_id: "provider-op-7".into(),
            response: "accepted provider response".into(),
        }
    }

    #[test]
    fn completed_results_are_reused_never_reexecuted() {
        let journal = vec![
            CheckpointRecord::UserTurn { key: key() },
            call("c1"),
            claim("c1", true),
            result("c1"),
            CheckpointRecord::ProviderRequestStart { key: key() },
        ];
        let plan = plan_resume(&key(), &journal).unwrap();
        assert_eq!(
            plan.calls,
            vec![CallDecision::ReuseCompletedResult {
                call_id: "c1".into()
            }]
        );
        // Completed destructive call does not itself block, but an unmatched
        // provider start is externally ambiguous after process loss.
        assert!(plan.blocked_on_reconciliation);
        assert!(plan.provider_reconciliation_required);
        assert!(
            !plan.retry_provider_request,
            "raw provider starts must not be blindly retried"
        );
        assert_eq!(plan.idempotency_key, "sess-1:7", "stable key is reused");
    }

    #[test]
    fn unfinished_destructive_claim_requires_reconciliation_and_blocks() {
        let journal = vec![call("c1"), claim("c1", true)];
        let plan = plan_resume(&key(), &journal).unwrap();
        assert_eq!(
            plan.calls,
            vec![CallDecision::RequiresReconciliation {
                call_id: "c1".into()
            }]
        );
        assert!(plan.blocked_on_reconciliation);
        assert!(
            !plan.retry_provider_request,
            "no provider retry while reconciliation is pending"
        );
    }

    #[test]
    fn unfinished_safe_claim_reexecutes_and_unclaimed_executes_fresh() {
        let journal = vec![call("c1"), call("c2"), claim("c1", false)];
        let plan = plan_resume(&key(), &journal).unwrap();
        assert_eq!(
            plan.calls,
            vec![
                CallDecision::ReExecuteSafe {
                    call_id: "c1".into()
                },
                CallDecision::ExecuteFresh {
                    call_id: "c2".into()
                },
            ]
        );
    }

    #[test]
    fn eof_without_finish_marker_requires_provider_reconciliation_not_success() {
        let started_only = vec![CheckpointRecord::ProviderRequestStart { key: key() }];
        let plan = plan_resume(&key(), &started_only).unwrap();
        assert!(!plan.retry_provider_request, "EOF must not blindly retry");
        assert!(plan.provider_reconciliation_required);
        assert!(plan.blocked_on_reconciliation);

        let legacy_finished = vec![
            CheckpointRecord::ProviderRequestStart { key: key() },
            CheckpointRecord::ProviderFinish { key: key() },
        ];
        let legacy_plan = plan_resume(&key(), &legacy_finished).unwrap();
        assert!(
            legacy_plan.provider_reconciliation_required,
            "legacy finish lacks an encrypted accepted response and cannot replay safely"
        );

        let broker_finished = vec![
            provider_intent(ProviderRecoveryCapability::ReconcileOnly),
            accepted_provider_response(),
            CheckpointRecord::ProviderFinish { key: key() },
        ];
        let broker_plan = plan_resume(&key(), &broker_finished).unwrap();
        assert!(!broker_plan.retry_provider_request);
        assert!(!broker_plan.provider_reconciliation_required);
        assert!(!broker_plan.blocked_on_reconciliation);
    }

    #[test]
    fn only_attested_provider_broker_can_retrieve_or_retry_after_crash() {
        let reconciling = plan_resume(
            &key(),
            &[provider_intent(ProviderRecoveryCapability::ReconcileOnly)],
        )
        .expect("valid reconcile-only provider intent");
        assert_eq!(
            reconciling.provider_decision,
            ProviderResumeDecision::RequiresReconciliation
        );
        assert!(reconciling.provider_reconciliation_required);
        assert!(!reconciling.retry_provider_request);

        let retrievable = plan_resume(
            &key(),
            &[provider_intent(
                ProviderRecoveryCapability::IdempotencyAndRetrieval,
            )],
        )
        .expect("valid retrievable provider intent");
        assert_eq!(
            retrievable.provider_decision,
            ProviderResumeDecision::RetrieveOrRetry {
                operation_id: "provider-op-7".into(),
            }
        );
        assert!(!retrievable.provider_reconciliation_required);
        assert!(retrievable.retry_provider_request);
    }

    #[test]
    fn encrypted_accepted_response_replays_without_another_provider_request() {
        let plan = plan_resume(
            &key(),
            &[
                provider_intent(ProviderRecoveryCapability::ReconcileOnly),
                accepted_provider_response(),
            ],
        )
        .expect("accepted response is bound to its intent");
        assert_eq!(
            plan.provider_decision,
            ProviderResumeDecision::ReplayAcceptedResponse {
                operation_id: "provider-op-7".into(),
            }
        );
        assert!(!plan.provider_reconciliation_required);
        assert!(!plan.retry_provider_request);
    }

    #[test]
    fn provider_response_without_intent_or_malformed_keys_fail_closed() {
        assert_eq!(
            plan_resume(&key(), &[accepted_provider_response()]),
            Err(ResumeError::ProviderResponseWithoutIntent {
                operation_id: "provider-op-7".into(),
            })
        );
        let malformed = CheckpointRecord::ProviderDispatchIntent {
            key: key(),
            operation_id: "not valid/operation".into(),
            provider_idempotency_key: "private-provider-key-7".into(),
            recovery_payload: "exact private provider request".into(),
            recovery_capability: ProviderRecoveryCapability::IdempotencyAndRetrieval,
        };
        assert!(matches!(
            plan_resume(&key(), &[malformed]),
            Err(ResumeError::InvalidProviderOperation { .. })
        ));
        let oversized_payload = CheckpointRecord::ProviderDispatchIntent {
            key: key(),
            operation_id: "provider-op-7".into(),
            provider_idempotency_key: "private-provider-key-7".into(),
            recovery_payload: "x".repeat(512_001),
            recovery_capability: ProviderRecoveryCapability::ReconcileOnly,
        };
        assert!(matches!(
            plan_resume(&key(), &[oversized_payload]),
            Err(ResumeError::InvalidProviderOperation { .. })
        ));
    }

    #[test]
    fn legacy_capable_intent_without_exact_retry_payload_requires_reconciliation() {
        let mut encoded = serde_json::to_value(provider_intent(
            ProviderRecoveryCapability::IdempotencyAndRetrieval,
        ))
        .expect("serialize current encrypted record shape");
        // A pre-payload encrypted row carries the prior JSON shape. The
        // default preserves decryptability but never creates retry authority.
        encoded
            .as_object_mut()
            .expect("record is an object")
            .remove("recovery_payload");
        let legacy: CheckpointRecord =
            serde_json::from_value(encoded).expect("deserialize legacy record shape");
        let plan = plan_resume(&key(), &[legacy]).expect("old intent is safely understood");
        assert_eq!(
            plan.provider_decision,
            ProviderResumeDecision::RequiresReconciliation
        );
        assert!(!plan.retry_provider_request);
        assert!(plan.provider_reconciliation_required);
    }

    #[test]
    fn journal_corruption_is_rejected() {
        // Result for a call never requested.
        let orphan = vec![result("ghost")];
        assert_eq!(
            plan_resume(&key(), &orphan),
            Err(ResumeError::ResultWithoutRequest {
                call_id: "ghost".into()
            })
        );
        // Mixed cycle keys.
        let foreign = CheckpointRecord::UserTurn {
            key: CycleKey {
                session_id: "other".into(),
                turn: 1,
            },
        };
        assert_eq!(
            plan_resume(&key(), &[foreign]),
            Err(ResumeError::MixedCycleKeys)
        );
    }

    #[test]
    fn resume_receipt_summarizes_decisions() {
        let journal = vec![
            call("c1"),
            claim("c1", true),
            result("c1"),
            call("c2"),
            claim("c2", false),
            call("c3"),
            CheckpointRecord::ProviderRequestStart { key: key() },
        ];
        let plan = plan_resume(&key(), &journal).unwrap();
        let receipt = resume_receipt(&plan);
        assert_eq!(receipt.reused_results, 1);
        assert_eq!(receipt.reexecuted_safe, 1);
        assert_eq!(receipt.fresh_executions, 1);
        assert_eq!(receipt.reconciliations_required, 1);
        assert!(!receipt.provider_request_retried);
        assert_eq!(receipt.idempotency_key, "sess-1:7");
    }
}
