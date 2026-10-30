//! Behavioral tests: ported budgeting mechanics plus the gate-controlled
//! compaction contract (fail closed, receipts, untouched history on refusal).

use hearth_agent_context::{
    CompactionGate, ContextConfig, ContextError, ContextManager, GateDecision, GateMarker,
    GateMarkerKind, GateProposal, MessageRole, OutputPart, TranscriptItem,
    CONTEXT_WINDOW_TRUNCATED_OUTPUT_MESSAGE,
};

fn manager() -> ContextManager {
    ContextManager::new(ContextConfig::default())
}

struct ScriptedGate {
    admit: bool,
}

impl CompactionGate for ScriptedGate {
    fn admit(&self, _markers: &[GateMarker], proposal: &GateProposal) -> GateDecision {
        GateDecision {
            admitted: self.admit,
            refusal_reason: (!self.admit).then(|| "critical markers lost".to_owned()),
            receipt: serde_json::json!({
                "summarized_items": proposal.summarized_items,
                "rollback_pointer": proposal.rollback_pointer,
            }),
        }
    }
}

#[test]
fn tool_output_text_is_capped_at_record_time_with_receipts() {
    let mut manager = manager();
    manager.record_items([TranscriptItem::ToolOutput {
        call_id: "c1".into(),
        parts: vec![
            OutputPart::Text {
                text: "x".repeat(48_004),
            },
            OutputPart::Image {
                data_url: "data:image/png;base64,a".into(),
            },
            OutputPart::Text {
                text: "omitted".into(),
            },
        ],
    }]);
    let TranscriptItem::ToolOutput { parts, .. } = &manager.items()[0] else {
        panic!("expected tool output")
    };
    assert!(matches!(&parts[0], OutputPart::Text { text } if text.contains("tokens truncated")));
    assert!(matches!(&parts[1], OutputPart::Image { .. }));
    assert!(matches!(&parts[2], OutputPart::Text { text } if text == "[omitted 1 text items ...]"));
}

#[test]
fn over_window_history_rewrites_trailing_tool_outputs() {
    let mut manager = ContextManager::new(ContextConfig {
        context_window_tokens: 1_000,
        tool_output_token_limit: 100_000,
        ..ContextConfig::default()
    });
    manager.record_items([
        TranscriptItem::user("keep me"),
        TranscriptItem::tool_output_text("c1", "y".repeat(8_000)),
        TranscriptItem::tool_output_text("c2", "z".repeat(8_000)),
    ]);
    let rewritten = manager.trim_tool_outputs_to_fit_window();
    assert!(rewritten >= 1, "expected at least one rewrite");
    // The newest output is rewritten first.
    let TranscriptItem::ToolOutput { parts, .. } = manager.items().last().unwrap() else {
        panic!("expected tool output")
    };
    assert!(
        matches!(&parts[0], OutputPart::Text { text } if text == CONTEXT_WINDOW_TRUNCATED_OUTPUT_MESSAGE)
    );
    // The user message is untouched.
    assert!(matches!(
        &manager.items()[0],
        TranscriptItem::Message { role: MessageRole::User, content, .. } if content == "keep me"
    ));
}

#[test]
fn over_window_trim_stops_at_the_first_non_tool_item() {
    let mut manager = ContextManager::new(ContextConfig {
        context_window_tokens: 1_000,
        tool_output_token_limit: 100_000,
        ..ContextConfig::default()
    });
    manager.record_items([
        TranscriptItem::tool_output_text("old", "o".repeat(8_000)),
        TranscriptItem::user("new turn"),
        TranscriptItem::tool_output_text("new", "n".repeat(8_000)),
    ]);

    assert_eq!(manager.trim_tool_outputs_to_fit_window(), 1);
    assert!(matches!(
        &manager.items()[0],
        TranscriptItem::ToolOutput { parts, .. }
            if matches!(&parts[0], OutputPart::Text { text } if text.starts_with('o'))
    ));
    assert!(matches!(
        &manager.items()[2],
        TranscriptItem::ToolOutput { parts, .. }
            if matches!(&parts[0], OutputPart::Text { text } if text == CONTEXT_WINDOW_TRUNCATED_OUTPUT_MESSAGE)
    ));
}

#[test]
fn prompt_repair_synthesizes_aborted_outputs_and_drops_orphans() {
    let mut manager = manager();
    manager.record_items([
        TranscriptItem::ToolCall {
            call_id: "missing".into(),
            name: "exec".into(),
            arguments: "{}".into(),
        },
        TranscriptItem::tool_output_text("orphan", "unused"),
    ]);
    let prompt = manager.prompt_items();
    // Raw history is unmutated.
    assert_eq!(manager.items().len(), 2);
    assert_eq!(prompt.len(), 2);
    assert!(matches!(
        &prompt[1],
        TranscriptItem::ToolOutput { call_id, parts }
            if call_id == "missing"
                && matches!(&parts[0], OutputPart::Text { text } if text == "aborted")
    ));
}

#[test]
fn contextual_messages_require_both_markers_case_insensitively() {
    let manager = manager();
    assert!(manager.is_contextual_user_message(&TranscriptItem::user(
        "  # agents.md instructions\n\nnew\n</instructions>\n"
    )));
    assert!(manager.is_contextual_user_message(&TranscriptItem::user(
        "<environment_context>\n<cwd>/w</cwd>\n</environment_context>"
    )));
    assert!(!manager
        .is_contextual_user_message(&TranscriptItem::user("# AGENTS.md instructions are useful")));
    assert!(
        !manager.is_contextual_user_message(&TranscriptItem::assistant(
            "<environment_context></environment_context>"
        ))
    );
}

fn conversation() -> Vec<TranscriptItem> {
    vec![
        TranscriptItem::user("<environment_context>\n<cwd>/w</cwd>\n</environment_context>"),
        TranscriptItem::user("turn one"),
        TranscriptItem::assistant("answer one"),
        TranscriptItem::user("turn two"),
        TranscriptItem::assistant("answer two"),
        TranscriptItem::user("turn three"),
        TranscriptItem::assistant("answer three"),
        TranscriptItem::user("turn four"),
        TranscriptItem::assistant("answer four"),
    ]
}

#[test]
fn plan_preserves_recent_turns_and_reinjects_context() {
    let mut manager = manager();
    manager.record_items(conversation());
    let plan = manager.plan_compaction().expect("plan");
    assert_eq!(plan.preserved_recent_turns, 2);
    // Recent window starts at "turn three" (2 preserved turns).
    assert!(matches!(
        &plan.recent[0],
        TranscriptItem::Message { content, .. } if content == "turn three"
    ));
    // The contextual environment message is re-injected, not treated as a turn.
    assert_eq!(plan.canonical_context.len(), 1);
    // Retained turns are the summarized window's user messages.
    assert!(plan.retained.iter().all(|item| matches!(
        item,
        TranscriptItem::Message {
            role: MessageRole::User,
            ..
        }
    )));
}

#[test]
fn plan_refuses_when_too_few_turns_to_preserve() {
    let mut manager = manager();
    manager.record_items([
        TranscriptItem::user("only turn"),
        TranscriptItem::assistant("answer"),
    ]);
    assert!(manager.plan_compaction().is_none());
}

#[test]
fn compaction_can_preserve_zero_recent_turns() {
    let mut manager = ContextManager::new(ContextConfig {
        min_preserved_recent_turns: 0,
        ..ContextConfig::default()
    });
    let history = [
        TranscriptItem::user("only turn"),
        TranscriptItem::assistant("answer"),
    ];
    manager.record_items(history.clone());
    let plan = manager
        .plan_compaction()
        .expect("the complete turn can be summarized");
    assert_eq!(plan.preserved_recent_turns, 0);
    assert_eq!(plan.summarized, history);
    assert!(plan.recent.is_empty());
}

#[test]
fn admitted_compaction_installs_summary_and_returns_receipt() {
    let mut manager = manager();
    manager.record_items(conversation());
    let plan = manager.plan_compaction().expect("plan");
    let markers = [GateMarker {
        kind: GateMarkerKind::TaskObjective,
        evidence: "turn one".into(),
    }];
    let proposal = GateProposal {
        summary: "Turns one and two: user asked, assistant answered (turn one).".into(),
        preserved_recent_turns: plan.preserved_recent_turns,
        summarized_items: plan.summarized.len(),
        rollback_pointer: "leaf-42".into(),
    };
    let decision = ScriptedGate { admit: true }.admit(&markers, &proposal);
    let receipt = manager
        .apply_compaction(&plan, &proposal.summary, decision)
        .expect("admitted");
    assert!(receipt.items_after < receipt.items_before);
    assert_eq!(receipt.preserved_recent_turns, 2);
    assert_eq!(receipt.gate.receipt["rollback_pointer"], "leaf-42");
    // Installed order: retained users, canonical context, summary, recent.
    let items = manager.items();
    assert!(items
        .iter()
        .any(|item| matches!(item, TranscriptItem::Compaction { .. })));
    let compaction_index = items
        .iter()
        .position(|item| matches!(item, TranscriptItem::Compaction { .. }))
        .unwrap();
    assert!(matches!(
        &items[compaction_index + 1],
        TranscriptItem::Message { content, .. } if content == "turn three"
    ));
}

#[test]
fn refused_compaction_leaves_history_completely_untouched() {
    let mut manager = manager();
    manager.record_items(conversation());
    let before = manager.items().to_vec();
    let plan = manager.plan_compaction().expect("plan");
    let decision = ScriptedGate { admit: false }.admit(
        &[],
        &GateProposal {
            summary: "lossy".into(),
            preserved_recent_turns: plan.preserved_recent_turns,
            summarized_items: plan.summarized.len(),
            rollback_pointer: "leaf-1".into(),
        },
    );
    let outcome = manager.apply_compaction(&plan, "lossy", decision);
    assert!(matches!(
        outcome,
        Err(ContextError::CompactionRefused { ref reason }) if reason == "critical markers lost"
    ));
    assert_eq!(manager.items(), before.as_slice());
}

#[test]
fn retained_messages_respect_the_token_budget_newest_first() {
    let mut manager = ContextManager::new(ContextConfig {
        retained_message_token_budget: 30,
        ..ContextConfig::default()
    });
    let mut items = vec![];
    for index in 0..6 {
        items.push(TranscriptItem::user(format!(
            "turn {index} {}",
            "pad".repeat(20)
        )));
        items.push(TranscriptItem::assistant("ok"));
    }
    manager.record_items(items);
    let plan = manager.plan_compaction().expect("plan");
    let retained_tokens: usize = plan
        .retained
        .iter()
        .map(|item| match item {
            TranscriptItem::Message { content, .. } => content.len().div_ceil(4),
            _ => 0,
        })
        .sum();
    // Ported semantics: content is capped at the budget, but the straddling
    // message's `…N tokens truncated…` receipt rides on top (upstream
    // behavior). Allow the receipt overhead, nothing more.
    let receipt_allowance = "…99 tokens truncated…".len().div_ceil(4);
    assert!(
        retained_tokens <= 30 + receipt_allowance,
        "budget exceeded beyond receipt overhead: {retained_tokens}"
    );
    // The straddling message carries the explicit truncation receipt.
    assert!(plan.retained.iter().any(|item| matches!(
        item,
        TranscriptItem::Message { content, .. } if content.contains("tokens truncated")
    )));
    // Newest retained message survives; oldest are dropped.
    assert!(plan.retained.iter().any(|item| matches!(
        item,
        TranscriptItem::Message { content, .. } if content.starts_with("turn 3")
    )));
}

#[test]
fn active_tokens_combine_reported_total_with_local_tail() {
    let mut manager = manager();
    manager.record_items([TranscriptItem::user("hello")]);
    // No report yet: pure estimate, small but nonzero.
    let estimated = manager.active_context_tokens();
    assert!(estimated > 0 && estimated < 100);
    manager.record_items([TranscriptItem::assistant("hi")]);
    manager.update_reported_tokens(Some(5_000));
    // Tail after the assistant message is empty: reported total dominates.
    assert_eq!(manager.active_context_tokens(), 5_000);
    manager.record_items([TranscriptItem::tool_output_text("c", "t".repeat(4_000))]);
    let with_tail = manager.active_context_tokens();
    assert!(with_tail > 5_500, "local tail not counted: {with_tail}");
}

#[test]
fn should_compact_triggers_at_the_configured_percentage() {
    let mut manager = ContextManager::new(ContextConfig {
        context_window_tokens: 1_000,
        compact_at_percent: 90,
        ..ContextConfig::default()
    });
    manager.update_reported_tokens(Some(899));
    manager.record_items([TranscriptItem::assistant("boundary")]);
    assert!(!manager.should_compact());
    manager.update_reported_tokens(Some(900));
    assert!(manager.should_compact());
}

#[test]
fn gate_marker_kind_serde_names_match_the_lcm_contract() {
    // lcm::semantic_quality::MarkerKind uses these exact snake_case names;
    // the monolith gate adapter maps by serialized name.
    for (kind, expected) in [
        (GateMarkerKind::TaskObjective, "\"task_objective\""),
        (GateMarkerKind::FileReference, "\"file_reference\""),
        (GateMarkerKind::HashlineAnchor, "\"hashline_anchor\""),
        (GateMarkerKind::Decision, "\"decision\""),
        (GateMarkerKind::Constraint, "\"constraint\""),
        (GateMarkerKind::ToolResult, "\"tool_result\""),
        (GateMarkerKind::GovernanceReceipt, "\"governance_receipt\""),
        (GateMarkerKind::Approval, "\"approval\""),
        (GateMarkerKind::HandoffFact, "\"handoff_fact\""),
        (GateMarkerKind::Interruption, "\"interruption\""),
        (GateMarkerKind::TruncationReceipt, "\"truncation_receipt\""),
    ] {
        assert_eq!(serde_json::to_string(&kind).unwrap(), expected);
    }
    assert!(
        hearth_agent_context::default_pinned_sink_kinds().contains(&GateMarkerKind::HashlineAnchor)
    );
}

#[test]
fn every_critical_marker_maps_to_a_default_pinned_gate_kind() {
    // The gate adapters convert MarkerKind -> GateMarkerKind by serde name with
    // `.expect`, so a kind added to one enum and not the other is a runtime
    // panic, and a critical kind that is not pinned can be evicted.
    let pinned = hearth_agent_context::default_pinned_sink_kinds();
    for kind in hearth_agent_context::semantic_quality::CRITICAL_MARKERS {
        let name = serde_json::to_value(kind).unwrap();
        let gate: GateMarkerKind = serde_json::from_value(name.clone())
            .unwrap_or_else(|_| panic!("{name} has no GateMarkerKind"));
        assert!(
            pinned.contains(&gate),
            "{name} is critical but not pinned by default"
        );
    }
}

#[test]
fn five_compaction_rounds_preserve_policy_context_and_require_policy_in_each_summary() {
    let mut manager = manager();
    manager.record_items([
        TranscriptItem::user(
            "# AGENTS.md instructions\nPOLICY: never bypass approval receipts\n</INSTRUCTIONS>",
        ),
        TranscriptItem::user("turn zero"),
        TranscriptItem::assistant("answer zero"),
        TranscriptItem::user("turn one"),
        TranscriptItem::assistant("answer one"),
        TranscriptItem::user("turn two"),
        TranscriptItem::assistant("answer two"),
    ]);

    for round in 1..=5 {
        let plan = manager
            .plan_compaction()
            .expect("each round is compactable");
        let summary = format!(
            "round {round}; POLICY: never bypass approval receipts; prior constraints retained"
        );
        let decision = GateDecision {
            admitted: summary.contains("POLICY: never bypass approval receipts"),
            refusal_reason: None,
            receipt: serde_json::json!({"round": round, "policy_retained": true}),
        };
        manager
            .apply_compaction(&plan, &summary, decision)
            .expect("policy-preserving compaction");
        assert!(manager.items().iter().any(|item| matches!(
            item,
            TranscriptItem::Message { role: MessageRole::User, content, .. }
                if content.contains("POLICY: never bypass approval receipts")
        )));
        assert!(manager.items().iter().any(|item| matches!(
            item,
            TranscriptItem::Compaction { summary }
                if summary.contains("POLICY: never bypass approval receipts")
        )));
        manager.record_items([
            TranscriptItem::user(format!("round {round} new turn a")),
            TranscriptItem::assistant("answer a"),
            TranscriptItem::user(format!("round {round} new turn b")),
            TranscriptItem::assistant("answer b"),
        ]);
    }
}
