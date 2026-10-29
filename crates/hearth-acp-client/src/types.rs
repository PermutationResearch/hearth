use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt;
use std::time::Duration;

/// Failure reported by the ACP transport or its peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The connection or a required channel closed.
    Closed,
    /// A message or state transition violated the protocol.
    Protocol(String),
    /// A configured or implementation limit was reached.
    Limit(&'static str),
    /// A request, write, permission decision, or join timed out.
    Timeout,
    /// An I/O operation failed.
    Io(String),
    /// The peer returned a JSON-RPC error.
    ///
    /// The code and message are supplied by the remote peer.
    Remote {
        /// JSON-RPC error code supplied by the peer.
        code: i64,
        /// Error message supplied by the peer.
        message: String,
    },
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for Error {}

/// Bounds on transport buffering, concurrency, and waiting.
#[derive(Clone, Debug)]
pub struct Limits {
    /// Maximum size of an inbound or outbound frame in bytes.
    pub max_frame_bytes: usize,
    /// Maximum serialized bytes reserved by queued outbound commands.
    pub max_outbound_bytes: usize,
    /// Maximum number of requests awaiting responses.
    pub max_inflight: usize,
    /// Maximum number of permission requests awaiting a decision.
    pub max_pending_permissions: usize,
    /// Maximum number of events awaiting receipt.
    pub queued_events: usize,
    /// Maximum time to wait for a request response.
    pub request_timeout: Duration,
    /// Maximum time to wait for a permission decision.
    pub permission_timeout: Duration,
    /// Maximum time for a transport write or writer shutdown.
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
/// Identifier assigned by the agent to an ACP session.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(
    /// Opaque identifier supplied by the agent.
    pub String,
);

/// Agent request IDs live in a separate direction from the client's numeric IDs.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PermissionId {
    /// Numeric JSON-RPC request identifier.
    Number(i64),
    /// String JSON-RPC request identifier.
    String(String),
}

/// One choice offered by the agent for a permission request.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionOption {
    /// Identifier used to select this option.
    pub option_id: String,
    /// Human-readable name supplied by the agent.
    pub name: String,
    /// ACP option kind, such as `allow_once` or `reject_once`.
    pub kind: String,
}
/// Decision sent in response to an observed permission request.
#[derive(Clone, Debug)]
pub enum PermissionOutcome {
    /// Decline to select an option.
    Cancelled,
    /// Select an eligible one-call option by its identifier.
    Selected(String),
}
/// An agent callback observed during session loading or a prompt.
#[derive(Clone, Debug)]
pub enum Event {
    /// Historical replay is never a new execution request.
    HistoryUpdate {
        /// Session whose history is being loaded.
        session_id: SessionId,
        /// Agent-supplied update object.
        update: Value,
    },
    /// An update emitted during a live prompt.
    Update {
        /// Session receiving the update.
        session_id: SessionId,
        /// Agent-supplied update object.
        update: Value,
    },
    /// A permission request requiring a caller decision.
    Permission {
        /// Request identifier to use when answering.
        id: PermissionId,
        /// Session associated with the request.
        session_id: SessionId,
        /// Agent-supplied tool call description.
        tool_call: Value,
        /// Options offered by the agent; only one-call options may be selected.
        options: Vec<PermissionOption>,
    },
}
/// Negotiated protocol and capabilities returned by initialization.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    /// Protocol version returned by the agent.
    pub protocol_version: u32,
    /// Agent capability object.
    pub agent_capabilities: Value,
    /// Authentication methods advertised by the agent.
    pub auth_methods: Vec<Value>,
}
/// Completion information returned by a prompt.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptResult {
    /// Agent-supplied reason for stopping the prompt.
    pub stop_reason: String,
}
