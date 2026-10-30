//! Shared semantic transcript blocks and their formal lifecycle invariants.
//!
//! Renderers consume this model; they do not become authorities. A block may
//! be patched only while Active and only when it is explicitly mutable.
//! Finalize and Commit are separate journal events so replay can prove that
//! history was committed exactly once.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const TRANSCRIPT_SCHEMA_V1: &str = "hsm.agent.transcript.v1";

#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct BlockId(String);

impl BlockId {
    pub fn new(value: impl Into<String>) -> Result<Self, TranscriptError> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 256
            || !value.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':')
            })
        {
            return Err(TranscriptError::InvalidId);
        }
        Ok(Self(value))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for BlockId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    System,
    User,
    Assistant,
    Tool,
    Diagnostic,
    Custom(String),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockState {
    Active,
    Finalized,
    Committed,
}

impl BlockState {
    #[must_use]
    pub const fn is_committed(self) -> bool {
        matches!(self, Self::Committed)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TranscriptBlock {
    pub id: BlockId,
    pub kind: BlockKind,
    pub content: String,
    pub mutable: bool,
    pub state: BlockState,
    pub ordinal: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TranscriptEventKind {
    Open {
        id: BlockId,
        block_kind: BlockKind,
        content: String,
        mutable: bool,
    },
    Patch {
        id: BlockId,
        content: String,
    },
    Finalize {
        id: BlockId,
    },
    Commit {
        id: BlockId,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TranscriptEvent {
    pub kind: TranscriptEventKind,
}

impl TranscriptEvent {
    #[must_use]
    pub fn open(
        id: BlockId,
        block_kind: BlockKind,
        content: impl Into<String>,
        mutable: bool,
    ) -> Self {
        Self {
            kind: TranscriptEventKind::Open {
                id,
                block_kind,
                content: content.into(),
                mutable,
            },
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Transcript {
    schema: String,
    blocks: BTreeMap<BlockId, TranscriptBlock>,
    order: Vec<BlockId>,
    #[serde(default)]
    history: Vec<TranscriptEventKind>,
}

impl Default for Transcript {
    fn default() -> Self {
        Self::new()
    }
}

impl Transcript {
    #[must_use]
    pub fn new() -> Self {
        Self {
            schema: TRANSCRIPT_SCHEMA_V1.to_owned(),
            blocks: BTreeMap::new(),
            order: Vec::new(),
            history: Vec::new(),
        }
    }

    #[must_use]
    pub fn schema(&self) -> &str {
        &self.schema
    }

    #[must_use]
    pub fn get(&self, id: &BlockId) -> Option<&TranscriptBlock> {
        self.blocks.get(id)
    }

    pub fn blocks(&self) -> impl Iterator<Item = &TranscriptBlock> {
        self.order.iter().filter_map(|id| self.blocks.get(id))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.order.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    #[must_use]
    pub fn committed(&self) -> Vec<&TranscriptBlock> {
        self.blocks()
            .filter(|block| block.state.is_committed())
            .collect()
    }

    #[must_use]
    pub fn history(&self) -> &[TranscriptEventKind] {
        &self.history
    }

    pub fn open(
        &mut self,
        id: BlockId,
        kind: BlockKind,
        content: impl Into<String>,
        mutable: bool,
    ) -> Result<TranscriptEvent, TranscriptError> {
        let event = TranscriptEvent::open(id, kind, content, mutable);
        self.apply(&event)?;
        Ok(event)
    }

    pub fn apply(&mut self, event: &TranscriptEvent) -> Result<(), TranscriptError> {
        match &event.kind {
            TranscriptEventKind::Open {
                id,
                block_kind,
                content,
                mutable,
            } => {
                if self.blocks.contains_key(id) {
                    return Err(TranscriptError::DuplicateBlock(id.clone()));
                }
                let ordinal = self.order.len() as u64 + 1;
                self.order.push(id.clone());
                self.blocks.insert(
                    id.clone(),
                    TranscriptBlock {
                        id: id.clone(),
                        kind: block_kind.clone(),
                        content: content.clone(),
                        mutable: *mutable,
                        state: BlockState::Active,
                        ordinal,
                    },
                );
            }
            TranscriptEventKind::Patch { id, content } => {
                let block = self
                    .blocks
                    .get_mut(id)
                    .ok_or_else(|| TranscriptError::UnknownBlock(id.clone()))?;
                if !block.mutable {
                    return Err(TranscriptError::ImmutableBlock(id.clone()));
                }
                if block.state != BlockState::Active {
                    return Err(TranscriptError::PatchAfterFinalize {
                        id: id.clone(),
                        state: block.state,
                    });
                }
                block.content = content.clone();
            }
            TranscriptEventKind::Finalize { id } => {
                let block = self
                    .blocks
                    .get_mut(id)
                    .ok_or_else(|| TranscriptError::UnknownBlock(id.clone()))?;
                if block.state != BlockState::Active {
                    return Err(TranscriptError::DuplicateFinalize(id.clone()));
                }
                block.state = BlockState::Finalized;
            }
            TranscriptEventKind::Commit { id } => {
                let block = self
                    .blocks
                    .get(id)
                    .ok_or_else(|| TranscriptError::UnknownBlock(id.clone()))?;
                if block.state != BlockState::Finalized {
                    return Err(TranscriptError::CommitBeforeFinalize {
                        id: id.clone(),
                        state: block.state,
                    });
                }
                if self.blocks().any(|other| {
                    other.state == BlockState::Committed && other.ordinal > block.ordinal
                }) {
                    return Err(TranscriptError::CommitOutOfOrder(id.clone()));
                }
                self.blocks.get_mut(id).expect("block was checked").state = BlockState::Committed;
            }
        }
        self.history.push(event.kind.clone());
        Ok(())
    }

    /// Replays the history retained by this in-memory instance. Hosts that
    /// reload a snapshot should call verify_transcript over the journal slice.
    #[must_use]
    pub fn verify(&self) -> TranscriptInvariantReport {
        verify_transcript(&self.history)
    }
}

pub const TRANSCRIPT_INVARIANTS: &[&str] = &[
    "block_ids_are_unique",
    "patches_only_mutable_active_blocks",
    "finalize_precedes_commit",
    "each_block_commits_at_most_once",
    "committed_history_is_append_ordered",
];

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TranscriptInvariantReport {
    pub schema: String,
    pub passed: bool,
    pub blocks_checked: usize,
    pub violations: Vec<TranscriptViolation>,
}

impl TranscriptInvariantReport {
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.passed
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "violation", rename_all = "snake_case")]
pub enum TranscriptViolation {
    InvalidEvent { detail: String },
    DuplicateCommit { id: String },
    CommitBeforeFinalize { id: String },
    PatchAfterFinalize { id: String },
    CommitOutOfOrder { id: String, previous_id: String },
}

/// Formal, deterministic replay check for the transcript block protocol.
#[must_use]
pub fn verify_transcript(events: &[TranscriptEventKind]) -> TranscriptInvariantReport {
    let mut transcript = Transcript::new();
    let mut violations = Vec::new();
    let mut last_committed: Option<(u64, String)> = None;
    for event in events {
        let duplicate_commit = match event {
            TranscriptEventKind::Commit { id } => transcript
                .get(id)
                .is_some_and(|block| block.state == BlockState::Committed),
            _ => false,
        };
        let before_finalize = match event {
            TranscriptEventKind::Commit { id } => transcript
                .get(id)
                .is_some_and(|block| block.state != BlockState::Finalized),
            _ => false,
        };
        let patched_after_finalize = match event {
            TranscriptEventKind::Patch { id, .. } => transcript
                .get(id)
                .is_some_and(|block| block.state != BlockState::Active),
            _ => false,
        };
        let committed_out_of_order = match event {
            TranscriptEventKind::Commit { id } => {
                let current = transcript.get(id).map(|block| block.ordinal);
                current
                    .zip(last_committed.as_ref())
                    .is_some_and(|(ordinal, (previous, _))| ordinal < *previous)
            }
            _ => false,
        };
        if duplicate_commit {
            if let TranscriptEventKind::Commit { id } = event {
                violations.push(TranscriptViolation::DuplicateCommit {
                    id: id.as_str().to_owned(),
                });
            }
            continue;
        }
        if before_finalize {
            if let TranscriptEventKind::Commit { id } = event {
                violations.push(TranscriptViolation::CommitBeforeFinalize {
                    id: id.as_str().to_owned(),
                });
            }
            continue;
        }
        if patched_after_finalize {
            if let TranscriptEventKind::Patch { id, .. } = event {
                violations.push(TranscriptViolation::PatchAfterFinalize {
                    id: id.as_str().to_owned(),
                });
            }
            continue;
        }
        if committed_out_of_order {
            if let TranscriptEventKind::Commit { id } = event {
                let previous_id = last_committed
                    .as_ref()
                    .map(|(_, previous_id)| previous_id.clone())
                    .unwrap_or_default();
                violations.push(TranscriptViolation::CommitOutOfOrder {
                    id: id.as_str().to_owned(),
                    previous_id,
                });
            }
            continue;
        }
        match transcript.apply(&TranscriptEvent {
            kind: event.clone(),
        }) {
            Ok(()) => update_last_committed(&mut last_committed, &transcript, event),
            Err(error) => {
                violations.push(TranscriptViolation::InvalidEvent {
                    detail: error.to_string(),
                });
            }
        }
    }
    TranscriptInvariantReport {
        schema: TRANSCRIPT_SCHEMA_V1.to_owned(),
        passed: violations.is_empty(),
        blocks_checked: transcript.len(),
        violations,
    }
}

fn update_last_committed(
    last_committed: &mut Option<(u64, String)>,
    transcript: &Transcript,
    event: &TranscriptEventKind,
) {
    let TranscriptEventKind::Commit { id } = event else {
        return;
    };
    if let Some(block) = transcript.get(id) {
        *last_committed = Some((block.ordinal, id.as_str().to_owned()));
    }
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum TranscriptError {
    #[error("block id is empty, oversized, or contains unsupported characters")]
    InvalidId,
    #[error("block {0} already exists")]
    DuplicateBlock(BlockId),
    #[error("block {0} is unknown")]
    UnknownBlock(BlockId),
    #[error("block {0} is append-only and cannot be patched")]
    ImmutableBlock(BlockId),
    #[error("block {id} was patched after it reached state {state:?}")]
    PatchAfterFinalize { id: BlockId, state: BlockState },
    #[error("block {0} was finalized more than once")]
    DuplicateFinalize(BlockId),
    #[error("block {id} cannot commit from state {state:?}")]
    CommitBeforeFinalize { id: BlockId, state: BlockState },
    #[error("block {0} cannot commit before a later committed block")]
    CommitOutOfOrder(BlockId),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(value: &str) -> BlockId {
        BlockId::new(value).unwrap()
    }

    #[test]
    fn mutable_block_has_active_finalized_committed_lifecycle() {
        let mut transcript = Transcript::new();
        transcript
            .open(id("assistant-1"), BlockKind::Assistant, "draft", true)
            .unwrap();
        transcript
            .apply(&TranscriptEvent {
                kind: TranscriptEventKind::Patch {
                    id: id("assistant-1"),
                    content: "final".into(),
                },
            })
            .unwrap();
        transcript
            .apply(&TranscriptEvent {
                kind: TranscriptEventKind::Finalize {
                    id: id("assistant-1"),
                },
            })
            .unwrap();
        transcript
            .apply(&TranscriptEvent {
                kind: TranscriptEventKind::Commit {
                    id: id("assistant-1"),
                },
            })
            .unwrap();
        assert_eq!(
            transcript.get(&id("assistant-1")).unwrap().state,
            BlockState::Committed
        );
        assert!(transcript.verify().is_valid());
    }

    #[test]
    fn formal_verifier_rejects_commit_before_finalize_and_duplicate_commit() {
        let events = vec![
            TranscriptEventKind::Open {
                id: id("tool-1"),
                block_kind: BlockKind::Tool,
                content: "x".into(),
                mutable: false,
            },
            TranscriptEventKind::Commit { id: id("tool-1") },
            TranscriptEventKind::Finalize { id: id("tool-1") },
            TranscriptEventKind::Commit { id: id("tool-1") },
            TranscriptEventKind::Commit { id: id("tool-1") },
        ];
        let report = verify_transcript(&events);
        assert!(!report.is_valid());
        assert_eq!(report.violations.len(), 2);
    }

    #[test]
    fn append_only_block_cannot_be_patched() {
        let mut transcript = Transcript::new();
        transcript
            .open(id("tool-2"), BlockKind::Tool, "immutable", false)
            .unwrap();
        assert!(matches!(
            transcript.apply(&TranscriptEvent {
                kind: TranscriptEventKind::Patch {
                    id: id("tool-2"),
                    content: "changed".into(),
                },
            }),
            Err(TranscriptError::ImmutableBlock(_))
        ));
    }

    #[test]
    fn serialized_transcript_retains_history_for_invariant_verification() {
        let mut transcript = Transcript::new();
        transcript
            .open(id("assistant-2"), BlockKind::Assistant, "draft", true)
            .unwrap();
        transcript
            .apply(&TranscriptEvent {
                kind: TranscriptEventKind::Finalize {
                    id: id("assistant-2"),
                },
            })
            .unwrap();
        transcript
            .apply(&TranscriptEvent {
                kind: TranscriptEventKind::Commit {
                    id: id("assistant-2"),
                },
            })
            .unwrap();
        let decoded: Transcript =
            serde_json::from_value(serde_json::to_value(&transcript).unwrap()).unwrap();
        assert_eq!(decoded.history(), transcript.history());
        assert!(decoded.verify().is_valid());
    }

    #[test]
    fn verifier_reports_commit_order_drift_without_losing_replay_state() {
        let events = vec![
            TranscriptEventKind::Open {
                id: id("first"),
                block_kind: BlockKind::Assistant,
                content: "one".into(),
                mutable: false,
            },
            TranscriptEventKind::Open {
                id: id("second"),
                block_kind: BlockKind::Assistant,
                content: "two".into(),
                mutable: false,
            },
            TranscriptEventKind::Finalize { id: id("first") },
            TranscriptEventKind::Finalize { id: id("second") },
            TranscriptEventKind::Commit { id: id("second") },
            TranscriptEventKind::Commit { id: id("first") },
        ];
        let report = verify_transcript(&events);
        assert!(!report.is_valid());
        assert!(report
            .violations
            .iter()
            .any(|violation| matches!(violation, TranscriptViolation::CommitOutOfOrder { .. })));
        assert_eq!(report.blocks_checked, 2);
    }

    #[test]
    fn invariant_report_is_transport_serializable() {
        let report = verify_transcript(&[]);
        let encoded = serde_json::to_value(&report).unwrap();
        let decoded: TranscriptInvariantReport = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, report);
        assert_eq!(decoded.schema, TRANSCRIPT_SCHEMA_V1);
    }
}
