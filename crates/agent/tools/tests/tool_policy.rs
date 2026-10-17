use hearth_agent_tools::{ToolPolicyDecision, ToolPolicyDisposition, ToolPolicyEvidence};

#[test]
fn only_allow_is_executable() {
    let allow = ToolPolicyDecision::allow(
        "registry.firewall",
        "tool_allowed",
        "all firewall checks passed",
    );
    let prompt = ToolPolicyDecision::prompt(
        "registry.approval",
        "high_stakes_effect",
        "human approval is required",
        "approval:v1:abc",
    );
    let deny = ToolPolicyDecision::deny(
        "company_os.capability",
        "capability_denied",
        "the run grant excludes this tool",
    );

    assert!(allow.is_executable());
    assert!(!prompt.is_executable());
    assert!(!deny.is_executable());
    assert_eq!(allow.disposition, ToolPolicyDisposition::Allow);
    assert_eq!(prompt.disposition, ToolPolicyDisposition::Prompt);
    assert_eq!(deny.disposition, ToolPolicyDisposition::Deny);
}

#[test]
fn strictest_decision_wins_without_discarding_evidence() {
    let decision = ToolPolicyDecision::compose([
        ToolPolicyDecision::allow("registry.allowlist", "allowlist_match", "tool is listed"),
        ToolPolicyDecision::prompt(
            "registry.effect",
            "external_mutation",
            "external mutation requires approval",
            "approval:v1:abc",
        ),
        ToolPolicyDecision::deny(
            "company_os.tenant_policy",
            "tenant_policy_denied",
            "tenant policy blocks the effect",
        ),
    ]);

    assert_eq!(decision.disposition, ToolPolicyDisposition::Deny);
    assert_eq!(decision.evidence.len(), 3);
    assert_eq!(decision.evidence[0].source, "registry.allowlist");
    assert_eq!(
        decision.evidence[1].approval_request_id.as_deref(),
        Some("approval:v1:abc")
    );
    assert_eq!(decision.evidence[2].reason_code, "tenant_policy_denied");
    assert_eq!(decision.decisive_evidence(), vec![&decision.evidence[2]]);
}

#[test]
fn prompt_beats_allow_and_retains_the_exact_approval_identity() {
    let decision = ToolPolicyDecision::compose([
        ToolPolicyDecision::allow("registry.firewall", "allowed", "allowed"),
        ToolPolicyDecision::prompt(
            "registry.approval",
            "descriptor_requires_approval",
            "descriptor requires approval",
            "approval:v1:payload-bound",
        ),
    ]);

    assert_eq!(decision.disposition, ToolPolicyDisposition::Prompt);
    assert_eq!(decision.decisive_evidence().len(), 1);
    assert_eq!(
        decision.decisive_evidence()[0]
            .approval_request_id
            .as_deref(),
        Some("approval:v1:payload-bound")
    );
}

#[test]
fn wire_values_are_stable_allow_prompt_deny() {
    let evidence = ToolPolicyEvidence {
        source: "registry.firewall".to_owned(),
        disposition: ToolPolicyDisposition::Prompt,
        reason_code: "approval_required".to_owned(),
        detail: "approval required".to_owned(),
        approval_request_id: Some("approval:v1:abc".to_owned()),
    };
    let encoded = serde_json::to_value(evidence).unwrap();

    assert_eq!(encoded["disposition"], "prompt");
    assert_eq!(encoded["reasonCode"], "approval_required");
    assert_eq!(encoded["approvalRequestId"], "approval:v1:abc");

    let decision = ToolPolicyDecision::allow("registry", "allowed", "allowed");
    let encoded_decision = serde_json::to_value(decision).unwrap();
    assert_eq!(encoded_decision["schema"], "hsm.tool_policy.decision.v1");
}

#[test]
fn composing_no_authority_sources_fails_closed() {
    let decision = ToolPolicyDecision::compose(Vec::<ToolPolicyDecision>::new());

    assert_eq!(decision.disposition, ToolPolicyDisposition::Deny);
    assert_eq!(decision.evidence[0].reason_code, "policy_sources_missing");
}
