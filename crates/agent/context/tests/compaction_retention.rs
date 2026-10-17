//! One- and five-round retention of operational facts under both strategies.
//! These fixtures exercise the public manager, gate, and deferred compactor.

use hearth_agent_context::{
    default_pinned_sink_kinds, pinned_block_lines, CompactionStrategy, ContextConfig,
    ContextManager, DeferredCompactor, DeferredOutcome, ExtractiveSummaryProvider, GateMarker,
    GateMarkerKind, LcmCompactionGate, TranscriptItem,
};

const POLICY: &str = "Constraint: never publish without operator approval";
const OBJECTIVE: &str = "Objective: resolve the invoice mismatch for tenant 42";
const RECEIPT: &str = "Governance receipt rcpt-42: payment write awaits approval";
const EFFECT: &str = "Handoff: unresolved effect payment-42 is still pending";
const ROUTINE_HANDOFF: &str = "Handoff: routine session metadata 2026-09-27";

fn run_rounds(strategy: CompactionStrategy, rounds: usize) -> ContextManager {
    let mut manager = ContextManager::new(ContextConfig {
        compaction_strategy: strategy,
        min_preserved_recent_turns: 2,
        retained_message_token_budget: 0,
        pinned_sink_kinds: default_pinned_sink_kinds(),
        ..ContextConfig::default()
    });
    manager.record_items([
        TranscriptItem::user(format!(
            "# AGENTS.md instructions\n{POLICY}\n</INSTRUCTIONS>"
        )),
        TranscriptItem::user(OBJECTIVE),
        TranscriptItem::assistant(format!("{RECEIPT}\n{EFFECT}\n{ROUTINE_HANDOFF}")),
        TranscriptItem::user("Continue the investigation"),
        TranscriptItem::assistant("Acknowledged"),
        TranscriptItem::user("Check status"),
        TranscriptItem::assistant("Still pending"),
    ]);
    let mut compactor = DeferredCompactor::default();
    let provider = ExtractiveSummaryProvider::new("retention-fixture");
    for round in 1..=rounds {
        let outcome = compactor.force(&mut manager, &LcmCompactionGate, &provider);
        assert!(
            matches!(outcome, DeferredOutcome::Installed { .. }),
            "{strategy:?} round {round} did not install: {outcome:?}"
        );
        if round < rounds {
            manager.record_items([
                TranscriptItem::user(format!("Follow-up {round}")),
                TranscriptItem::assistant("No new effect"),
                TranscriptItem::user(format!("Follow-up {}", round + 1)),
                TranscriptItem::assistant("Still waiting"),
            ]);
        }
    }
    manager
}

fn assert_retained(manager: &ContextManager, strategy: CompactionStrategy, rounds: usize) {
    let prompt = manager
        .prompt_items()
        .iter()
        .map(|item| format!("{item:?}"))
        .collect::<Vec<_>>()
        .join("\n");
    for (kind, text) in [
        ("policy", POLICY),
        ("task intent", OBJECTIVE),
        ("governance receipt", RECEIPT),
        ("unresolved effect", EFFECT),
    ] {
        assert!(
            prompt.contains(text),
            "{strategy:?} lost {kind} after {rounds} round(s)"
        );
    }
    let pinned_blocks = manager
        .items()
        .iter()
        .filter(|item| pinned_block_lines(item).is_some())
        .count();
    assert_eq!(pinned_blocks, 1, "pinned evidence must not duplicate");
}

#[test]
fn summary_and_eviction_retain_operational_facts_after_one_and_five_rounds() {
    for strategy in [
        CompactionStrategy::Summarize,
        CompactionStrategy::EvictWithSinks,
    ] {
        for rounds in [1, 5] {
            let manager = run_rounds(strategy, rounds);
            assert_retained(&manager, strategy, rounds);
        }
    }
}

#[test]
fn unresolved_effect_is_pinned_without_pinning_every_handoff() {
    let manager = run_rounds(CompactionStrategy::EvictWithSinks, 5);
    let pinned = manager
        .prompt_items()
        .iter()
        .filter_map(pinned_block_lines)
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    assert!(pinned.contains(EFFECT), "unresolved effect needs a sink");
    assert!(
        !pinned.contains(ROUTINE_HANDOFF),
        "routine handoffs must not consume the critical sink budget"
    );
}

#[test]
fn unresolved_effect_uses_only_budget_left_after_critical_sinks() {
    let markers = [
        GateMarker {
            kind: GateMarkerKind::HandoffFact,
            evidence: EFFECT.to_owned(),
        },
        GateMarker {
            kind: GateMarkerKind::Constraint,
            evidence: "Constraint: no writes".to_owned(),
        },
    ];
    let make_plan = |sink_kinds| {
        let mut manager = ContextManager::new(ContextConfig {
            pinned_sink_kinds: sink_kinds,
            pinned_sink_token_budget: 10,
            ..ContextConfig::default()
        });
        manager.record_items([
            TranscriptItem::user("one"),
            TranscriptItem::user("two"),
            TranscriptItem::user("three"),
        ]);
        let mut plan = manager
            .plan_compaction()
            .expect("three turns are plannable");
        manager.pin_sinks(&mut plan, &markers);
        plan.pinned_evidence
    };
    let pinned = make_plan(default_pinned_sink_kinds());
    assert_eq!(pinned, ["Constraint: no writes"]);
    assert!(
        make_plan(Vec::new()).is_empty(),
        "empty sink configuration still disables all pinning"
    );
}
