//! Provider-neutral per-tool policy decisions.
//!
//! Policy sources remain authoritative in their owning runtimes. This module
//! gives their adapters one decision vocabulary and a fail-closed composition
//! rule: `deny` is stricter than `prompt`, which is stricter than `allow`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const TOOL_POLICY_DECISION_SCHEMA: &str = "hsm.tool_policy.decision.v1";

/// Whether a tool call may execute immediately, needs operator approval, or
/// must not execute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolPolicyDisposition {
    Allow,
    Prompt,
    Deny,
}

impl ToolPolicyDisposition {
    const fn severity(self) -> u8 {
        match self {
            Self::Allow => 0,
            Self::Prompt => 1,
            Self::Deny => 2,
        }
    }
}

/// One policy source's reviewable contribution to the final decision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolPolicyEvidence {
    pub source: String,
    pub disposition: ToolPolicyDisposition,
    pub reason_code: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_request_id: Option<String>,
}

/// The strictest composed decision plus all contributing evidence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolPolicyDecision {
    pub schema: String,
    pub disposition: ToolPolicyDisposition,
    pub evidence: Vec<ToolPolicyEvidence>,
}

impl ToolPolicyDecision {
    #[must_use]
    pub fn allow(
        source: impl Into<String>,
        reason_code: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self::single(
            ToolPolicyDisposition::Allow,
            source,
            reason_code,
            detail,
            None,
        )
    }

    #[must_use]
    pub fn prompt(
        source: impl Into<String>,
        reason_code: impl Into<String>,
        detail: impl Into<String>,
        approval_request_id: impl Into<String>,
    ) -> Self {
        Self::single(
            ToolPolicyDisposition::Prompt,
            source,
            reason_code,
            detail,
            Some(approval_request_id.into()),
        )
    }

    #[must_use]
    pub fn deny(
        source: impl Into<String>,
        reason_code: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self::single(
            ToolPolicyDisposition::Deny,
            source,
            reason_code,
            detail,
            None,
        )
    }

    fn single(
        disposition: ToolPolicyDisposition,
        source: impl Into<String>,
        reason_code: impl Into<String>,
        detail: impl Into<String>,
        approval_request_id: Option<String>,
    ) -> Self {
        Self {
            schema: TOOL_POLICY_DECISION_SCHEMA.to_owned(),
            disposition,
            evidence: vec![ToolPolicyEvidence {
                source: source.into(),
                disposition,
                reason_code: reason_code.into(),
                detail: detail.into(),
                approval_request_id,
            }],
        }
    }

    /// Composes independent policy sources with `deny > prompt > allow`.
    /// Evidence stays in source order. An empty source set fails closed.
    #[must_use]
    pub fn compose(decisions: impl IntoIterator<Item = Self>) -> Self {
        let mut evidence = Vec::new();
        let mut disposition: Option<ToolPolicyDisposition> = None;
        for decision in decisions {
            disposition = Some(match disposition {
                Some(current) if current.severity() >= decision.disposition.severity() => current,
                _ => decision.disposition,
            });
            evidence.extend(decision.evidence);
        }
        match disposition {
            Some(disposition) => Self {
                schema: TOOL_POLICY_DECISION_SCHEMA.to_owned(),
                disposition,
                evidence,
            },
            None => Self::deny(
                "tool_policy.composition",
                "policy_sources_missing",
                "no authoritative policy source supplied a decision",
            ),
        }
    }

    #[must_use]
    pub const fn is_executable(&self) -> bool {
        matches!(self.disposition, ToolPolicyDisposition::Allow)
    }

    #[must_use]
    pub fn decisive_evidence(&self) -> Vec<&ToolPolicyEvidence> {
        self.evidence
            .iter()
            .filter(|evidence| evidence.disposition == self.disposition)
            .collect()
    }

    /// Resolves an exact `prompt` after the host's existing approval adapter
    /// returns allow. Deny can never be overridden, and an already-allow
    /// decision stays unchanged. The approval evidence is appended so the
    /// final executable decision remains reviewable and durable.
    #[must_use]
    pub fn resolve_prompt_with_approval(
        mut self,
        source: impl Into<String>,
        reason_code: impl Into<String>,
        detail: impl Into<String>,
        approval_request_id: Option<String>,
    ) -> Self {
        if self.disposition != ToolPolicyDisposition::Prompt {
            return self;
        }
        self.disposition = ToolPolicyDisposition::Allow;
        self.evidence.push(ToolPolicyEvidence {
            source: source.into(),
            disposition: ToolPolicyDisposition::Allow,
            reason_code: reason_code.into(),
            detail: detail.into(),
            approval_request_id,
        });
        self
    }
}

/// Host adapter that resolves one typed policy decision for an exact tool
/// name and parsed argument payload. Decisions are evaluated before durable
/// effect admission; only `allow` is executable.
pub trait ToolPolicy: Send + Sync {
    fn decide(&self, tool_name: &str, arguments: &Value) -> ToolPolicyDecision;
}

impl<F> ToolPolicy for F
where
    F: Fn(&str, &Value) -> ToolPolicyDecision + Send + Sync,
{
    fn decide(&self, tool_name: &str, arguments: &Value) -> ToolPolicyDecision {
        self(tool_name, arguments)
    }
}
