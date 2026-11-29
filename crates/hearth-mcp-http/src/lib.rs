//! A Streamable HTTP transport for [`hearth_agent_tools::mcp_protocol`].
//!
//! The protocol crate is sans-IO: it builds and checks JSON-RPC messages and
//! never opens a socket. This crate supplies the bytes for one MCP server
//! over HTTP, the first live MCP caller in the control plane.
//!
//! Each call is one short session: `initialize`, `notifications/initialized`,
//! then the request, under one overall deadline. Nothing survives between
//! calls, so a control-plane restart leaves no half-open session to recover,
//! at the cost of two extra local round trips per call.
//!
//! What it refuses, so the caller never has to:
//! - redirects (a 3xx is an error, never followed);
//! - plain `http` to anything but a loopback host, unless the operator
//!   allows it for the endpoint;
//! - replies that are neither JSON nor a bounded SSE response;
//! - replies larger than the endpoint's byte bound.
//!
//! The bearer token is held in [`Bearer`], whose `Debug` never prints it,
//! and transport errors are reported without the request URL.
//!
//! `reqwest` is built without a default crypto provider in this workspace,
//! and refuses to build any client, even one for plain `http`, until one is
//! installed. [`McpHttpClient::new`] installs rustls' ring provider once,
//! as `hearth-control`'s `tls::install_provider` does; an embedder that
//! installed a provider first keeps its own.

use std::fmt;
use std::time::Duration;

use hearth_agent_tools::mcp_protocol::{MCP_MAX_RESULT_BYTES, McpClientSession};
/// The protocol crate's result types, so embedders need not enable its
/// `mcp` feature themselves.
pub use hearth_agent_tools::mcp_protocol::{
    McpDiscoveredTool, McpProtocolError, McpToolCallResult,
};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use serde_json::{Map, Value};
use url::Url;

/// The protocol version offered. The session requires the server to echo it.
pub const PROTOCOL_VERSION: &str = "2025-06-18";
/// Default bound on one reply body.
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
/// Default deadline for a whole call (handshake included).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// Pages of `tools/list` followed before giving up.
pub const MAX_TOOL_PAGES: usize = 16;
const MIN_BEARER_CHARS: usize = 32;
const MAX_SESSION_ID_CHARS: usize = 256;

/// Every way a call can fail.
#[derive(Debug, thiserror::Error)]
pub enum McpHttpError {
    #[error("invalid MCP endpoint: {0}")]
    Endpoint(&'static str),
    #[error("invalid bearer token: {0}")]
    Bearer(&'static str),
    #[error("MCP request failed: {0}")]
    Transport(String),
    #[error("MCP server refused the credentials (HTTP {0})")]
    Unauthorized(u16),
    #[error("MCP server answered HTTP {0}")]
    Status(u16),
    #[error(
        "MCP server answered with content type `{0}`, not application/json or text/event-stream"
    )]
    ContentType(String),
    #[error("MCP reply exceeds the {0}-byte bound")]
    TooLarge(usize),
    #[error("MCP reply is not JSON")]
    NotJson,
    #[error("MCP server sent no reply to a request")]
    NoReply,
    #[error("MCP server sent an unusable session id")]
    SessionId,
    #[error("MCP call took longer than {0:?}")]
    Timeout(Duration),
    #[error("MCP server listed more than {MAX_TOOL_PAGES} pages of tools")]
    TooManyPages,
    #[error(transparent)]
    Protocol(#[from] McpProtocolError),
}

/// A bearer token. Its `Debug` and `Display` never show the value.
#[derive(Clone)]
pub struct Bearer(String);

impl Bearer {
    /// At least 32 visible ASCII characters, with no spaces.
    pub fn new(token: impl Into<String>) -> Result<Self, McpHttpError> {
        let token = token.into();
        if token.chars().count() < MIN_BEARER_CHARS {
            return Err(McpHttpError::Bearer("use at least 32 characters"));
        }
        if !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(McpHttpError::Bearer(
                "use visible ASCII characters without spaces",
            ));
        }
        Ok(Self(token))
    }
}

impl fmt::Debug for Bearer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Bearer(<redacted>)")
    }
}

/// Where one MCP server listens, and how a call to it is bounded.
#[derive(Clone, Debug)]
pub struct Endpoint {
    url: Url,
    bearer: Option<Bearer>,
    timeout: Duration,
    max_response_bytes: usize,
}

impl Endpoint {
    /// `https`, or `http` to a loopback host; `allow_plain_http` also lets
    /// plain `http` reach another host (a VM's host gateway, say). No user
    /// info and no fragment.
    pub fn new(url: &str, allow_plain_http: bool) -> Result<Self, McpHttpError> {
        let url = Url::parse(url).map_err(|_| McpHttpError::Endpoint("not a URL"))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(McpHttpError::Endpoint(
                "credentials belong in the bearer token, not the URL",
            ));
        }
        if url.fragment().is_some() {
            return Err(McpHttpError::Endpoint("a fragment is not allowed"));
        }
        let loopback = match url.host() {
            Some(url::Host::Domain(host)) => host == "localhost",
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => return Err(McpHttpError::Endpoint("no host")),
        };
        match url.scheme() {
            "https" => {}
            "http" if loopback || allow_plain_http => {}
            "http" => {
                return Err(McpHttpError::Endpoint(
                    "plain http is allowed only to a loopback host unless the operator allows it",
                ));
            }
            _ => return Err(McpHttpError::Endpoint("use http or https")),
        }
        Ok(Self {
            url,
            bearer: None,
            timeout: DEFAULT_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        })
    }

    #[must_use]
    pub fn with_bearer(mut self, bearer: Bearer) -> Self {
        self.bearer = Some(bearer);
        self
    }

    /// The deadline for one whole call. Zero is raised to one second.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout.max(Duration::from_secs(1));
        self
    }

    /// The bound on one reply body, at most the protocol's own bound.
    #[must_use]
    pub fn with_max_response_bytes(mut self, bytes: usize) -> Self {
        self.max_response_bytes = bytes.clamp(1024, MCP_MAX_RESULT_BYTES);
        self
    }

    #[must_use]
    pub fn url(&self) -> &Url {
        &self.url
    }

    #[must_use]
    pub fn timeout(&self) -> Duration {
        self.timeout
    }
}

/// A client for one MCP server.
#[derive(Clone, Debug)]
pub struct McpHttpClient {
    http: reqwest::Client,
    endpoint: Endpoint,
    client_name: String,
    client_version: String,
}

/// What one session carries between its requests.
#[derive(Default)]
struct Conn {
    session_id: Option<HeaderValue>,
    initialized: bool,
}

impl McpHttpClient {
    pub fn new(
        endpoint: Endpoint,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
    ) -> Result<Self, McpHttpError> {
        install_provider();
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5).min(endpoint.timeout))
            .timeout(endpoint.timeout)
            .build()
            .map_err(|_| McpHttpError::Transport("HTTP client setup failed".into()))?;
        Ok(Self {
            http,
            endpoint,
            client_name: client_name.into(),
            client_version: client_version.into(),
        })
    }

    #[must_use]
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Call one remote tool. A server-side `isError` comes back as a result
    /// with `is_error` set, never as an `Err`.
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Map<String, Value>,
    ) -> Result<McpToolCallResult, McpHttpError> {
        self.bounded(async {
            let (mut session, mut conn) = self.open().await?;
            let request = session.tool_call_request(name, arguments)?;
            let reply = self.request(&mut conn, &request).await?;
            Ok(session.accept_tool_call(&reply)?)
        })
        .await
    }

    /// Every tool the server lists, following pagination.
    pub async fn list_tools(&self) -> Result<Vec<McpDiscoveredTool>, McpHttpError> {
        self.bounded(async {
            let (mut session, mut conn) = self.open().await?;
            let mut tools = Vec::new();
            let mut cursor: Option<String> = None;
            for _ in 0..MAX_TOOL_PAGES {
                let request = session.tools_list_request(cursor.as_deref())?;
                let reply = self.request(&mut conn, &request).await?;
                let page = session.accept_tools_list(&reply)?;
                tools.extend(page.tools);
                match page.next_cursor {
                    Some(next) => cursor = Some(next),
                    None => return Ok(tools),
                }
            }
            Err(McpHttpError::TooManyPages)
        })
        .await
    }

    async fn bounded<T>(
        &self,
        work: impl Future<Output = Result<T, McpHttpError>>,
    ) -> Result<T, McpHttpError> {
        tokio::time::timeout(self.endpoint.timeout, work)
            .await
            .map_err(|_| McpHttpError::Timeout(self.endpoint.timeout))?
    }

    /// The handshake: initialize, then the initialized notification.
    async fn open(&self) -> Result<(McpClientSession, Conn), McpHttpError> {
        let mut session =
            McpClientSession::new(PROTOCOL_VERSION, &self.client_name, &self.client_version)?;
        let mut conn = Conn::default();
        let initialize = session.initialize_request()?;
        let reply = self.request(&mut conn, &initialize).await?;
        session.accept_initialize(&reply)?;
        conn.initialized = true;
        let initialized = session.initialized_notification()?;
        self.post(&mut conn, &initialized).await?;
        Ok((session, conn))
    }

    /// A request, which must be answered.
    async fn request(&self, conn: &mut Conn, message: &Value) -> Result<Value, McpHttpError> {
        self.post(conn, message).await?.ok_or(McpHttpError::NoReply)
    }

    /// POST one message. `None` when the server accepted it without a body
    /// (202, for notifications).
    async fn post(&self, conn: &mut Conn, message: &Value) -> Result<Option<Value>, McpHttpError> {
        let body = serde_json::to_vec(message).map_err(|_| McpHttpError::NotJson)?;
        let mut request = self
            .http
            .post(self.endpoint.url.clone())
            .header(ACCEPT, "application/json, text/event-stream")
            .header(CONTENT_TYPE, "application/json")
            .body(body);
        if let Some(Bearer(token)) = &self.endpoint.bearer {
            request = request.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        if conn.initialized {
            request = request.header("mcp-protocol-version", PROTOCOL_VERSION);
        }
        if let Some(id) = &conn.session_id {
            request = request.header("mcp-session-id", id.clone());
        }
        let mut response = request.send().await.map_err(transport)?;
        let status = response.status();
        if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
            return Err(McpHttpError::Unauthorized(status.as_u16()));
        }
        if status == reqwest::StatusCode::ACCEPTED {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(McpHttpError::Status(status.as_u16()));
        }
        if !conn.initialized
            && let Some(id) = response.headers().get("mcp-session-id")
        {
            let usable =
                id.len() <= MAX_SESSION_ID_CHARS && id.as_bytes().iter().all(u8::is_ascii_graphic);
            if !usable {
                return Err(McpHttpError::SessionId);
            }
            conn.session_id = Some(id.clone());
        }
        let kind = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        let mime = kind.split(';').next().unwrap_or("").trim();
        let is_sse = mime.eq_ignore_ascii_case("text/event-stream");
        if !is_sse && !mime.eq_ignore_ascii_case("application/json") {
            return Err(McpHttpError::ContentType(kind));
        }
        let limit = self.endpoint.max_response_bytes;
        if response
            .content_length()
            .is_some_and(|len| len > limit as u64)
        {
            return Err(McpHttpError::TooLarge(limit));
        }
        let mut bytes = Vec::new();
        let mut line_start = 0;
        let mut data = String::new();
        while let Some(chunk) = response.chunk().await.map_err(transport)? {
            if bytes.len() + chunk.len() > limit {
                return Err(McpHttpError::TooLarge(limit));
            }
            bytes.extend_from_slice(&chunk);
            if is_sse {
                while let Some(relative) =
                    bytes[line_start..].iter().position(|byte| *byte == b'\n')
                {
                    let end = line_start + relative;
                    let line = std::str::from_utf8(&bytes[line_start..end])
                        .map_err(|_| McpHttpError::NotJson)?
                        .trim_end_matches('\r');
                    line_start = end + 1;
                    if line.is_empty() {
                        if !data.is_empty() {
                            let event: Value =
                                serde_json::from_str(&data).map_err(|_| McpHttpError::NotJson)?;
                            data.clear();
                            if event.get("id").is_some() && event.get("method").is_some() {
                                return Err(McpHttpError::Transport(
                                    "server-initiated MCP requests are not supported".into(),
                                ));
                            }
                            if event.get("id").is_some() && event.get("id") == message.get("id") {
                                return Ok(Some(event));
                            }
                        }
                    } else if let Some(value) = line.strip_prefix("data:") {
                        if !data.is_empty() {
                            data.push('\n');
                        }
                        data.push_str(value.strip_prefix(' ').unwrap_or(value));
                    }
                }
            }
        }
        if is_sse {
            return Err(McpHttpError::NoReply);
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| McpHttpError::NotJson)
    }
}

/// Install rustls' ring provider once. `Err` from `install_default` means a
/// provider is already installed, which is fine.
fn install_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// A transport error, without the URL.
fn transport(error: reqwest::Error) -> McpHttpError {
    if error.is_timeout() {
        return McpHttpError::Transport("timed out".into());
    }
    McpHttpError::Transport(error.without_url().to_string())
}
