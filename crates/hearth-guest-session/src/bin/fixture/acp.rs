//! Synthetic ACP qualification only. No vendor SDK, gateway traffic, shell or dynamic tool paths.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::unix::pipe;
use uuid::Uuid;

const FRAME: usize = 65536;
const ARTIFACT: &str = "artifact.txt";
const CONTENT: &[u8] = b"qualified\n";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Launch {
    version: u32,
    provider: String,
    binding: Binding,
    workspace: PathBuf,
    state_directory: PathBuf,
    model: String,
    gateway: Gateway,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Binding {
    person: Uuid,
    machine: Uuid,
    thread: Uuid,
    run: Uuid,
    epoch: u64,
    model_route: String,
    policy_digest: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Gateway {
    url: String,
    token: String,
}
#[derive(Clone, PartialEq, Deserialize, Serialize)]
#[serde(untagged)]
enum Id {
    Number(u64),
    Text(String),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rpc {
    jsonrpc: String,
    id: Option<Id>,
    method: Option<String>,
    params: Option<Value>,
    result: Option<Value>,
    error: Option<Value>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    outcome: Outcome,
}
#[derive(Deserialize)]
#[serde(tag = "outcome", deny_unknown_fields)]
enum Outcome {
    #[serde(rename = "selected")]
    Selected {
        #[serde(rename = "optionId")]
        option_id: String,
    },
    #[serde(rename = "cancelled")]
    Cancelled,
}
struct Pending {
    request: Id,
    permission: u64,
}
struct State {
    initialized: bool,
    session: Option<String>,
    pending: Option<Pending>,
    late: Option<u64>,
    turn: u64,
    ids: BTreeSet<String>,
    received: u16,
}

fn load(path: &Path) -> Result<(Launch, File, Value)> {
    if !path.is_absolute() {
        return Err("absolute launch credential required");
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "credential open")?;
    let meta = file.metadata().map_err(|_| "credential metadata")?;
    let status = std::fs::read_to_string("/proc/self/status").map_err(|_| "kernel UID")?;
    let uid = status
        .lines()
        .find_map(|s| s.strip_prefix("Uid:"))
        .and_then(|s| s.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or("kernel UID")?;
    if !meta.is_file()
        || meta.len() > 16384
        || (meta.uid() != 0 && meta.uid() != uid)
        || meta.mode() & 0o227 != 0
    {
        return Err("private read-only credential required");
    }
    let mut bytes = Vec::new();
    file.take(16385)
        .read_to_end(&mut bytes)
        .map_err(|_| "credential read")?;
    if bytes.len() > 16384 {
        return Err("credential bound");
    }
    let launch: Launch = serde_json::from_slice(&bytes).map_err(|_| "launch document")?;
    let b = &launch.binding;
    if launch.version != 1
        || launch.provider != "synthetic"
        || [b.person, b.machine, b.thread, b.run]
            .iter()
            .any(Uuid::is_nil)
        || b.epoch == 0
        || b.model_route.is_empty()
        || b.model_route.len() > 128
        || b.policy_digest.len() != 71
        || !b.policy_digest.starts_with("sha256:")
        || !b.policy_digest[7..].bytes().all(|c| c.is_ascii_hexdigit())
        || launch.model.is_empty()
        || launch.model.len() > 256
        || launch.gateway.token.is_empty()
        || launch.gateway.token.len() > 8192
        || !launch.gateway.url.starts_with("http://127.0.0.1:")
    {
        return Err("synthetic launch scope");
    }
    if !launch.workspace.is_absolute()
        || !launch.state_directory.is_absolute()
        || std::env::current_dir().map_err(|_| "cwd")? != launch.workspace
    {
        return Err("workspace binding");
    }
    let workspace = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(&launch.workspace)
        .map_err(|_| "workspace directory")?;
    if workspace
        .metadata()
        .map_err(|_| "workspace metadata")?
        .uid()
        != uid
    {
        return Err("workspace owner");
    }
    let binding = serde_json::to_value(b).map_err(|_| "binding encoding")?;
    Ok((launch, workspace, binding))
}
async fn frame<R: AsyncBufRead + Unpin>(input: &mut R) -> Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    loop {
        let chunk = input.fill_buf().await.map_err(|_| "ACP read")?;
        if chunk.is_empty() {
            return if bytes.is_empty() {
                Ok(None)
            } else {
                Err("truncated ACP frame")
            };
        }
        let n = chunk
            .iter()
            .position(|b| *b == b'\n')
            .map(|n| n + 1)
            .unwrap_or(chunk.len());
        if bytes.len() + n > FRAME {
            return Err("ACP frame bound");
        }
        bytes.extend_from_slice(&chunk[..n]);
        input.consume(n);
        if bytes.last() == Some(&b'\n') {
            return Ok(Some(bytes));
        }
    }
}
async fn send<W: AsyncWrite + Unpin>(output: &mut W, value: Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(&value).map_err(|_| "ACP encoding")?;
    bytes.push(b'\n');
    if bytes.len() > FRAME {
        return Err("ACP outbound bound");
    }
    tokio::time::timeout(Duration::from_secs(2), output.write_all(&bytes))
        .await
        .map_err(|_| "ACP write deadline")?
        .map_err(|_| "ACP write")
}
async fn done<W: AsyncWrite + Unpin>(
    output: &mut W,
    id: Id,
    reason: &str,
    binding: &Value,
) -> Result<()> {
    send(output,json!({"jsonrpc":"2.0","id":id,"result":{"stopReason":reason,"_meta":{"hearth":binding,"verified":false}}})).await
}
fn effect(workspace: &File) -> Result<()> {
    use std::os::fd::AsRawFd;
    let path = PathBuf::from(format!("/proc/self/fd/{}", workspace.as_raw_fd())).join(ARTIFACT);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|_| "fixed artifact create")?;
    file.write_all(CONTENT)
        .map_err(|_| "fixed artifact write")?;
    file.sync_all().map_err(|_| "fixed artifact sync")
}
async fn serve<R: AsyncBufRead + Unpin, W: AsyncWrite + Unpin>(
    input: &mut R,
    output: &mut W,
    launch: Launch,
    workspace: File,
    binding: Value,
) -> Result<()> {
    let mut state = State {
        initialized: false,
        session: None,
        pending: None,
        late: None,
        turn: 0,
        ids: BTreeSet::new(),
        received: 0,
    };
    loop {
        let bytes = tokio::time::timeout(Duration::from_secs(15), frame(input))
            .await
            .map_err(|_| "ACP input deadline")??;
        let Some(bytes) = bytes else {
            return Ok(());
        };
        state.received += 1;
        if state.received > 128 {
            return Err("ACP message budget");
        }
        let rpc: Rpc = serde_json::from_slice(&bytes).map_err(|_| "ACP envelope")?;
        if rpc.jsonrpc != "2.0" || rpc.error.is_some() {
            return Err("ACP envelope");
        }
        if let Some(method) = rpc.method {
            if rpc.result.is_some() {
                return Err("mixed ACP envelope");
            }
            let params = rpc.params.ok_or("ACP params")?;
            if method == "session/cancel" {
                if rpc.id.is_some() || state.session.as_deref() != params["sessionId"].as_str() {
                    return Err("cancel session");
                }
                if let Some(pending) = state.pending.take() {
                    state.late = Some(pending.permission);
                    done(output, pending.request, "cancelled", &binding).await?;
                }
                continue;
            }
            let id = rpc.id.ok_or("ACP request ID")?;
            if matches!(&id,Id::Text(s) if s.is_empty()||s.len()>128)
                || state.ids.len() >= 64
                || !state
                    .ids
                    .insert(serde_json::to_string(&id).map_err(|_| "ACP ID")?)
            {
                return Err("ACP request ID bound/replay");
            }
            if state.pending.is_some() {
                return Err("one active prompt");
            }
            match method.as_str() {
                "initialize" if !state.initialized && params["protocolVersion"] == 1 => {
                    state.initialized = true;
                    send(output,json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":false},"authMethods":[],"agentInfo":{"name":"hearth-synthetic-qualification","version":"0.0.0"}}})).await?;
                }
                "session/new" if state.initialized && state.session.is_none() => {
                    if params["cwd"].as_str() != launch.workspace.to_str()
                        || params["mcpServers"] != json!([])
                    {
                        return Err("new session scope");
                    }
                    let session = format!("synthetic-{}", launch.binding.run);
                    state.session = Some(session.clone());
                    send(output,json!({"jsonrpc":"2.0","id":id,"result":{"sessionId":session,"_meta":{"hearth":binding}}})).await?;
                }
                "session/prompt" if state.initialized && state.session.is_some() => {
                    let session = state.session.as_deref().ok_or("new session required")?;
                    if params["sessionId"].as_str() != Some(session) {
                        return Err("prompt session");
                    }
                    let parts = params["prompt"].as_array().ok_or("text prompt required")?;
                    if parts.is_empty()
                        || parts.len() > 16
                        || parts
                            .iter()
                            .any(|p| p["type"] != "text" || p["text"].as_str().is_none())
                        || parts
                            .iter()
                            .map(|p| p["text"].as_str().unwrap_or("").len())
                            .sum::<usize>()
                            > 8192
                        || state.turn >= 16
                    {
                        return Err("text prompt bound");
                    }
                    state.turn += 1;
                    let permission = 10000 + state.turn;
                    let tool = format!("{}:{}:fixed-write", launch.binding.run, state.turn);
                    send(output,json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Awaiting permission"}},"_meta":{"hearth":binding}}})).await?;
                    send(output,json!({"jsonrpc":"2.0","id":permission,"method":"session/request_permission","params":{"sessionId":session,"toolCall":{"toolCallId":tool,"title":"Write qualification artifact","kind":"edit","status":"pending","rawInput":{"path":launch.workspace.join(ARTIFACT),"content":"qualified\n"}},"options":[{"optionId":"allow","name":"Allow once","kind":"allow_once"},{"optionId":"deny","name":"Deny once","kind":"reject_once"}],"_meta":{"hearth":binding}}})).await?;
                    state.pending = Some(Pending {
                        request: id,
                        permission,
                    });
                }
                _ => return Err("unsupported ACP method/state"),
            }
        } else {
            if rpc.params.is_some() {
                return Err("response params");
            }
            let id = rpc.id.ok_or("permission response ID")?;
            if state.late.map(Id::Number) == Some(id.clone()) {
                state.late = None;
                continue;
            }
            let pending = state
                .pending
                .take()
                .ok_or("unsolicited permission response")?;
            if id != Id::Number(pending.permission) {
                return Err("permission correlation");
            }
            let decision: Decision = serde_json::from_value(rpc.result.ok_or("permission result")?)
                .map_err(|_| "permission outcome")?;
            match decision.outcome {
                Outcome::Selected { option_id } if option_id == "allow" => {
                    effect(&workspace)?;
                    done(output, pending.request, "end_turn", &binding).await?;
                }
                Outcome::Selected { option_id } if option_id == "deny" => {
                    done(output, pending.request, "end_turn", &binding).await?
                }
                Outcome::Cancelled => done(output, pending.request, "cancelled", &binding).await?,
                _ => return Err("unknown permission option"),
            }
        }
    }
}
struct Flags<T: AsFd> {
    fd: T,
    flags: rustix::fs::OFlags,
}
impl<T: AsFd> Flags<T> {
    fn new(fd: T) -> Result<Self> {
        let flags = rustix::fs::fcntl_getfl(&fd).map_err(|_| "stdio flags")?;
        Ok(Self { fd, flags })
    }
}
impl<T: AsFd> Drop for Flags<T> {
    fn drop(&mut self) {
        let _ = rustix::fs::fcntl_setfl(&self.fd, self.flags);
    }
}
pub fn run(path: &Path) -> Result<()> {
    let (launch, workspace, binding) = load(path)?;
    let input = Flags::new(std::io::stdin())?;
    let output = Flags::new(std::io::stdout())?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "fixture runtime")?;
    runtime.block_on(async {
        let input = pipe::Receiver::from_owned_fd(
            input
                .fd
                .as_fd()
                .try_clone_to_owned()
                .map_err(|_| "stdin duplicate")?,
        )
        .map_err(|_| "stdin pipe required")?;
        let mut output = pipe::Sender::from_owned_fd(
            output
                .fd
                .as_fd()
                .try_clone_to_owned()
                .map_err(|_| "stdout duplicate")?,
        )
        .map_err(|_| "stdout pipe required")?;
        serve(
            &mut BufReader::new(input),
            &mut output,
            launch,
            workspace,
            binding,
        )
        .await
    })
}
