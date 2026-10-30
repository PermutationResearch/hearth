use hearth_agent_runtime::session_kernel::{
    ToolCallId, ToolIdentity, ToolIntent, ToolInvocation, ToolLifecycle, ToolLifecycleEventKind,
    ToolLimits,
};
use serde_json::json;

#[test]
fn oversized_completed_output_is_rejected_without_a_terminal_receipt() {
    let invocation = ToolInvocation::new(
        ToolCallId::new("call").unwrap(),
        ToolIdentity::new("tool", "1").unwrap(),
        ToolIntent::Read,
        json!({}),
    )
    .unwrap();
    let mut lifecycle = ToolLifecycle::from_declared(
        invocation,
        ToolLimits {
            max_output_bytes: 8,
            ..ToolLimits::default()
        },
    )
    .unwrap();
    lifecycle
        .apply(&ToolLifecycleEventKind::Started { job_id: None })
        .unwrap();
    let before = lifecycle.clone();
    assert!(lifecycle
        .apply(&ToolLifecycleEventKind::Completed {
            output: json!("01234567"),
            truncated: false,
        })
        .is_err());
    assert_eq!(lifecycle, before);
    lifecycle
        .apply(&ToolLifecycleEventKind::Completed {
            output: json!("123456"),
            truncated: false,
        })
        .unwrap();
    assert!(lifecycle.receipt.is_some());
}
