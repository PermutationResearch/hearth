use hearth_agent_tools::{
    CleanupStatus, ExecutionPhase, ExecutorExecutionEvidence, ToolExecution, ToolOutcome,
};
use serde_json::json;

#[test]
fn old_journal_records_remain_explicitly_unverified_after_roundtrip() {
    for success in [true, false] {
        let old = json!({
            "output": "old receipt",
            "success": success,
            "tool_policy": null,
            "projection_facts": []
        });
        let execution: ToolExecution = serde_json::from_value(old).unwrap();
        let persisted = serde_json::to_value(execution).unwrap();
        assert_eq!(persisted["schema"], "hsm.tool-execution.v1");
        assert_eq!(
            persisted["outcome"],
            json!({"status":"legacy_unverified", "reported_success": success})
        );
        assert_eq!(persisted["cleanup"], "unspecified");
        assert_eq!(persisted["success"], success);
    }
}

#[test]
fn a_serialized_success_bit_cannot_contradict_the_typed_outcome() {
    for (status, success) in [
        ("succeeded", false),
        ("failed", true),
        ("unknown", true),
        ("not_started", true),
    ] {
        let record = json!({
            "schema": "hsm.tool-execution.v1", "output": "result",
            "outcome": {"status": status}, "cleanup": "unspecified", "success": success
        });
        let error = serde_json::from_value::<ToolExecution>(record)
            .expect_err("contradictory authority must be rejected");
        assert!(error.to_string().contains("contradicts"), "{error}");
    }
}

#[test]
fn unspecified_cleanup_never_authorizes_continuation() {
    let unresolved =
        ToolExecution::text("effect complete").with_cleanup(CleanupStatus::Unspecified);
    assert!(unresolved.requires_reconciliation());

    let final_result = ToolExecution::text("pure result");
    assert_eq!(final_result.cleanup, CleanupStatus::NotRequired);
    assert!(!final_result.requires_reconciliation());
}

#[test]
fn executor_v2_schema_is_an_executable_version_fence() {
    let current: ExecutorExecutionEvidence = serde_json::from_value(json!({
        "schema": "hsm.executor_execution_evidence.v2",
        "outcome": {"status": "succeeded"},
        "cleanup": "confirmed",
        "phase": "finished"
    }))
    .unwrap();
    assert_eq!(current.outcome, ToolOutcome::Succeeded);
    assert_eq!(current.phase, ExecutionPhase::Finished);
    assert!(current.success());
    assert!(!current.requires_reconciliation());

    for schema in [
        "hsm.executor_execution_evidence.v1",
        "hsm.executor_execution_evidence.v3",
    ] {
        let error = serde_json::from_value::<ExecutorExecutionEvidence>(json!({
            "schema": schema,
            "outcome": {"status": "succeeded"},
            "cleanup": "confirmed",
            "phase": "finished"
        }))
        .expect_err("mixed-version evidence must fail closed");
        assert!(error.to_string().contains("unsupported"), "{error}");
    }
}
