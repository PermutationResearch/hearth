//! MCP server configuration and build-time validation — nanocodex adoption
//! Phase 6, bead `hsm-nanocodex-mcp-tool-search-ls8`.
//!
//! ## Provenance (Apache-2.0 §4)
//!
//! Derived from nanocodex `crates/nanocodex-mcp/src/config.rs` and the
//! `McpBuilder`/`validate_server` subset of `crates/nanocodex-mcp/src/lib.rs`,
//! pinned at commit `81386c9885c96c91fba235d634e391b198e660f1`
//! (<https://github.com/gakonst/nanocodex>, `MIT OR Apache-2.0`,
//! Copyright (c) 2026 Nanocodex Contributors). Vendored reference source
//! lives at `third_party/nanocodex/`; see its `PROVENANCE.md`.
//!
//! **Modifications from upstream:**
//! - **Sans-transport.** Upstream's `McpBuilder::build` produces a connected
//!   `Mcp` provider owning rmcp clients and background handshakes. Here it
//!   produces a validated [`McpServerSet`] only: the ordered server configs,
//!   the derived discovery deadline, and the `tool_search` source listing.
//!   The embedder drives discovery over its own governed transport and feeds
//!   results into [`crate::tool_search::DeferredCatalog`]; no process is
//!   spawned and no network is touched here.
//! - **Explicit secret posture.** Upstream resolves bearer/header environment
//!   variables implicitly at connect time. [`SecretSource::resolve`] is kept,
//!   but resolution is an explicit embedder step so Company OS can route
//!   production credentials through its credential gateway instead of ambient
//!   process environment.
//!
//! Ported faithfully: the stdio/Streamable-HTTP transport split; per-server
//! startup/tool timeouts with the 30 s / 300 s defaults; the
//! unsupported-option latch (an option applied to the wrong transport is a
//! deferred build error, not a silent no-op); enabled/disabled tool
//! filtering (`includes_tool`); duplicate-name detection that records the
//! first duplicate; and the whole build-error matrix (empty set, empty name,
//! duplicate server, empty command/URL, zero timeout, unsupported option).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_TOOL_TIMEOUT: Duration = Duration::from_secs(300);

/// One MCP server transport and its lifecycle limits.
// Deliberately no `Debug`: transports can carry inline secrets.
#[derive(Clone)]
pub struct McpServer {
    transport: McpTransport,
    description: Option<String>,
    startup_timeout: Duration,
    tool_timeout: Duration,
    enabled_tools: Option<Vec<String>>,
    disabled_tools: Vec<String>,
    unsupported_option: Option<&'static str>,
}

/// The two supported MCP transports.
// Deliberately no `Debug`: HTTP transports can carry inline secrets.
#[derive(Clone, PartialEq, Eq)]
pub enum McpTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        cwd: Option<PathBuf>,
    },
    StreamableHttp {
        url: String,
        bearer: Option<SecretSource>,
        headers: BTreeMap<String, SecretSource>,
    },
}

/// A secret that is either inline or resolved from the environment by an
/// explicit embedder step (never implicitly at connect time).
// Deliberately no `Debug`: a secret must not reach logs via formatting.
#[derive(Clone, PartialEq, Eq)]
pub enum SecretSource {
    Value(String),
    Environment(String),
}

impl SecretSource {
    /// Resolves the secret value.
    ///
    /// # Errors
    ///
    /// Returns a message when the environment variable is unavailable.
    pub fn resolve(&self) -> Result<String, String> {
        match self {
            Self::Value(value) => Ok(value.clone()),
            Self::Environment(variable) => std::env::var(variable).map_err(|error| {
                format!("environment variable `{variable}` is unavailable: {error}")
            }),
        }
    }
}

impl McpServer {
    /// Creates a local MCP server launched over stdio.
    #[must_use]
    pub fn stdio(command: impl Into<String>) -> Self {
        Self {
            transport: McpTransport::Stdio {
                command: command.into(),
                args: Vec::new(),
                env: BTreeMap::new(),
                cwd: None,
            },
            description: None,
            startup_timeout: DEFAULT_STARTUP_TIMEOUT,
            tool_timeout: DEFAULT_TOOL_TIMEOUT,
            enabled_tools: None,
            disabled_tools: Vec::new(),
            unsupported_option: None,
        }
    }

    /// Creates a remote MCP server using the Streamable HTTP transport.
    #[must_use]
    pub fn http(url: impl Into<String>) -> Self {
        Self {
            transport: McpTransport::StreamableHttp {
                url: url.into(),
                bearer: None,
                headers: BTreeMap::new(),
            },
            description: None,
            startup_timeout: DEFAULT_STARTUP_TIMEOUT,
            tool_timeout: DEFAULT_TOOL_TIMEOUT,
            enabled_tools: None,
            disabled_tools: Vec::new(),
            unsupported_option: None,
        }
    }

    #[must_use]
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    #[must_use]
    pub fn startup_timeout(mut self, timeout: Duration) -> Self {
        self.startup_timeout = timeout;
        self
    }

    #[must_use]
    pub fn tool_timeout(mut self, timeout: Duration) -> Self {
        self.tool_timeout = timeout;
        self
    }

    #[must_use]
    pub fn enabled_tools(mut self, tools: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.enabled_tools = Some(tools.into_iter().map(Into::into).collect());
        self
    }

    #[must_use]
    pub fn disabled_tools(mut self, tools: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.disabled_tools = tools.into_iter().map(Into::into).collect();
        self
    }

    /// Adds one argument to a stdio server command.
    #[must_use]
    pub fn arg(mut self, argument: impl Into<String>) -> Self {
        match &mut self.transport {
            McpTransport::Stdio { args, .. } => args.push(argument.into()),
            McpTransport::StreamableHttp { .. } => self.unsupported_option = Some("arg"),
        }
        self
    }

    /// Adds arguments to a stdio server command.
    #[must_use]
    pub fn args(mut self, arguments: impl IntoIterator<Item = impl Into<String>>) -> Self {
        match &mut self.transport {
            McpTransport::Stdio { args, .. } => {
                args.extend(arguments.into_iter().map(Into::into));
            }
            McpTransport::StreamableHttp { .. } => self.unsupported_option = Some("args"),
        }
        self
    }

    /// Adds an explicit environment value to a stdio server process.
    #[must_use]
    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        match &mut self.transport {
            McpTransport::Stdio { env, .. } => {
                env.insert(name.into(), value.into());
            }
            McpTransport::StreamableHttp { .. } => self.unsupported_option = Some("env"),
        }
        self
    }

    /// Sets the working directory for a stdio server process.
    #[must_use]
    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        match &mut self.transport {
            McpTransport::Stdio { cwd: current, .. } => *current = Some(cwd.into()),
            McpTransport::StreamableHttp { .. } => self.unsupported_option = Some("cwd"),
        }
        self
    }

    /// Sets a Streamable HTTP bearer token directly.
    #[must_use]
    pub fn bearer_token(mut self, token: impl Into<String>) -> Self {
        match &mut self.transport {
            McpTransport::StreamableHttp { bearer, .. } => {
                *bearer = Some(SecretSource::Value(token.into()));
            }
            McpTransport::Stdio { .. } => self.unsupported_option = Some("bearer_token"),
        }
        self
    }

    /// Resolves a Streamable HTTP bearer token from an environment variable.
    #[must_use]
    pub fn bearer_token_env(mut self, variable: impl Into<String>) -> Self {
        match &mut self.transport {
            McpTransport::StreamableHttp { bearer, .. } => {
                *bearer = Some(SecretSource::Environment(variable.into()));
            }
            McpTransport::Stdio { .. } => self.unsupported_option = Some("bearer_token_env"),
        }
        self
    }

    /// Adds a fixed Streamable HTTP header.
    #[must_use]
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        match &mut self.transport {
            McpTransport::StreamableHttp { headers, .. } => {
                headers.insert(name.into(), SecretSource::Value(value.into()));
            }
            McpTransport::Stdio { .. } => self.unsupported_option = Some("header"),
        }
        self
    }

    /// Resolves a Streamable HTTP header value from an environment variable.
    #[must_use]
    pub fn header_env(mut self, name: impl Into<String>, variable: impl Into<String>) -> Self {
        match &mut self.transport {
            McpTransport::StreamableHttp { headers, .. } => {
                headers.insert(name.into(), SecretSource::Environment(variable.into()));
            }
            McpTransport::Stdio { .. } => self.unsupported_option = Some("header_env"),
        }
        self
    }

    /// Whether the server's enabled/disabled filters admit `name`.
    #[must_use]
    pub fn includes_tool(&self, name: &str) -> bool {
        self.enabled_tools
            .as_ref()
            .is_none_or(|enabled| enabled.iter().any(|candidate| candidate == name))
            && !self
                .disabled_tools
                .iter()
                .any(|candidate| candidate == name)
    }

    /// The validated transport.
    #[must_use]
    pub fn transport(&self) -> &McpTransport {
        &self.transport
    }

    /// Per-call timeout for this server's tools.
    #[must_use]
    pub fn tool_timeout_duration(&self) -> Duration {
        self.tool_timeout
    }

    /// Handshake/tools-list timeout for this server.
    #[must_use]
    pub fn startup_timeout_duration(&self) -> Duration {
        self.startup_timeout
    }

    /// Optional human description used in the `tool_search` source listing.
    #[must_use]
    pub fn description_text(&self) -> Option<&str> {
        self.description.as_deref()
    }
}

/// Builder for a validated MCP server set.
#[derive(Default)]
pub struct McpBuilder {
    servers: BTreeMap<String, McpServer>,
    duplicate: Option<String>,
}

/// Every way an MCP configuration can fail validation.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum McpBuildError {
    #[error("at least one MCP server is required")]
    Empty,
    #[error("MCP server name must not be empty")]
    EmptyName,
    #[error("MCP server `{0}` is configured more than once")]
    DuplicateServer(String),
    #[error("MCP server `{server}` has an empty {field}")]
    EmptyField { server: String, field: &'static str },
    #[error("MCP server `{server}` has a zero {field}")]
    ZeroTimeout { server: String, field: &'static str },
    #[error("MCP server `{server}` does not support option `{option}` for its transport")]
    UnsupportedOption {
        server: String,
        option: &'static str,
    },
}

/// One validated named server.
pub struct NamedMcpServer {
    pub name: String,
    pub config: McpServer,
}

/// A validated, unconnected MCP server set. The embedder performs discovery
/// over its governed transport and feeds the results into a
/// [`crate::tool_search::DeferredCatalog`] sized by [`Self::catalog`].
pub struct McpServerSet {
    servers: Vec<NamedMcpServer>,
    discovery_timeout: Duration,
}

impl McpBuilder {
    /// Adds a named stdio or Streamable HTTP MCP server.
    #[must_use]
    pub fn server(mut self, name: impl Into<String>, server: McpServer) -> Self {
        let name = name.into();
        match self.servers.entry(name) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(server);
            }
            std::collections::btree_map::Entry::Occupied(entry) => {
                self.duplicate.get_or_insert_with(|| entry.key().clone());
            }
        }
        self
    }

    /// Validates the configuration without connecting anything.
    ///
    /// # Errors
    ///
    /// Returns an error when no servers are configured, a name is empty or
    /// duplicated, a required transport field is empty, a timeout is zero, or
    /// an option was applied to a transport that does not support it.
    pub fn build(self) -> Result<McpServerSet, McpBuildError> {
        if self.servers.is_empty() {
            return Err(McpBuildError::Empty);
        }
        if let Some(name) = self.duplicate {
            return Err(McpBuildError::DuplicateServer(name));
        }
        let mut discovery_timeout = Duration::ZERO;
        let mut servers = Vec::with_capacity(self.servers.len());
        for (name, config) in self.servers {
            validate_server(&name, &config)?;
            discovery_timeout = discovery_timeout.max(config.startup_timeout.saturating_mul(2));
            servers.push(NamedMcpServer { name, config });
        }
        Ok(McpServerSet {
            servers,
            discovery_timeout,
        })
    }
}

impl McpServerSet {
    /// The validated servers in stable name order.
    #[must_use]
    pub fn servers(&self) -> &[NamedMcpServer] {
        &self.servers
    }

    /// Upstream's discovery deadline: twice the largest startup timeout.
    #[must_use]
    pub fn discovery_timeout(&self) -> Duration {
        self.discovery_timeout
    }

    /// An empty deferred catalog sized for this server set.
    #[must_use]
    pub fn catalog(&self) -> crate::tool_search::DeferredCatalog {
        crate::tool_search::DeferredCatalog::new(self.servers.len())
    }

    /// `(name, description)` pairs for [`crate::tool_search::tool_search_definition`].
    #[must_use]
    pub fn tool_search_sources(&self) -> Vec<(String, Option<String>)> {
        self.servers
            .iter()
            .map(|server| {
                (
                    server.name.clone(),
                    server.config.description_text().map(str::to_owned),
                )
            })
            .collect()
    }
}

fn validate_server(name: &str, server: &McpServer) -> Result<(), McpBuildError> {
    if name.trim().is_empty() {
        return Err(McpBuildError::EmptyName);
    }
    if let Some(option) = server.unsupported_option {
        return Err(McpBuildError::UnsupportedOption {
            server: name.to_owned(),
            option,
        });
    }
    let (field, value) = match &server.transport {
        McpTransport::Stdio { command, .. } => ("command", command.as_str()),
        McpTransport::StreamableHttp { url, .. } => ("URL", url.as_str()),
    };
    if value.trim().is_empty() {
        return Err(McpBuildError::EmptyField {
            server: name.to_owned(),
            field,
        });
    }
    for (field, timeout) in [
        ("startup timeout", server.startup_timeout),
        ("tool timeout", server.tool_timeout),
    ] {
        if timeout.is_zero() {
            return Err(McpBuildError::ZeroTimeout {
                server: name.to_owned(),
                field,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_empty_name_duplicate_and_unsupported_options() {
        assert_eq!(
            McpBuilder::default().build().err().unwrap(),
            McpBuildError::Empty
        );
        assert_eq!(
            McpBuilder::default()
                .server(" ", McpServer::stdio("node"))
                .build()
                .err()
                .unwrap(),
            McpBuildError::EmptyName
        );
        assert_eq!(
            McpBuilder::default()
                .server("docs", McpServer::http("https://example.test/mcp"))
                .server("docs", McpServer::stdio("node"))
                .build()
                .err()
                .unwrap(),
            McpBuildError::DuplicateServer("docs".into())
        );
        assert_eq!(
            McpBuilder::default()
                .server(
                    "local",
                    McpServer::stdio("node").bearer_token("not-applicable")
                )
                .build()
                .err()
                .unwrap(),
            McpBuildError::UnsupportedOption {
                server: "local".into(),
                option: "bearer_token",
            }
        );
        assert_eq!(
            McpBuilder::default()
                .server(
                    "remote",
                    McpServer::http("https://example.test/mcp").arg("--x")
                )
                .build()
                .err()
                .unwrap(),
            McpBuildError::UnsupportedOption {
                server: "remote".into(),
                option: "arg",
            }
        );
    }

    #[test]
    fn validates_empty_fields_and_zero_timeouts() {
        assert_eq!(
            McpBuilder::default()
                .server("local", McpServer::stdio("  "))
                .build()
                .err()
                .unwrap(),
            McpBuildError::EmptyField {
                server: "local".into(),
                field: "command",
            }
        );
        assert_eq!(
            McpBuilder::default()
                .server("remote", McpServer::http(""))
                .build()
                .err()
                .unwrap(),
            McpBuildError::EmptyField {
                server: "remote".into(),
                field: "URL",
            }
        );
        assert_eq!(
            McpBuilder::default()
                .server(
                    "local",
                    McpServer::stdio("node").startup_timeout(Duration::ZERO)
                )
                .build()
                .err()
                .unwrap(),
            McpBuildError::ZeroTimeout {
                server: "local".into(),
                field: "startup timeout",
            }
        );
        assert_eq!(
            McpBuilder::default()
                .server(
                    "local",
                    McpServer::stdio("node").tool_timeout(Duration::ZERO)
                )
                .build()
                .err()
                .unwrap(),
            McpBuildError::ZeroTimeout {
                server: "local".into(),
                field: "tool timeout",
            }
        );
    }

    #[test]
    fn a_valid_set_orders_servers_and_derives_the_discovery_deadline() {
        let set = McpBuilder::default()
            .server(
                "zeta",
                McpServer::stdio("node")
                    .args(["server.mjs"])
                    .env("MODE", "test")
                    .cwd("/tmp")
                    .startup_timeout(Duration::from_secs(10)),
            )
            .server(
                "alpha",
                McpServer::http("https://example.test/mcp")
                    .description("Docs search.")
                    .bearer_token_env("DOCS_TOKEN")
                    .header("x-tenant", "acme")
                    .header_env("x-trace", "TRACE_ID")
                    .startup_timeout(Duration::from_secs(45)),
            )
            .build()
            .unwrap();
        let names: Vec<&str> = set.servers().iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["alpha", "zeta"], "stable name order");
        assert_eq!(set.discovery_timeout(), Duration::from_secs(90));
        assert_eq!(
            set.tool_search_sources(),
            vec![
                ("alpha".to_owned(), Some("Docs search.".to_owned())),
                ("zeta".to_owned(), None),
            ]
        );
        assert_eq!(set.catalog().pending_servers(), 2);
    }

    #[test]
    fn tool_filters_admit_and_refuse_by_exact_name() {
        let server = McpServer::stdio("node")
            .enabled_tools(["echo", "read"])
            .disabled_tools(["read"]);
        assert!(server.includes_tool("echo"));
        assert!(!server.includes_tool("read"), "disabled wins over enabled");
        assert!(!server.includes_tool("write"), "not in the enabled list");
        let unfiltered = McpServer::stdio("node").disabled_tools(["rm"]);
        assert!(unfiltered.includes_tool("anything"));
        assert!(!unfiltered.includes_tool("rm"));
    }

    #[test]
    fn secrets_resolve_explicitly_and_fail_closed_on_missing_environment() {
        assert_eq!(
            SecretSource::Value("inline".into()).resolve().unwrap(),
            "inline"
        );
        let missing = SecretSource::Environment("HSM_TEST_MCP_SECRET_THAT_DOES_NOT_EXIST".into())
            .resolve()
            .unwrap_err();
        assert!(missing.contains("HSM_TEST_MCP_SECRET_THAT_DOES_NOT_EXIST"));
    }
}
