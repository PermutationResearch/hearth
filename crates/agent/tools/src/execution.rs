use serde::ser::SerializeStruct;
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};

use crate::{ToolPolicyDecision, ToolProjectionFact};

pub const TOOL_EXECUTION_SCHEMA: &str = "hsm.tool-execution.v1";
pub const EXECUTOR_EXECUTION_EVIDENCE_SCHEMA: &str = "hsm.executor_execution_evidence.v2";

/// What the executor knows about the call, not its retry safety.
/// In particular, `Failed` can include partial external effects. Neither a
/// failure nor confirmed cleanup establishes that it is safe to repeat a call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ToolOutcome {
    NotStarted,
    Succeeded,
    Failed,
    Unknown,
    /// An old journal stored only a boolean; preserve that report without
    /// upgrading it to verified execution evidence.
    LegacyUnverified {
        reported_success: bool,
    },
}

impl ToolOutcome {
    #[must_use]
    pub fn success(&self) -> bool {
        matches!(
            self,
            Self::Succeeded
                | Self::LegacyUnverified {
                    reported_success: true
                }
        )
    }

    #[must_use]
    pub fn requires_reconciliation(&self) -> bool {
        matches!(self, Self::Unknown | Self::LegacyUnverified { .. })
    }
}

/// Cleanup is independent of execution outcome and cancellation intent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupStatus {
    NotRequired,
    Confirmed,
    /// Cleanup is required but its completion has not been established.
    Unconfirmed,
    /// The producer supplied no cleanup evidence. This is not confirmation.
    Unspecified,
}

impl CleanupStatus {
    #[must_use]
    pub fn is_final(self) -> bool {
        matches!(self, Self::NotRequired | Self::Confirmed)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionPhase {
    Finished,
    Waiting,
}

/// Strict cross-language executor evidence. The schema is serialized but is
/// not caller-writable, so unsupported producers fail during deserialization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutorExecutionEvidence {
    pub outcome: ToolOutcome,
    pub cleanup: CleanupStatus,
    pub phase: ExecutionPhase,
}

impl ExecutorExecutionEvidence {
    #[must_use]
    pub fn finished(outcome: ToolOutcome, cleanup: CleanupStatus) -> Self {
        Self {
            outcome,
            cleanup,
            phase: ExecutionPhase::Finished,
        }
    }

    #[must_use]
    pub fn success(&self) -> bool {
        self.phase == ExecutionPhase::Finished
            && self.outcome == ToolOutcome::Succeeded
            && self.cleanup.is_final()
    }

    #[must_use]
    pub fn requires_reconciliation(&self) -> bool {
        self.outcome.requires_reconciliation() || !self.cleanup.is_final()
    }
}

impl Serialize for ExecutorExecutionEvidence {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut record = serializer.serialize_struct("ExecutorExecutionEvidence", 4)?;
        record.serialize_field("schema", EXECUTOR_EXECUTION_EVIDENCE_SCHEMA)?;
        record.serialize_field("outcome", &self.outcome)?;
        record.serialize_field("cleanup", &self.cleanup)?;
        record.serialize_field("phase", &self.phase)?;
        record.end()
    }
}

impl<'de> Deserialize<'de> for ExecutorExecutionEvidence {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Record {
            schema: String,
            outcome: ToolOutcome,
            cleanup: CleanupStatus,
            phase: ExecutionPhase,
        }

        let record = Record::deserialize(deserializer)?;
        if record.schema != EXECUTOR_EXECUTION_EVIDENCE_SCHEMA {
            return Err(de::Error::custom(
                "unsupported executor execution evidence schema",
            ));
        }
        if record.phase == ExecutionPhase::Waiting && record.outcome != ToolOutcome::Unknown {
            return Err(de::Error::custom(
                "waiting executor evidence requires an unknown outcome",
            ));
        }
        Ok(Self {
            outcome: record.outcome,
            cleanup: record.cleanup,
            phase: record.phase,
        })
    }
}

/// Result of one tool call with a single authoritative outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolExecution {
    pub output: String,
    pub outcome: ToolOutcome,
    pub cleanup: CleanupStatus,
    /// Final typed policy decision resolved by the host before execution.
    /// Durable journals persist this bounded evidence with the result.
    pub tool_policy: Option<ToolPolicyDecision>,
    /// Trusted, output-independent facts the executor may attach to the
    /// committed transcript. They are never inferred from `output` text.
    pub projection_facts: Vec<ToolProjectionFact>,
}

impl ToolExecution {
    /// Reports a successfully completed tool call that owns no cleanup work.
    /// Resource-owning producers must override this with their observed state.
    #[must_use]
    pub fn text(output: impl Into<String>) -> Self {
        Self::new(output, ToolOutcome::Succeeded, CleanupStatus::NotRequired)
    }

    /// Reports a failed call, possibly with partial external effects. This
    /// does not assert that execution never started, was rolled back, or is
    /// safe to retry. This constructor is for calls that own no cleanup work;
    /// resource-owning producers must override it with their observed state.
    #[must_use]
    pub fn error(error: impl Into<String>) -> Self {
        Self::new(error, ToolOutcome::Failed, CleanupStatus::NotRequired)
    }

    #[must_use]
    pub fn not_started(reason: impl Into<String>) -> Self {
        Self::new(reason, ToolOutcome::NotStarted, CleanupStatus::NotRequired)
    }

    #[must_use]
    pub fn unknown(reason: impl Into<String>) -> Self {
        Self::new(reason, ToolOutcome::Unknown, CleanupStatus::Unspecified)
    }

    fn new(output: impl Into<String>, outcome: ToolOutcome, cleanup: CleanupStatus) -> Self {
        Self {
            output: output.into(),
            outcome,
            cleanup,
            tool_policy: None,
            projection_facts: Vec::new(),
        }
    }

    /// Compatibility projection, never a second writable outcome authority.
    #[must_use]
    pub fn success(&self) -> bool {
        self.outcome.success()
    }

    /// Whether continuation must stop until external effects or required
    /// cleanup are reconciled. Every non-final cleanup state fails closed.
    #[must_use]
    pub fn requires_reconciliation(&self) -> bool {
        self.outcome.requires_reconciliation() || !self.cleanup.is_final()
    }

    #[must_use]
    pub fn json(output: &impl Serialize) -> Self {
        match serde_json::to_string(output) {
            Ok(output) => Self::text(output),
            // Encoding happens after the tool may have performed an effect.
            // Losing that result cannot establish that the effect failed.
            Err(error) => Self::unknown(format!("failed to encode tool result: {error}")),
        }
    }

    #[must_use]
    pub fn with_cleanup(mut self, cleanup: CleanupStatus) -> Self {
        self.cleanup = cleanup;
        self
    }

    /// Attaches one trusted projection fact to this execution result.
    #[must_use]
    pub fn with_projection_fact(mut self, fact: ToolProjectionFact) -> Self {
        self.projection_facts.push(fact);
        self
    }

    #[must_use]
    pub fn with_tool_policy(mut self, decision: ToolPolicyDecision) -> Self {
        self.tool_policy = Some(decision);
        self
    }
}

impl Serialize for ToolExecution {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut record = serializer.serialize_struct("ToolExecution", 7)?;
        record.serialize_field("schema", TOOL_EXECUTION_SCHEMA)?;
        record.serialize_field("output", &self.output)?;
        record.serialize_field("outcome", &self.outcome)?;
        record.serialize_field("cleanup", &self.cleanup)?;
        record.serialize_field("success", &self.success())?;
        record.serialize_field("tool_policy", &self.tool_policy)?;
        record.serialize_field("projection_facts", &self.projection_facts)?;
        record.end()
    }
}

impl<'de> Deserialize<'de> for ToolExecution {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Record {
            schema: Option<String>,
            output: String,
            outcome: Option<ToolOutcome>,
            cleanup: Option<CleanupStatus>,
            success: Option<bool>,
            tool_policy: Option<ToolPolicyDecision>,
            #[serde(default)]
            projection_facts: Vec<ToolProjectionFact>,
        }

        let record = Record::deserialize(deserializer)?;
        let (outcome, cleanup) = match record.schema.as_deref() {
            Some(TOOL_EXECUTION_SCHEMA) => (
                record
                    .outcome
                    .ok_or_else(|| de::Error::missing_field("outcome"))?,
                record
                    .cleanup
                    .ok_or_else(|| de::Error::missing_field("cleanup"))?,
            ),
            Some(_) => return Err(de::Error::custom("unsupported tool execution schema")),
            None => {
                if record.outcome.is_some() || record.cleanup.is_some() {
                    return Err(de::Error::custom("typed tool evidence requires a schema"));
                }
                (
                    ToolOutcome::LegacyUnverified {
                        reported_success: record
                            .success
                            .ok_or_else(|| de::Error::missing_field("success"))?,
                    },
                    CleanupStatus::Unspecified,
                )
            }
        };
        if record
            .success
            .is_some_and(|success| success != outcome.success())
        {
            return Err(de::Error::custom("success contradicts typed tool outcome"));
        }
        Ok(Self {
            output: record.output,
            outcome,
            cleanup,
            tool_policy: record.tool_policy,
            projection_facts: record.projection_facts,
        })
    }
}
