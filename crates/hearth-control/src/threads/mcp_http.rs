//! Operator-composed Streamable HTTP transport for one scoped MCP server.
//! Credentials remain in the control plane and are never placed in tool input.
use std::collections::HashSet;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use hearth_agent_provider_http::SseDecoder;
use hearth_agent_tools::mcp_config::{McpBuilder, McpServer};
use hearth_agent_tools::mcp_host::LazyMcpHost;
use hearth_agent_tools::tool_search::canonical_tool_name;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::Mutex;
use url::Url;

use super::mcp_gateway::{McpGateway, McpTransport, McpTransportError};
use super::script_gateway::GatewayScope;

const VERSION: &str = "2025-06-18";
const MAX_MESSAGE: usize = 8 * 1024 * 1024;
const MAX_PAGES: usize = 32;
const MAX_DISCOVERED_TOOLS: usize = 4096;
const MAX_SESSION_BYTES: usize = 1024;
const MAX_BEARER_FILE_BYTES: u64 = 8194;

/// Operator-owned binding of one MCP server to one execution scope.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct McpHttpConfig {
    pub server: String,
    pub endpoint: String,
    pub bearer_file: Option<PathBuf>,
    pub tools: Vec<String>,
    pub team: uuid::Uuid,
    pub machine: uuid::Uuid,
    pub starter: uuid::Uuid,
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
}

fn default_timeout_secs() -> u64 {
    30
}

impl std::fmt::Debug for McpHttpConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("McpHttpConfig")
            .field("server", &self.server)
            .field("endpoint", &"<redacted>")
            .field("bearer_file", &self.bearer_file)
            .field("tools", &self.tools)
            .field("team", &self.team)
            .field("machine", &self.machine)
            .field("starter", &self.starter)
            .field("timeout_secs", &self.timeout_secs)
            .finish()
    }
}

impl McpHttpConfig {
    fn options(&self) -> Result<McpHttpOptions, McpTransportError> {
        let bearer = self
            .bearer_file
            .as_ref()
            .map(|path| {
                let mut bytes = Vec::new();
                std::fs::File::open(path)
                    .map_err(|_| McpTransportError)?
                    .take(MAX_BEARER_FILE_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|_| McpTransportError)?;
                if bytes.len() as u64 > MAX_BEARER_FILE_BYTES {
                    return Err(McpTransportError);
                }
                let value = String::from_utf8(bytes).map_err(|_| McpTransportError)?;
                Ok(value.trim_end_matches(['\r', '\n']).to_owned())
            })
            .transpose()?;
        Ok(McpHttpOptions {
            server: self.server.clone(),
            endpoint: self.endpoint.clone(),
            bearer,
            tools: self.tools.clone(),
            timeout: Duration::from_secs(self.timeout_secs),
        })
    }

    /// Discover the configured HTTPS server and construct its scoped gateway.
    pub async fn connect(&self) -> Result<McpGateway, McpTransportError> {
        let (transport, host) = McpHttpTransport::connect(self.options()?).await?;
        self.gateway(host, transport)
    }

    /// Connect to a loopback fixture using the same configuration path.
    #[cfg(feature = "synthetic-provider")]
    #[doc(hidden)]
    pub async fn connect_local_for_tests(&self) -> Result<McpGateway, McpTransportError> {
        let (transport, host) = McpHttpTransport::connect_local_for_tests(self.options()?).await?;
        self.gateway(host, transport)
    }

    fn gateway(
        &self,
        host: LazyMcpHost,
        transport: Arc<McpHttpTransport>,
    ) -> Result<McpGateway, McpTransportError> {
        McpGateway::new(
            GatewayScope {
                team: self.team,
                machine: self.machine,
                starter: self.starter,
            },
            host,
            transport,
        )
        .map_err(|_| McpTransportError)
    }
}

/// Operator-supplied connection values. Deliberately not Debug or Serialize:
/// a bearer token must never enter logs, the guest, or the thread journal.
pub struct McpHttpOptions {
    pub server: String,
    pub endpoint: String,
    pub bearer: Option<String>,
    /// Exact remote tool names approved by the operator for this bridge.
    pub tools: Vec<String>,
    pub timeout: Duration,
}

#[derive(Default)]
struct Session {
    id: Option<HeaderValue>,
    ready: bool,
}

/// An HTTP session is bound to a single endpoint and activated MCP host.
pub struct McpHttpTransport {
    name: String,
    endpoint: Url,
    bearer: Option<String>,
    authorization: Option<HeaderValue>,
    client: reqwest::Client,
    session: Mutex<Session>,
}

impl McpHttpTransport {
    /// Connect over HTTPS and discover the exact configured tools. No tool
    /// call is sent during discovery. No redirects, proxies or retries occur.
    pub async fn connect(
        options: McpHttpOptions,
    ) -> Result<(Arc<Self>, LazyMcpHost), McpTransportError> {
        tokio::time::timeout(options.timeout, Self::connect_inner(options, false, None))
            .await
            .map_err(|_| McpTransportError)?
    }

    /// Permit a loopback-only HTTP endpoint for isolated test servers.
    #[cfg(feature = "synthetic-provider")]
    #[doc(hidden)]
    pub async fn connect_local_for_tests(
        options: McpHttpOptions,
    ) -> Result<(Arc<Self>, LazyMcpHost), McpTransportError> {
        tokio::time::timeout(options.timeout, Self::connect_inner(options, true, None))
            .await
            .map_err(|_| McpTransportError)?
    }

    /// Trust one temporary test CA while retaining TLS and hostname verification.
    #[cfg(feature = "synthetic-provider")]
    #[doc(hidden)]
    pub async fn connect_https_for_tests(
        options: McpHttpOptions,
        certificate: reqwest::Certificate,
    ) -> Result<(Arc<Self>, LazyMcpHost), McpTransportError> {
        tokio::time::timeout(
            options.timeout,
            Self::connect_inner(options, false, Some(certificate)),
        )
        .await
        .map_err(|_| McpTransportError)?
    }

    async fn connect_inner(
        options: McpHttpOptions,
        allow_loopback: bool,
        test_certificate: Option<reqwest::Certificate>,
    ) -> Result<(Arc<Self>, LazyMcpHost), McpTransportError> {
        let endpoint = Url::parse(&options.endpoint).map_err(|_| McpTransportError)?;
        let local = allow_loopback
            && endpoint.scheme() == "http"
            && endpoint
                .host_str()
                .and_then(|host| host.parse::<std::net::IpAddr>().ok())
                .is_some_and(|ip| ip.is_loopback());
        if !(endpoint.scheme() == "https" || local)
            || endpoint.host_str().is_none()
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || options.timeout.is_zero()
            || options.timeout > Duration::from_secs(300)
            || options.tools.is_empty()
            || options.tools.len() > 256
        {
            return Err(McpTransportError);
        }
        let mut canonical = HashSet::new();
        for tool in &options.tools {
            if tool.is_empty()
                || tool.len() > 200
                || !canonical.insert(canonical_tool_name(&options.server, tool))
            {
                return Err(McpTransportError);
            }
        }
        let authorization = options
            .bearer
            .as_ref()
            .map(|secret| {
                if secret.is_empty() || secret.len() > 8192 {
                    return Err(McpTransportError);
                }
                let mut header = HeaderValue::from_str(&format!("Bearer {secret}"))
                    .map_err(|_| McpTransportError)?;
                header.set_sensitive(true);
                Ok(header)
            })
            .transpose()?;
        crate::tls::install_provider();
        let mut client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(options.timeout)
            .pool_max_idle_per_host(0);
        if let Some(certificate) = test_certificate {
            client = client.add_root_certificate(certificate);
        }
        let client = client.build().map_err(|_| McpTransportError)?;
        let servers = McpBuilder::default()
            .server(
                &options.server,
                McpServer::http(options.endpoint).enabled_tools(options.tools.clone()),
            )
            .build()
            .map_err(|_| McpTransportError)?;
        let transport = Arc::new(Self {
            name: options.server,
            endpoint,
            bearer: options.bearer,
            authorization,
            client,
            session: Mutex::new(Session::default()),
        });
        let mut host = LazyMcpHost::new(servers, VERSION, "hearth", env!("CARGO_PKG_VERSION"));
        let init = host
            .discover()
            .map_err(|_| McpTransportError)?
            .pop()
            .ok_or(McpTransportError)?;
        let response = transport
            .post(&init.message, Phase::Initialize)
            .await?
            .ok_or(McpTransportError)?;
        let notification = host
            .accept_initialize(&transport.name, &response)
            .map_err(|_| McpTransportError)?;
        transport.session.lock().await.ready = true;
        transport.post(&notification, Phase::Notification).await?;
        let mut next = Some(
            host.tools_list_request(&transport.name, None)
                .map_err(|_| McpTransportError)?,
        );
        let mut discovery_bytes = 0usize;
        let mut discovery_tools = 0usize;
        for _ in 0..MAX_PAGES {
            let Some(request) = next.take() else {
                break;
            };
            let response = transport
                .post(&request, Phase::Request)
                .await?
                .ok_or(McpTransportError)?;
            discovery_bytes = discovery_bytes.saturating_add(
                serde_json::to_vec(&response)
                    .map_err(|_| McpTransportError)?
                    .len(),
            );
            discovery_tools = discovery_tools.saturating_add(
                response["result"]["tools"]
                    .as_array()
                    .ok_or(McpTransportError)?
                    .len(),
            );
            if discovery_bytes > MAX_MESSAGE || discovery_tools > MAX_DISCOVERED_TOOLS {
                return Err(McpTransportError);
            }
            next = host
                .accept_tools_page(&transport.name, &response)
                .map_err(|_| McpTransportError)?;
        }
        if next.is_some() {
            return Err(McpTransportError);
        }
        for tool in &options.tools {
            let name = canonical_tool_name(&transport.name, tool);
            let selected = host.search(&name, Some(1)).map_err(|_| McpTransportError)?;
            if !selected.failed_servers.is_empty()
                || selected.tools.len() != 1
                || selected.tools[0].name != name
            {
                return Err(McpTransportError);
            }
        }
        Ok((transport, host))
    }

    async fn post(
        &self,
        message: &Value,
        phase: Phase,
    ) -> Result<Option<Value>, McpTransportError> {
        let mut session = self.session.lock().await;
        if !matches!(phase, Phase::Initialize) && !session.ready {
            return Err(McpTransportError);
        }
        let body = serde_json::to_vec(message).map_err(|_| McpTransportError)?;
        if body.len() > MAX_MESSAGE {
            return Err(McpTransportError);
        }
        let mut request = self
            .client
            .post(self.endpoint.clone())
            .header(ACCEPT, "application/json, text/event-stream")
            .header(CONTENT_TYPE, "application/json")
            .body(body);
        if let Some(auth) = &self.authorization {
            request = request.header(AUTHORIZATION, auth.clone());
        }
        if let Some(id) = &session.id {
            request = request.header("mcp-session-id", id.clone());
        }
        if session.ready {
            request = request.header("mcp-protocol-version", VERSION);
        }
        let mut response = request.send().await.map_err(|_| McpTransportError)?;
        let incoming = response.headers().get("mcp-session-id").cloned();
        if let Some(id) = &incoming
            && (id.as_bytes().is_empty()
                || id.as_bytes().len() > MAX_SESSION_BYTES
                || !id
                    .as_bytes()
                    .iter()
                    .all(|byte| (0x21..=0x7e).contains(byte)))
        {
            return Err(McpTransportError);
        }
        if matches!(phase, Phase::Initialize) {
            session.id = incoming.map(|mut id| {
                id.set_sensitive(true);
                id
            });
        } else if incoming
            .as_ref()
            .is_some_and(|id| Some(id) != session.id.as_ref())
        {
            return Err(McpTransportError);
        }
        if matches!(phase, Phase::Notification) {
            if response.status() != reqwest::StatusCode::ACCEPTED {
                return Err(McpTransportError);
            }
            return if response
                .chunk()
                .await
                .map_err(|_| McpTransportError)?
                .is_none()
            {
                Ok(None)
            } else {
                Err(McpTransportError)
            };
        }
        if response.status() != reqwest::StatusCode::OK {
            return Err(McpTransportError);
        }
        let content = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .map(str::trim)
            .ok_or(McpTransportError)?
            .to_ascii_lowercase();
        let expected = message.get("id").ok_or(McpTransportError)?;
        let session_secret = session.id.as_ref().and_then(|id| id.to_str().ok());
        if content == "application/json" {
            let mut bytes = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| McpTransportError)? {
                if bytes.len().saturating_add(chunk.len()) > MAX_MESSAGE {
                    return Err(McpTransportError);
                }
                bytes.extend_from_slice(&chunk);
            }
            let value: Value = serde_json::from_slice(&bytes).map_err(|_| McpTransportError)?;
            self.check_reply(&value, expected, session_secret)?;
            Ok(Some(value))
        } else if content == "text/event-stream" {
            let mut decoder = SseDecoder::default();
            let mut seen = 0usize;
            while let Some(chunk) = response.chunk().await.map_err(|_| McpTransportError)? {
                seen = seen.saturating_add(chunk.len());
                if seen > MAX_MESSAGE {
                    return Err(McpTransportError);
                }
                for frame in decoder.push(&chunk).map_err(|_| McpTransportError)? {
                    let value: Value =
                        serde_json::from_str(&frame.data).map_err(|_| McpTransportError)?;
                    if contains_secret(&value, self.bearer.as_deref())
                        || contains_secret(&value, session_secret)
                    {
                        return Err(McpTransportError);
                    }
                    if let Some(method) = value.get("method") {
                        if value.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
                            || !method.is_string()
                            || value.get("id").is_some()
                        {
                            return Err(McpTransportError);
                        }
                        continue;
                    }
                    self.check_reply(&value, expected, session_secret)?;
                    return Ok(Some(value));
                }
            }
            Err(McpTransportError)
        } else {
            Err(McpTransportError)
        }
    }

    fn check_reply(
        &self,
        value: &Value,
        expected: &Value,
        session: Option<&str>,
    ) -> Result<(), McpTransportError> {
        if value.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || value.get("id") != Some(expected)
            || value.get("method").is_some()
            || contains_secret(value, self.bearer.as_deref())
            || contains_secret(value, session)
        {
            return Err(McpTransportError);
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Phase {
    Initialize,
    Notification,
    Request,
}

fn contains_secret(value: &Value, secret: Option<&str>) -> bool {
    let Some(secret) = secret.filter(|secret| !secret.is_empty()) else {
        return false;
    };
    match value {
        Value::String(value) => value.contains(secret),
        Value::Array(values) => values
            .iter()
            .any(|value| contains_secret(value, Some(secret))),
        Value::Object(values) => values
            .iter()
            .any(|(key, value)| key.contains(secret) || contains_secret(value, Some(secret))),
        _ => false,
    }
}

#[async_trait]
impl McpTransport for McpHttpTransport {
    async fn send(&self, server: &str, message: Value) -> Result<Value, McpTransportError> {
        if server != self.name
            || message.get("method").and_then(Value::as_str) != Some("tools/call")
            || message.get("id").is_none()
        {
            return Err(McpTransportError);
        }
        self.post(&message, Phase::Request)
            .await?
            .ok_or(McpTransportError)
    }
}
