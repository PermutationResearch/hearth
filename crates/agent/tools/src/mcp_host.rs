//! Lazy, sans-I/O MCP activation around [`crate::mcp_protocol`].
//!
//! Constructing [`LazyMcpHost`] stores only validated server names and an
//! empty deferred catalog. The embedder must call [`LazyMcpHost::discover`]
//! after an explicit demand, then own every byte transport and process
//! lifecycle step. Search can expose metadata while discovery is incomplete;
//! only search hits become active in the deferred catalog.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::mcp_config::{McpServer, McpServerSet};
use crate::mcp_protocol::{
    deferred_entries_for_page, McpClientSession, McpDiscoveredTool, McpProtocolError,
    McpToolCallResult, McpToolsPage,
};
use crate::tool_search::{DeferredCatalog, SearchResponse};

/// A tool schema is metadata, not an unlimited data channel.
const MAX_INPUT_SCHEMA_BYTES: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum McpHostState {
    Dormant,
    Discovering,
    Ready,
}

#[derive(Debug, thiserror::Error)]
pub enum McpHostError {
    #[error("MCP discovery or tool search demand is required before activation")]
    DemandRequired,
    #[error("MCP host is already active")]
    AlreadyActive,
    #[error("unknown MCP server `{0}`")]
    UnknownServer(String),
    #[error("MCP server `{server}` has no pending protocol session")]
    NoSession { server: String },
    #[error("MCP protocol error: {0}")]
    Protocol(#[from] McpProtocolError),
    #[error("MCP tool search failed: {0}")]
    Search(String),
    #[error("MCP tool is not activated: `{0}`")]
    ToolNotActive(String),
    #[error("MCP tool input schema is invalid, unsupported, or too large")]
    InvalidInputSchema,
    #[error("MCP tool arguments do not match its input schema")]
    InvalidArguments,
}

/// One request the host must send over its own governed transport.
#[derive(Clone, Debug)]
pub struct McpDiscoveryRequest {
    pub server: String,
    pub message: Value,
}

/// A call for the embedder's governed transport; it has not been sent.
#[derive(Clone, Debug)]
pub struct McpCallRequest {
    pub server: String,
    pub message: Value,
}

/// Parsed and original MCP result. The original preserves extension metadata.
#[derive(Clone, Debug)]
pub struct McpCallResponse {
    pub parsed: McpToolCallResult,
    pub raw: Value,
}

pub struct LazyMcpHost {
    state: McpHostState,
    protocol_version: String,
    client_name: String,
    client_version: String,
    server_names: Vec<String>,
    /// Each server's configuration, for its enabled/disabled tool filters.
    configs: BTreeMap<String, McpServer>,
    /// Pages of a paginated tools/list not yet committed. Discarded when
    /// discovery fails, so no partial tool set is ever activated.
    partial: BTreeMap<String, Vec<McpDiscoveredTool>>,
    sessions: BTreeMap<String, McpClientSession>,
    catalog: DeferredCatalog,
    input_validators: BTreeMap<String, jsonschema::Validator>,
}

impl LazyMcpHost {
    /// Creates a dormant host. No protocol session or transport is created.
    pub fn new(
        servers: McpServerSet,
        protocol_version: impl Into<String>,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
    ) -> Self {
        let server_names = servers
            .servers()
            .iter()
            .map(|server| server.name.clone())
            .collect::<Vec<_>>();
        let configs = servers
            .servers()
            .iter()
            .map(|server| (server.name.clone(), server.config.clone()))
            .collect();
        Self {
            state: McpHostState::Dormant,
            protocol_version: protocol_version.into(),
            client_name: client_name.into(),
            client_version: client_version.into(),
            catalog: servers.catalog(),
            server_names,
            configs,
            partial: BTreeMap::new(),
            sessions: BTreeMap::new(),
            input_validators: BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn state(&self) -> McpHostState {
        self.state
    }

    #[must_use]
    pub fn pending_servers(&self) -> usize {
        self.catalog.pending_servers()
    }

    #[must_use]
    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    /// Activates discovery after an explicit demand. The returned initialize
    /// requests are data only; the caller decides whether and how to send
    /// them.
    pub fn discover(&mut self) -> Result<Vec<McpDiscoveryRequest>, McpHostError> {
        if self.state != McpHostState::Dormant {
            return Err(McpHostError::AlreadyActive);
        }
        let mut requests = Vec::with_capacity(self.server_names.len());
        for server in &self.server_names {
            let mut session = McpClientSession::new(
                &self.protocol_version,
                &self.client_name,
                &self.client_version,
            )?;
            let message = session.initialize_request()?;
            self.sessions.insert(server.clone(), session);
            requests.push(McpDiscoveryRequest {
                server: server.clone(),
                message,
            });
        }
        self.state = McpHostState::Discovering;
        Ok(requests)
    }

    /// Accepts initialize and returns the notification the embedder should
    /// send next.
    pub fn accept_initialize(
        &mut self,
        server: &str,
        response: &Value,
    ) -> Result<Value, McpHostError> {
        let session = self.session_mut(server)?;
        session.accept_initialize(response)?;
        Ok(session.initialized_notification()?)
    }

    /// Starts or continues deferred `tools/list` for one active server.
    pub fn tools_list_request(
        &mut self,
        server: &str,
        cursor: Option<&str>,
    ) -> Result<Value, McpHostError> {
        Ok(self.session_mut(server)?.tools_list_request(cursor)?)
    }

    /// Accepts one tools/list page. A pagination request is returned when the
    /// server supplies a cursor; the final page is committed to the deferred
    /// catalog without making any tool callable yet.
    pub fn accept_tools_page(
        &mut self,
        server: &str,
        response: &Value,
    ) -> Result<Option<Value>, McpHostError> {
        let page = self.session_mut(server)?.accept_tools_list(response)?;
        self.commit_page(server, page)
    }

    /// Records a failed discovery without activating any partial tool set.
    pub fn fail_discovery(
        &mut self,
        server: &str,
        error: impl Into<String>,
    ) -> Result<(), McpHostError> {
        if !self.sessions.contains_key(server) {
            return Err(McpHostError::UnknownServer(server.to_owned()));
        }
        self.partial.remove(server);
        self.catalog.complete_server(server, Err(error.into()));
        self.finish_if_ready();
        Ok(())
    }

    /// Searches the deferred catalog. The call itself is the explicit demand
    /// that permits discovery activation; callers should call `discover`
    /// first so the host can return initialize requests to its transport.
    pub fn search(
        &mut self,
        query: &str,
        limit: Option<usize>,
    ) -> Result<SearchResponse, McpHostError> {
        if self.state == McpHostState::Dormant {
            return Err(McpHostError::DemandRequired);
        }
        self.catalog
            .search(query, limit)
            .map_err(McpHostError::Search)
    }

    #[must_use]
    pub fn available_definitions(&self) -> Vec<crate::ToolDefinition> {
        self.catalog.available_definitions()
    }

    /// Declare only activated tools using their canonical names and result schemas.
    /// This does not activate tools or grant execution authority.
    pub fn script_declarations(&self) -> Result<String, crate::mcp_types::DeclarationError> {
        crate::mcp_types::generate_tool_types(&self.catalog.available_definitions())
    }

    /// Prepare a call to an activated tool on its discovered server.
    ///
    /// This performs no I/O and grants no authority. Before sending, the
    /// embedder must complete its access, approval and journal admission
    /// checks for this exact call before sending it.
    ///
    /// # Errors
    /// Returns an error if the name was not activated, the schema or arguments
    /// are invalid, or the session cannot start a call.
    pub fn tool_call_request(
        &mut self,
        canonical_name: &str,
        arguments: Map<String, Value>,
    ) -> Result<McpCallRequest, McpHostError> {
        self.validate_tool_arguments(canonical_name, &arguments)?;
        let entry = self
            .catalog
            .active_entry(canonical_name)
            .ok_or_else(|| McpHostError::ToolNotActive(canonical_name.to_owned()))?;
        let server = entry.server_name.clone();
        let message = self
            .session_mut(&server)?
            .tool_call_request(&entry.remote_name, arguments)?;
        Ok(McpCallRequest { server, message })
    }

    /// Check an activated tool's arguments before journal admission. The
    /// schema is compiled once per host; unsupported patterns, unresolved
    /// external references and oversized schemas fail closed. No schema
    /// reference is fetched from the network or filesystem.
    ///
    /// # Errors
    /// Returns an error for an inactive tool, unusable schema or invalid input.
    pub fn validate_tool_arguments(
        &mut self,
        canonical_name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<(), McpHostError> {
        self.prepare_tool_schema(canonical_name)?;
        let instance = Value::Object(arguments.clone());
        if !self.input_validators[canonical_name].is_valid(&instance) {
            return Err(McpHostError::InvalidArguments);
        }
        Ok(())
    }

    /// Compile one activated tool's input schema without initiating a call.
    /// Embedders can perform this work before admitting a live turn.
    ///
    /// # Errors
    /// Returns an error for an inactive tool or unusable schema.
    pub fn prepare_tool_schema(&mut self, canonical_name: &str) -> Result<(), McpHostError> {
        let entry = self
            .catalog
            .active_entry(canonical_name)
            .ok_or_else(|| McpHostError::ToolNotActive(canonical_name.to_owned()))?;
        if !self.input_validators.contains_key(canonical_name) {
            let schema = &entry.definition.parameters;
            let bytes = serde_json::to_vec(schema).map_err(|_| McpHostError::InvalidInputSchema)?;
            if bytes.len() > MAX_INPUT_SCHEMA_BYTES {
                return Err(McpHostError::InvalidInputSchema);
            }
            let validator = jsonschema::options()
                .offline()
                .with_pattern_options(jsonschema::PatternOptions::regex().size_limit(1024 * 1024))
                .build(schema)
                .map_err(|_| McpHostError::InvalidInputSchema)?;
            self.input_validators
                .insert(canonical_name.to_owned(), validator);
        }
        Ok(())
    }

    /// Validate a reply against the named server's pending call and retain its
    /// original result envelope for the caller.
    ///
    /// # Errors
    /// Returns a protocol error for a mismatched, malformed or remote error.
    pub fn accept_tool_call(
        &mut self,
        server: &str,
        response: &Value,
    ) -> Result<McpCallResponse, McpHostError> {
        let parsed = self.session_mut(server)?.accept_tool_call(response)?;
        let raw = response
            .get("result")
            .cloned()
            .ok_or(McpProtocolError::MissingResult)?;
        Ok(McpCallResponse { parsed, raw })
    }

    fn session_mut(&mut self, server: &str) -> Result<&mut McpClientSession, McpHostError> {
        if !self.server_names.iter().any(|name| name == server) {
            return Err(McpHostError::UnknownServer(server.to_owned()));
        }
        self.sessions
            .get_mut(server)
            .ok_or_else(|| McpHostError::NoSession {
                server: server.to_owned(),
            })
    }

    fn commit_page(
        &mut self,
        server: &str,
        page: McpToolsPage,
    ) -> Result<Option<Value>, McpHostError> {
        // Every page accumulates; only the last one commits them all (L02).
        self.partial
            .entry(server.to_owned())
            .or_default()
            .extend(page.tools);
        if let Some(cursor) = page.next_cursor {
            return Ok(Some(self.tools_list_request(server, Some(&cursor))?));
        }
        let all = McpToolsPage {
            tools: self.partial.remove(server).unwrap_or_default(),
            next_cursor: None,
        };
        let config = self
            .configs
            .get(server)
            .ok_or_else(|| McpHostError::UnknownServer(server.to_owned()))?;
        // The server's configured filters apply, as in eager discovery (L01).
        let entries = deferred_entries_for_page(config, server, &all);
        self.catalog.complete_server(server, Ok(entries));
        self.finish_if_ready();
        Ok(None)
    }

    fn finish_if_ready(&mut self) {
        if self.catalog.pending_servers() == 0 {
            self.state = McpHostState::Ready;
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{LazyMcpHost, McpHostError, McpHostState};
    use crate::mcp_config::{McpBuilder, McpServer};

    fn host() -> LazyMcpHost {
        let servers = McpBuilder::default()
            .server("demo", McpServer::stdio("node"))
            .build()
            .unwrap();
        LazyMcpHost::new(servers, "2025-06-18", "test", "0.1")
    }

    #[test]
    fn construction_is_dormant_and_search_cannot_activate_implicitly() {
        let mut host = host();
        assert_eq!(host.state(), McpHostState::Dormant);
        assert_eq!(host.session_count(), 0);
        assert!(matches!(
            host.search("calendar", None),
            Err(McpHostError::DemandRequired)
        ));
    }

    #[test]
    fn explicit_discovery_creates_sessions_and_search_activates_hits() {
        let mut host = host();
        let requests = host.discover().unwrap();
        assert_eq!(host.state(), McpHostState::Discovering);
        assert_eq!(host.session_count(), 1);
        assert_eq!(requests[0].message["method"], "initialize");

        let notification = host
            .accept_initialize(
                "demo",
                &json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "result": {"protocolVersion": "2025-06-18"}
                }),
            )
            .unwrap();
        assert_eq!(notification["method"], "notifications/initialized");

        let list = host.tools_list_request("demo", None).unwrap();
        let list_id = list["id"].clone();
        assert!(host
            .accept_tools_page(
                "demo",
                &json!({
                    "jsonrpc": "2.0",
                    "id": list_id,
                    "result": {"tools": [{
                        "name": "calendar_lookup",
                        "description": "Look up calendar events",
                        "inputSchema": {"type": "object", "properties": {}}
                    }]}
                }),
            )
            .unwrap()
            .is_none());
        assert_eq!(host.state(), McpHostState::Ready);
        assert!(host.search("calendar", None).unwrap().tools.len() == 1);
        assert_eq!(host.available_definitions().len(), 1);
    }

    fn tool(name: &str) -> serde_json::Value {
        json!({"name": name, "description": format!("The {name} tool"),
               "inputSchema": {"type": "object", "properties": {}}})
    }

    #[test]
    fn script_declarations_expose_only_activated_tools_and_the_result_wrapper() {
        let mut host = host();
        assert_eq!(
            host.script_declarations().unwrap(),
            "declare const tools: {\n};\n"
        );
        assert!(first_page(&mut host, json!({"tools": [
            {"name":"calendar_lookup", "description":"calendar events", "inputSchema":{"type":"object"},
             "outputSchema":{"type":"object", "properties":{"found":{"type":"boolean"}}, "required":["found"], "additionalProperties":false}},
            tool("mail_search"),
        ]})).is_none());
        assert_eq!(
            host.script_declarations().unwrap(),
            "declare const tools: {\n};\n"
        );
        assert_eq!(host.search("calendar", None).unwrap().tools.len(), 1);
        let declarations = host.script_declarations().unwrap();
        assert!(
            declarations.contains("\"mcp__demo__calendar_lookup\""),
            "{declarations}"
        );
        assert!(!declarations.contains("mail_search"), "{declarations}");
        assert!(
            declarations.contains("\"content\": Array<"),
            "{declarations}"
        );
        assert!(
            declarations.contains("\"structuredContent\"?: { \"found\": boolean; }"),
            "{declarations}"
        );
    }

    /// Initialize `demo` and answer its first tools/list with `first`.
    fn first_page(host: &mut LazyMcpHost, first: serde_json::Value) -> Option<serde_json::Value> {
        host.discover().unwrap();
        host.accept_initialize(
            "demo",
            &json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": "2025-06-18"}}),
        )
        .unwrap();
        let list = host.tools_list_request("demo", None).unwrap();
        host.accept_tools_page(
            "demo",
            &json!({"jsonrpc": "2.0", "id": list["id"].clone(), "result": first}),
        )
        .unwrap()
    }

    /// L01: lazy discovery keeps the server's configured tool filters.
    #[test]
    fn discovery_keeps_the_servers_tool_filters() {
        let servers = McpBuilder::default()
            .server("demo", McpServer::stdio("node").disabled_tools(["rm"]))
            .build()
            .unwrap();
        let mut host = LazyMcpHost::new(servers, "2025-06-18", "test", "0.1");
        assert!(first_page(
            &mut host,
            json!({"tools": [tool("calendar_lookup"), tool("rm")]})
        )
        .is_none());
        assert_eq!(host.state(), McpHostState::Ready);
        assert!(
            host.search("rm", None).unwrap().tools.is_empty(),
            "a disabled tool was discovered"
        );
        assert_eq!(host.search("calendar", None).unwrap().tools.len(), 1);
        assert_eq!(host.available_definitions().len(), 1);
    }

    /// L02: every page of a paginated tools/list reaches the catalog.
    #[test]
    fn paginated_discovery_keeps_every_page() {
        let mut host = host();
        let next = first_page(
            &mut host,
            json!({"tools": [tool("calendar_lookup")], "nextCursor": "page-2"}),
        )
        .expect("a cursor asks for the next page");
        assert_eq!(next["params"]["cursor"], "page-2");
        assert_eq!(
            host.state(),
            McpHostState::Discovering,
            "not ready mid-pagination"
        );
        assert!(host
            .accept_tools_page(
                "demo",
                &json!({"jsonrpc": "2.0", "id": next["id"].clone(),
                        "result": {"tools": [tool("mail_search")]}}),
            )
            .unwrap()
            .is_none());
        assert_eq!(host.state(), McpHostState::Ready);
        assert_eq!(
            host.search("calendar", None).unwrap().tools.len(),
            1,
            "the first page was dropped"
        );
        assert_eq!(host.search("mail", None).unwrap().tools.len(), 1);
    }

    /// A discovery that fails mid-pagination activates none of its pages.
    #[test]
    fn a_failed_paginated_discovery_keeps_no_partial_page() {
        let mut host = host();
        first_page(
            &mut host,
            json!({"tools": [tool("calendar_lookup")], "nextCursor": "page-2"}),
        )
        .unwrap();
        host.fail_discovery("demo", "the server went away").unwrap();
        assert_eq!(host.state(), McpHostState::Ready);
        assert!(host
            .search("calendar", None)
            .map(|found| found.tools.is_empty())
            .unwrap_or(true));
        assert!(host.available_definitions().is_empty());
    }
}
