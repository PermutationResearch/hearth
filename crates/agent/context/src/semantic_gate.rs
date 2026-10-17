//! Binds this crate's `CompactionGate` to the LCM semantic-quality admission
//! gate (adoption-plan Phase 3 integration). Company OS re-exports it as
//! `lcm::agent_context_gate::LcmCompactionGate`.
//!
//! The crate plans compactions and refuses to apply them without an admitted
//! decision; THIS is where that decision actually comes from. Marker kinds
//! map by serialized name (both sides pin them with tests), and the LCM
//! admission receipt — verdict, loss report, source ids, rollback leaf — is
//! carried into the crate's `GateDecision.receipt` verbatim so the
//! compaction receipt the agent stack emits contains the same evidence an
//! LCM governance receipt would.

use crate::manager::{CompactionGate, GateDecision, GateMarker, GateProposal};
use crate::semantic_quality::{admit_compaction, CompactionProposal, Marker, MarkerKind};

/// The LCM-backed admission gate for agent-stack compaction.
pub struct LcmCompactionGate;

fn to_lcm_marker(marker: &GateMarker) -> Marker {
    // Serde names are identical on both sides (pinned by tests in both
    // crates); round-tripping through JSON is the no-drift mapping.
    let kind: MarkerKind =
        serde_json::from_value(serde_json::to_value(marker.kind).expect("marker kind serializes"))
            .expect("marker kinds are name-compatible with lcm::semantic_quality");
    Marker {
        kind,
        evidence: marker.evidence.clone(),
    }
}

impl CompactionGate for LcmCompactionGate {
    fn admit(&self, markers: &[GateMarker], proposal: &GateProposal) -> GateDecision {
        let lcm_markers: Vec<Marker> = markers.iter().map(to_lcm_marker).collect();
        let lcm_proposal = CompactionProposal {
            summary: proposal.summary.clone(),
            // The agent stack has no LCM node ids; the summarized-window size
            // stands in as the source declaration. An empty window would be
            // refused by the gate's "no source ids" rule, which is correct:
            // a compaction that summarizes nothing has no business running.
            source_ids: (0..proposal.summarized_items)
                .map(|index| format!("agent-item-{index}"))
                .collect(),
            preserved_recent_turns: proposal.preserved_recent_turns,
            pre_compaction_leaf: proposal.rollback_pointer.clone(),
        };
        let admission = admit_compaction(&lcm_markers, &lcm_proposal);
        GateDecision {
            admitted: admission.admitted,
            refusal_reason: admission.refusal_reason.clone(),
            receipt: serde_json::to_value(&admission).unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        CompactionGate, ContextConfig, ContextManager, GateMarker, GateMarkerKind, GateProposal,
        TranscriptItem,
    };

    use super::LcmCompactionGate;

    fn conversation() -> Vec<TranscriptItem> {
        let mut items = Vec::new();
        for index in 0..5 {
            items.push(TranscriptItem::user(format!("turn {index}")));
            items.push(TranscriptItem::assistant(format!("answer {index}")));
        }
        items
    }

    fn proposal(summary: &str, plan: &crate::CompactionPlan) -> GateProposal {
        GateProposal {
            summary: summary.to_owned(),
            preserved_recent_turns: plan.preserved_recent_turns,
            summarized_items: plan.summarized.len(),
            rollback_pointer: "lcm-leaf-7".to_owned(),
        }
    }

    #[test]
    fn lcm_gate_admits_marker_preserving_summaries_end_to_end() {
        let mut manager = ContextManager::new(ContextConfig::default());
        manager.record_items(conversation());
        let plan = manager.plan_compaction().expect("plan");
        let markers = [GateMarker {
            kind: GateMarkerKind::Decision,
            evidence: "turn 1".into(),
        }];
        let proposal = proposal("Summary preserving turn 1 decision.", &plan);
        let decision = LcmCompactionGate.admit(&markers, &proposal);
        assert!(decision.admitted, "{:?}", decision.refusal_reason);
        // The LCM admission receipt travels into the compaction receipt.
        let receipt = manager
            .apply_compaction(&plan, &proposal.summary, decision)
            .expect("admitted");
        assert_eq!(receipt.gate.receipt["rollback_leaf"], "lcm-leaf-7");
        assert_eq!(receipt.gate.receipt["report"]["verdict"], "pass");
    }

    #[test]
    fn lcm_gate_refuses_when_critical_evidence_would_be_lost() {
        let mut manager = ContextManager::new(ContextConfig::default());
        manager.record_items(conversation());
        let before = manager.items().to_vec();
        let plan = manager.plan_compaction().expect("plan");
        let markers = [GateMarker {
            kind: GateMarkerKind::Constraint,
            evidence: "never delete the prod database".into(),
        }];
        // Summary omits the constraint: critical loss → Fail → refused.
        let proposal = proposal("A summary that forgot the constraint.", &plan);
        let decision = LcmCompactionGate.admit(&markers, &proposal);
        assert!(!decision.admitted);
        let outcome = manager.apply_compaction(&plan, &proposal.summary, decision);
        assert!(outcome.is_err());
        assert_eq!(manager.items(), before.as_slice());
    }

    #[test]
    fn lcm_gate_refuses_unscoreable_windows_and_missing_rollback() {
        let mut manager = ContextManager::new(ContextConfig::default());
        manager.record_items(conversation());
        let plan = manager.plan_compaction().expect("plan");
        // No markers → NotApplicable → refused (never a free pass).
        let no_markers = LcmCompactionGate.admit(
            &[],
            &GateProposal {
                summary: "s".into(),
                preserved_recent_turns: plan.preserved_recent_turns,
                summarized_items: plan.summarized.len(),
                rollback_pointer: "leaf".into(),
            },
        );
        assert!(!no_markers.admitted);
        // Missing rollback pointer → refused.
        let no_rollback = LcmCompactionGate.admit(
            &[GateMarker {
                kind: GateMarkerKind::Decision,
                evidence: "s".into(),
            }],
            &GateProposal {
                summary: "s".into(),
                preserved_recent_turns: plan.preserved_recent_turns,
                summarized_items: plan.summarized.len(),
                rollback_pointer: "  ".into(),
            },
        );
        assert!(!no_rollback.admitted);
    }
}
