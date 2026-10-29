//! Sans-IO MCP client protocol core — nanocodex adoption Phase 6, bead
//! `hsm-nanocodex-mcp-tool-search-ls8`.
//!
//! ## Provenance (Apache-2.0 §4)
//!
//! Behavioral reference: nanocodex `crates/nanocodex-mcp/src/client.rs` (the
//! `connect`/`finish_startup` handshake sequence over rmcp) and the wire
//! shapes exercised by its deterministic fixture
//! `crates/nanocodex-mcp/tests/fixtures/stdio-server.mjs`, pinned at commit
//! `81386c9885c96c91fba235d634e391b198e660f1`
//! (<https://github.com/gakonst/nanocodex>, `MIT OR Apache-2.0`,
//! Copyright (c) 2026 Nanocodex Contributors). Vendored reference source
//! lives at `third_party/nanocodex/`; see its `PROVENANCE.md`.
//!
//! **Modifications from upstream:**
//! - **Sans-IO.** Upstream drives rmcp transports (child processes, HTTP).
//!   Here [`McpClientSession`] is a pure JSON-RPC state machine: it produces
//!   request [`serde_json::Value`]s and validates response envelopes; the
//!   embedder owns the governed byte transport, timeouts, and process
//!   lifecycle. No process is spawned and no network is touched here.
//! - **Explicit protocol version.** Upstream's SDK owns the negotiated
//!   version. This session takes the version as configuration and fails
//!   closed unless the server echoes exactly the offered version — stricter
//!   than downgrade negotiation, deliberately, so a governed deployment pins
//!   what it audited.
//! - **One request in flight.** The session refuses concurrent requests and
//!   out-of-order accepts, so a confused embedder cannot cross-wire
//!   responses; ids are checked exactly.
//! - **Bounded results.** A response larger than [`MCP_MAX_RESULT_BYTES`]
//!   (the same 8 MiB cap as the code-mode wire) fails closed.
//!
//! Ported faithfully (as pinned by the fixture): the `initialize` →
//! `notifications/initialized` → `tools/list` (cursor pagination) →
//! `tools/call` sequence; tool discovery fields (`name`, optional `title` /
//! `description`, `inputSchema`, optional `outputSchema`); and the
//! `content` / `structuredContent` / `isError` call-result envelope.

use serde_json::{json, Map, Value};

use crate::mcp_config::McpServer;
use crate::tool_search::DeferredToolEntry;

/// Upper bound on one accepted response, matching the code-mode wire cap.
pub const MCP_MAX_RESULT_BYTES: usize = 8 * 1024 * 1024;

/// Every way the protocol core can refuse. Malformed responses leave the
/// session unchanged. A JSON-RPC error is a terminal response and consumes
/// the outstanding request.
#[derive(Debug, thiserror::Error)]
pub enum McpProtocolError {
    #[error("session configuration must not be empty")]
    EmptyConfiguration,
    #[error("{operation} is out of order in state {state}")]
    OutOfOrder {
        operation: &'static str,
        state: &'static str,
    },
    #[error("one request is already in flight; accept its response first")]
    RequestInFlight,
    #[error("no request is in flight")]
    NoRequestInFlight,
    #[error("response is not JSON-RPC 2.0")]
    WrongJsonRpc,
    #[error("response id does not match the outstanding request id {expected}")]
    IdMismatch { expected: u64 },
    #[error("response answers a different outstanding method")]
    MethodMismatch,
    #[error("server returned error {code}: {message}")]
    ErrorResponse { code: i64, message: String },
    #[error("response has no result object")]
    MissingResult,
    #[error("server negotiated protocol version `{returned}`, offered `{offered}`")]
    ProtocolVersionMismatch { offered: String, returned: String },
    #[error("malformed result: {0}")]
    MalformedResult(&'static str),
    #[error("response of {bytes} bytes exceeds the {limit}-byte bound")]
    OversizedResult { bytes: usize, limit: usize },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SessionState {
    Created,
    Initializing,
    InitializeAccepted,
    Ready,
}

impl SessionState {
    fn name(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Initializing => "initializing",
            Self::InitializeAccepted => "initialize-accepted",
            Self::Ready => "ready",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outstanding {
    Initialize,
    ToolsList,
    ToolCall,
    ResourcesList,
    ResourcesRead,
    PromptsList,
    PromptsGet,
}

/// One discovered remote tool, as returned by `tools/list`.
#[derive(Clone, Debug)]
pub struct McpDiscoveredTool {
    pub name: String,
    pub title: Option<String>,
    pub description: String,
    pub input_schema: Map<String, Value>,
    pub output_schema: Option<Map<String, Value>>,
}

/// One page of discovery results.
#[derive(Clone, Debug)]
pub struct McpToolsPage {
    pub tools: Vec<McpDiscoveredTool>,
    pub next_cursor: Option<String>,
}

/// One accepted `tools/call` result.
#[derive(Clone, Debug)]
pub struct McpToolCallResult {
    /// Raw `content` items, in order.
    pub content: Vec<Value>,
    /// `structuredContent`, when present.
    pub structured_content: Option<Value>,
    /// The server's `isError` flag (absent means success).
    pub is_error: bool,
    /// All `type: "text"` content joined with newlines.
    pub text: String,
}

/// One cursor-paginated `resources/list` page. Resource metadata is kept as
/// opaque JSON because MCP servers may advertise provider-specific fields;
/// the transport still bounds and validates the page envelope.
#[derive(Clone, Debug)]
pub struct McpResourcesPage {
    pub resources: Vec<Value>,
    pub next_cursor: Option<String>,
}

/// One cursor-paginated `prompts/list` page.
#[derive(Clone, Debug)]
pub struct McpPromptsPage {
    pub prompts: Vec<Value>,
    pub next_cursor: Option<String>,
}

/// Accepted `resources/read` result.
#[derive(Clone, Debug)]
pub struct McpResourceReadResult {
    pub contents: Vec<Value>,
}

/// Accepted `prompts/get` result.
#[derive(Clone, Debug)]
pub struct McpPromptGetResult {
    pub description: Option<String>,
    pub messages: Vec<Value>,
}

/// Sans-IO MCP client session: a strict JSON-RPC 2.0 state machine over the
/// initialize / initialized / tools-list / tools-call sequence.
pub struct McpClientSession {
    protocol_version: String,
    client_name: String,
    client_version: String,
    state: SessionState,
    next_id: u64,
    outstanding: Option<(u64, Outstanding)>,
}

impl McpClientSession {
    /// Creates a session pinned to one protocol version.
    ///
    /// # Errors
    ///
    /// [`McpProtocolError::EmptyConfiguration`] when any field is blank.
    pub fn new(
        protocol_version: &str,
        client_name: &str,
        client_version: &str,
    ) -> Result<Self, McpProtocolError> {
        if protocol_version.trim().is_empty()
            || client_name.trim().is_empty()
            || client_version.trim().is_empty()
        {
            return Err(McpProtocolError::EmptyConfiguration);
        }
        Ok(Self {
            protocol_version: protocol_version.to_owned(),
            client_name: client_name.to_owned(),
            client_version: client_version.to_owned(),
            state: SessionState::Created,
            next_id: 1,
            outstanding: None,
        })
    }

    /// The `initialize` request. Valid once, first.
    ///
    /// # Errors
    ///
    /// Out-of-order or in-flight violations.
    pub fn initialize_request(&mut self) -> Result<Value, McpProtocolError> {
        if self.state != SessionState::Created {
            return Err(self.out_of_order("initialize"));
        }
        let id = self.begin(Outstanding::Initialize)?;
        self.state = SessionState::Initializing;
        Ok(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "initialize",
            "params": {
                "protocolVersion": self.protocol_version,
                "capabilities": {},
                "clientInfo": {
                    "name": self.client_name,
                    "version": self.client_version,
                },
            },
        }))
    }

    /// Accepts the `initialize` response, requiring the exact offered
    /// protocol version.
    ///
    /// # Errors
    ///
    /// Envelope violations or a version mismatch.
    pub fn accept_initialize(&mut self, response: &Value) -> Result<(), McpProtocolError> {
        let result = self.accept(response, Outstanding::Initialize)?;
        let returned = result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .ok_or(McpProtocolError::MalformedResult(
                "initialize result has no protocolVersion string",
            ))?;
        if returned != self.protocol_version {
            // The handshake is dead; the embedder must disconnect.
            return Err(McpProtocolError::ProtocolVersionMismatch {
                offered: self.protocol_version.clone(),
                returned: returned.to_owned(),
            });
        }
        self.outstanding = None;
        self.state = SessionState::InitializeAccepted;
        Ok(())
    }

    /// The `notifications/initialized` notification completing the handshake.
    ///
    /// # Errors
    ///
    /// Out-of-order violations.
    pub fn initialized_notification(&mut self) -> Result<Value, McpProtocolError> {
        if self.state != SessionState::InitializeAccepted {
            return Err(self.out_of_order("notifications/initialized"));
        }
        self.state = SessionState::Ready;
        Ok(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
    }

    /// A `tools/list` request, optionally continuing from a cursor.
    ///
    /// # Errors
    ///
    /// Out-of-order or in-flight violations.
    pub fn tools_list_request(&mut self, cursor: Option<&str>) -> Result<Value, McpProtocolError> {
        if self.state != SessionState::Ready {
            return Err(self.out_of_order("tools/list"));
        }
        let id = self.begin(Outstanding::ToolsList)?;
        let params = match cursor {
            Some(cursor) => json!({ "cursor": cursor }),
            None => json!({}),
        };
        Ok(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/list",
            "params": params,
        }))
    }

    /// Accepts one `tools/list` page.
    ///
    /// # Errors
    ///
    /// Envelope violations or a malformed page.
    pub fn accept_tools_list(
        &mut self,
        response: &Value,
    ) -> Result<McpToolsPage, McpProtocolError> {
        let result = self.accept(response, Outstanding::ToolsList)?;
        let tools = result.get("tools").and_then(Value::as_array).ok_or(
            McpProtocolError::MalformedResult("tools/list result has no tools array"),
        )?;
        let mut discovered = Vec::with_capacity(tools.len());
        for tool in tools {
            let name = tool
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.trim().is_empty())
                .ok_or(McpProtocolError::MalformedResult(
                    "discovered tool has no name",
                ))?;
            let input_schema = tool.get("inputSchema").and_then(Value::as_object).ok_or(
                McpProtocolError::MalformedResult("discovered tool has no inputSchema object"),
            )?;
            if !model_visible(tool)? {
                continue;
            }
            discovered.push(McpDiscoveredTool {
                name: name.to_owned(),
                title: tool.get("title").and_then(Value::as_str).map(str::to_owned),
                description: tool
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                input_schema: input_schema.clone(),
                output_schema: tool.get("outputSchema").and_then(Value::as_object).cloned(),
            });
        }
        let next_cursor = result
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|cursor| !cursor.is_empty())
            .map(str::to_owned);
        self.outstanding = None;
        Ok(McpToolsPage {
            tools: discovered,
            next_cursor,
        })
    }

    /// A cursor-paginated `resources/list` request.
    pub fn resources_list_request(
        &mut self,
        cursor: Option<&str>,
    ) -> Result<Value, McpProtocolError> {
        if self.state != SessionState::Ready {
            return Err(self.out_of_order("resources/list"));
        }
        let id = self.begin(Outstanding::ResourcesList)?;
        Ok(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "resources/list",
            "params": cursor.map(|value| json!({"cursor": value})).unwrap_or_else(|| json!({})),
        }))
    }

    /// Accepts one `resources/list` page.
    pub fn accept_resources_list(
        &mut self,
        response: &Value,
    ) -> Result<McpResourcesPage, McpProtocolError> {
        let result = self.accept(response, Outstanding::ResourcesList)?;
        let resources = result
            .get("resources")
            .and_then(Value::as_array)
            .ok_or(McpProtocolError::MalformedResult(
                "resources/list result has no resources array",
            ))?
            .clone();
        let next_cursor = result
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|cursor| !cursor.is_empty())
            .map(str::to_owned);
        self.outstanding = None;
        Ok(McpResourcesPage {
            resources,
            next_cursor,
        })
    }

    /// Reads one MCP resource URI.
    pub fn resources_read_request(&mut self, uri: &str) -> Result<Value, McpProtocolError> {
        if self.state != SessionState::Ready {
            return Err(self.out_of_order("resources/read"));
        }
        if uri.trim().is_empty() {
            return Err(McpProtocolError::MalformedResult(
                "resources/read requires a non-empty uri",
            ));
        }
        let id = self.begin(Outstanding::ResourcesRead)?;
        Ok(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "resources/read",
            "params": {"uri": uri},
        }))
    }

    /// Accepts one `resources/read` result.
    pub fn accept_resources_read(
        &mut self,
        response: &Value,
    ) -> Result<McpResourceReadResult, McpProtocolError> {
        let result = self.accept(response, Outstanding::ResourcesRead)?;
        let contents = result
            .get("contents")
            .and_then(Value::as_array)
            .ok_or(McpProtocolError::MalformedResult(
                "resources/read result has no contents array",
            ))?
            .clone();
        self.outstanding = None;
        Ok(McpResourceReadResult { contents })
    }

    /// A cursor-paginated `prompts/list` request.
    pub fn prompts_list_request(
        &mut self,
        cursor: Option<&str>,
    ) -> Result<Value, McpProtocolError> {
        if self.state != SessionState::Ready {
            return Err(self.out_of_order("prompts/list"));
        }
        let id = self.begin(Outstanding::PromptsList)?;
        Ok(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "prompts/list",
            "params": cursor.map(|value| json!({"cursor": value})).unwrap_or_else(|| json!({})),
        }))
    }

    /// Accepts one `prompts/list` page.
    pub fn accept_prompts_list(
        &mut self,
        response: &Value,
    ) -> Result<McpPromptsPage, McpProtocolError> {
        let result = self.accept(response, Outstanding::PromptsList)?;
        let prompts = result
            .get("prompts")
            .and_then(Value::as_array)
            .ok_or(McpProtocolError::MalformedResult(
                "prompts/list result has no prompts array",
            ))?
            .clone();
        let next_cursor = result
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|cursor| !cursor.is_empty())
            .map(str::to_owned);
        self.outstanding = None;
        Ok(McpPromptsPage {
            prompts,
            next_cursor,
        })
    }

    /// Gets one named MCP prompt with optional arguments.
    pub fn prompts_get_request(
        &mut self,
        name: &str,
        arguments: Map<String, Value>,
    ) -> Result<Value, McpProtocolError> {
        if self.state != SessionState::Ready {
            return Err(self.out_of_order("prompts/get"));
        }
        if name.trim().is_empty() {
            return Err(McpProtocolError::MalformedResult(
                "prompts/get requires a non-empty name",
            ));
        }
        let id = self.begin(Outstanding::PromptsGet)?;
        Ok(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "prompts/get",
            "params": {"name": name, "arguments": arguments},
        }))
    }

    /// Accepts one `prompts/get` result.
    pub fn accept_prompts_get(
        &mut self,
        response: &Value,
    ) -> Result<McpPromptGetResult, McpProtocolError> {
        let result = self.accept(response, Outstanding::PromptsGet)?;
        let messages = result
            .get("messages")
            .and_then(Value::as_array)
            .ok_or(McpProtocolError::MalformedResult(
                "prompts/get result has no messages array",
            ))?
            .clone();
        self.outstanding = None;
        Ok(McpPromptGetResult {
            description: result
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_owned),
            messages,
        })
    }

    /// Builds a JSON-RPC response to a server-originated elicitation request.
    /// Server requests are not accepted as ordinary client responses: the
    /// caller must supply the exact request id it observed, which keeps a late
    /// response from being paired with another request.
    pub fn elicitation_response(
        request_id: u64,
        action: &str,
        content: Value,
    ) -> Result<Value, McpProtocolError> {
        if request_id == 0 || action.trim().is_empty() {
            return Err(McpProtocolError::MalformedResult(
                "elicitation response requires a request id and action",
            ));
        }
        Ok(json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "result": {"action": action, "content": content},
        }))
    }

    /// A `tools/call` request for one remote tool.
    ///
    /// # Errors
    ///
    /// Out-of-order or in-flight violations.
    pub fn tool_call_request(
        &mut self,
        remote_name: &str,
        arguments: Map<String, Value>,
    ) -> Result<Value, McpProtocolError> {
        if self.state != SessionState::Ready {
            return Err(self.out_of_order("tools/call"));
        }
        let id = self.begin(Outstanding::ToolCall)?;
        Ok(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": { "name": remote_name, "arguments": arguments },
        }))
    }

    /// Accepts one `tools/call` result. A server-side `isError` is surfaced,
    /// never hidden and never converted into a protocol failure.
    ///
    /// # Errors
    ///
    /// Envelope violations or a malformed result.
    pub fn accept_tool_call(
        &mut self,
        response: &Value,
    ) -> Result<McpToolCallResult, McpProtocolError> {
        let result = self.accept(response, Outstanding::ToolCall)?;
        let content = result
            .get("content")
            .and_then(Value::as_array)
            .ok_or(McpProtocolError::MalformedResult(
                "tools/call result has no content array",
            ))?
            .clone();
        let text = content
            .iter()
            .filter(|item| item.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n");
        let is_error = match result.get("isError") {
            None => false,
            Some(value) => value.as_bool().ok_or(McpProtocolError::MalformedResult(
                "tools/call isError must be a boolean",
            ))?,
        };
        self.outstanding = None;
        Ok(McpToolCallResult {
            structured_content: result.get("structuredContent").cloned(),
            is_error,
            content,
            text,
        })
    }

    fn begin(&mut self, kind: Outstanding) -> Result<u64, McpProtocolError> {
        if self.outstanding.is_some() {
            return Err(McpProtocolError::RequestInFlight);
        }
        let id = self.next_id;
        self.next_id += 1;
        self.outstanding = Some((id, kind));
        Ok(id)
    }

    /// Shared envelope acceptance: size bound, JSON-RPC version, id and
    /// method matching, and the error-object check. An error response
    /// consumes the request; successful results are consumed by the caller
    /// after their method-specific validation.
    fn accept(
        &mut self,
        response: &Value,
        expected: Outstanding,
    ) -> Result<Value, McpProtocolError> {
        let (id, kind) = self
            .outstanding
            .ok_or(McpProtocolError::NoRequestInFlight)?;
        let bytes = serde_json::to_vec(response)
            .map(|encoded| encoded.len())
            .unwrap_or(usize::MAX);
        if bytes > MCP_MAX_RESULT_BYTES {
            return Err(McpProtocolError::OversizedResult {
                bytes,
                limit: MCP_MAX_RESULT_BYTES,
            });
        }
        if response.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err(McpProtocolError::WrongJsonRpc);
        }
        if response.get("id").and_then(Value::as_u64) != Some(id) {
            return Err(McpProtocolError::IdMismatch { expected: id });
        }
        if kind != expected {
            return Err(McpProtocolError::MethodMismatch);
        }
        if let Some(error) = response.get("error") {
            let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unspecified error")
                .to_owned();
            self.outstanding = None;
            return Err(McpProtocolError::ErrorResponse { code, message });
        }
        let result = response
            .get("result")
            .cloned()
            .ok_or(McpProtocolError::MissingResult)?;
        Ok(result)
    }

    fn out_of_order(&self, operation: &'static str) -> McpProtocolError {
        McpProtocolError::OutOfOrder {
            operation,
            state: self.state.name(),
        }
    }
}

/// Whether a discovered tool may be offered to the model. MCP Apps tools
/// declare `_meta.ui.visibility`; absent means `["model", "app"]`. Tools
/// visible only to an app iframe (for example the openai/mcp-extensions
/// `mentions/search` tool) are skipped, because this host renders no MCP Apps.
fn model_visible(tool: &Value) -> Result<bool, McpProtocolError> {
    let Some(visibility) = tool
        .get("_meta")
        .and_then(|meta| meta.get("ui"))
        .and_then(|ui| ui.get("visibility"))
    else {
        return Ok(true);
    };
    let audiences = visibility
        .as_array()
        .ok_or(McpProtocolError::MalformedResult(
            "discovered tool _meta.ui.visibility is not an array",
        ))?;
    Ok(audiences
        .iter()
        .any(|audience| audience.as_str() == Some("model")))
}

/// Builds deferred catalog entries for one discovery page, applying the
/// server's enabled/disabled tool filters.
#[must_use]
pub fn deferred_entries_for_page(
    server: &McpServer,
    server_name: &str,
    page: &McpToolsPage,
) -> Vec<DeferredToolEntry> {
    page.tools
        .iter()
        .filter(|tool| server.includes_tool(&tool.name))
        .map(|tool| {
            DeferredToolEntry::new(
                server_name,
                &tool.name,
                tool.title.as_deref(),
                &tool.description,
                &tool.input_schema,
                tool.output_schema.as_ref(),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_config::McpServer;
    use crate::tool_search::canonical_tool_name;
    use serde_json::{json, Map, Value};

    const VERSION: &str = "2026-test-version";

    fn fresh() -> McpClientSession {
        McpClientSession::new(VERSION, "hearth-agent-tools-test", "0.1.0").unwrap()
    }

    /// Builds the fixture-shaped response envelope for a request id.
    fn reply(id: u64, result: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "result": result })
    }

    fn initialize_result() -> Value {
        json!({
            "protocolVersion": VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "nanocodex-test-mcp", "version": "0.1.0" },
        })
    }

    fn echo_tools_page() -> Value {
        json!({
            "tools": [{
                "name": "echo",
                "description": "Echo a message from the deterministic MCP fixture.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "message": { "type": "string" } },
                    "required": ["message"],
                    "additionalProperties": false,
                },
            }],
        })
    }

    fn ready_session() -> McpClientSession {
        let mut session = fresh();
        let request = session.initialize_request().unwrap();
        let id = request["id"].as_u64().unwrap();
        session
            .accept_initialize(&reply(id, initialize_result()))
            .unwrap();
        session.initialized_notification().unwrap();
        session
    }

    #[test]
    fn handshake_and_discovery_follow_the_documented_wire_shapes() {
        let mut session = fresh();
        let request = session.initialize_request().unwrap();
        assert_eq!(request["jsonrpc"], "2.0");
        assert_eq!(request["method"], "initialize");
        assert_eq!(request["params"]["protocolVersion"], VERSION);
        assert_eq!(
            request["params"]["clientInfo"]["name"],
            "hearth-agent-tools-test"
        );
        assert!(request["params"]["capabilities"].is_object());
        let id = request["id"].as_u64().unwrap();

        session
            .accept_initialize(&reply(id, initialize_result()))
            .unwrap();
        let notification = session.initialized_notification().unwrap();
        assert_eq!(notification["method"], "notifications/initialized");
        assert!(
            notification.get("id").is_none(),
            "notifications carry no id"
        );

        let request = session.tools_list_request(None).unwrap();
        assert_eq!(request["method"], "tools/list");
        let id = request["id"].as_u64().unwrap();
        let page = session
            .accept_tools_list(&reply(id, echo_tools_page()))
            .unwrap();
        assert!(page.next_cursor.is_none());
        assert_eq!(page.tools.len(), 1);
        assert_eq!(page.tools[0].name, "echo");

        let server = McpServer::stdio("node");
        let entries = deferred_entries_for_page(&server, "fixture", &page);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].canonical_name,
            canonical_tool_name("fixture", "echo")
        );

        let mut arguments = Map::new();
        arguments.insert("message".into(), Value::String("hello".into()));
        let request = session.tool_call_request("echo", arguments).unwrap();
        assert_eq!(request["method"], "tools/call");
        assert_eq!(request["params"]["name"], "echo");
        assert_eq!(request["params"]["arguments"]["message"], "hello");
        let id = request["id"].as_u64().unwrap();
        let result = session
            .accept_tool_call(&reply(
                id,
                json!({
                    "content": [{ "type": "text", "text": "fixture:hello" }],
                    "structuredContent": { "echoed": "hello" },
                    "isError": false,
                }),
            ))
            .unwrap();
        assert!(!result.is_error);
        assert_eq!(result.text, "fixture:hello");
        assert_eq!(
            result.structured_content,
            Some(json!({ "echoed": "hello" }))
        );
    }

    #[test]
    fn resources_prompts_and_elicitation_are_typed_without_tool_fallbacks() {
        let mut session = ready_session();

        let request = session.resources_list_request(None).unwrap();
        assert_eq!(request["method"], "resources/list");
        let page = session
            .accept_resources_list(&reply(
                request["id"].as_u64().unwrap(),
                json!({"resources":[{"uri":"company://status"}],"nextCursor":"next"}),
            ))
            .unwrap();
        assert_eq!(page.resources.len(), 1);
        assert_eq!(page.next_cursor.as_deref(), Some("next"));

        let request = session.resources_read_request("company://status").unwrap();
        let read = session
            .accept_resources_read(&reply(
                request["id"].as_u64().unwrap(),
                json!({"contents":[{"uri":"company://status","text":"ok"}]}),
            ))
            .unwrap();
        assert_eq!(read.contents.len(), 1);

        let request = session.prompts_list_request(None).unwrap();
        let page = session
            .accept_prompts_list(&reply(
                request["id"].as_u64().unwrap(),
                json!({"prompts":[{"name":"status"}]}),
            ))
            .unwrap();
        assert_eq!(page.prompts.len(), 1);

        let request = session.prompts_get_request("status", Map::new()).unwrap();
        let prompt = session
            .accept_prompts_get(&reply(
                request["id"].as_u64().unwrap(),
                json!({"description":"status prompt","messages":[{"role":"user"}]}),
            ))
            .unwrap();
        assert_eq!(prompt.description.as_deref(), Some("status prompt"));
        assert_eq!(prompt.messages.len(), 1);

        let response =
            McpClientSession::elicitation_response(7, "accept", json!({"answer":"yes"})).unwrap();
        assert_eq!(response["id"], 7);
        assert_eq!(response["result"]["action"], "accept");
    }

    #[test]
    fn a_different_protocol_version_fails_closed() {
        let mut session = fresh();
        let request = session.initialize_request().unwrap();
        let id = request["id"].as_u64().unwrap();
        let mut result = initialize_result();
        result["protocolVersion"] = Value::String("something-else".into());
        let error = session.accept_initialize(&reply(id, result)).unwrap_err();
        assert!(matches!(
            error,
            McpProtocolError::ProtocolVersionMismatch { .. }
        ));
    }

    #[test]
    fn envelope_violations_fail_closed() {
        // Wrong JSON-RPC version.
        let mut session = fresh();
        let request = session.initialize_request().unwrap();
        let id = request["id"].as_u64().unwrap();
        let mut wrong_version = reply(id, initialize_result());
        wrong_version["jsonrpc"] = Value::String("1.0".into());
        assert!(matches!(
            session.accept_initialize(&wrong_version).unwrap_err(),
            McpProtocolError::WrongJsonRpc
        ));

        // Mismatched id.
        let mut session = fresh();
        let request = session.initialize_request().unwrap();
        let id = request["id"].as_u64().unwrap();
        assert!(matches!(
            session
                .accept_initialize(&reply(id + 7, initialize_result()))
                .unwrap_err(),
            McpProtocolError::IdMismatch { .. }
        ));

        // JSON-RPC error object.
        let mut session = fresh();
        let request = session.initialize_request().unwrap();
        let id = request["id"].as_u64().unwrap();
        let error_response = json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": "method not found" },
        });
        let error = session.accept_initialize(&error_response).unwrap_err();
        assert!(matches!(
            error,
            McpProtocolError::ErrorResponse { code: -32601, .. }
        ));

        // Missing result.
        let mut session = fresh();
        let request = session.initialize_request().unwrap();
        let id = request["id"].as_u64().unwrap();
        let empty = json!({ "jsonrpc": "2.0", "id": id });
        assert!(session.accept_initialize(&empty).is_err());
    }

    #[test]
    fn ordering_violations_fail_closed() {
        // tools/list before the handshake.
        let mut session = fresh();
        assert!(matches!(
            session.tools_list_request(None).unwrap_err(),
            McpProtocolError::OutOfOrder { .. }
        ));

        // A second request while one is in flight.
        let mut session = ready_session();
        session.tools_list_request(None).unwrap();
        assert!(matches!(
            session.tools_list_request(None).unwrap_err(),
            McpProtocolError::RequestInFlight
        ));

        // Accepting with nothing in flight.
        let mut session = ready_session();
        assert!(matches!(
            session
                .accept_tools_list(&reply(1, echo_tools_page()))
                .unwrap_err(),
            McpProtocolError::NoRequestInFlight
        ));

        // The initialized notification before the server accepted initialize.
        let mut session = fresh();
        assert!(matches!(
            session.initialized_notification().unwrap_err(),
            McpProtocolError::OutOfOrder { .. }
        ));

        // Accepting a tool call with a tools/list outstanding is refused.
        let mut session = ready_session();
        let request = session.tools_list_request(None).unwrap();
        let id = request["id"].as_u64().unwrap();
        assert!(session
            .accept_tool_call(&reply(id, json!({ "content": [] })))
            .is_err());
    }

    #[test]
    fn a_failed_tool_result_is_surfaced_not_hidden() {
        let mut session = ready_session();
        let mut arguments = Map::new();
        arguments.insert("message".into(), Value::String("__fail__".into()));
        let request = session.tool_call_request("echo", arguments).unwrap();
        let id = request["id"].as_u64().unwrap();
        let result = session
            .accept_tool_call(&reply(
                id,
                json!({
                    "content": [{ "type": "text", "text": "fixture:synthetic failure" }],
                    "isError": true,
                }),
            ))
            .unwrap();
        assert!(result.is_error);
        assert_eq!(result.text, "fixture:synthetic failure");
    }

    #[test]
    fn app_only_tools_are_not_discovered_for_the_model() {
        let mut session = ready_session();
        let request = session.tools_list_request(None).unwrap();
        let id = request["id"].as_u64().unwrap();
        // Shape published by openai/mcp-extensions for composer at-mentions.
        let page = json!({
            "tools": [
                {
                    "name": "search_mentions",
                    "inputSchema": { "type": "object" },
                    "_meta": {
                        "openai/extensions": { "mentions/search": {} },
                        "ui": { "visibility": ["app"] },
                    },
                },
                {
                    "name": "cad.library",
                    "inputSchema": { "type": "object" },
                    "_meta": {
                        "ui": {
                            "resourceUri": "ui://bits-and-bolts/library",
                            "visibility": ["model", "app"],
                        },
                        "openai/ui": { "entrypoints": [{ "type": "global" }] },
                    },
                },
                {
                    "name": "settings.read",
                    "inputSchema": { "type": "object" },
                    "_meta": { "ui": {} },
                },
            ],
        });
        let page = session.accept_tools_list(&reply(id, page)).unwrap();
        let names: Vec<&str> = page.tools.iter().map(|tool| tool.name.as_str()).collect();
        assert_eq!(names, ["cad.library", "settings.read"]);
    }

    #[test]
    fn malformed_tool_visibility_fails_closed() {
        let mut session = ready_session();
        let request = session.tools_list_request(None).unwrap();
        let id = request["id"].as_u64().unwrap();
        let page = json!({
            "tools": [{
                "name": "search_mentions",
                "inputSchema": { "type": "object" },
                "_meta": { "ui": { "visibility": "app" } },
            }],
        });
        let error = session.accept_tools_list(&reply(id, page)).unwrap_err();
        assert!(
            matches!(error, McpProtocolError::MalformedResult(_)),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn discovery_follows_next_cursor_pagination() {
        let mut session = ready_session();
        let request = session.tools_list_request(None).unwrap();
        let id = request["id"].as_u64().unwrap();
        let mut first = echo_tools_page();
        first["nextCursor"] = Value::String("page-2".into());
        let page = session.accept_tools_list(&reply(id, first)).unwrap();
        assert_eq!(page.next_cursor.as_deref(), Some("page-2"));

        let request = session
            .tools_list_request(page.next_cursor.as_deref())
            .unwrap();
        assert_eq!(request["params"]["cursor"], "page-2");
        let id = request["id"].as_u64().unwrap();
        let second = json!({
            "tools": [{
                "name": "read",
                "description": "Read a fixture value.",
                "inputSchema": { "type": "object" },
            }],
        });
        let page = session.accept_tools_list(&reply(id, second)).unwrap();
        assert!(page.next_cursor.is_none());
        assert_eq!(page.tools[0].name, "read");
    }

    #[test]
    fn an_oversized_result_fails_closed() {
        let mut session = ready_session();
        let mut arguments = Map::new();
        arguments.insert("message".into(), Value::String("hi".into()));
        let request = session.tool_call_request("echo", arguments).unwrap();
        let id = request["id"].as_u64().unwrap();
        let oversized = "x".repeat(MCP_MAX_RESULT_BYTES + 1);
        let error = session
            .accept_tool_call(&reply(
                id,
                json!({ "content": [{ "type": "text", "text": oversized }] }),
            ))
            .unwrap_err();
        assert!(matches!(error, McpProtocolError::OversizedResult { .. }));
    }

    #[test]
    fn server_tool_filters_apply_at_discovery() {
        let mut session = ready_session();
        let request = session.tools_list_request(None).unwrap();
        let id = request["id"].as_u64().unwrap();
        let page = session
            .accept_tools_list(&reply(id, echo_tools_page()))
            .unwrap();
        let filtered = McpServer::stdio("node").disabled_tools(["echo"]);
        assert!(deferred_entries_for_page(&filtered, "fixture", &page).is_empty());
        let admitted = McpServer::stdio("node").enabled_tools(["echo"]);
        assert_eq!(
            deferred_entries_for_page(&admitted, "fixture", &page).len(),
            1
        );
    }
}
