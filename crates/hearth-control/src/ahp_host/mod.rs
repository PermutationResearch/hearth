//! The Agent Host Protocol, host side, for one machine (T-D5): a small
//! subset of AHP 1.0.0 over a WebSocket at
//! `/api/v1/teams/{team}/machines/{machine}/ahp`. The machine is the host;
//! each of its threads is a session with one chat (`ahp-session:/<thread>`,
//! `ahp-chat:/<thread>`).
//!
//! Commands: `initialize`, `reconnect`, `ping`, `listSessions`,
//! `createSession`, `subscribe`, `unsubscribe`, `dispatchAction`. Client
//! actions: `chat/turnStarted`, `chat/turnCancelled`, `chat/toolCallConfirmed`;
//! anything else comes back with a `rejectionReason`.
//!
//! Every action sent is projected from the journal (`project`), and the
//! connection reads new events from Postgres in machine order, so snapshots,
//! live actions and a reconnect's replay agree. The person's access is checked
//! when they connect, on every dispatched action (their session is resolved
//! again) and every time new events are sent.
//!
//! Choices where the specification leaves room: a session created here is
//! `ready` at once, and becomes a thread with its first message; its options
//! come from `_meta.hearth` (`mode`, `verify`, `model`, `title`,
//! `token_budget`) and the working directory from `workingDirectories`. A
//! rejection carries the current `serverSeq` and goes only to the client that
//! dispatched the action.

pub mod project;

use std::collections::HashMap;
use std::sync::Arc;

use ahp::ahp_types::actions::StateAction;
use ahp::ahp_types::commands::{
    CreateSessionParams, DispatchActionParams, InitializeParams, ListSessionsParams,
    ReconnectParams, SubscribeParams,
};
use ahp::ahp_types::state::MessageKind;
use axum::extract::ws::{Message, WebSocket};
use axum::http::HeaderMap;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::auth::IdentityProvider;
use crate::authz::Action;
use crate::hostrpc::HostRpc;
use crate::http::App;
use crate::principal::Principal;
use crate::threads::NewThread;
use crate::{Error, Result};
use project::{
    Echo, PROVIDER, Projected, Projector, chat_uri, iso, session_uri, thread_of, through,
};

const ROOT: &str = "ahp-root://";
const PROTOCOL: &str = "1.0.0";
/// Events read from Postgres per query while catching up.
const BATCH: i64 = 500;

mod code {
    pub const PARSE: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL: i64 = -32603;
    pub const SESSION_NOT_FOUND: i64 = -32001;
    pub const PROVIDER_NOT_FOUND: i64 = -32002;
    pub const SESSION_ALREADY_EXISTS: i64 = -32003;
    pub const UNSUPPORTED_PROTOCOL_VERSION: i64 = -32005;
    pub const NOT_FOUND: i64 = -32008;
    pub const PERMISSION_DENIED: i64 = -32009;
    pub const CONFLICT: i64 = -32011;
}

struct Fail {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl Fail {
    fn new(code: i64, message: impl Into<String>) -> Fail {
        Fail {
            code,
            message: message.into(),
            data: None,
        }
    }
}

impl From<Error> for Fail {
    fn from(err: Error) -> Fail {
        let code = match &err {
            Error::Denied(_) => code::PERMISSION_DENIED,
            Error::NotFound(_) => code::SESSION_NOT_FOUND,
            Error::Conflict(_) => code::CONFLICT,
            Error::Invalid(_) => code::INVALID_PARAMS,
            _ => code::INTERNAL,
        };
        Fail::new(code, err.to_string())
    }
}

/// A thread this connection follows.
struct Followed {
    proj: Projector,
    chat: bool,
    session: bool,
}

/// A session created here that has no thread yet.
struct Pending {
    new: NewThread,
}

struct Conn<R: HostRpc, P: IdentityProvider> {
    app: Arc<App<R, P>>,
    headers: HeaderMap,
    who: Principal,
    team: String,
    machine: String,
    team_id: Uuid,
    machine_id: Uuid,
    client_id: Option<String>,
    root: bool,
    followed: HashMap<Uuid, Followed>,
    pending: HashMap<Uuid, Pending>,
    /// Client actions waiting for their echo: what the journal will show, and
    /// the client's sequence number.
    echoes: HashMap<(Uuid, Echo), i64>,
    /// Machine events up to here have been sent (or are in snapshots).
    delivered: i64,
    /// Close after sending what is queued.
    closing: bool,
}

/// Serve one AHP connection for `team/machine`, whose viewer access the
/// caller checked.
pub async fn serve<R: HostRpc + 'static, P: IdentityProvider + 'static>(
    app: Arc<App<R, P>>,
    headers: HeaderMap,
    who: Principal,
    team: String,
    machine: String,
    ids: (Uuid, Uuid),
    socket: WebSocket,
) {
    let mut changes = app.threads.changes();
    let mut conn = Conn {
        app,
        headers,
        who,
        team,
        machine,
        team_id: ids.0,
        machine_id: ids.1,
        client_id: None,
        root: false,
        followed: HashMap::new(),
        pending: HashMap::new(),
        echoes: HashMap::new(),
        delivered: 0,
        closing: false,
    };
    let (mut tx, mut rx) = socket.split();
    let mut authority = tokio::time::interval(std::time::Duration::from_secs(1));
    authority.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        let frames = tokio::select! {
            _ = authority.tick() => {
                if conn.refresh_access().await.is_err() {
                    conn.closing = true;
                }
                Vec::new()
            }
            message = rx.next() => match message {
                Some(Ok(Message::Text(text))) => conn.handle(text.as_str()).await,
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => continue,
            },
            changed = changes.changed() => {
                if changed.is_err() {
                    break;
                }
                if conn.client_id.is_none() {
                    continue;
                }
                match conn.catch_up().await {
                    Ok(frames) => frames,
                    Err(_) => {
                        conn.closing = true;
                        Vec::new()
                    }
                }
            }
        };
        for frame in frames {
            if tx
                .send(Message::Text(frame.to_string().into()))
                .await
                .is_err()
            {
                return;
            }
        }
        if conn.closing {
            let _ = tx.send(Message::Close(None)).await;
            return;
        }
    }
}

impl<R: HostRpc, P: IdentityProvider> Conn<R, P> {
    async fn handle(&mut self, text: &str) -> Vec<Value> {
        let Ok(message) = serde_json::from_str::<Value>(text) else {
            return vec![error(Value::Null, Fail::new(code::PARSE, "not JSON"))];
        };
        let id = message.get("id").cloned();
        let method = message["method"].as_str().unwrap_or("").to_owned();
        let params = message.get("params").cloned().unwrap_or(json!({}));
        let mut frames = Vec::new();
        let result = self.call(&method, params, id.is_some(), &mut frames).await;
        if let Some(id) = id {
            frames.push(match result {
                Ok(value) => json!({"jsonrpc": "2.0", "id": id, "result": value}),
                Err(fail) => error(id, fail),
            });
        }
        frames
    }

    async fn call(
        &mut self,
        method: &str,
        params: Value,
        is_request: bool,
        frames: &mut Vec<Value>,
    ) -> std::result::Result<Value, Fail> {
        self.refresh_access().await?;
        if method == "ping" {
            return Ok(Value::Null);
        }
        if self.client_id.is_none() && !matches!(method, "initialize" | "reconnect") {
            return Err(Fail::new(code::INVALID_REQUEST, "initialize first"));
        }
        match method {
            "initialize" => self.initialize(parse(params)?).await,
            "reconnect" => self.reconnect(parse(params)?).await,
            "listSessions" => self.list_sessions(parse(params)?).await,
            "createSession" => self.create_session(parse(params)?, frames).await,
            "subscribe" => {
                let params: SubscribeParams = parse(params)?;
                frames.extend(self.catch_up().await?);
                let snapshot = self.subscribe(&params.channel).await?;
                Ok(json!({"snapshot": snapshot}))
            }
            "unsubscribe" => {
                let channel = params["channel"].as_str().unwrap_or("");
                self.unsubscribe(channel);
                Ok(Value::Null)
            }
            "dispatchAction" => {
                let params: DispatchActionParams = parse(params)?;
                frames.extend(self.dispatch(params).await);
                // Some clients send it as a request.
                Ok(json!({"serverSeq": through(self.delivered)}))
            }
            _ if is_request => Err(Fail::new(
                code::METHOD_NOT_FOUND,
                format!("this host does not implement {method}"),
            )),
            _ => Ok(Value::Null),
        }
    }

    async fn initialize(&mut self, params: InitializeParams) -> std::result::Result<Value, Fail> {
        let Some(version) = pick_version(&params.protocol_versions) else {
            self.closing = true;
            return Err(Fail {
                code: code::UNSUPPORTED_PROTOCOL_VERSION,
                message: "no protocol version in common".into(),
                data: Some(json!({"supportedVersions": [PROTOCOL]})),
            });
        };
        self.client_id = Some(params.client_id);
        self.delivered = self.app.threads.machine_head(self.machine_id).await?;
        let mut snapshots = Vec::new();
        for channel in params.initial_subscriptions.unwrap_or_default() {
            if let Ok(snapshot) = self.subscribe(&channel).await {
                snapshots.push(snapshot);
            }
        }
        Ok(json!({
            "protocolVersion": version,
            "serverSeq": through(self.delivered),
            "serverInfo": {"name": "hearth", "version": env!("CARGO_PKG_VERSION")},
            "snapshots": snapshots,
        }))
    }

    /// A client that saw everything up to `lastSeenServerSeq` gets every
    /// action after it, rebuilt from the journal.
    async fn reconnect(&mut self, params: ReconnectParams) -> std::result::Result<Value, Fail> {
        self.client_id = Some(params.client_id);
        self.delivered = self.app.threads.machine_head(self.machine_id).await?;
        let last = params.last_seen_server_seq.max(0) as u64;
        let ahead = project::event_of(last) > self.delivered;
        let mut actions: Vec<Projected> = Vec::new();
        let mut snapshots = Vec::new();
        let mut missing = Vec::new();
        for channel in &params.subscriptions {
            if channel == ROOT {
                self.root = true;
                if ahead {
                    snapshots.push(self.root_snapshot());
                }
                continue;
            }
            let Some(thread) = thread_of(channel) else {
                missing.push(channel.clone());
                continue;
            };
            let Some(record) = self
                .app
                .threads
                .find(thread)
                .await?
                .filter(|t| t.machine_id == self.machine_id)
            else {
                missing.push(channel.clone());
                continue;
            };
            let mut proj = Projector::new(&record)?;
            let mut replayed = Vec::new();
            for event in self
                .app
                .threads
                .thread_events_upto(thread, self.delivered)
                .await?
            {
                replayed.extend(proj.apply(&event)?);
            }
            let followed = self.followed.entry(thread).or_insert(Followed {
                proj,
                chat: false,
                session: false,
            });
            if channel.starts_with("ahp-chat:") {
                followed.chat = true;
            } else {
                followed.session = true;
            }
            if ahead {
                snapshots.push(if channel.starts_with("ahp-chat:") {
                    followed.proj.chat_snapshot()?
                } else {
                    followed.proj.session_snapshot()?
                });
            } else {
                actions.extend(
                    replayed
                        .into_iter()
                        .filter(|a| a.channel == *channel && a.server_seq > last),
                );
            }
        }
        if ahead {
            return Ok(json!({"type": "snapshot", "snapshots": snapshots}));
        }
        actions.sort_by_key(|a| a.server_seq);
        let actions: Vec<Value> = actions.iter().map(|a| envelope(a, None)).collect();
        Ok(json!({"type": "replay", "actions": actions, "missing": missing}))
    }

    async fn list_sessions(
        &mut self,
        params: ListSessionsParams,
    ) -> std::result::Result<Value, Fail> {
        let threads = self
            .app
            .threads
            .list(&self.app.control, &self.who, &self.team, &self.machine)
            .await?;
        let mut items: Vec<Value> = Vec::new();
        for (id, pending) in &self.pending {
            let now = iso(now());
            items.push(json!({
                "resource": session_uri(*id), "provider": PROVIDER,
                "title": pending.new.title.clone().unwrap_or_default(), "status": 1,
                "createdAt": now, "modifiedAt": now, "defaultChat": chat_uri(*id),
                "workingDirectories": [format!("file://{}", pending.new.workdir.as_deref().expect("resolved at creation"))],
            }));
        }
        for t in threads {
            items.push(json!({
                "resource": session_uri(t.id),
                "provider": PROVIDER,
                "title": t.title,
                "status": status_of(&t.state),
                "createdAt": iso(t.created_at_unix),
                "modifiedAt": iso(t.updated_at_unix),
                "defaultChat": chat_uri(t.id),
                "workingDirectories": [format!("file://{}", t.workdir)],
            }));
        }
        let start = params
            .cursor
            .as_deref()
            .and_then(|c| c.parse::<usize>().ok())
            .unwrap_or(0);
        let limit = params.limit.map_or(items.len(), |l| l.max(1) as usize);
        let page: Vec<Value> = items.iter().skip(start).take(limit).cloned().collect();
        let mut result = json!({"items": page});
        if start + limit < items.len() {
            result["nextCursor"] = json!((start + limit).to_string());
        }
        Ok(result)
    }

    async fn create_session(
        &mut self,
        params: CreateSessionParams,
        frames: &mut Vec<Value>,
    ) -> std::result::Result<Value, Fail> {
        let id = params
            .channel
            .strip_prefix("ahp-session:/")
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| Fail::new(code::INVALID_PARAMS, "a session is ahp-session:/<uuid>"))?;
        if params.provider.as_deref().is_some_and(|p| p != PROVIDER) {
            return Err(Fail::new(
                code::PROVIDER_NOT_FOUND,
                "this host's agent is `hearth`",
            ));
        }
        if self.pending.contains_key(&id) || self.app.threads.find(id).await?.is_some() {
            return Err(Fail::new(
                code::SESSION_ALREADY_EXISTS,
                format!("{} exists", params.channel),
            ));
        }
        self.app
            .control
            .machine_for(&self.who, &self.team, &self.machine, Action::CreateThread)
            .await?;
        let workdir = match params.working_directories.as_deref() {
            None | Some([]) => None,
            Some([first, ..]) => Some(
                first
                    .strip_prefix("file://")
                    .ok_or_else(|| {
                        Fail::new(code::INVALID_PARAMS, "working directories are file:// URIs")
                    })?
                    .to_owned(),
            ),
        };
        let options = params
            .meta
            .as_ref()
            .and_then(|m| m.get("hearth"))
            .cloned()
            .unwrap_or(json!({}));
        let text = |key: &str| options[key].as_str().map(str::to_owned);
        let title = text("title").unwrap_or_else(|| "New thread".into());
        let login = self
            .app
            .control
            .my_login(&self.who)
            .await?
            .ok_or_else(|| Fail::new(code::PERMISSION_DENIED, "only people start threads"))?;
        let workdir = crate::people::resolve_workdir(workdir.as_deref(), &login);
        let new = NewThread {
            message: String::new(),
            title: Some(title.clone()),
            model: text("model"),
            token_budget: options["token_budget"].as_i64(),
            mode: text("mode"),
            workdir: Some(workdir.clone()),
            verify: text("verify"),
            id: Some(id),
            turn_id: None,
        };
        let proj = Projector::empty(id, &title, now(), &workdir)?;
        self.followed.insert(
            id,
            Followed {
                proj,
                chat: false,
                session: false,
            },
        );
        self.pending.insert(id, Pending { new });
        if self.root {
            let now = iso(now());
            frames.push(json!({
                "jsonrpc": "2.0", "method": "root/sessionAdded",
                "params": {"channel": ROOT, "summary": {
                    "resource": session_uri(id), "provider": PROVIDER, "title": title, "status": 1,
                    "createdAt": now, "modifiedAt": now, "defaultChat": chat_uri(id),
                    "workingDirectories": [format!("file://{workdir}")],
                }},
            }));
        }
        Ok(Value::Null)
    }

    async fn subscribe(&mut self, channel: &str) -> std::result::Result<Value, Fail> {
        if channel == ROOT {
            self.root = true;
            return Ok(self.root_snapshot());
        }
        let thread = thread_of(channel)
            .ok_or_else(|| Fail::new(code::NOT_FOUND, format!("no channel {channel}")))?;
        if !self.followed.contains_key(&thread) {
            let record = self
                .app
                .threads
                .find(thread)
                .await?
                .filter(|t| t.machine_id == self.machine_id)
                .ok_or_else(|| {
                    Fail::new(code::SESSION_NOT_FOUND, format!("no session {channel}"))
                })?;
            let mut proj = Projector::new(&record)?;
            for event in self
                .app
                .threads
                .thread_events_upto(thread, self.delivered)
                .await?
            {
                proj.apply(&event)?;
            }
            self.followed.insert(
                thread,
                Followed {
                    proj,
                    chat: false,
                    session: false,
                },
            );
        }
        let followed = self.followed.get_mut(&thread).expect("inserted above");
        if channel.starts_with("ahp-chat:") {
            followed.chat = true;
            Ok(followed.proj.chat_snapshot()?)
        } else {
            followed.session = true;
            Ok(followed.proj.session_snapshot()?)
        }
    }

    fn unsubscribe(&mut self, channel: &str) {
        if channel == ROOT {
            self.root = false;
            return;
        }
        if let Some(thread) = thread_of(channel)
            && let Some(followed) = self.followed.get_mut(&thread)
        {
            if channel.starts_with("ahp-chat:") {
                followed.chat = false;
            } else {
                followed.session = false;
            }
            if !followed.chat && !followed.session && !self.pending.contains_key(&thread) {
                self.followed.remove(&thread);
            }
        }
    }

    fn root_snapshot(&self) -> Value {
        let models: Vec<Value> = self
            .app
            .threads
            .model_names()
            .into_iter()
            .map(|name| json!({"id": name, "provider": PROVIDER, "name": name}))
            .collect();
        json!({
            "resource": ROOT,
            "state": {"agents": [{
                "provider": PROVIDER,
                "displayName": "Hearth agent",
                "description": format!("The agent of {}/{}", self.team, self.machine),
                "models": models,
            }]},
            "fromSeq": through(self.delivered),
        })
    }

    /// A client's action: do it, then send what it caused (its echo among
    /// them), or send it back with the reason it was refused.
    async fn dispatch(&mut self, params: DispatchActionParams) -> Vec<Value> {
        let client_seq = params.client_seq;
        let channel = params.channel.clone();
        let sent = serde_json::to_value(&params.action).unwrap_or(Value::Null);
        let reject = |this: &Self, reason: String| {
            vec![json!({
                "jsonrpc": "2.0", "method": "action",
                "params": {
                    "channel": channel,
                    "action": sent,
                    "serverSeq": through(this.delivered),
                    "origin": {"clientId": this.client_id.clone().unwrap_or_default(), "clientSeq": client_seq},
                    "rejectionReason": reason,
                },
            })]
        };
        // Their session may have ended since they connected.
        match crate::http::principal(&self.app, &self.headers).await {
            Ok(who) => self.who = who,
            Err(_) => {
                self.closing = true;
                return reject(self, "your session ended; sign in again".into());
            }
        }
        let Some(thread) =
            thread_of(&params.channel).filter(|_| params.channel.starts_with("ahp-chat:"))
        else {
            return reject(self, "actions go to a chat channel".into());
        };
        let known = self.pending.contains_key(&thread) || self.followed.contains_key(&thread);
        if !known {
            // Not a channel of this host: ignored, as the protocol says.
            return Vec::new();
        }
        let (key, outcome) = match &params.action {
            StateAction::ChatTurnStarted(a) => {
                if !matches!(a.message.origin.kind, MessageKind::User) {
                    return reject(self, "clients send user messages only".into());
                }
                let key = (thread, Echo::TurnStarted(a.turn_id.clone()));
                self.echoes.insert(key.clone(), client_seq);
                let outcome = match self.pending.remove(&thread) {
                    Some(mut pending) => {
                        pending.new.message = a.message.text.clone();
                        pending.new.turn_id = Some(a.turn_id.clone());
                        let result = self
                            .app
                            .threads
                            .create(
                                &self.app.control,
                                &self.who,
                                &self.team,
                                &self.machine,
                                pending.new.clone(),
                            )
                            .await
                            .map(|_| ());
                        if result.is_err() {
                            self.pending.insert(thread, pending);
                        }
                        result
                    }
                    None => {
                        self.app
                            .threads
                            .message_turn(
                                &self.app.control,
                                &self.who,
                                thread,
                                &a.message.text,
                                Some(a.turn_id.clone()),
                            )
                            .await
                    }
                };
                (key, outcome)
            }
            StateAction::ChatTurnCancelled(a) => {
                let active = self
                    .followed
                    .get(&thread)
                    .and_then(|f| f.proj.chat.active_turn.as_ref())
                    .map(|t| t.id.clone());
                if active.as_deref() != Some(a.turn_id.as_str()) {
                    return reject(self, format!("{} is not the active turn", a.turn_id));
                }
                let key = (thread, Echo::Cancelled(a.turn_id.clone()));
                self.echoes.insert(key.clone(), client_seq);
                (
                    key,
                    self.app
                        .threads
                        .cancel(&self.app.control, &self.who, thread)
                        .await,
                )
            }
            StateAction::ChatToolCallConfirmed(a) => {
                if (a.approved && a.confirmed.is_none()) || (!a.approved && a.reason.is_none()) {
                    return reject(
                        self,
                        "an approval needs `confirmed`, a denial `reason`".into(),
                    );
                }
                let key = (thread, Echo::Confirmed(a.tool_call_id.clone()));
                self.echoes.insert(key.clone(), client_seq);
                let outcome = self
                    .app
                    .threads
                    .decide(
                        &self.app.control,
                        &self.who,
                        thread,
                        &a.tool_call_id,
                        a.approved,
                    )
                    .await;
                (key, outcome)
            }
            StateAction::Unknown(_) => {
                return reject(
                    self,
                    "not an action this protocol version knows, or malformed".into(),
                );
            }
            _ => {
                let kind = sent["type"].as_str().unwrap_or("this action").to_owned();
                return reject(
                    self,
                    format!("this host does not accept {kind} from clients"),
                );
            }
        };
        if let Err(err) = outcome {
            self.echoes.remove(&key);
            return reject(self, err.to_string());
        }
        match self.catch_up().await {
            Ok(frames) => frames,
            Err(_) => {
                self.closing = true;
                Vec::new()
            }
        }
    }

    /// The upgrade is not an authorization lease: re-resolve the live session
    /// before data-bearing commands and while an otherwise idle socket waits.
    async fn refresh_access(&mut self) -> Result<()> {
        let result = async {
            let who = crate::http::principal(&self.app, &self.headers)
                .await
                .map_err(|_| Error::Denied("the session expired or was revoked".into()))?;
            self.app
                .control
                .require_on(&who, Action::ViewThread, self.team_id, self.machine_id)
                .await?;
            self.who = who;
            Ok(())
        }
        .await;
        if result.is_err() {
            self.closing = true;
        }
        result
    }

    /// Send every machine event since the last one sent, as actions for the
    /// channels this client follows.
    async fn catch_up(&mut self) -> Result<Vec<Value>> {
        self.refresh_access().await?;
        let mut frames = Vec::new();
        loop {
            self.refresh_access().await?;
            let events = self
                .app
                .threads
                .machine_events(self.machine_id, self.delivered, BATCH)
                .await?;
            let count = events.len() as i64;
            for (thread, event) in events {
                self.delivered = event.machine_seq;
                if event.kind == "thread.created"
                    && self.root
                    && !self.followed.contains_key(&thread)
                    && let Some(t) = self.app.threads.find(thread).await?
                {
                    frames.push(json!({
                        "jsonrpc": "2.0", "method": "root/sessionAdded",
                        "params": {"channel": ROOT, "summary": {
                            "resource": session_uri(thread), "provider": PROVIDER, "title": t.title,
                            "status": 1, "createdAt": iso(t.created_at_unix),
                            "modifiedAt": iso(t.created_at_unix), "defaultChat": chat_uri(thread),
                        }},
                    }));
                }
                let Some(followed) = self.followed.get_mut(&thread) else {
                    continue;
                };
                if event.machine_seq <= followed.proj.upto {
                    continue;
                }
                for action in followed.proj.apply(&event)? {
                    let wanted = if action.channel.starts_with("ahp-chat:") {
                        followed.chat
                    } else {
                        followed.session
                    };
                    if !wanted {
                        continue;
                    }
                    let origin = action
                        .echo
                        .clone()
                        .and_then(|echo| self.echoes.remove(&(thread, echo)))
                        .map(|client_seq| {
                            json!({"clientId": self.client_id.clone().unwrap_or_default(), "clientSeq": client_seq})
                        });
                    frames.push(json!({
                        "jsonrpc": "2.0", "method": "action", "params": envelope(&action, origin),
                    }));
                }
            }
            if count < BATCH {
                return Ok(frames);
            }
        }
    }
}

fn envelope(action: &Projected, origin: Option<Value>) -> Value {
    let mut params = json!({
        "channel": action.channel,
        "action": action.action,
        "serverSeq": action.server_seq,
    });
    if let Some(origin) = origin {
        params["origin"] = origin;
    }
    params
}

fn error(id: Value, fail: Fail) -> Value {
    let mut error = json!({"code": fail.code, "message": fail.message});
    if let Some(data) = fail.data {
        error["data"] = data;
    }
    json!({"jsonrpc": "2.0", "id": id, "error": error})
}

fn parse<T: serde::de::DeserializeOwned>(params: Value) -> std::result::Result<T, Fail> {
    serde_json::from_value(params).map_err(|e| Fail::new(code::INVALID_PARAMS, e.to_string()))
}

/// The highest 1.x version the client offered, as it wrote it.
fn pick_version(offered: &[String]) -> Option<String> {
    offered
        .iter()
        .filter_map(|v| {
            let parts: Vec<u64> = v
                .split('.')
                .map(|p| p.parse().ok())
                .collect::<Option<_>>()?;
            (parts.len() == 3 && parts[0] == 1).then(|| ((parts[1], parts[2]), v.clone()))
        })
        .max()
        .map(|(_, v)| v)
}

/// AHP's status bits for a thread's state.
fn status_of(state: &str) -> u32 {
    match state {
        "running" => 8,
        "waiting_approval" => 24,
        "waiting_budget" | "paused_access" | "failed" | "stopped" => 2,
        _ => 1,
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
