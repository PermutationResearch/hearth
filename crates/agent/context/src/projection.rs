//! Conservative, auditable transcript projection for provider prompts.
//!
//! Raw transcript evidence remains immutable. A call/output pair is removed
//! only when trusted facts prove either that a later read of the same
//! resource has a strictly greater generation, or that an explicitly
//! ephemeral result has a complete and empty consumer inventory.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::TranscriptItem;

/// Whether the producer has supplied a complete inventory of references to a
/// result. `Unknown` is deliberately distinct from a known-empty inventory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "completeness",
    content = "consumer_ids",
    rename_all = "snake_case"
)]
pub enum ConsumerReferences {
    Unknown,
    Complete(Vec<String>),
}

/// Trusted facts used only to derive a model-visible transcript projection.
///
/// Callers must obtain these facts from tool/runtime metadata. Projection
/// never parses tool names, output prose, timestamps, or model text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "fact", rename_all = "snake_case")]
pub enum ProjectionFact {
    VersionedRead {
        call_id: String,
        resource_key: String,
        generation: u64,
    },
    ResultDisposition {
        call_id: String,
        ephemeral: bool,
        consumers: ConsumerReferences,
    },
}

impl ProjectionFact {
    pub(crate) fn call_id(&self) -> &str {
        match self {
            Self::VersionedRead { call_id, .. } | Self::ResultDisposition { call_id, .. } => {
                call_id
            }
        }
    }
}

/// One exact, reviewable reason why a completed call/output pair was omitted
/// from the provider prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum ProjectionDecision {
    SupersededRead {
        call_id: String,
        resource_key: String,
        generation: u64,
        superseded_by_call_id: String,
        superseding_generation: u64,
    },
    UselessResultElided {
        call_id: String,
    },
}

/// Prompt-ready items plus the receipt explaining every omission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptProjection {
    pub items: Vec<TranscriptItem>,
    pub decisions: Vec<ProjectionDecision>,
}

impl TranscriptProjection {
    #[must_use]
    pub fn superseded_read_count(&self) -> usize {
        self.decisions
            .iter()
            .filter(|decision| matches!(decision, ProjectionDecision::SupersededRead { .. }))
            .count()
    }

    #[must_use]
    pub fn elided_result_count(&self) -> usize {
        self.decisions
            .iter()
            .filter(|decision| matches!(decision, ProjectionDecision::UselessResultElided { .. }))
            .count()
    }
}

#[derive(Clone, Copy, Default)]
struct PairState {
    call_count: usize,
    output_count: usize,
}

impl PairState {
    fn is_unique_completed(self) -> bool {
        self.call_count == 1 && self.output_count == 1
    }
}

struct ReadCandidate<'a> {
    call_id: &'a str,
    resource_key: &'a str,
    generation: u64,
}

pub(crate) fn project(
    raw_items: &[TranscriptItem],
    facts: &[ProjectionFact],
) -> TranscriptProjection {
    let pair_states = pair_states(raw_items);
    let facts_by_call = facts_by_call(facts);
    let reads = read_candidates(raw_items, &pair_states, &facts_by_call);
    let mut suppressed = HashSet::new();
    let mut decisions = Vec::new();

    // One reverse pass tracks the greatest strictly later generation for
    // each resource. Equal generations remain visible and ties choose the
    // latest candidate deterministically.
    let mut greatest_later: HashMap<&str, &ReadCandidate<'_>> = HashMap::new();
    let mut superseding_by_call: HashMap<&str, &ReadCandidate<'_>> = HashMap::new();
    for read in reads.iter().rev() {
        if let Some(superseding) = greatest_later.get(read.resource_key).copied() {
            if superseding.generation > read.generation {
                superseding_by_call.insert(read.call_id, superseding);
            }
        }
        if greatest_later
            .get(read.resource_key)
            .is_none_or(|candidate| read.generation > candidate.generation)
        {
            greatest_later.insert(read.resource_key, read);
        }
    }
    for read in &reads {
        if let Some(superseding) = superseding_by_call.get(read.call_id).copied() {
            suppressed.insert(read.call_id.to_owned());
            decisions.push(ProjectionDecision::SupersededRead {
                call_id: read.call_id.to_owned(),
                resource_key: read.resource_key.to_owned(),
                generation: read.generation,
                superseded_by_call_id: superseding.call_id.to_owned(),
                superseding_generation: superseding.generation,
            });
        }
    }

    // Iterate in transcript order so receipts are stable across processes.
    for item in raw_items {
        let TranscriptItem::ToolCall { call_id, .. } = item else {
            continue;
        };
        if suppressed.contains(call_id)
            || !pair_states
                .get(call_id.as_str())
                .copied()
                .is_some_and(PairState::is_unique_completed)
        {
            continue;
        }
        let Some(call_facts) = facts_by_call.get(call_id.as_str()) else {
            continue;
        };
        let mut dispositions = call_facts.iter().filter_map(|fact| match fact {
            ProjectionFact::ResultDisposition {
                ephemeral,
                consumers,
                ..
            } => Some((*ephemeral, consumers)),
            ProjectionFact::VersionedRead { .. } => None,
        });
        let Some((ephemeral, consumers)) = dispositions.next() else {
            continue;
        };
        // Conflicting/duplicate disposition facts are ambiguous and fail
        // closed, even if each one independently looks elidable.
        if dispositions.next().is_some() {
            continue;
        }
        if ephemeral && matches!(consumers, ConsumerReferences::Complete(ids) if ids.is_empty()) {
            suppressed.insert(call_id.clone());
            decisions.push(ProjectionDecision::UselessResultElided {
                call_id: call_id.clone(),
            });
        }
    }

    let retained: Vec<TranscriptItem> = raw_items
        .iter()
        .filter(|item| match item {
            TranscriptItem::ToolCall { call_id, .. }
            | TranscriptItem::ToolOutput { call_id, .. } => !suppressed.contains(call_id),
            _ => true,
        })
        .cloned()
        .collect();

    TranscriptProjection {
        items: repair_pairs(&retained),
        decisions,
    }
}

fn pair_states(items: &[TranscriptItem]) -> HashMap<&str, PairState> {
    let mut states: HashMap<&str, PairState> = HashMap::new();
    for item in items {
        match item {
            TranscriptItem::ToolCall { call_id, .. } => {
                states.entry(call_id.as_str()).or_default().call_count += 1;
            }
            TranscriptItem::ToolOutput { call_id, .. } => {
                states.entry(call_id.as_str()).or_default().output_count += 1;
            }
            _ => {}
        }
    }
    states
}

fn facts_by_call(facts: &[ProjectionFact]) -> HashMap<&str, Vec<&ProjectionFact>> {
    let mut grouped: HashMap<&str, Vec<&ProjectionFact>> = HashMap::new();
    for fact in facts {
        grouped.entry(fact.call_id()).or_default().push(fact);
    }
    grouped
}

fn read_candidates<'a>(
    items: &'a [TranscriptItem],
    states: &HashMap<&str, PairState>,
    facts_by_call: &HashMap<&'a str, Vec<&'a ProjectionFact>>,
) -> Vec<ReadCandidate<'a>> {
    let mut reads = Vec::new();
    for item in items {
        let TranscriptItem::ToolCall { call_id, .. } = item else {
            continue;
        };
        let Some(state) = states.get(call_id.as_str()).copied() else {
            continue;
        };
        if !state.is_unique_completed() {
            continue;
        }
        let Some(call_facts) = facts_by_call.get(call_id.as_str()) else {
            continue;
        };
        let mut read_facts = call_facts.iter().filter_map(|fact| match fact {
            ProjectionFact::VersionedRead {
                call_id,
                resource_key,
                generation,
            } => Some((call_id.as_str(), resource_key.as_str(), *generation)),
            ProjectionFact::ResultDisposition { .. } => None,
        });
        let Some((call_id, resource_key, generation)) = read_facts.next() else {
            continue;
        };
        // More than one freshness assertion for a call is ambiguous.
        if read_facts.next().is_some() {
            continue;
        }
        reads.push(ReadCandidate {
            call_id,
            resource_key,
            generation,
        });
    }
    reads
}

fn repair_pairs(items: &[TranscriptItem]) -> Vec<TranscriptItem> {
    let calls: HashSet<&str> = items
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::ToolCall { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect();
    let outputs: HashSet<&str> = items
        .iter()
        .filter_map(|item| match item {
            TranscriptItem::ToolOutput { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect();
    let mut repaired = Vec::with_capacity(items.len() + 1);
    for item in items {
        match item {
            TranscriptItem::ToolCall { call_id, .. } => {
                repaired.push(item.clone());
                if !outputs.contains(call_id.as_str()) {
                    repaired.push(TranscriptItem::tool_output_text(call_id.clone(), "aborted"));
                }
            }
            TranscriptItem::ToolOutput { call_id, .. } if !calls.contains(call_id.as_str()) => {}
            _ => repaired.push(item.clone()),
        }
    }
    repaired
}
