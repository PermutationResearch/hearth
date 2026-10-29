use crate::{
    Error, Event, InitializeResult, Limits, PermissionId, PermissionOption, PermissionOutcome,
    PromptResult, SessionId,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};

/// Cloneable handle for sending commands to an ACP agent.
#[derive(Clone)]
pub struct Client {
    commands: mpsc::Sender<Command>,
    bytes: Arc<Semaphore>,
    limits: Limits,
}
/// Receiver for bounded agent callbacks.
pub struct Events {
    receiver: mpsc::Receiver<Event>,
}
/// Owner of the transport task, which can be joined after use.
pub struct Connection {
    task: JoinHandle<Result<(), Error>>,
    join_timeout: Duration,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Initialize,
    New,
    Load,
    Prompt,
    Cancel,
    Permission,
    Shutdown,
}
struct Command {
    kind: Kind,
    params: Value,
    reply: oneshot::Sender<Result<Value, Error>>,
    _bytes: OwnedSemaphorePermit,
}
struct Pending {
    kind: Kind,
    reply: oneshot::Sender<Result<Value, Error>>,
    deadline: Instant,
    params: Value,
}
struct Permission {
    options: HashSet<String>,
    deadline: Instant,
}
struct State {
    initialized: bool,
    load: bool,
    session: Option<SessionId>,
    loading: Option<SessionId>,
    prompt: bool,
    cancelling: bool,
    next: u64,
    pending: HashMap<u64, Pending>,
    permissions: HashMap<PermissionId, Permission>,
    seen: HashSet<PermissionId>,
}
impl Client {
    /// Owns the transport halves until shutdown/join. No filesystem or process callbacks execute here.
    pub fn connect<
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    >(
        reader: R,
        writer: W,
        limits: Limits,
    ) -> (Self, Events, Connection) {
        let capacity = limits.max_inflight.max(1);
        let (commands, receiver) = mpsc::channel(capacity);
        let (events, event_receiver) = mpsc::channel(limits.queued_events.max(1));
        let bytes = Arc::new(Semaphore::new(
            limits.max_outbound_bytes.min(u32::MAX as usize),
        ));
        let join_timeout =
            limits.request_timeout + limits.permission_timeout + limits.write_timeout;
        let task = tokio::spawn(run(reader, writer, receiver, events, limits.clone()));
        (
            Self {
                commands,
                bytes,
                limits,
            },
            Events {
                receiver: event_receiver,
            },
            Connection { task, join_timeout },
        )
    }
    async fn send<T: DeserializeOwned>(&self, kind: Kind, params: Value) -> Result<T, Error> {
        let size = serde_json::to_vec(&params)
            .map_err(|_| Error::Protocol("outbound serialization".into()))?
            .len()
            + 128;
        if size > self.limits.max_frame_bytes || size > u32::MAX as usize {
            return Err(Error::Limit("outbound frame bytes"));
        }
        let permit = self
            .bytes
            .clone()
            .try_acquire_many_owned(size as u32)
            .map_err(|_| Error::Limit("outbound bytes"))?;
        let (reply, wait) = oneshot::channel();
        self.commands
            .try_send(Command {
                kind,
                params,
                reply,
                _bytes: permit,
            })
            .map_err(|e| match e {
                mpsc::error::TrySendError::Full(_) => Error::Limit("command queue"),
                mpsc::error::TrySendError::Closed(_) => Error::Closed,
            })?;
        let value = wait.await.map_err(|_| Error::Closed)??;
        serde_json::from_value(value).map_err(|_| Error::Protocol("invalid method result".into()))
    }
    /// Negotiate ACP version and capabilities with the agent.
    pub async fn initialize(&self) -> Result<InitializeResult, Error> {
        self.send(
            Kind::Initialize,
            json!({"protocolVersion":1,"clientCapabilities":{}}),
        )
        .await
    }
    /// Create a session rooted at the supplied absolute working directory.
    pub async fn new_session(&self, cwd: &str) -> Result<SessionId, Error> {
        validate_cwd(cwd)?;
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Created {
            session_id: SessionId,
        }
        Ok(self
            .send::<Created>(Kind::New, json!({"cwd":cwd,"mcpServers":[]}))
            .await?
            .session_id)
    }
    /// Only negotiated loadSession is permitted. This does not claim native checkpoint recovery.
    pub async fn load_session(&self, session: &SessionId, cwd: &str) -> Result<(), Error> {
        validate_cwd(cwd)?;
        self.send(
            Kind::Load,
            json!({"sessionId":session,"cwd":cwd,"mcpServers":[]}),
        )
        .await
    }
    /// Send a text prompt to the bound session and await its completion.
    pub async fn prompt(&self, session: &SessionId, text: &str) -> Result<PromptResult, Error> {
        if text.len() > self.limits.max_frame_bytes {
            return Err(Error::Limit("outbound frame bytes"));
        }
        self.send(
            Kind::Prompt,
            json!({"sessionId":session,"prompt":[{"type":"text","text":text}]}),
        )
        .await
    }
    /// Send cancellation and invalidate pending permission decisions.
    pub async fn cancel(&self, session: &SessionId) -> Result<(), Error> {
        self.send(Kind::Cancel, json!({"sessionId":session})).await
    }
    /// Answers only a live, observed request and one of its exact allow_once/reject_once options.
    pub async fn answer_permission(
        &self,
        id: PermissionId,
        outcome: PermissionOutcome,
    ) -> Result<(), Error> {
        let outcome = match outcome {
            PermissionOutcome::Cancelled => json!({"outcome":"cancelled"}),
            PermissionOutcome::Selected(option) => json!({"outcome":"selected","optionId":option}),
        };
        self.send(Kind::Permission, json!({"id":id,"outcome":outcome}))
            .await
    }
    /// Request transport shutdown; use [`Connection::join`] to await completion.
    pub async fn shutdown(&self) -> Result<(), Error> {
        self.send(Kind::Shutdown, Value::Null).await
    }
}
impl Events {
    /// Drain already-queued events before interpreting a concurrently completed prompt.
    pub fn try_recv(&mut self) -> Result<Event, tokio::sync::mpsc::error::TryRecvError> {
        self.receiver.try_recv()
    }
    /// Wait for the next event, or return `None` when the event channel closes.
    pub async fn recv(&mut self) -> Option<Event> {
        self.receiver.recv().await
    }
}
impl Connection {
    /// Awaitable completion, bounded even if callers forget shutdown and the peer is idle.
    pub async fn join(mut self) -> Result<(), Error> {
        match timeout(self.join_timeout, &mut self.task).await {
            Ok(result) => result.map_err(|_| Error::Closed)?,
            Err(_) => {
                self.task.abort();
                let _ = self.task.await;
                Err(Error::Timeout)
            }
        }
    }
}
fn validate_cwd(cwd: &str) -> Result<(), Error> {
    if !cwd.starts_with('/') || cwd.contains('\0') || cwd.len() > 4096 {
        return Err(Error::Protocol("absolute bounded cwd required".into()));
    }
    Ok(())
}
fn protocol(message: &str) -> Error {
    Error::Protocol(message.into())
}
fn decode<T: DeserializeOwned>(value: Value) -> Result<T, Error> {
    serde_json::from_value(value).map_err(|_| protocol("invalid ACP parameters"))
}
async fn write<W: AsyncWrite + Unpin>(
    writer: &mut W,
    value: Value,
    limits: &Limits,
) -> Result<(), Error> {
    let mut bytes = serde_json::to_vec(&value).map_err(|_| protocol("outbound serialization"))?;
    if bytes.len() > limits.max_frame_bytes {
        return Err(Error::Limit("outbound frame bytes"));
    }
    bytes.push(b'\n');
    timeout(limits.write_timeout, async {
        writer.write_all(&bytes).await?;
        writer.flush().await
    })
    .await
    .map_err(|_| Error::Timeout)?
    .map_err(|e| Error::Io(e.to_string()))
}
async fn run<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    mut reader: R,
    mut writer: W,
    mut commands: mpsc::Receiver<Command>,
    events: mpsc::Sender<Event>,
    limits: Limits,
) -> Result<(), Error> {
    let mut state = State {
        initialized: false,
        load: false,
        session: None,
        loading: None,
        prompt: false,
        cancelling: false,
        next: 1,
        pending: HashMap::new(),
        permissions: HashMap::new(),
        seen: HashSet::new(),
    };
    let result=async {
        if limits.max_frame_bytes<1 || limits.max_inflight<1 || limits.max_pending_permissions<1 || limits.queued_events<1 {return Err(Error::Limit("invalid limits"));}
        let mut frame=Vec::new(); let mut chunk=[0u8;1024];
        let mut tick=tokio::time::interval(Duration::from_millis(5));
        loop {
            tokio::select! {
                biased;
                _=tick.tick()=>{
                    let now=Instant::now();
                    if state.pending.values().any(|p|p.deadline<=now) || state.permissions.values().any(|p|p.deadline<=now) {return Err(Error::Timeout);}
                }
                command=commands.recv()=>{
                    let Some(command)=command else {return Ok(())};
                    if command.kind==Kind::Shutdown {let _=command.reply.send(Ok(Value::Null));return Ok(());}
                    dispatch(command,&mut state,&mut writer,&limits).await?;
                }
                read=reader.read(&mut chunk)=>{
                    let n=read.map_err(|e|Error::Io(e.to_string()))?;
                    if n==0 {return Err(if frame.is_empty(){Error::Closed}else{protocol("truncated frame")});}
                    for byte in &chunk[..n] {
                        if *byte==b'\n' {
                            if frame.is_empty(){return Err(protocol("empty frame"));}
                            let value:Value=serde_json::from_slice(&frame).map_err(|_|protocol("malformed JSON"))?;
                            frame.clear(); incoming(value,&mut state,&events,&limits)?;
                        } else {
                            if frame.len()>=limits.max_frame_bytes {return Err(Error::Limit("frame bytes"));}
                            frame.push(*byte);
                        }
                    }
                }
            }
        }
    }.await;
    let error = result.clone().err().unwrap_or(Error::Closed);
    for (_, pending) in state.pending.drain() {
        let _ = pending.reply.send(Err(error.clone()));
    }
    commands.close();
    while let Some(command) = commands.recv().await {
        let _ = command.reply.send(Err(error.clone()));
    }
    // Dropping both halves ends owned I/O; never wait indefinitely for a hostile peer's shutdown.
    let _ = timeout(limits.write_timeout, writer.shutdown()).await;
    result
}
async fn dispatch<W: AsyncWrite + Unpin>(
    command: Command,
    state: &mut State,
    writer: &mut W,
    limits: &Limits,
) -> Result<(), Error> {
    let invalid = match command.kind {
        Kind::Initialize => state.initialized || !state.pending.is_empty(),
        Kind::New => !state.initialized || state.session.is_some() || !state.pending.is_empty(),
        Kind::Load => {
            !state.initialized
                || !state.load
                || state.session.is_some()
                || !state.pending.is_empty()
        }
        Kind::Prompt => !bound(&command.params, state) || state.prompt,
        Kind::Cancel => !bound(&command.params, state),
        Kind::Permission => false,
        Kind::Shutdown => false,
    };
    if invalid {
        let _ = command
            .reply
            .send(Err(protocol("invalid lifecycle or session binding")));
        return Ok(());
    }
    if command.kind == Kind::Permission {
        let id: PermissionId = decode(command.params["id"].clone())?;
        let Some(permission) = state.permissions.get(&id) else {
            let _ = command.reply.send(Err(protocol("unknown permission ID")));
            return Ok(());
        };
        let outcome = &command.params["outcome"];
        let valid = outcome["outcome"] == "cancelled"
            || (outcome["outcome"] == "selected"
                && outcome["optionId"]
                    .as_str()
                    .is_some_and(|id| permission.options.contains(id)));
        if !valid || permission.deadline <= Instant::now() {
            let _ = command
                .reply
                .send(Err(protocol("invalid or expired permission decision")));
            return Ok(());
        }
        if let Err(error) = write(
            writer,
            json!({"jsonrpc":"2.0","id":id,"result":{"outcome":outcome}}),
            limits,
        )
        .await
        {
            let _ = command.reply.send(Err(error.clone()));
            return Err(error);
        }
        state.permissions.remove(&id);
        let _ = command.reply.send(Ok(Value::Null));
        return Ok(());
    }
    let method = match command.kind {
        Kind::Initialize => "initialize",
        Kind::New => "session/new",
        Kind::Load => "session/load",
        Kind::Prompt => "session/prompt",
        Kind::Cancel => "session/cancel",
        _ => unreachable!(),
    };
    if command.kind == Kind::Cancel {
        // Cancel is a notification; any already queued policy replies are invalidated first.
        state.cancelling = true;
        let permission_ids: Vec<_> = state.permissions.drain().map(|(id, _)| id).collect();
        if let Err(error) = write(
            writer,
            json!({"jsonrpc":"2.0","method":method,"params":command.params}),
            limits,
        )
        .await
        {
            let _ = command.reply.send(Err(error.clone()));
            return Err(error);
        }
        for id in permission_ids {
            if let Err(error) = write(
                writer,
                json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"cancelled"}}}),
                limits,
            )
            .await
            {
                let _ = command.reply.send(Err(error.clone()));
                return Err(error);
            }
        }
        let _ = command.reply.send(Ok(Value::Null));
        return Ok(());
    }
    if state.pending.len() >= limits.max_inflight {
        let _ = command.reply.send(Err(Error::Limit("inflight requests")));
        return Ok(());
    }
    let id = state.next;
    state.next = state
        .next
        .checked_add(1)
        .ok_or(Error::Limit("request IDs"))?;
    if let Err(error) = write(
        writer,
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":command.params}),
        limits,
    )
    .await
    {
        let _ = command.reply.send(Err(error.clone()));
        return Err(error);
    }
    if command.kind == Kind::Prompt {
        state.prompt = true;
        state.cancelling = false;
    }
    if command.kind == Kind::Load {
        state.loading = Some(decode(command.params["sessionId"].clone())?);
    }
    state.pending.insert(
        id,
        Pending {
            kind: command.kind,
            reply: command.reply,
            deadline: Instant::now() + limits.request_timeout,
            params: command.params,
        },
    );
    Ok(())
}
fn bound(params: &Value, state: &State) -> bool {
    state
        .session
        .as_ref()
        .is_some_and(|session| params["sessionId"].as_str() == Some(session.0.as_str()))
}
fn incoming(
    value: Value,
    state: &mut State,
    events: &mpsc::Sender<Event>,
    limits: &Limits,
) -> Result<(), Error> {
    let object = value
        .as_object()
        .ok_or_else(|| protocol("object envelope required"))?;
    if value["jsonrpc"] != "2.0" {
        return Err(protocol("JSON-RPC version"));
    }
    if let Some(method) = object.get("method") {
        if object.contains_key("result") || object.contains_key("error") || !method.is_string() {
            return Err(protocol("ambiguous request envelope"));
        }
        let params = object
            .get("params")
            .filter(|p| p.is_object())
            .ok_or_else(|| protocol("object params required"))?;
        let history = state
            .loading
            .as_ref()
            .is_some_and(|session| params["sessionId"].as_str() == Some(session.0.as_str()));
        if !history && (!bound(params, state) || !state.prompt) {
            return Err(protocol("unsolicited or wrong-session callback"));
        }
        let session_id = state
            .loading
            .as_ref()
            .or(state.session.as_ref())
            .cloned()
            .ok_or_else(|| protocol("no bound session"))?;
        let event = match method.as_str().unwrap() {
            "session/update" if !object.contains_key("id") => {
                let update = params
                    .get("update")
                    .filter(|v| v.is_object() && v["sessionUpdate"].is_string())
                    .ok_or_else(|| protocol("invalid update"))?
                    .clone();
                if history {
                    Event::HistoryUpdate { session_id, update }
                } else {
                    Event::Update { session_id, update }
                }
            }
            "session/request_permission" if !history && !state.cancelling => {
                let id: PermissionId = decode(
                    object
                        .get("id")
                        .ok_or_else(|| protocol("permission ID required"))?
                        .clone(),
                )?;
                if matches!(&id,PermissionId::String(s) if s.len()>128) {
                    return Err(Error::Limit("permission ID bytes"));
                }
                if state.seen.len() >= 4096 {
                    return Err(Error::Limit("lifetime permission IDs"));
                }
                if !state.seen.insert(id.clone()) {
                    return Err(protocol("duplicate permission request"));
                }
                if state.permissions.len() >= limits.max_pending_permissions {
                    return Err(Error::Limit("pending permissions"));
                }
                let options: Vec<PermissionOption> = decode(params["options"].clone())?;
                if options.is_empty() || options.len() > 32 {
                    return Err(protocol("invalid permission options"));
                }
                let mut allowed = HashSet::new();
                let mut ids = HashSet::new();
                for option in &options {
                    if option.option_id.is_empty() || !ids.insert(option.option_id.clone()) {
                        return Err(protocol("duplicate/empty option ID"));
                    }
                    // A one-call decision cannot grant a session-wide permission.
                    if matches!(option.kind.as_str(), "allow_once" | "reject_once") {
                        allowed.insert(option.option_id.clone());
                    } else if !matches!(option.kind.as_str(), "allow_always" | "reject_always") {
                        return Err(protocol("unknown permission kind"));
                    }
                }
                let tool_call = params
                    .get("toolCall")
                    .filter(|v| v.is_object() && v["toolCallId"].is_string())
                    .ok_or_else(|| protocol("tool identity required"))?
                    .clone();
                state.permissions.insert(
                    id.clone(),
                    Permission {
                        options: allowed,
                        deadline: Instant::now() + limits.permission_timeout,
                    },
                );
                Event::Permission {
                    id,
                    session_id,
                    tool_call,
                    options,
                }
            }
            _ => return Err(protocol("unsupported agent method")),
        };
        events.try_send(event).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => Error::Limit("event queue"),
            mpsc::error::TrySendError::Closed(_) => Error::Closed,
        })?;
        return Ok(());
    }
    if object.contains_key("params")
        || object.contains_key("result") == object.contains_key("error")
    {
        return Err(protocol("ambiguous response envelope"));
    }
    let id = value["id"]
        .as_u64()
        .ok_or_else(|| protocol("numeric client response ID required"))?;
    let pending = state
        .pending
        .remove(&id)
        .ok_or_else(|| protocol("unknown or duplicate response"))?;
    let outcome = if object.contains_key("error") {
        let code = value["error"]["code"]
            .as_i64()
            .ok_or_else(|| protocol("invalid remote error"))?;
        let message = value["error"]["message"]
            .as_str()
            .ok_or_else(|| protocol("invalid remote error"))?;
        Err(Error::Remote {
            code,
            message: message.into(),
        })
    } else {
        validate_result(
            pending.kind,
            value["result"].clone(),
            &pending.params,
            state,
        )
    };
    if pending.kind == Kind::Prompt {
        state.prompt = false;
        state.permissions.clear();
    }
    if pending.kind == Kind::Load {
        state.loading = None;
    }
    let fatal = outcome
        .as_ref()
        .err()
        .filter(|e| !matches!(e, Error::Remote { .. }))
        .cloned();
    let _ = pending.reply.send(outcome);
    if let Some(error) = fatal {
        return Err(error);
    }
    Ok(())
}
fn validate_result(
    kind: Kind,
    result: Value,
    params: &Value,
    state: &mut State,
) -> Result<Value, Error> {
    match kind {
        Kind::Initialize => {
            let init: InitializeResult = decode(result.clone())?;
            if init.protocol_version != 1
                || !init.agent_capabilities.is_object()
                || !init.auth_methods.is_empty()
            {
                return Err(protocol("unsupported protocol or authentication"));
            }
            state.initialized = true;
            state.load = init.agent_capabilities["loadSession"] == true;
        }
        Kind::New => {
            let id = result["sessionId"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 1024)
                .ok_or_else(|| protocol("invalid session ID"))?;
            state.session = Some(SessionId(id.into()));
        }
        Kind::Load => {
            if !result.is_object() {
                return Err(protocol("invalid load result"));
            }
            state.session = Some(decode(params["sessionId"].clone())?);
            return Ok(Value::Null);
        }
        Kind::Prompt => {
            let prompt: PromptResult = decode(result.clone())?;
            if !matches!(
                prompt.stop_reason.as_str(),
                "end_turn" | "max_tokens" | "max_turn_requests" | "refusal" | "cancelled"
            ) {
                return Err(protocol("unknown stop reason"));
            }
            if !state.permissions.is_empty() {
                return Err(protocol("prompt finished with outstanding permission"));
            }
            if state.cancelling && prompt.stop_reason != "cancelled" {
                return Err(protocol("cancelled turn cannot succeed"));
            }
        }
        _ => return Err(protocol("unexpected response kind")),
    }
    Ok(result)
}
