//! Replayable, provider-neutral session aggregate.
//!
//! This module owns only the in-memory fold of one session journal.  It is
//! deliberately independent from persistence and Company OS business state:
//! a host may store [`SessionEvent`] values in its existing journal and use
//! [`SessionAggregate::replay`] to rebuild the same snapshot after a restart.

use std::collections::BTreeMap;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::director::{DirectorEvent, DirectorStack};
use super::job::{JobEvent, JobRegistry};
use super::projection::{
    ProjectionError, ProjectionPatch, SessionProjection, SessionProjectionSnapshot,
};
use super::tool::{ToolLifecycle, ToolLifecycleEvent};
use super::transcript::{Transcript, TranscriptEvent};

pub const SESSION_SCHEMA_V1: &str = "hsm.agent.session.v1";

/// Opaque session identity.  It has no provider, tenant, or storage meaning;
/// those identities belong to the host that owns the journal.
#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct SessionId(String);

impl SessionId {
    pub fn new(value: impl Into<String>) -> Result<Self, SessionError> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 256
            || !value.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':')
            })
        {
            return Err(SessionError::InvalidSessionId);
        }
        Ok(Self(value))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SessionId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// The source of a fork/branch in the session journal.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BranchMetadata {
    pub source_session_id: String,
    pub source_sequence: u64,
}

/// A bounded context replacement recorded as one semantic event.  The
/// contents are represented by digests and counts so a projection cannot
/// accidentally become a second raw transcript store.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextCompaction {
    pub before_digest: String,
    pub after_digest: String,
    pub removed_items: usize,
    pub retained_items: usize,
    pub reason: String,
}

impl ContextCompaction {
    pub fn new(
        before_digest: impl Into<String>,
        after_digest: impl Into<String>,
        removed_items: usize,
        retained_items: usize,
        reason: impl Into<String>,
    ) -> Result<Self, SessionError> {
        let compaction = Self {
            before_digest: before_digest.into(),
            after_digest: after_digest.into(),
            removed_items,
            retained_items,
            reason: reason.into(),
        };
        if compaction.before_digest.is_empty()
            || compaction.after_digest.is_empty()
            || compaction.reason.is_empty()
            || compaction.reason.chars().any(char::is_control)
        {
            return Err(SessionError::InvalidCompaction);
        }
        Ok(compaction)
    }
}

/// Terminal state is explicit and exactly-once at the aggregate boundary.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalKind {
    Completed,
    Failed,
    Cancelled,
    Killed,
    TimedOut,
}

impl TerminalKind {
    #[must_use]
    pub const fn is_success(self) -> bool {
        matches!(self, Self::Completed)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalState {
    pub kind: TerminalKind,
    pub result: Option<Value>,
    pub error: Option<String>,
}

impl TerminalState {
    #[must_use]
    pub fn completed(result: impl Into<Value>) -> Self {
        Self {
            kind: TerminalKind::Completed,
            result: Some(result.into()),
            error: None,
        }
    }

    #[must_use]
    pub fn failed(error: impl Into<String>) -> Self {
        Self {
            kind: TerminalKind::Failed,
            result: None,
            error: Some(error.into()),
        }
    }

    #[must_use]
    pub const fn cancelled() -> Self {
        Self {
            kind: TerminalKind::Cancelled,
            result: None,
            error: None,
        }
    }

    #[must_use]
    pub const fn killed() -> Self {
        Self {
            kind: TerminalKind::Killed,
            result: None,
            error: None,
        }
    }

    #[must_use]
    pub const fn timed_out() -> Self {
        Self {
            kind: TerminalKind::TimedOut,
            result: None,
            error: None,
        }
    }

    pub(crate) fn validate(&self) -> Result<(), SessionError> {
        match self.kind {
            TerminalKind::Completed if self.result.is_none() => Err(SessionError::InvalidTerminal(
                "completed needs a result".into(),
            )),
            TerminalKind::Failed if self.error.as_deref().is_none_or(str::is_empty) => Err(
                SessionError::InvalidTerminal("failed needs an error".into()),
            ),
            TerminalKind::Completed if self.error.is_some() => Err(SessionError::InvalidTerminal(
                "completed cannot carry an error".into(),
            )),
            TerminalKind::Failed
            | TerminalKind::Cancelled
            | TerminalKind::Killed
            | TerminalKind::TimedOut
                if self.result.is_some() =>
            {
                Err(SessionError::InvalidTerminal(
                    "non-completed terminal cannot carry a result".into(),
                ))
            }
            _ => Ok(()),
        }
    }
}

/// The provider identity selected for this session.  Compatibility knowledge
/// is carried separately by the capability registry; this value is only the
/// observed/admitted provider and model pair.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderSelection {
    pub provider: String,
    pub model: String,
    pub capability_digest: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionEventKind {
    Opened {
        surface: String,
        max_active_jobs: usize,
        max_director_depth: usize,
    },
    Transcript {
        event: TranscriptEvent,
    },
    Job {
        event: JobEvent,
    },
    Director {
        event: DirectorEvent,
    },
    Tool {
        event: ToolLifecycleEvent,
    },
    ProviderSelected {
        provider: String,
        model: String,
        capability_digest: Option<String>,
    },
    ContextCompacted {
        compaction: ContextCompaction,
    },
    BranchCreated {
        source_session_id: String,
        source_sequence: u64,
    },
    Terminal {
        terminal: TerminalState,
    },
    Label {
        key: String,
        value: String,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionEvent {
    pub sequence: u64,
    pub actor: String,
    pub kind: SessionEventKind,
}

impl SessionEvent {
    #[must_use]
    pub fn new(sequence: u64, actor: impl Into<String>, kind: SessionEventKind) -> Self {
        Self {
            sequence,
            actor: actor.into(),
            kind,
        }
    }

    #[must_use]
    pub fn digest(&self) -> String {
        let bytes = serde_json::to_vec(self).expect("session event serializes");
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        format!("{:x}", hasher.finalize())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionSnapshot {
    pub schema: String,
    pub session_id: SessionId,
    pub version: u64,
    pub opened: bool,
    pub surface: Option<String>,
    pub provider: Option<ProviderSelection>,
    pub compaction: Option<ContextCompaction>,
    pub branch: Option<BranchMetadata>,
    pub terminal: Option<TerminalState>,
    pub labels: BTreeMap<String, String>,
    pub transcript: Transcript,
    pub jobs: JobRegistry,
    pub directors: DirectorStack,
    pub tools: BTreeMap<String, ToolLifecycle>,
}

impl SessionSnapshot {
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        self.terminal.is_some()
    }
}

/// Canonical in-memory fold of one ordered session journal.
///
/// The projection is the only reducer. The snapshot is retained as a
/// deliberately named compatibility view for callers that used the original
/// aggregate shape; it is rebuilt from the projection after every accepted
/// event and is never consulted to decide whether an event is valid.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionAggregate {
    pub id: SessionId,
    projection: SessionProjection,
    snapshot: SessionSnapshot,
    events: Vec<SessionEvent>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct SessionAggregateWire {
    id: SessionId,
    projection: SessionProjection,
    events: Vec<SessionEvent>,
}

impl Serialize for SessionAggregate {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        SessionAggregateWire {
            id: self.id.clone(),
            projection: self.projection.clone(),
            events: self.events.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SessionAggregate {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = SessionAggregateWire::deserialize(deserializer)?;
        let id = SessionId::new(wire.id.as_str()).map_err(D::Error::custom)?;
        if wire.projection.session_id != id.as_str() {
            return Err(D::Error::custom(
                "session aggregate id does not match its projection",
            ));
        }
        let expected = SessionProjection::replay(id.as_str(), wire.events.clone())
            .map_err(D::Error::custom)?;
        if expected != wire.projection {
            return Err(D::Error::custom(
                "session aggregate projection does not match its journal",
            ));
        }
        let snapshot = snapshot_from_projection(&id, &wire.projection);
        Ok(Self {
            id,
            projection: wire.projection,
            snapshot,
            events: wire.events,
        })
    }
}

impl SessionAggregate {
    pub fn new(id: impl Into<String>) -> Result<Self, SessionError> {
        let id = SessionId::new(id)?;
        let projection = SessionProjection::new(id.as_str()).map_err(from_projection_error)?;
        let snapshot = snapshot_from_projection(&id, &projection);
        Ok(Self {
            id,
            projection,
            snapshot,
            events: Vec::new(),
        })
    }

    /// Rebuilds an aggregate from an ordered journal.  No continuation,
    /// provider, or tool implementation is invoked during replay.
    pub fn replay(
        id: impl Into<String>,
        events: impl IntoIterator<Item = SessionEvent>,
    ) -> Result<Self, SessionError> {
        let mut aggregate = Self::new(id)?;
        for event in events {
            aggregate.apply(event)?;
        }
        Ok(aggregate)
    }

    /// Appends one event using the next sequence number.
    pub fn append(
        &mut self,
        actor: impl Into<String>,
        kind: SessionEventKind,
    ) -> Result<SessionEvent, SessionError> {
        let sequence = self
            .projection
            .watermark
            .checked_add(1)
            .ok_or(SessionError::SequenceOverflow)?;
        let event = SessionEvent::new(sequence, actor, kind);
        self.apply(event.clone())?;
        Ok(event)
    }

    /// Appends one event and returns the typed patch produced by the
    /// canonical projection reducer.
    pub fn append_with_patch(
        &mut self,
        actor: impl Into<String>,
        kind: SessionEventKind,
    ) -> Result<(SessionEvent, ProjectionPatch), SessionError> {
        let sequence = self
            .projection
            .watermark
            .checked_add(1)
            .ok_or(SessionError::SequenceOverflow)?;
        let event = SessionEvent::new(sequence, actor, kind);
        let patch = self.apply_with_patch(event.clone())?;
        Ok((event, patch))
    }

    /// Applies an already-sequenced event and updates the materialized
    /// snapshot only after all nested lifecycle checks pass.
    pub fn apply(&mut self, event: SessionEvent) -> Result<(), SessionError> {
        self.apply_with_patch(event).map(|_| ())
    }

    /// Applies one event and returns the typed projection patch. The aggregate
    /// and its compatibility snapshot change only if the nested projection
    /// accepts the complete event.
    pub fn apply_with_patch(
        &mut self,
        event: SessionEvent,
    ) -> Result<ProjectionPatch, SessionError> {
        let expected = self
            .projection
            .watermark
            .checked_add(1)
            .ok_or(SessionError::SequenceOverflow)?;
        if event.sequence != expected {
            return Err(SessionError::NonMonotonicSequence {
                expected,
                got: event.sequence,
            });
        }
        let mut projection = self.projection.clone();
        let patch = projection.apply(&event).map_err(from_projection_error)?;
        self.projection = projection;
        self.snapshot = snapshot_from_projection(&self.id, &self.projection);
        self.events.push(event);
        Ok(patch)
    }

    /// Returns the canonical journal-derived projection. Consumers that need
    /// a stable read model should use this method rather than reconstructing
    /// state from individual nested lifecycle objects.
    #[must_use]
    pub fn projection(&self) -> &SessionProjection {
        &self.projection
    }

    /// Returns an owned projection snapshot suitable for crossing a transport
    /// or serialization seam.
    #[must_use]
    pub fn projection_snapshot(&self) -> SessionProjectionSnapshot {
        self.projection.snapshot()
    }

    #[must_use]
    pub fn snapshot(&self) -> &SessionSnapshot {
        &self.snapshot
    }

    #[must_use]
    pub fn events(&self) -> &[SessionEvent] {
        &self.events
    }

    #[must_use]
    pub const fn version(&self) -> u64 {
        self.snapshot.version
    }

    #[must_use]
    pub fn is_terminal(&self) -> bool {
        self.snapshot.is_terminal()
    }

    /// Rebuilds a historical checkout at an existing journal sequence.
    ///
    /// Rewind is a pure journal operation: no provider, continuation, tool,
    /// or external effect is replayed. Sequence zero is the unopened session.
    pub fn rewind(&self, sequence: u64) -> Result<Self, SessionError> {
        if sequence > self.version() {
            return Err(SessionError::InvalidBranch(
                "rewind sequence is beyond the current journal".into(),
            ));
        }
        Self::replay(
            self.id.as_str(),
            self.events
                .iter()
                .filter(|event| event.sequence <= sequence)
                .cloned()
                .collect::<Vec<_>>(),
        )
    }

    /// Stable digest of the ordered journal, useful for replication cursors
    /// and detecting a stale projection without exposing provider secrets.
    #[must_use]
    pub fn journal_digest(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(SESSION_SCHEMA_V1.as_bytes());
        for event in &self.events {
            hasher.update(event.digest().as_bytes());
        }
        format!("{:x}", hasher.finalize())
    }

    /// Creates a successor branch from this exact snapshot. The source
    /// journal is copied as history and the child receives a final explicit
    /// `branch_created` event, making the relationship replayable.
    pub fn fork(
        &self,
        child_id: impl Into<String>,
        actor: impl Into<String>,
    ) -> Result<Self, SessionError> {
        self.fork_at(child_id, self.version(), actor)
    }

    /// Creates a successor branch from a historical checkout.
    pub fn fork_at(
        &self,
        child_id: impl Into<String>,
        source_sequence: u64,
        actor: impl Into<String>,
    ) -> Result<Self, SessionError> {
        let child_id = SessionId::new(child_id)?;
        if child_id == self.id {
            return Err(SessionError::InvalidBranch(
                "child id must differ from source".into(),
            ));
        }
        let mut child = self.rewind(source_sequence)?;
        child.id = child_id.clone();
        child.projection.session_id = child_id.as_str().to_owned();
        child.snapshot.session_id = child_id;
        child.append(
            actor,
            SessionEventKind::BranchCreated {
                source_session_id: self.id.as_str().to_owned(),
                source_sequence,
            },
        )?;
        Ok(child)
    }
}

fn snapshot_from_projection(id: &SessionId, projection: &SessionProjection) -> SessionSnapshot {
    SessionSnapshot {
        schema: SESSION_SCHEMA_V1.to_owned(),
        session_id: id.clone(),
        version: projection.watermark,
        opened: projection.opened,
        surface: projection.surface.clone(),
        provider: projection.provider.clone(),
        compaction: projection.compaction.clone(),
        branch: projection.branch.clone(),
        terminal: projection.terminal.clone(),
        labels: projection.labels.clone(),
        transcript: projection.transcript.clone(),
        jobs: projection.jobs.clone(),
        directors: projection.directors.clone(),
        tools: projection.tools.clone(),
    }
}

fn from_projection_error(error: ProjectionError) -> SessionError {
    match error {
        ProjectionError::AlreadyOpened => SessionError::AlreadyOpened,
        ProjectionError::NotOpened => SessionError::NotOpened,
        ProjectionError::AfterTerminal => SessionError::AfterTerminal,
        ProjectionError::NonMonotonicSequence { expected, current } => {
            SessionError::NonMonotonicSequence {
                expected,
                got: current,
            }
        }
        ProjectionError::SequenceOverflow => SessionError::SequenceOverflow,
        ProjectionError::InvalidSessionId => SessionError::InvalidSessionId,
        ProjectionError::Rejected { kind, reason } => match kind {
            "opened" if reason == "surface is required" => SessionError::InvalidSurface,
            "provider" => SessionError::InvalidProvider,
            "label" => SessionError::InvalidLabel,
            "compaction" => SessionError::InvalidCompaction,
            "terminal" => SessionError::InvalidTerminal(reason),
            "branch" => SessionError::InvalidBranch(reason),
            _ => SessionError::Nested(format!("{kind}: {reason}")),
        },
    }
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum SessionError {
    #[error("session id is empty, oversized, or contains unsupported characters")]
    InvalidSessionId,
    #[error("session surface is required")]
    InvalidSurface,
    #[error("session provider and model are required")]
    InvalidProvider,
    #[error("session label key is empty, oversized, or contains control characters")]
    InvalidLabel,
    #[error("session compaction is missing a digest or reason")]
    InvalidCompaction,
    #[error("session terminal is invalid: {0}")]
    InvalidTerminal(String),
    #[error("session branch is invalid: {0}")]
    InvalidBranch(String),
    #[error("session is already opened")]
    AlreadyOpened,
    #[error("session is not opened")]
    NotOpened,
    #[error("session event sequence expected {expected}, got {got}")]
    NonMonotonicSequence { expected: u64, got: u64 },
    #[error("session event sequence overflowed the u64 journal range")]
    SequenceOverflow,
    #[error("session event arrived after terminal state")]
    AfterTerminal,
    #[error("session lifecycle rejected nested event: {0}")]
    Nested(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_kernel::job::{JobEventKind, JobId, JobLimits};
    use crate::session_kernel::transcript::{BlockId, BlockKind, TranscriptEventKind};

    fn opened() -> SessionEventKind {
        SessionEventKind::Opened {
            surface: "test".into(),
            max_active_jobs: 2,
            max_director_depth: 4,
        }
    }

    #[test]
    fn journal_replay_rebuilds_the_same_snapshot() {
        let mut live = SessionAggregate::new("session").unwrap();
        live.append("operator", opened()).unwrap();
        live.append(
            "operator",
            SessionEventKind::Transcript {
                event: TranscriptEvent {
                    kind: TranscriptEventKind::Open {
                        id: BlockId::new("user-1").unwrap(),
                        block_kind: BlockKind::User,
                        content: "hello".into(),
                        mutable: false,
                    },
                },
            },
        )
        .unwrap();
        live.append(
            "runtime",
            SessionEventKind::Job {
                event: JobEvent {
                    job_id: JobId::new("job-1").unwrap(),
                    kind: JobEventKind::Created {
                        job_kind: "shell".into(),
                        input_bytes: 0,
                        limits: JobLimits::default(),
                    },
                },
            },
        )
        .unwrap();

        let replay = SessionAggregate::replay("session", live.events().to_vec()).unwrap();
        assert_eq!(live.snapshot(), replay.snapshot());
        assert_eq!(live.events(), replay.events());
    }

    #[test]
    fn terminal_is_exactly_once_and_late_events_are_refused() {
        let mut aggregate = SessionAggregate::new("session").unwrap();
        aggregate.append("operator", opened()).unwrap();
        aggregate
            .append(
                "runtime",
                SessionEventKind::Terminal {
                    terminal: TerminalState::completed("done"),
                },
            )
            .unwrap();
        assert!(matches!(
            aggregate.append(
                "operator",
                SessionEventKind::Label {
                    key: "late".into(),
                    value: "ignored".into(),
                }
            ),
            Err(SessionError::AfterTerminal)
        ));
    }

    #[test]
    fn fork_records_source_identity() {
        let mut source = SessionAggregate::new("source").unwrap();
        source.append("operator", opened()).unwrap();
        let child = source.fork("child", "operator").unwrap();
        assert_eq!(
            child.snapshot().branch.as_ref().unwrap().source_session_id,
            "source"
        );
        assert_eq!(child.snapshot().branch.as_ref().unwrap().source_sequence, 1);
    }

    #[test]
    fn rewind_and_fork_at_rebuild_only_the_selected_journal_prefix() {
        let mut source = SessionAggregate::new("source").unwrap();
        source.append("operator", opened()).unwrap();
        source
            .append(
                "operator",
                SessionEventKind::Label {
                    key: "phase".into(),
                    value: "one".into(),
                },
            )
            .unwrap();
        source
            .append(
                "operator",
                SessionEventKind::Label {
                    key: "phase".into(),
                    value: "two".into(),
                },
            )
            .unwrap();

        let rewind = source.rewind(2).unwrap();
        assert_eq!(rewind.version(), 2);
        assert_eq!(
            rewind.snapshot().labels.get("phase"),
            Some(&"one".to_owned())
        );

        let child = source.fork_at("child", 2, "operator").unwrap();
        assert_eq!(child.version(), 3);
        assert_eq!(child.snapshot().branch.as_ref().unwrap().source_sequence, 2);
        assert_eq!(
            child.snapshot().labels.get("phase"),
            Some(&"one".to_owned())
        );
    }

    #[test]
    fn serialized_aggregate_is_rejected_when_projection_and_journal_disagree() {
        let mut aggregate = SessionAggregate::new("session").unwrap();
        aggregate.append("operator", opened()).unwrap();
        let roundtrip =
            serde_json::from_value::<SessionAggregate>(serde_json::to_value(&aggregate).unwrap())
                .unwrap();
        assert_eq!(roundtrip, aggregate);
        let mut value = serde_json::to_value(&aggregate).unwrap();
        value["projection"]["watermark"] = serde_json::json!(99);
        assert!(serde_json::from_value::<SessionAggregate>(value).is_err());
    }

    #[test]
    fn aggregate_refuses_sequence_overflow_instead_of_reusing_the_last_event() {
        let mut aggregate = SessionAggregate::new("session").unwrap();
        aggregate.projection.watermark = u64::MAX;
        assert!(matches!(
            aggregate.append("operator", opened()),
            Err(SessionError::SequenceOverflow)
        ));
    }
}
