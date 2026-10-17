//! Per-tool microcompaction: stale outputs of tools that declared themselves
//! clearable are replaced by stubs before a full compaction is needed.

use hearth_agent_context::{
    ClearPolicy, ContextConfig, ContextManager, MicrocompactionPolicy, OutputPart, RestoreHint,
    TranscriptItem, MICROCOMPACTED_OUTPUT_PREFIX,
};

fn lookup(name: &str) -> Option<ClearPolicy> {
    match name {
        "read" => Some(ClearPolicy {
            clearable: true,
            restore: RestoreHint::ReRun,
        }),
        "write" => Some(ClearPolicy {
            clearable: false,
            restore: RestoreHint::None,
        }),
        _ => None,
    }
}

fn big(tag: &str) -> String {
    format!("{tag}: {}", "x".repeat(2_000))
}

/// user turn 1 → read(c1) big, write(c2) big, unknown(c3) big → assistant →
/// user turn 2 → read(c4) big → assistant → user turn 3 → read(c5) big.
fn manager() -> ContextManager {
    let mut manager = ContextManager::new(ContextConfig::default());
    manager.record_items([
        TranscriptItem::user("turn 1"),
        TranscriptItem::ToolCall {
            call_id: "c1".into(),
            name: "read".into(),
            arguments: "{}".into(),
        },
        TranscriptItem::tool_output_text("c1", big("c1")),
        TranscriptItem::ToolCall {
            call_id: "c2".into(),
            name: "write".into(),
            arguments: "{}".into(),
        },
        TranscriptItem::tool_output_text("c2", big("c2")),
        TranscriptItem::ToolCall {
            call_id: "c3".into(),
            name: "mystery".into(),
            arguments: "{}".into(),
        },
        TranscriptItem::tool_output_text("c3", big("c3")),
        TranscriptItem::assistant("done 1"),
        TranscriptItem::user("turn 2"),
        TranscriptItem::ToolCall {
            call_id: "c4".into(),
            name: "read".into(),
            arguments: "{}".into(),
        },
        TranscriptItem::tool_output_text("c4", big("c4")),
        TranscriptItem::assistant("done 2"),
        TranscriptItem::user("turn 3"),
        TranscriptItem::ToolCall {
            call_id: "c5".into(),
            name: "read".into(),
            arguments: "{}".into(),
        },
        TranscriptItem::tool_output_text("c5", big("c5")),
    ]);
    manager
}

fn output_text(manager: &ContextManager, call_id: &str) -> String {
    manager
        .items()
        .iter()
        .find_map(|item| match item {
            TranscriptItem::ToolOutput { call_id: id, parts } if id == call_id => Some(
                parts
                    .iter()
                    .filter_map(|part| match part {
                        OutputPart::Text { text } => Some(text.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => None,
        })
        .expect("output present")
}

#[test]
fn microcompaction_clears_only_clearable_tool_outputs() {
    let mut manager = manager();
    let policy = MicrocompactionPolicy {
        min_age_turns: 1,
        min_output_bytes: 512,
    };
    let plan = manager.plan_microcompaction(&policy, lookup);
    let ids: Vec<&str> = plan.cleared.iter().map(|c| c.call_id.as_str()).collect();
    assert_eq!(ids, ["c1", "c4"], "only declared-clearable, aged outputs");
    let receipt = manager.apply_microcompaction(&plan);
    assert_eq!(receipt.cleared.len(), 2);
    assert!(receipt.estimated_tokens_after < receipt.estimated_tokens_before);
    assert!(output_text(&manager, "c1").starts_with(MICROCOMPACTED_OUTPUT_PREFIX));
    assert!(
        output_text(&manager, "c2").starts_with("c2:"),
        "write is pinned"
    );
    assert!(
        output_text(&manager, "c3").starts_with("c3:"),
        "undeclared is never cleared"
    );
    assert_eq!(manager.cleared_outputs().len(), 2);
}

#[test]
fn a_cleared_output_leaves_a_stub_naming_call_tool_bytes_and_restore() {
    let mut manager = manager();
    let plan = manager.plan_microcompaction(
        &MicrocompactionPolicy {
            min_age_turns: 1,
            min_output_bytes: 1,
        },
        lookup,
    );
    manager.apply_microcompaction(&plan);
    let stub = output_text(&manager, "c1");
    assert!(stub.contains("call_id=c1"));
    assert!(stub.contains("tool=read"));
    assert!(stub.contains(&format!("bytes={}", big("c1").len())));
    assert!(stub.contains("restore=re_run"));
    // A stub is never re-selected.
    let again = manager.plan_microcompaction(
        &MicrocompactionPolicy {
            min_age_turns: 1,
            min_output_bytes: 1,
        },
        lookup,
    );
    assert!(again.cleared.is_empty());
}

#[test]
fn microcompaction_never_touches_the_newest_n_turns() {
    let manager = manager();
    let recent_two = manager.plan_microcompaction(
        &MicrocompactionPolicy {
            min_age_turns: 2,
            min_output_bytes: 1,
        },
        lookup,
    );
    let ids: Vec<&str> = recent_two
        .cleared
        .iter()
        .map(|c| c.call_id.as_str())
        .collect();
    assert_eq!(
        ids,
        ["c1"],
        "c4 is inside the newest two turns, c5 is current"
    );
    let nothing_old_enough = manager.plan_microcompaction(
        &MicrocompactionPolicy {
            min_age_turns: 3,
            min_output_bytes: 1,
        },
        lookup,
    );
    assert!(nothing_old_enough.cleared.is_empty());
    let too_small = manager.plan_microcompaction(
        &MicrocompactionPolicy {
            min_age_turns: 1,
            min_output_bytes: 10_000,
        },
        lookup,
    );
    assert!(too_small.cleared.is_empty());
}

#[test]
fn restore_puts_back_only_a_cleared_output() {
    let mut manager = manager();
    let plan = manager.plan_microcompaction(
        &MicrocompactionPolicy {
            min_age_turns: 1,
            min_output_bytes: 1,
        },
        lookup,
    );
    manager.apply_microcompaction(&plan);
    assert!(
        manager
            .restore_cleared(
                "c2",
                vec![OutputPart::Text {
                    text: "overwrite".into()
                }]
            )
            .is_err(),
        "a live output is never overwritten by a restore"
    );
    let restored = manager
        .restore_cleared(
            "c1",
            vec![OutputPart::Text {
                text: "c1: restored".into(),
            }],
        )
        .unwrap();
    assert_eq!(restored.call_id, "c1");
    assert_eq!(restored.restore, RestoreHint::ReRun);
    assert_eq!(output_text(&manager, "c1"), "c1: restored");
    assert_eq!(manager.cleared_outputs().len(), 1);
    assert!(
        manager.restore_cleared("c1", vec![]).is_err(),
        "restored once"
    );
}
