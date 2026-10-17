use std::sync::Arc;

use hearth_agent_core::{AgentEvent, AgentEventKind};
use hearth_agent_runtime::{
    fold_projection, runtime_invariants, InvariantStatus, RunSummaryProjection,
};
use serde_json::json;

fn event(seq: u64, kind: AgentEventKind, payload: serde_json::Value) -> AgentEvent {
    AgentEvent {
        protocol_version: 1,
        session_id: Arc::from("diagnostics"),
        seq,
        kind,
        payload: serde_json::value::to_raw_value(&payload).unwrap(),
    }
}

#[test]
fn registry_reports_model_input_and_tool_pairing_invariants() {
    let events = vec![
        event(
            1,
            AgentEventKind::RunStarted,
            json!({"child_id":"child-1","child_event":"started"}),
        ),
        event(
            2,
            AgentEventKind::ModelCallStarted,
            json!({"turn":1,"input":{"messages":[],"tools":[]}}),
        ),
        event(
            3,
            AgentEventKind::ToolCall,
            json!({"call_id":"call-1","name":"read"}),
        ),
        event(
            4,
            AgentEventKind::ToolResult,
            json!({"call_id":"call-1","status":"completed"}),
        ),
        event(
            5,
            AgentEventKind::RunCompleted,
            json!({"child_id":"child-1","child_event":"completed","sandbox_policy_digest":"sha256:p","sandbox_enforced_digest":"sha256:p"}),
        ),
    ];
    let reports = runtime_invariants().evaluate(&events);
    assert!(
        reports
            .iter()
            .all(|report| report.status == InvariantStatus::Pass),
        "{reports:?}"
    );
}

#[test]
fn registry_refuses_unpaired_tools_and_missing_reconstructable_input() {
    let events = vec![
        event(1, AgentEventKind::RunStarted, json!({})),
        event(2, AgentEventKind::ModelCallStarted, json!({"turn":1})),
        event(3, AgentEventKind::ToolCall, json!({"call_id":"orphan"})),
        event(4, AgentEventKind::RunCompleted, json!({})),
    ];
    let reports = runtime_invariants().evaluate(&events);
    assert!(reports
        .iter()
        .any(|report| report.status == InvariantStatus::Fail));
}

#[test]
fn context_trim_marker_is_not_mistaken_for_a_model_request() {
    let events = vec![
        event(1, AgentEventKind::RunStarted, json!({})),
        event(
            2,
            AgentEventKind::ModelCallStarted,
            json!({"turn":1,"note":"context trim","tool_outputs_rewritten":2}),
        ),
        event(
            3,
            AgentEventKind::ModelCallStarted,
            json!({"turn":1,"model_call":1,"input":{"messages":[],"tools":[]}}),
        ),
        event(4, AgentEventKind::ModelCallCompleted, json!({"turn":1})),
        event(5, AgentEventKind::RunCompleted, json!({})),
    ];
    let reports = runtime_invariants().evaluate(&events);
    let report = reports
        .iter()
        .find(|report| report.id == "model_input_reconstructable")
        .expect("model-input invariant");
    assert_eq!(report.status, InvariantStatus::Pass, "{report:?}");
}

#[test]
fn optional_invariants_are_not_applicable_without_component_evidence() {
    let events = vec![
        event(1, AgentEventKind::RunStarted, json!({})),
        event(2, AgentEventKind::RunCompleted, json!({})),
    ];
    let reports = runtime_invariants().evaluate(&events);
    for id in [
        "model_input_reconstructable",
        "tool_call_result_pairing",
        "workflow_subagent_lifecycle_pairing",
        "sandbox_policy_matches_enforcement",
    ] {
        let report = reports.iter().find(|report| report.id == id).unwrap();
        assert_eq!(report.status, InvariantStatus::NotApplicable, "{report:?}");
    }
    assert!(reports
        .iter()
        .any(|report| report.status == InvariantStatus::Pass));
}

#[test]
fn sandbox_enforcement_without_policy_is_a_failure() {
    let events = vec![
        event(1, AgentEventKind::RunStarted, json!({})),
        event(
            2,
            AgentEventKind::RunCompleted,
            json!({"sandbox_enforced_digest":"sha256:orphan"}),
        ),
    ];
    let report = runtime_invariants()
        .evaluate(&events)
        .into_iter()
        .find(|report| report.id == "sandbox_policy_matches_enforcement")
        .unwrap();
    assert_eq!(report.status, InvariantStatus::Fail, "{report:?}");
}

#[test]
fn pure_projection_has_versioned_init_apply_view_and_watermark() {
    let events = vec![
        event(1, AgentEventKind::RunStarted, json!({})),
        event(2, AgentEventKind::ToolCall, json!({"call_id":"c1"})),
        event(3, AgentEventKind::ToolResult, json!({"call_id":"c1"})),
        event(4, AgentEventKind::RunCompleted, json!({})),
    ];
    let snapshot = fold_projection(&RunSummaryProjection, &events).unwrap();
    assert_eq!(snapshot.projection_id, "run_summary");
    assert_eq!(snapshot.state_version, 1);
    assert_eq!(snapshot.watermark, 4);
    assert_eq!(snapshot.view["tool_calls"], 1);
    assert_eq!(snapshot.view["terminal"], "run.completed");
}
