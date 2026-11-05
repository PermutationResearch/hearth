//! Opt-in configuration and the narrowly scoped real `hearth-host rpc` adapter.
use hearth_control::hostrpc::{HostRpc, parse_reply};
use hearth_control::registry::Host;
use hearth_control::{Error, Result};
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use uuid::Uuid;

const MAX_RPC_BYTES: usize = 1024 * 1024;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    #[serde(skip)]
    pub config_directory: PathBuf,
    pub machine: Uuid,
    pub boot: Uuid,
    pub guest_address: String,
    pub guest_host_key: String,
    pub host_machine_name: String,
    pub host_binary: PathBuf,
    pub host_state: PathBuf,
    pub host_pool: String,
    pub agent_key_directory: PathBuf,
    pub certificate: String,
    pub certificate_valid_before: i64,
    pub issuer_seed_hex: String,
    pub root_public_key_hex: String,
    pub workspace: String,
    pub gateway_bind_address: String,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let path = std::env::var_os("HEARTH_NATIVE_GUEST_ACCEPTANCE_CONFIG")
            .map(PathBuf::from)
            .ok_or_else(|| Error::Invalid(
                "set HEARTH_NATIVE_GUEST_ACCEPTANCE_CONFIG to opt into the real guest acceptance test".into(),
            ))?;
        let config_directory = path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf();
        let bytes = std::fs::read(&path)?;
        if bytes.len() > 64 * 1024 {
            return Err(Error::Invalid(
                "native guest acceptance config exceeds 64 KiB".into(),
            ));
        }
        let mut config: Self = serde_json::from_slice(&bytes)
            .map_err(|_| Error::Invalid("native guest acceptance config is invalid".into()))?;
        config.config_directory = config_directory;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        if self.machine.is_nil()
            || self.boot.is_nil()
            || self.host_machine_name.len() != 14
            || !self.host_machine_name.starts_with("m-")
            || !self.host_machine_name.as_bytes()[2..]
                .iter()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
            || self.host_pool.is_empty()
            || self.host_pool.len() > 128
            || self.host_pool.chars().any(char::is_control)
            || self.workspace != "/home/hthprovider20261018/project"
            || self.certificate_valid_before <= unix().saturating_add(120)
            || self.certificate_valid_before > unix().saturating_add(300)
        {
            return Err(Error::Invalid(
                "native guest acceptance config violates its fixed fixture bounds".into(),
            ));
        }
        for path in [
            &self.host_binary,
            &self.host_state,
            &self.agent_key_directory,
        ] {
            if !path.is_absolute() {
                return Err(Error::Invalid(
                    "native guest acceptance paths must be absolute".into(),
                ));
            }
        }
        self.guest_address
            .parse::<std::net::IpAddr>()
            .map_err(|_| Error::Invalid("guest address must be an IP address".into()))?;
        self.gateway_bind_address
            .parse::<std::net::IpAddr>()
            .map_err(|_| Error::Invalid("gateway bind address must be an IP address".into()))?;
        let metadata = std::fs::symlink_metadata(&self.host_binary)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            if !metadata.is_file()
                || metadata.uid() != 0
                || metadata.permissions().mode() & 0o022 != 0
            {
                return Err(Error::Invalid(
                    "host RPC executable must be a root-owned, non-writable file".into(),
                ));
            }
        }
        if self.issuer_seed_hex.len() != 64
            || !self.issuer_seed_hex.bytes().all(|b| b.is_ascii_hexdigit())
            || self.root_public_key_hex.len() != 64
            || !self
                .root_public_key_hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
            || self.guest_host_key.split_whitespace().count() < 2
            || self.certificate.trim().is_empty()
        {
            return Err(Error::Invalid(
                "native guest acceptance key or SSH material is malformed".into(),
            ));
        }
        Ok(())
    }
}

pub(super) fn decode_key(hex: &str) -> Result<[u8; 32]> {
    if hex.len() != 64 || !hex.is_ascii() {
        return Err(Error::Invalid("acceptance key must be 32-byte hex".into()));
    }
    let mut key = [0u8; 32];
    for (index, pair) in hex.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let digit = |byte: u8| match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        };
        let high = digit(pair[0])
            .ok_or_else(|| Error::Invalid("acceptance key hex is malformed".into()))?;
        let low = digit(pair[1])
            .ok_or_else(|| Error::Invalid("acceptance key hex is malformed".into()))?;
        key[index] = (high << 4) | low;
    }
    Ok(key)
}

pub(super) struct ObservedGuestRpc {
    pub config: Config,
}

impl HostRpc for ObservedGuestRpc {
    async fn call(&self, host: &Host, request: &Value) -> Result<Value> {
        if request.get("op").and_then(Value::as_str) != Some("show")
            || request.get("name").and_then(Value::as_str) != Some(&self.config.host_machine_name)
            || host.arch != "aarch64"
        {
            return Err(Error::Denied(
                "acceptance host RPC permits only show of the configured guest".into(),
            ));
        }
        let mut child = Command::new("sudo")
            .args(["-n", "--"])
            .arg(&self.config.host_binary)
            .arg("--root")
            .arg(&self.config.host_state)
            .arg("--pool")
            .arg(&self.config.host_pool)
            .arg("rpc")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| Error::Host("could not start the pinned host RPC executable".into()))?;
        let mut stdin = child.stdin.take().expect("host RPC stdin is piped");
        let stdout = child.stdout.take().expect("host RPC stdout is piped");
        let body = format!("{request}\n");
        if body.len() > 64 * 1024 {
            return Err(Error::Invalid("host RPC request exceeds 64 KiB".into()));
        }
        let exchange = async {
            stdin.write_all(body.as_bytes()).await?;
            stdin.shutdown().await?;
            drop(stdin);
            let mut reply = Vec::new();
            stdout
                .take((MAX_RPC_BYTES + 1) as u64)
                .read_to_end(&mut reply)
                .await?;
            let status = child.wait().await?;
            Ok::<_, std::io::Error>((status, reply))
        };
        let (status, reply) = tokio::time::timeout(Duration::from_secs(20), exchange)
            .await
            .map_err(|_| Error::Host("pinned host RPC timed out".into()))?
            .map_err(|_| Error::Host("pinned host RPC I/O failed".into()))?;
        if !status.success() || reply.len() > MAX_RPC_BYTES {
            return Err(Error::Host(
                "pinned host RPC failed or exceeded its output bound".into(),
            ));
        }
        let reply = std::str::from_utf8(&reply)
            .map_err(|_| Error::Host("pinned host RPC reply is not UTF-8".into()))?;
        parse_reply(reply)
    }
}

pub(super) fn unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

pub(super) struct GatewayKeys {
    _dir: crate::common::TempDir,
    pub private: PathBuf,
    pub public: PathBuf,
    provider_key: PathBuf,
}

impl GatewayKeys {
    pub fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;
        const PRIVATE: &str = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIJ1hsZ3v/VpguoRK9JLsLMREScVpezJpGXA7rAMcrn9g\n-----END PRIVATE KEY-----\n";
        const PUBLIC: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=\n-----END PUBLIC KEY-----\n";
        let dir = crate::common::TempDir::new();
        std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        let private = dir.0.join("gateway.pem");
        let public = dir.0.join("gateway.pub.pem");
        let provider_key = dir.0.join("provider-key");
        std::fs::write(&private, PRIVATE).unwrap();
        std::fs::write(&public, PUBLIC).unwrap();
        std::fs::write(&provider_key, "native-guest-acceptance-upstream-key").unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&public, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::set_permissions(&provider_key, std::fs::Permissions::from_mode(0o600)).unwrap();
        Self {
            _dir: dir,
            private,
            public,
            provider_key,
        }
    }

    pub fn model_config(&self, upstream: &ApprovalUpstream) -> hearth_control::models::ModelConfig {
        hearth_control::models::ModelConfig {
            name: "managed".into(),
            kind: hearth_control::models::ModelKind::OpenaiResponses,
            base_url: format!("{}/v1", upstream.url),
            model: "native-guest-acceptance".into(),
            key_file: Some(self.provider_key.clone()),
            input_usd_per_mtok: 1.0,
            output_usd_per_mtok: 2.0,
            cache_read_usd_per_mtok: 1.0,
            cache_write_usd_per_mtok: 1.0,
            context_window_tokens: Some(16000),
            max_output_tokens: 1024,
            timeout_secs: 30,
            prompt_cache: None,
            edit_format: None,
        }
    }
}

#[derive(Clone)]
struct UpstreamState {
    requests: std::sync::Arc<tokio::sync::Mutex<Vec<Vec<u8>>>>,
}

pub(super) struct ApprovalUpstream {
    url: String,
    state: UpstreamState,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<std::io::Result<()>>>,
}

pub(super) struct GatewayServer {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<std::io::Result<()>>>,
}

/// Join a server after shutdown, aborting and joining it before reporting a timeout.
pub(super) async fn join_server(
    mut task: tokio::task::JoinHandle<std::io::Result<()>>,
    wait: Duration,
) {
    match tokio::time::timeout(wait, &mut task).await {
        Ok(result) => result.unwrap().unwrap(),
        Err(_) => {
            task.abort();
            let _ = task.await;
            panic!("server did not stop within {wait:?}");
        }
    }
}

impl GatewayServer {
    pub async fn start(
        address: std::net::SocketAddr,
        router: axum::Router,
    ) -> (Self, std::net::SocketAddr) {
        let listener = tokio::net::TcpListener::bind(address).await.unwrap();
        let local = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
        });
        (
            Self {
                stop: Some(stop),
                task: Some(task),
            },
            local,
        )
    }

    pub async fn shutdown(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            join_server(task, Duration::from_secs(10)).await;
        }
    }
}

impl Drop for GatewayServer {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

pub(super) struct ReadinessFiles {
    pub directory: PathBuf,
}

impl Drop for ReadinessFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.directory.join("control-ready.json"));
        let _ = std::fs::remove_file(self.directory.join("guest-ready.json"));
    }
}

impl ApprovalUpstream {
    pub async fn start() -> Self {
        use axum::Router;
        use axum::body::{Body, Bytes, to_bytes};
        use axum::extract::State;
        use axum::http::{Request, Response};
        use tokio::net::TcpListener;
        let state = UpstreamState {
            requests: std::sync::Arc::new(tokio::sync::Mutex::new(Vec::new())),
        };
        let router = Router::new().fallback(|State(state): State<UpstreamState>, request: Request<Body>| async move {
            if request.method() != axum::http::Method::POST || request.uri().path() != "/v1/responses" {
                return Response::builder().status(404).body(Body::empty()).unwrap();
            }
            if request.headers().get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer native-guest-acceptance-upstream-key") {
                return Response::builder().status(401).body(Body::empty()).unwrap();
            }
            let encoding = request.headers().get("content-encoding").and_then(|v| v.to_str().ok()).unwrap_or("identity").to_owned();
            let bytes = match to_bytes(request.into_body(), 8 * 1024 * 1024).await {
                Ok(bytes) => bytes,
                Err(_) => return Response::builder().status(413).body(Body::empty()).unwrap(),
            };
            let bytes = if encoding == "zstd" {
                use std::io::Read;
                let Ok(decoder) = ruzstd::decoding::StreamingDecoder::new(bytes.as_ref()) else {
                    return Response::builder().status(400).body(Body::empty()).unwrap();
                };
                let mut decoded = Vec::new();
                if decoder.take(2 * 1024 * 1024 + 1).read_to_end(&mut decoded).is_err() || decoded.len() > 2 * 1024 * 1024 {
                    return Response::builder().status(413).body(Body::empty()).unwrap();
                }
                Bytes::from(decoded)
            } else if encoding == "identity" { bytes } else {
                return Response::builder().status(415).body(Body::empty()).unwrap();
            };
            let Ok(request) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
                return Response::builder().status(400).body(Body::empty()).unwrap();
            };
            let mut requests = state.requests.lock().await;
            requests.push(bytes.to_vec());
            let index = requests.len();
            let function = if index == 1 || index >= 3 {
                let name = request["tools"].as_array().and_then(|tools| tools.iter().find_map(|tool| {
                    let name = tool["name"].as_str()?;
                    (name == "exec_command").then_some(name)
                })).unwrap_or("exec_command");
                let command = if index == 1 {
                    "printf native-approved-effect > effect.txt; printf native-approved-effect"
                } else {
                    "printf native-recovery-must-not-run > recovery.txt; printf native-recovery-must-not-run"
                };
                serde_json::json!({"id":format!("fc_{index}"),"type":"function_call","status":"completed","call_id":format!("call_{index}"),"name":name,"arguments":serde_json::json!({"cmd":command}).to_string()})
            } else {
                serde_json::json!({"id":format!("msg_{index}"),"type":"message","status":"completed","role":"assistant","content":[{"type":"output_text","text":"Approved guest command returned its marker."}]})
            };
            let response_id = format!("resp_{index}");
            let item_id = function["id"].as_str().unwrap_or("item").to_owned();
            let base = serde_json::json!({"id":response_id,"object":"response","created_at":1,"model":"native-guest-acceptance"});
            let mut created_response = base.clone();
            created_response["status"] = serde_json::json!("in_progress");
            created_response["output"] = serde_json::json!([]);
            let mut frames = vec![
                serde_json::json!({"type":"response.created","sequence_number":0,"response":created_response}),
                serde_json::json!({"type":"response.output_item.added","sequence_number":1,"output_index":0,"item":{"type":"function_call","id":item_id,"call_id":function["call_id"],"name":function["name"],"arguments":"","status":"in_progress"}}),
            ];
            if function["type"] == "function_call" {
                frames.push(serde_json::json!({"type":"response.function_call_arguments.delta","sequence_number":2,"item_id":item_id,"output_index":0,"delta":function["arguments"].as_str().unwrap_or_default()}));
                frames.push(serde_json::json!({"type":"response.function_call_arguments.done","sequence_number":3,"item_id":item_id,"output_index":0,"arguments":function["arguments"]}));
            } else {
                frames[1] = serde_json::json!({"type":"response.output_item.added","sequence_number":1,"output_index":0,"item":{"type":"message","id":item_id,"role":"assistant","status":"in_progress","content":[]}});
                frames.push(serde_json::json!({"type":"response.output_text.delta","sequence_number":2,"item_id":item_id,"output_index":0,"content_index":0,"delta":"Approved guest command returned its marker."}));
            }
            frames.push(serde_json::json!({"type":"response.output_item.done","sequence_number":4,"output_index":0,"item":function}));
            let mut completed_response = base;
            completed_response["status"] = serde_json::json!("completed");
            completed_response["output"] = serde_json::json!([function]);
            completed_response["usage"] = serde_json::json!({"input_tokens":16,"output_tokens":3,"total_tokens":19,"input_tokens_details":{"cached_tokens":0},"output_tokens_details":{"reasoning_tokens":0}});
            frames.push(serde_json::json!({"type":"response.completed","sequence_number":5,"response":completed_response}));
            let body = frames.into_iter().map(|frame| format!("event: {}\ndata: {}\n\n", frame["type"].as_str().unwrap_or("message"), frame)).collect::<String>();
            Response::builder().header("content-type","text/event-stream").body(Body::from(Bytes::from(body))).unwrap()
        }).with_state(state.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
        });
        Self {
            url,
            state,
            stop: Some(stop),
            task: Some(task),
        }
    }
    pub async fn request_count(&self) -> usize {
        self.state.requests.lock().await.len()
    }
    pub async fn followup_contains(&self, marker: &str) -> bool {
        let requests = self.state.requests.lock().await;
        requests.iter().skip(1).any(|request| {
            let Ok(value) = serde_json::from_slice::<serde_json::Value>(request) else {
                return false;
            };
            fn output_has_marker(value: &serde_json::Value, marker: &str) -> bool {
                match value {
                    serde_json::Value::Object(object) => object.iter().any(|(key, value)| {
                        (key == "output"
                            && value.as_str().is_some_and(|text| text.contains(marker)))
                            || output_has_marker(value, marker)
                    }),
                    serde_json::Value::Array(values) => {
                        values.iter().any(|value| output_has_marker(value, marker))
                    }
                    _ => false,
                }
            }
            output_has_marker(&value, marker)
        })
    }
    pub async fn close(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            join_server(task, Duration::from_secs(10)).await;
        }
    }
}

impl Drop for ApprovalUpstream {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}
