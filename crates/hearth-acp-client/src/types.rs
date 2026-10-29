use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Closed,
    Protocol(String),
    Limit(&'static str),
    Timeout,
    Io(String),
    Remote { code: i64, message: String },
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Debug)]
pub struct Limits {
    pub max_frame_bytes: usize,
    pub max_outbound_bytes: usize,
    pub max_inflight: usize,
    pub max_pending_permissions: usize,
    pub queued_events: usize,
    pub request_timeout: Duration,
    pub permission_timeout: Duration,
    pub write_timeout: Duration,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            max_frame_bytes: 64 * 1024,
            max_outbound_bytes: 128 * 1024,
            max_inflight: 8,
            max_pending_permissions: 8,
            queued_events: 64,
            request_timeout: Duration::from_secs(60),
            permission_timeout: Duration::from_secs(30),
            write_timeout: Duration::from_secs(5),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(pub String);

/// Agent request IDs live in a separate direction from the client's numeric IDs.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PermissionId {
    Number(i64),
    String(String),
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: String,
}
#[derive(Clone, Debug)]
pub enum PermissionOutcome {
    Cancelled,
    Selected(String),
}
#[derive(Clone, Debug)]
pub enum Event {
    /// Historical replay is never a new execution request.
    HistoryUpdate {
        session_id: SessionId,
        update: Value,
    },
    Update {
        session_id: SessionId,
        update: Value,
    },
    Permission {
        id: PermissionId,
        session_id: SessionId,
        tool_call: Value,
        options: Vec<PermissionOption>,
    },
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    pub protocol_version: u32,
    pub agent_capabilities: Value,
    pub auth_methods: Vec<Value>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptResult {
    pub stop_reason: String,
}
