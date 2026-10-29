//! Universal structured tool lifecycle.
//!
//! A tool invocation is one journaled object rather than unrelated strings
//! emitted by a provider adapter, executor, and renderer. The object carries
//! its version and intent, bounded input/output, diagnostics, usage, and an
//! exactly-once terminal receipt.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::job::{BoundedOutput, JobId};

pub const TOOL_SCHEMA_V1: &str = "hsm.agent.tool.v1";

#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
pub struct ToolCallId(String);

impl ToolCallId {
    pub fn new(value: impl Into<String>) -> Result<Self, ToolError> {
        let call_id = Self(value.into());
        call_id.validate()?;
        Ok(call_id)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Validates an id that may have crossed a deserialization boundary.
    /// Constructors enforce the same rule, but derived `Deserialize` cannot
    /// call them automatically.
    pub fn validate(&self) -> Result<(), ToolError> {
        if self.0.is_empty()
            || self.0.len() > 256
            || !self.0.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':')
            })
        {
            return Err(ToolError::InvalidIdentifier);
        }
        Ok(())
    }
}

impl std::fmt::Display for ToolCallId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolIdentity {
    pub name: String,
    pub version: String,
}

impl ToolIdentity {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Result<Self, ToolError> {
        let identity = Self {
            name: name.into(),
            version: version.into(),
        };
        identity.validate()?;
        Ok(identity)
    }

    /// Validates an identity that may have crossed a deserialization boundary.
    pub fn validate(&self) -> Result<(), ToolError> {
        validate_token("tool name", &self.name)?;
        validate_token("tool version", &self.version)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolIntent {
    Read,
    Observe,
    Compute,
    Write,
    Control,
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolInvocation {
    pub call_id: ToolCallId,
    pub tool: ToolIdentity,
    pub intent: ToolIntent,
    pub input: Value,
}

impl ToolInvocation {
    pub fn new(
        call_id: ToolCallId,
        tool: ToolIdentity,
        intent: ToolIntent,
        input: Value,
    ) -> Result<Self, ToolError> {
        let invocation = Self {
            call_id,
            tool,
            intent,
            input,
        };
        invocation.validate()?;
        Ok(invocation)
    }

    #[must_use]
    pub fn input_digest(&self) -> String {
        digest_json(&self.input)
    }

    /// Validates every field, including ids and tool identity, after a
    /// deserialization boundary.
    pub fn validate(&self) -> Result<(), ToolError> {
        self.call_id.validate()?;
        self.tool.validate()?;
        let bytes = serde_json::to_vec(&self.input)
            .map_err(|error| ToolError::InvalidInput(error.to_string()))?;
        if bytes.len() > 16 * 1024 * 1024 {
            return Err(ToolError::InputTooLarge(bytes.len()));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolDiagnostic {
    pub level: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolUsage {
    pub input_bytes: usize,
    pub output_bytes: usize,
    pub duration_ms: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolLifecycleState {
    Declared,
    InputStreaming,
    Running,
    /// The tool keeps running but the turn no longer waits on it: the
    /// transcript holds a permanent stub for this call and the real result
    /// lands later through the run's inbox. Not terminal — the exactly-once
    /// receipt is still written when the detached work completes.
    Detached,
    CancelRequested,
    KillRequested,
    Completed,
    Failed,
    Cancelled,
    Killed,
}

impl ToolLifecycleState {
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Failed | Self::Cancelled | Self::Killed
        )
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolLifecycleEventKind {
    Declared {
        invocation: ToolInvocation,
    },
    InputChunk {
        chunk: String,
    },
    Preview {
        text: String,
    },
    Started {
        job_id: Option<JobId>,
    },
    Output {
        chunk: String,
    },
    Diagnostic {
        diagnostic: ToolDiagnostic,
    },
    Usage {
        usage: ToolUsage,
    },
    CancelRequested {
        reason: String,
    },
    KillRequested {
        reason: String,
    },
    /// Running → Detached: the turn stops waiting; the work continues.
    Detached {
        reason: String,
    },
    /// Detached → Running: the turn waits on the call again (foreground).
    Reattached,
    Completed {
        output: Value,
        truncated: bool,
    },
    Failed {
        error: String,
    },
    Cancelled,
    Killed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ToolLifecycleEvent {
    pub call_id: ToolCallId,
    pub kind: ToolLifecycleEventKind,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ToolReceiptStatus {
    Completed,
    Failed,
    Cancelled,
    Killed,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ToolReceipt {
    pub schema: String,
    pub call_id: ToolCallId,
    pub tool: ToolIdentity,
    pub intent: ToolIntent,
    pub status: ToolReceiptStatus,
    pub job_id: Option<JobId>,
    pub input_digest: String,
    pub output_digest: Option<String>,
    pub output_preview: String,
    pub truncated: bool,
    pub diagnostics: Vec<ToolDiagnostic>,
    pub usage: Option<ToolUsage>,
    /// True when the call passed through [`ToolLifecycleState::Detached`]
    /// at least once: its result reached the transcript as a later landing,
    /// not as the immediate tool result.
    #[serde(default)]
    pub detached: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolLimits {
    pub max_input_bytes: usize,
    /// Maximum UTF-8 bytes of serialized completed output retained as JSON.
    pub max_output_bytes: usize,
    pub max_preview_bytes: usize,
    pub max_diagnostic_bytes: usize,
}

impl Default for ToolLimits {
    fn default() -> Self {
        Self {
            max_input_bytes: 16 * 1024 * 1024,
            max_output_bytes: 256 * 1024,
            max_preview_bytes: 8 * 1024,
            max_diagnostic_bytes: 32 * 1024,
        }
    }
}

impl ToolLimits {
    pub fn validate(&self) -> Result<(), ToolError> {
        if self.max_input_bytes == 0 || self.max_input_bytes > 64 * 1024 * 1024 {
            return Err(ToolError::InvalidLimit {
                field: "max_input_bytes",
            });
        }
        if self.max_output_bytes == 0 || self.max_output_bytes > 64 * 1024 * 1024 {
            return Err(ToolError::InvalidLimit {
                field: "max_output_bytes",
            });
        }
        if self.max_preview_bytes == 0 || self.max_preview_bytes > 16 * 1024 * 1024 {
            return Err(ToolError::InvalidLimit {
                field: "max_preview_bytes",
            });
        }
        if self.max_diagnostic_bytes == 0 || self.max_diagnostic_bytes > 16 * 1024 * 1024 {
            return Err(ToolError::InvalidLimit {
                field: "max_diagnostic_bytes",
            });
        }
        Ok(())
    }
}

impl ToolUsage {
    pub fn validate_against(&self, limits: ToolLimits) -> Result<(), ToolError> {
        if self.input_bytes > limits.max_input_bytes {
            return Err(ToolError::UsageTooLarge {
                field: "input_bytes",
                bytes: self.input_bytes,
                limit: limits.max_input_bytes,
            });
        }
        if self.output_bytes > limits.max_output_bytes {
            return Err(ToolError::UsageTooLarge {
                field: "output_bytes",
                bytes: self.output_bytes,
                limit: limits.max_output_bytes,
            });
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ToolLifecycle {
    pub schema: String,
    pub invocation: ToolInvocation,
    pub state: ToolLifecycleState,
    pub job_id: Option<JobId>,
    pub input_stream: BoundedOutput,
    pub preview: BoundedOutput,
    pub output: BoundedOutput,
    pub diagnostics: Vec<ToolDiagnostic>,
    pub usage: Option<ToolUsage>,
    pub output_value: Option<Value>,
    pub receipt: Option<ToolReceipt>,
    /// Set once the call is detached; survives a reattach so the receipt
    /// still records that the turn did not wait on this result.
    #[serde(default)]
    pub detached: bool,
    limits: ToolLimits,
}

impl ToolLifecycle {
    pub fn from_declared(
        invocation: ToolInvocation,
        limits: ToolLimits,
    ) -> Result<Self, ToolError> {
        limits.validate()?;
        invocation.validate()?;
        let input_bytes = serde_json::to_vec(&invocation.input)
            .map_err(|error| ToolError::InvalidInput(error.to_string()))?
            .len();
        if input_bytes > limits.max_input_bytes {
            return Err(ToolError::InputTooLarge(input_bytes));
        }
        Ok(Self {
            schema: TOOL_SCHEMA_V1.to_owned(),
            invocation,
            state: ToolLifecycleState::Declared,
            job_id: None,
            input_stream: BoundedOutput::default(),
            preview: BoundedOutput::default(),
            output: BoundedOutput::default(),
            diagnostics: Vec::new(),
            usage: None,
            output_value: None,
            receipt: None,
            detached: false,
            limits,
        })
    }

    /// States in which the tool's job is still producing output: running
    /// in the foreground, or running detached from the turn.
    const fn is_executing(&self) -> bool {
        matches!(
            self.state,
            ToolLifecycleState::Running | ToolLifecycleState::Detached
        )
    }

    pub fn apply(&mut self, event: &ToolLifecycleEventKind) -> Result<(), ToolError> {
        match event {
            ToolLifecycleEventKind::Declared { .. } => Err(ToolError::InvalidTransition {
                state: self.state,
                event: "declared",
            }),
            ToolLifecycleEventKind::InputChunk { chunk } => {
                if self.state != ToolLifecycleState::Declared
                    && self.state != ToolLifecycleState::InputStreaming
                {
                    return Err(ToolError::InvalidTransition {
                        state: self.state,
                        event: "input_chunk",
                    });
                }
                self.state = ToolLifecycleState::InputStreaming;
                self.input_stream.push(chunk, self.limits.max_input_bytes);
                Ok(())
            }
            ToolLifecycleEventKind::Preview { text } => {
                self.require_nonterminal("preview")?;
                self.preview.push(text, self.limits.max_preview_bytes);
                Ok(())
            }
            ToolLifecycleEventKind::Started { job_id } => {
                if !matches!(
                    self.state,
                    ToolLifecycleState::Declared | ToolLifecycleState::InputStreaming
                ) {
                    return Err(ToolError::InvalidTransition {
                        state: self.state,
                        event: "started",
                    });
                }
                self.state = ToolLifecycleState::Running;
                self.job_id = job_id.clone();
                Ok(())
            }
            ToolLifecycleEventKind::Output { chunk } => {
                if !self.is_executing() {
                    return Err(ToolError::InvalidTransition {
                        state: self.state,
                        event: "output",
                    });
                }
                self.output.push(chunk, self.limits.max_output_bytes);
                Ok(())
            }
            ToolLifecycleEventKind::Diagnostic { diagnostic } => {
                self.require_nonterminal("diagnostic")?;
                self.push_diagnostic(diagnostic)?;
                Ok(())
            }
            ToolLifecycleEventKind::Usage { usage } => {
                if !self.is_executing() {
                    return Err(ToolError::InvalidTransition {
                        state: self.state,
                        event: "usage",
                    });
                }
                usage.validate_against(self.limits)?;
                self.usage = Some(usage.clone());
                Ok(())
            }
            ToolLifecycleEventKind::CancelRequested { reason } => {
                validate_reason(reason)?;
                if !matches!(
                    self.state,
                    ToolLifecycleState::Declared
                        | ToolLifecycleState::InputStreaming
                        | ToolLifecycleState::Running
                        | ToolLifecycleState::Detached
                ) {
                    return Err(ToolError::InvalidTransition {
                        state: self.state,
                        event: "cancel_requested",
                    });
                }
                self.state = ToolLifecycleState::CancelRequested;
                Ok(())
            }
            ToolLifecycleEventKind::KillRequested { reason } => {
                validate_reason(reason)?;
                if !matches!(
                    self.state,
                    ToolLifecycleState::Declared
                        | ToolLifecycleState::InputStreaming
                        | ToolLifecycleState::Running
                        | ToolLifecycleState::Detached
                        | ToolLifecycleState::CancelRequested
                ) {
                    return Err(ToolError::InvalidTransition {
                        state: self.state,
                        event: "kill_requested",
                    });
                }
                self.state = ToolLifecycleState::KillRequested;
                Ok(())
            }
            ToolLifecycleEventKind::Detached { reason } => {
                validate_reason(reason)?;
                if self.state != ToolLifecycleState::Running {
                    return Err(ToolError::InvalidTransition {
                        state: self.state,
                        event: "detached",
                    });
                }
                self.state = ToolLifecycleState::Detached;
                self.detached = true;
                Ok(())
            }
            ToolLifecycleEventKind::Reattached => {
                if self.state != ToolLifecycleState::Detached {
                    return Err(ToolError::InvalidTransition {
                        state: self.state,
                        event: "reattached",
                    });
                }
                self.state = ToolLifecycleState::Running;
                Ok(())
            }
            ToolLifecycleEventKind::Completed { output, truncated } => {
                if !self.is_executing() {
                    return Err(ToolError::InvalidTransition {
                        state: self.state,
                        event: "completed",
                    });
                }
                let serialized = serde_json::to_string(output)
                    .map_err(|error| ToolError::InvalidInput(error.to_string()))?;
                if serialized.len() > self.limits.max_output_bytes {
                    return Err(ToolError::OutputTooLarge {
                        bytes: serialized.len(),
                        limit: self.limits.max_output_bytes,
                    });
                }
                self.state = ToolLifecycleState::Completed;
                self.output_value = Some(output.clone());
                self.output.push(&serialized, self.limits.max_output_bytes);
                self.finish_receipt(ToolReceiptStatus::Completed, *truncated);
                Ok(())
            }
            ToolLifecycleEventKind::Failed { error } => {
                if !self.is_executing() {
                    return Err(ToolError::InvalidTransition {
                        state: self.state,
                        event: "failed",
                    });
                }
                validate_reason(error)?;
                let diagnostic = ToolDiagnostic {
                    level: "error".into(),
                    message: error.clone(),
                };
                self.push_diagnostic(&diagnostic)?;
                self.state = ToolLifecycleState::Failed;
                self.finish_receipt(ToolReceiptStatus::Failed, false);
                Ok(())
            }
            ToolLifecycleEventKind::Cancelled => {
                if self.state != ToolLifecycleState::CancelRequested {
                    return Err(ToolError::InvalidTransition {
                        state: self.state,
                        event: "cancelled",
                    });
                }
                self.state = ToolLifecycleState::Cancelled;
                self.finish_receipt(ToolReceiptStatus::Cancelled, false);
                Ok(())
            }
            ToolLifecycleEventKind::Killed => {
                if self.state != ToolLifecycleState::KillRequested {
                    return Err(ToolError::InvalidTransition {
                        state: self.state,
                        event: "killed",
                    });
                }
                self.state = ToolLifecycleState::Killed;
                self.finish_receipt(ToolReceiptStatus::Killed, false);
                Ok(())
            }
        }
    }

    fn require_nonterminal(&self, event: &'static str) -> Result<(), ToolError> {
        if self.state.is_terminal() {
            return Err(ToolError::InvalidTransition {
                state: self.state,
                event,
            });
        }
        Ok(())
    }

    fn push_diagnostic(&mut self, diagnostic: &ToolDiagnostic) -> Result<(), ToolError> {
        validate_token("diagnostic level", &diagnostic.level)?;
        if diagnostic.message.chars().any(char::is_control) {
            return Err(ToolError::InvalidDiagnostic);
        }
        let bytes: usize = self
            .diagnostics
            .iter()
            .map(|entry| entry.level.len() + entry.message.len())
            .sum();
        let next = bytes
            .saturating_add(diagnostic.level.len())
            .saturating_add(diagnostic.message.len());
        if next > self.limits.max_diagnostic_bytes {
            return Err(ToolError::DiagnosticsTooLarge(next));
        }
        self.diagnostics.push(diagnostic.clone());
        Ok(())
    }

    fn finish_receipt(&mut self, status: ToolReceiptStatus, truncated: bool) {
        let output_digest = self.output_value.as_ref().map(digest_json);
        self.receipt = Some(ToolReceipt {
            schema: TOOL_SCHEMA_V1.to_owned(),
            call_id: self.invocation.call_id.clone(),
            tool: self.invocation.tool.clone(),
            intent: self.invocation.intent.clone(),
            status,
            job_id: self.job_id.clone(),
            input_digest: self.invocation.input_digest(),
            output_digest,
            output_preview: self.output.text().to_owned(),
            truncated: truncated || self.output.truncated(),
            diagnostics: self.diagnostics.clone(),
            usage: self.usage.clone(),
            detached: self.detached,
        });
    }

    #[must_use]
    pub fn is_terminal(&self) -> bool {
        self.state.is_terminal()
    }

    #[must_use]
    pub fn receipt(&self) -> Option<&ToolReceipt> {
        self.receipt.as_ref()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ToolError {
    #[error("tool identifier is empty, oversized, or contains unsupported characters")]
    InvalidIdentifier,
    #[error("tool {field} is empty, oversized, or contains control characters")]
    InvalidToken { field: &'static str },
    #[error("tool input is {0} bytes and exceeds the configured limit")]
    InputTooLarge(usize),
    #[error("tool input could not be encoded: {0}")]
    InvalidInput(String),
    #[error("tool output is {bytes} bytes and exceeds the configured limit {limit}")]
    OutputTooLarge { bytes: usize, limit: usize },
    #[error("tool diagnostics are {0} bytes and exceed the configured limit")]
    DiagnosticsTooLarge(usize),
    #[error("tool diagnostic contains control characters")]
    InvalidDiagnostic,
    #[error("tool reason or error is empty, oversized, or contains control characters")]
    InvalidReason,
    #[error("tool usage {field} is {bytes} bytes and exceeds the configured limit {limit}")]
    UsageTooLarge {
        field: &'static str,
        bytes: usize,
        limit: usize,
    },
    #[error("tool limit {field} is invalid")]
    InvalidLimit { field: &'static str },
    #[error("tool lifecycle cannot apply {event} from state {state:?}")]
    InvalidTransition {
        state: ToolLifecycleState,
        event: &'static str,
    },
}

fn validate_token(field: &'static str, value: &str) -> Result<(), ToolError> {
    if value.is_empty()
        || value.len() > 256
        || value.chars().any(char::is_control)
        || value.chars().any(char::is_whitespace)
    {
        return Err(ToolError::InvalidToken { field });
    }
    Ok(())
}

fn validate_reason(value: &str) -> Result<(), ToolError> {
    if value.is_empty() || value.len() > 16 * 1024 || value.chars().any(char::is_control) {
        return Err(ToolError::InvalidReason);
    }
    Ok(())
}

fn digest_json(value: &Value) -> String {
    let bytes = serde_json::to_vec(value).expect("serde_json::Value is serializable");
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invocation() -> ToolInvocation {
        ToolInvocation::new(
            ToolCallId::new("call-1").unwrap(),
            ToolIdentity::new("read_file", "2").unwrap(),
            ToolIntent::Read,
            serde_json::json!({"path": "README.md"}),
        )
        .unwrap()
    }

    #[test]
    fn lifecycle_produces_one_structured_receipt() {
        let mut lifecycle =
            ToolLifecycle::from_declared(invocation(), ToolLimits::default()).unwrap();
        lifecycle
            .apply(&ToolLifecycleEventKind::Started { job_id: None })
            .unwrap();
        lifecycle
            .apply(&ToolLifecycleEventKind::Diagnostic {
                diagnostic: ToolDiagnostic {
                    level: "info".into(),
                    message: "reading".into(),
                },
            })
            .unwrap();
        lifecycle
            .apply(&ToolLifecycleEventKind::Completed {
                output: serde_json::json!({"ok": true}),
                truncated: false,
            })
            .unwrap();
        let receipt = lifecycle.receipt.as_ref().unwrap();
        assert_eq!(receipt.status, ToolReceiptStatus::Completed);
        assert_eq!(receipt.tool.version, "2");
        assert!(receipt.output_digest.is_some());
        assert!(lifecycle
            .apply(&ToolLifecycleEventKind::Completed {
                output: Value::Null,
                truncated: false,
            })
            .is_err());
    }

    #[test]
    fn cancellation_and_kill_have_distinct_terminal_paths() {
        let mut cancelled =
            ToolLifecycle::from_declared(invocation(), ToolLimits::default()).unwrap();
        cancelled
            .apply(&ToolLifecycleEventKind::CancelRequested {
                reason: "operator".into(),
            })
            .unwrap();
        cancelled.apply(&ToolLifecycleEventKind::Cancelled).unwrap();
        assert_eq!(cancelled.state, ToolLifecycleState::Cancelled);

        let mut killed = ToolLifecycle::from_declared(invocation(), ToolLimits::default()).unwrap();
        killed
            .apply(&ToolLifecycleEventKind::Started { job_id: None })
            .unwrap();
        killed
            .apply(&ToolLifecycleEventKind::KillRequested {
                reason: "deadline".into(),
            })
            .unwrap();
        killed.apply(&ToolLifecycleEventKind::Killed).unwrap();
        assert_eq!(killed.state, ToolLifecycleState::Killed);
    }

    #[test]
    fn declared_invocation_revalidates_deserialized_identity() {
        let value = serde_json::json!({
            "call_id": "",
            "tool": {"name": "read_file", "version": "2"},
            "intent": "read",
            "input": {"path": "README.md"}
        });
        let decoded: ToolInvocation = serde_json::from_value(value).unwrap();
        assert!(matches!(
            ToolLifecycle::from_declared(decoded, ToolLimits::default()),
            Err(ToolError::InvalidIdentifier)
        ));
    }

    #[test]
    fn detach_is_not_terminal_and_only_running_may_detach() {
        let mut lifecycle =
            ToolLifecycle::from_declared(invocation(), ToolLimits::default()).unwrap();
        assert!(
            lifecycle
                .apply(&ToolLifecycleEventKind::Detached {
                    reason: "operator".into(),
                })
                .is_err(),
            "a declared call has no running work to detach"
        );
        lifecycle
            .apply(&ToolLifecycleEventKind::Started { job_id: None })
            .unwrap();
        lifecycle
            .apply(&ToolLifecycleEventKind::Detached {
                reason: "operator".into(),
            })
            .unwrap();
        assert_eq!(lifecycle.state, ToolLifecycleState::Detached);
        assert!(!lifecycle.is_terminal());
        assert!(lifecycle.receipt().is_none(), "detaching writes no receipt");
        // Detached work still streams output and usage.
        lifecycle
            .apply(&ToolLifecycleEventKind::Output {
                chunk: "partial".into(),
            })
            .unwrap();
        assert!(lifecycle
            .apply(&ToolLifecycleEventKind::Detached {
                reason: "twice".into(),
            })
            .is_err());
    }

    #[test]
    fn a_detached_call_emits_exactly_one_receipt_when_it_lands() {
        let mut lifecycle =
            ToolLifecycle::from_declared(invocation(), ToolLimits::default()).unwrap();
        lifecycle
            .apply(&ToolLifecycleEventKind::Started { job_id: None })
            .unwrap();
        lifecycle
            .apply(&ToolLifecycleEventKind::Detached {
                reason: "slow".into(),
            })
            .unwrap();
        lifecycle
            .apply(&ToolLifecycleEventKind::Completed {
                output: serde_json::json!({"landed": true}),
                truncated: false,
            })
            .unwrap();
        let receipt = lifecycle.receipt().unwrap();
        assert_eq!(receipt.status, ToolReceiptStatus::Completed);
        assert!(receipt.detached, "the receipt records the detached path");
        assert!(lifecycle
            .apply(&ToolLifecycleEventKind::Completed {
                output: Value::Null,
                truncated: false,
            })
            .is_err());
        assert!(lifecycle
            .apply(&ToolLifecycleEventKind::Reattached)
            .is_err());
    }

    #[test]
    fn undetach_returns_a_detached_call_to_running() {
        let mut lifecycle =
            ToolLifecycle::from_declared(invocation(), ToolLimits::default()).unwrap();
        assert!(
            lifecycle
                .apply(&ToolLifecycleEventKind::Reattached)
                .is_err(),
            "only a detached call can be reattached"
        );
        lifecycle
            .apply(&ToolLifecycleEventKind::Started { job_id: None })
            .unwrap();
        lifecycle
            .apply(&ToolLifecycleEventKind::Detached {
                reason: "slow".into(),
            })
            .unwrap();
        lifecycle
            .apply(&ToolLifecycleEventKind::Reattached)
            .unwrap();
        assert_eq!(lifecycle.state, ToolLifecycleState::Running);
        lifecycle
            .apply(&ToolLifecycleEventKind::Failed {
                error: "timeout".into(),
            })
            .unwrap();
        let receipt = lifecycle.receipt().unwrap();
        assert_eq!(receipt.status, ToolReceiptStatus::Failed);
        assert!(
            receipt.detached,
            "a reattached call still records it was detached"
        );
        let ordinary_receipt = {
            let mut plain =
                ToolLifecycle::from_declared(invocation(), ToolLimits::default()).unwrap();
            plain
                .apply(&ToolLifecycleEventKind::Started { job_id: None })
                .unwrap();
            plain
                .apply(&ToolLifecycleEventKind::Completed {
                    output: Value::Null,
                    truncated: false,
                })
                .unwrap();
            plain.receipt().unwrap().clone()
        };
        assert!(!ordinary_receipt.detached);
    }

    #[test]
    fn failed_receipt_contains_the_terminal_error_diagnostic() {
        let mut lifecycle =
            ToolLifecycle::from_declared(invocation(), ToolLimits::default()).unwrap();
        lifecycle
            .apply(&ToolLifecycleEventKind::Started { job_id: None })
            .unwrap();
        lifecycle
            .apply(&ToolLifecycleEventKind::Failed {
                error: "permission denied".into(),
            })
            .unwrap();
        let receipt = lifecycle.receipt().unwrap();
        assert_eq!(receipt.status, ToolReceiptStatus::Failed);
        assert_eq!(receipt.diagnostics.len(), 1);
        assert_eq!(receipt.diagnostics[0].message, "permission denied");
    }
}
