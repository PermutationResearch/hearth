use hearth_agent_context::{
    ConsumerReferences, ContextConfig, ContextManager, GateDecision, ProjectionDecision,
    ProjectionFact, TranscriptItem,
};

fn call(call_id: &str, name: &str) -> TranscriptItem {
    TranscriptItem::ToolCall {
        call_id: call_id.to_owned(),
        name: name.to_owned(),
        arguments: "{}".to_owned(),
    }
}

fn output(call_id: &str, text: &str) -> TranscriptItem {
    TranscriptItem::tool_output_text(call_id, text)
}

fn read(call_id: &str, resource_key: &str, generation: u64) -> ProjectionFact {
    ProjectionFact::VersionedRead {
        call_id: call_id.to_owned(),
        resource_key: resource_key.to_owned(),
        generation,
    }
}

fn disposition(call_id: &str, ephemeral: bool, consumers: ConsumerReferences) -> ProjectionFact {
    ProjectionFact::ResultDisposition {
        call_id: call_id.to_owned(),
        ephemeral,
        consumers,
    }
}

#[test]
fn later_generation_supersedes_the_older_completed_read_pair() {
    let mut context = ContextManager::new(ContextConfig::default());
    context.record_items([
        TranscriptItem::user("inspect the account"),
        call("read-1", "read_account"),
        output("read-1", "generation one"),
        call("read-2", "read_account"),
        output("read-2", "generation two"),
    ]);
    context.record_projection_facts([
        read("read-1", "account:42", 1),
        read("read-2", "account:42", 2),
    ]);

    let projection = context.prompt_projection();

    assert_eq!(
        projection.items,
        vec![
            TranscriptItem::user("inspect the account"),
            call("read-2", "read_account"),
            output("read-2", "generation two"),
        ]
    );
    assert_eq!(projection.superseded_read_count(), 1);
    assert_eq!(projection.elided_result_count(), 0);
    assert_eq!(
        projection.decisions,
        vec![ProjectionDecision::SupersededRead {
            call_id: "read-1".to_owned(),
            resource_key: "account:42".to_owned(),
            generation: 1,
            superseded_by_call_id: "read-2".to_owned(),
            superseding_generation: 2,
        }]
    );
}

#[test]
fn equal_missing_conflicting_and_incomparable_versions_are_preserved() {
    let mut context = ContextManager::new(ContextConfig::default());
    context.record_items([
        call("equal-1", "read"),
        output("equal-1", "a"),
        call("equal-2", "read"),
        output("equal-2", "b"),
        call("missing", "read"),
        output("missing", "c"),
        call("ambiguous", "read"),
        output("ambiguous", "d"),
        call("other", "read"),
        output("other", "e"),
    ]);
    context.record_projection_facts([
        read("equal-1", "resource:a", 7),
        read("equal-2", "resource:a", 7),
        read("ambiguous", "resource:b", 1),
        read("ambiguous", "resource:b", 2),
        read("other", "resource:c", 99),
    ]);

    let projection = context.prompt_projection();

    assert_eq!(projection.items, context.items());
    assert!(projection.decisions.is_empty());
}

#[test]
fn different_resource_identities_do_not_supersede_each_other() {
    let mut context = ContextManager::new(ContextConfig::default());
    context.record_items([
        call("first", "read"),
        output("first", "one"),
        call("second", "read"),
        output("second", "two"),
    ]);
    context.record_projection_facts([
        read("first", "resource:a", 1),
        read("second", "resource:b", 2),
    ]);

    assert_eq!(context.prompt_projection().items, context.items());
}

#[test]
fn explicitly_ephemeral_result_with_complete_empty_consumer_set_is_elided() {
    let mut context = ContextManager::new(ContextConfig::default());
    context.record_items([
        TranscriptItem::user("probe"),
        call("probe-1", "probe"),
        output("probe-1", "temporary result"),
        TranscriptItem::assistant("done"),
    ]);
    context.record_projection_fact(disposition(
        "probe-1",
        true,
        ConsumerReferences::Complete(vec![]),
    ));

    let projection = context.prompt_projection();

    assert_eq!(
        projection.items,
        vec![
            TranscriptItem::user("probe"),
            TranscriptItem::assistant("done"),
        ]
    );
    assert_eq!(projection.elided_result_count(), 1);
    assert_eq!(
        projection.decisions,
        vec![ProjectionDecision::UselessResultElided {
            call_id: "probe-1".to_owned(),
        }]
    );
}

#[test]
fn consumed_non_ephemeral_and_unknown_consumer_results_are_preserved() {
    let mut context = ContextManager::new(ContextConfig::default());
    context.record_items([
        call("consumed", "probe"),
        output("consumed", "a"),
        call("durable", "probe"),
        output("durable", "b"),
        call("unknown", "probe"),
        output("unknown", "c"),
    ]);
    context.record_projection_facts([
        disposition(
            "consumed",
            true,
            ConsumerReferences::Complete(vec!["decision:7".to_owned()]),
        ),
        disposition("durable", false, ConsumerReferences::Complete(vec![])),
        disposition("unknown", true, ConsumerReferences::Unknown),
    ]);

    assert_eq!(context.prompt_projection().items, context.items());
}

#[test]
fn projection_never_mutates_raw_history_and_keeps_valid_pairs() {
    let mut context = ContextManager::new(ContextConfig::default());
    context.record_items([
        call("old", "read"),
        output("old", "old"),
        call("latest", "read"),
        output("latest", "latest"),
        call("pending", "read"),
        output("orphan", "orphan"),
    ]);
    context.record_projection_facts([
        read("old", "document:1", 1),
        read("latest", "document:1", 2),
        read("pending", "document:1", 0),
        disposition("pending", true, ConsumerReferences::Complete(vec![])),
    ]);
    let raw_before = context.items().to_vec();

    let projection = context.prompt_projection();

    assert_eq!(context.items(), raw_before);
    assert_eq!(
        projection.items,
        vec![
            call("latest", "read"),
            output("latest", "latest"),
            call("pending", "read"),
            output("pending", "aborted"),
        ]
    );
    for (index, item) in projection.items.iter().enumerate() {
        if let TranscriptItem::ToolCall { call_id, .. } = item {
            assert!(projection.items[index + 1..].iter().any(|candidate| {
                matches!(candidate, TranscriptItem::ToolOutput { call_id: output_id, .. } if output_id == call_id)
            }));
        }
        if let TranscriptItem::ToolOutput { call_id, .. } = item {
            assert!(projection.items[..index].iter().any(|candidate| {
                matches!(candidate, TranscriptItem::ToolCall { call_id: input_id, .. } if input_id == call_id)
            }));
        }
    }
}

#[test]
fn compaction_discards_facts_for_removed_calls_before_a_call_id_can_be_reused() {
    let config = ContextConfig {
        min_preserved_recent_turns: 1,
        ..ContextConfig::default()
    };
    let mut context = ContextManager::new(config);
    context.record_items([
        TranscriptItem::user("old turn"),
        call("reused-id", "probe"),
        output("reused-id", "old result"),
        TranscriptItem::assistant("old complete"),
        TranscriptItem::user("middle turn"),
        TranscriptItem::assistant("middle complete"),
        TranscriptItem::user("recent turn"),
        TranscriptItem::assistant("recent complete"),
    ]);
    context.record_projection_fact(disposition(
        "reused-id",
        true,
        ConsumerReferences::Complete(vec![]),
    ));
    let plan = context.plan_compaction().expect("compaction plan");
    context
        .apply_compaction(
            &plan,
            "old evidence summarized",
            GateDecision {
                admitted: true,
                refusal_reason: None,
                receipt: serde_json::json!({"admitted": true}),
            },
        )
        .unwrap();
    context.record_items([
        call("reused-id", "probe"),
        output("reused-id", "new result"),
    ]);

    let projection = context.prompt_projection();

    assert!(projection.items.contains(&call("reused-id", "probe")));
    assert!(projection
        .items
        .contains(&output("reused-id", "new result")));
    assert!(projection.decisions.is_empty());
}
