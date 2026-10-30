//! Typed semantic projection shared by every session view.
//!
//! The projection is disposable: replaying the same ordered journal must
//! recreate it byte-for-byte (apart from map ordering, which is deterministic).
//! Console, terminal, remote, and subagent-inspector adapters can render this
//! value without parsing provider strings or becoming authorities.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::aggregate::{
    BranchMetadata, ContextCompaction, ProviderSelection, SessionEvent, SessionEventKind,
    SessionId, TerminalState,
};
use super::director::{DirectorEvent, DirectorStack};
use super::job::{JobEvent, JobRegistry};
use super::tool::{ToolLifecycle, ToolLifecycleEvent, ToolLifecycleEventKind, ToolLimits};
use super::transcript::{Transcript, TranscriptEvent};

pub const SESSION_PROJECTION_SCHEMA_V1: &str = "hsm.agent.session_projection.v1";

pub type ProviderBinding = ProviderSelection;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionProjection {
    pub schema: String,
    pub session_id: String,
    pub opened: bool,
    pub surface: Option<String>,
    pub watermark: u64,
    pub provider: Option<ProviderBinding>,
    pub compaction: Option<ContextCompaction>,
    pub branch: Option<BranchMetadata>,
    pub terminal: Option<TerminalState>,
    pub labels: BTreeMap<String, String>,
    pub transcript: Transcript,
    pub jobs: JobRegistry,
    pub directors: DirectorStack,
    pub tools: BTreeMap<String, ToolLifecycle>,
}

pub type SessionProjectionSnapshot = SessionProjection;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "patch", rename_all = "snake_case")]
pub enum ProjectionPatch {
    Opened { surface: String },
    Transcript { event: TranscriptEvent },
    Job { event: JobEvent },
    Director { event: DirectorEvent },
    Tool { event: ToolLifecycleEvent },
    Provider { binding: ProviderBinding },
    Compaction { compaction: ContextCompaction },
    Branch { branch: BranchMetadata },
    Terminal { terminal: TerminalState },
    Label { key: String, value: String },
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ProjectionError {
    #[error("session projection is already opened")]
    AlreadyOpened,
    #[error("session projection is not opened")]
    NotOpened,
    #[error("session event arrived after terminal state")]
    AfterTerminal,
    #[error("session event sequence expected {expected}, got {current}")]
    NonMonotonicSequence { expected: u64, current: u64 },
    #[error("session event sequence overflowed the u64 journal range")]
    SequenceOverflow,
    #[error("session projection rejected {kind}: {reason}")]
    Rejected { kind: &'static str, reason: String },
    #[error("session projection cannot use an invalid session id")]
    InvalidSessionId,
}

impl SessionProjection {
    pub fn new(session_id: impl Into<String>) -> Result<Self, ProjectionError> {
        let session_id = session_id.into();
        SessionId::new(&session_id).map_err(|_| ProjectionError::InvalidSessionId)?;
        Ok(Self {
            schema: SESSION_PROJECTION_SCHEMA_V1.to_owned(),
            session_id,
            opened: false,
            surface: None,
            watermark: 0,
            provider: None,
            compaction: None,
            branch: None,
            terminal: None,
            labels: BTreeMap::new(),
            transcript: Transcript::new(),
            jobs: JobRegistry::new(1).expect("static job limit is valid"),
            directors: DirectorStack::new(1).expect("static director limit is valid"),
            tools: BTreeMap::new(),
        })
    }

    /// Rebuilds a projection from an ordered journal without invoking any
    /// provider, tool, or Director implementation.
    pub fn replay(
        session_id: impl Into<String>,
        events: impl IntoIterator<Item = SessionEvent>,
    ) -> Result<Self, ProjectionError> {
        let mut projection = Self::new(session_id)?;
        for event in events {
            projection.apply(&event)?;
        }
        Ok(projection)
    }

    #[must_use]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    #[must_use]
    pub fn is_terminal(&self) -> bool {
        self.terminal.is_some()
    }

    /// Applies one journal event and advances the projection watermark.
    pub fn apply(&mut self, event: &SessionEvent) -> Result<ProjectionPatch, ProjectionError> {
        let expected = self
            .watermark
            .checked_add(1)
            .ok_or(ProjectionError::SequenceOverflow)?;
        if event.sequence != expected {
            return Err(ProjectionError::NonMonotonicSequence {
                expected,
                current: event.sequence,
            });
        }
        if self.terminal.is_some() {
            return Err(ProjectionError::AfterTerminal);
        }
        validate_actor(&event.actor)?;
        let mut candidate = self.clone();
        let patch = candidate.apply_kind_inner(&event.kind)?;
        candidate.watermark = event.sequence;
        *self = candidate;
        Ok(patch)
    }

    /// Applies a nested event without changing the session watermark. This is
    /// useful for tests and adapters that are already sequencing the outer
    /// SessionEvent.
    pub fn apply_kind(
        &mut self,
        event: &SessionEventKind,
    ) -> Result<ProjectionPatch, ProjectionError> {
        if self.terminal.is_some() {
            return Err(ProjectionError::AfterTerminal);
        }
        let mut candidate = self.clone();
        let patch = candidate.apply_kind_inner(event)?;
        *self = candidate;
        Ok(patch)
    }

    fn apply_kind_inner(
        &mut self,
        event: &SessionEventKind,
    ) -> Result<ProjectionPatch, ProjectionError> {
        match event {
            SessionEventKind::Opened {
                surface,
                max_active_jobs,
                max_director_depth,
            } => {
                if self.opened {
                    return Err(ProjectionError::AlreadyOpened);
                }
                if surface.is_empty() {
                    return Err(ProjectionError::Rejected {
                        kind: "opened",
                        reason: "surface is required".into(),
                    });
                }
                validate_text("opened", surface, 128)?;
                self.jobs = JobRegistry::new(*max_active_jobs).map_err(|error| {
                    ProjectionError::Rejected {
                        kind: "opened",
                        reason: error.to_string(),
                    }
                })?;
                self.directors = DirectorStack::new(*max_director_depth).map_err(|error| {
                    ProjectionError::Rejected {
                        kind: "opened",
                        reason: error.to_string(),
                    }
                })?;
                self.opened = true;
                self.surface = Some(surface.clone());
                Ok(ProjectionPatch::Opened {
                    surface: surface.clone(),
                })
            }
            SessionEventKind::Transcript { event } => {
                self.require_opened()?;
                self.transcript
                    .apply(event)
                    .map_err(|error| rejected("transcript", error))?;
                Ok(ProjectionPatch::Transcript {
                    event: event.clone(),
                })
            }
            SessionEventKind::Job { event } => {
                self.require_opened()?;
                self.jobs
                    .apply(event)
                    .map_err(|error| rejected("job", error))?;
                Ok(ProjectionPatch::Job {
                    event: event.clone(),
                })
            }
            SessionEventKind::Director { event } => {
                self.require_opened()?;
                self.directors
                    .apply(event)
                    .map_err(|error| rejected("director", error))?;
                Ok(ProjectionPatch::Director {
                    event: event.clone(),
                })
            }
            SessionEventKind::Tool { event } => {
                self.require_opened()?;
                self.apply_tool(event)?;
                Ok(ProjectionPatch::Tool {
                    event: event.clone(),
                })
            }
            SessionEventKind::ProviderSelected {
                provider,
                model,
                capability_digest,
            } => {
                self.require_opened()?;
                validate_token("provider", provider, 256)?;
                validate_token("provider", model, 256)?;
                if capability_digest
                    .as_deref()
                    .is_some_and(|digest| digest.is_empty())
                {
                    return Err(ProjectionError::Rejected {
                        kind: "provider",
                        reason: "capability digest cannot be empty".into(),
                    });
                }
                self.provider = Some(ProviderBinding {
                    provider: provider.clone(),
                    model: model.clone(),
                    capability_digest: capability_digest.clone(),
                });
                Ok(ProjectionPatch::Provider {
                    binding: self.provider.clone().expect("just installed"),
                })
            }
            SessionEventKind::ContextCompacted { compaction } => {
                self.require_opened()?;
                if compaction.before_digest.is_empty()
                    || compaction.after_digest.is_empty()
                    || compaction.reason.is_empty()
                    || compaction.reason.chars().any(char::is_control)
                {
                    return Err(ProjectionError::Rejected {
                        kind: "compaction",
                        reason: "digest and reason are required".into(),
                    });
                }
                self.compaction = Some(compaction.clone());
                Ok(ProjectionPatch::Compaction {
                    compaction: compaction.clone(),
                })
            }
            SessionEventKind::BranchCreated {
                source_session_id,
                source_sequence,
            } => {
                self.require_opened()?;
                SessionId::new(source_session_id).map_err(|_| ProjectionError::Rejected {
                    kind: "branch",
                    reason: "source session id is invalid".into(),
                })?;
                if *source_sequence > self.watermark {
                    return Err(ProjectionError::Rejected {
                        kind: "branch",
                        reason: "source sequence must refer to existing history".into(),
                    });
                }
                self.branch = Some(BranchMetadata {
                    source_session_id: source_session_id.clone(),
                    source_sequence: *source_sequence,
                });
                Ok(ProjectionPatch::Branch {
                    branch: self.branch.clone().expect("just installed"),
                })
            }
            SessionEventKind::Terminal { terminal } => {
                self.require_opened()?;
                if self.terminal.is_some() {
                    return Err(ProjectionError::AfterTerminal);
                }
                terminal
                    .validate()
                    .map_err(|error| rejected("terminal", error))?;
                self.terminal = Some(terminal.clone());
                Ok(ProjectionPatch::Terminal {
                    terminal: terminal.clone(),
                })
            }
            SessionEventKind::Label { key, value } => {
                self.require_opened()?;
                validate_text("label", key, 128)?;
                self.labels.insert(key.clone(), value.clone());
                Ok(ProjectionPatch::Label {
                    key: key.clone(),
                    value: value.clone(),
                })
            }
        }
    }

    #[must_use]
    pub fn snapshot(&self) -> SessionProjectionSnapshot {
        self.clone()
    }

    #[must_use]
    pub fn digest(&self) -> String {
        let bytes = serde_json::to_vec(self).expect("session projection serializes");
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        format!("{:x}", hasher.finalize())
    }

    fn require_opened(&self) -> Result<(), ProjectionError> {
        if self.opened {
            Ok(())
        } else {
            Err(ProjectionError::NotOpened)
        }
    }

    fn apply_tool(&mut self, event: &ToolLifecycleEvent) -> Result<(), ProjectionError> {
        event
            .call_id
            .validate()
            .map_err(|error| rejected("tool", error))?;
        let key = event.call_id.as_str().to_owned();
        match &event.kind {
            ToolLifecycleEventKind::Declared { invocation } => {
                if invocation.call_id != event.call_id {
                    return Err(rejected("tool", "declared call id does not match envelope"));
                }
                invocation
                    .validate()
                    .map_err(|error| rejected("tool", error))?;
                if self.tools.contains_key(&key) {
                    return Err(rejected("tool", "tool call was declared twice"));
                }
                let lifecycle =
                    ToolLifecycle::from_declared(invocation.clone(), ToolLimits::default())
                        .map_err(|error| rejected("tool", error))?;
                self.tools.insert(key, lifecycle);
            }
            _ => {
                let lifecycle = self
                    .tools
                    .get_mut(&key)
                    .ok_or_else(|| rejected("tool", "tool call was not declared"))?;
                lifecycle
                    .apply(&event.kind)
                    .map_err(|error| rejected("tool", error))?;
            }
        }
        Ok(())
    }
}

fn rejected(kind: &'static str, error: impl std::fmt::Display) -> ProjectionError {
    ProjectionError::Rejected {
        kind,
        reason: error.to_string(),
    }
}

fn validate_actor(actor: &str) -> Result<(), ProjectionError> {
    validate_text("event", actor, 256)
}

fn validate_text(kind: &'static str, value: &str, maximum: usize) -> Result<(), ProjectionError> {
    if value.is_empty() || value.len() > maximum || value.chars().any(char::is_control) {
        return Err(ProjectionError::Rejected {
            kind,
            reason: "value is empty, oversized, or contains control characters".into(),
        });
    }
    Ok(())
}

fn validate_token(kind: &'static str, value: &str, maximum: usize) -> Result<(), ProjectionError> {
    validate_text(kind, value, maximum)?;
    if value.chars().any(char::is_whitespace) {
        return Err(ProjectionError::Rejected {
            kind,
            reason: "value cannot contain whitespace".into(),
        });
    }
    Ok(())
}

/// Registry of semantic projections advertised by a host. This is metadata,
/// not a second state store; each projection must be rebuildable from the
/// session journal.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProjectionRegistry {
    projections: BTreeSet<(String, u32)>,
}

impl ProjectionRegistry {
    pub fn register(&mut self, id: impl Into<String>, version: u32) -> bool {
        self.projections.insert((id.into(), version))
    }

    #[must_use]
    pub fn contains(&self, id: &str, version: u32) -> bool {
        self.projections.contains(&(id.to_owned(), version))
    }

    #[must_use]
    pub fn entries(&self) -> Vec<(String, u32)> {
        self.projections.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_kernel::aggregate::{SessionEvent, SessionEventKind};
    use crate::session_kernel::job::{JobEvent, JobEventKind, JobId, JobLimits};
    use crate::session_kernel::transcript::{
        BlockId, BlockKind, TranscriptEvent, TranscriptEventKind,
    };

    fn opened() -> SessionEvent {
        SessionEvent::new(
            1,
            "open",
            SessionEventKind::Opened {
                surface: "test".into(),
                max_active_jobs: 2,
                max_director_depth: 4,
            },
        )
    }

    #[test]
    fn same_typed_events_rebuild_the_same_projection_digest() {
        let mut first = SessionProjection::new("s").unwrap();
        let mut second = SessionProjection::new("s").unwrap();
        let events = vec![
            opened(),
            SessionEvent::new(
                2,
                "message",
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
            ),
            SessionEvent::new(
                3,
                "job",
                SessionEventKind::Job {
                    event: JobEvent {
                        job_id: JobId::new("job-1").unwrap(),
                        kind: JobEventKind::Created {
                            job_kind: "shell".into(),
                            input_bytes: 1,
                            limits: JobLimits::default(),
                        },
                    },
                },
            ),
        ];
        for event in &events {
            first.apply(event).unwrap();
            second.apply(event).unwrap();
        }
        assert_eq!(first.digest(), second.digest());
        assert_eq!(first.watermark, 3);
    }

    #[test]
    fn projection_refuses_events_after_terminal() {
        let mut projection = SessionProjection::new("s").unwrap();
        projection.apply(&opened()).unwrap();
        projection
            .apply(&SessionEvent::new(
                2,
                "terminal",
                SessionEventKind::Terminal {
                    terminal: TerminalState::completed("done"),
                },
            ))
            .unwrap();
        assert!(matches!(
            projection.apply(&SessionEvent::new(
                3,
                "late",
                SessionEventKind::Label {
                    key: "x".into(),
                    value: "y".into(),
                },
            )),
            Err(ProjectionError::AfterTerminal)
        ));
    }

    #[test]
    fn projection_refuses_gaps_and_invalid_actors_without_mutating() {
        let mut projection = SessionProjection::new("s").unwrap();
        let before = projection.clone();
        assert!(matches!(
            projection.apply(&SessionEvent::new(
                2,
                "actor",
                SessionEventKind::Label {
                    key: "x".into(),
                    value: "y".into(),
                },
            )),
            Err(ProjectionError::NonMonotonicSequence {
                expected: 1,
                current: 2
            })
        ));
        assert_eq!(projection, before);

        assert!(matches!(
            projection.apply(&SessionEvent::new(
                1,
                "",
                SessionEventKind::Opened {
                    surface: "test".into(),
                    max_active_jobs: 1,
                    max_director_depth: 1,
                },
            )),
            Err(ProjectionError::Rejected { kind: "event", .. })
        ));
        assert_eq!(projection, before);
    }

    #[test]
    fn projection_refuses_sequence_overflow_instead_of_reusing_the_last_event() {
        let mut projection = SessionProjection::new("s").unwrap();
        projection.watermark = u64::MAX;
        assert!(matches!(
            projection.apply(&SessionEvent::new(
                u64::MAX,
                "actor",
                SessionEventKind::Label {
                    key: "x".into(),
                    value: "y".into(),
                },
            )),
            Err(ProjectionError::SequenceOverflow)
        ));
    }
}
