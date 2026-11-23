//! A thread's journal as AHP actions (T-D5). A thread is an AHP session with
//! one chat; each journal event becomes zero or more actions on the chat and,
//! when the chat's summary changes, on the session. The states that clients
//! hold are kept here by the protocol's own reducers (`ahp::reducers`), so a
//! snapshot is exactly what a client computes from the actions before it.
//!
//! Numbering: AHP orders everything a host sends with one rising `serverSeq`.
//! A machine is the host, and its events are numbered densely in commit order
//! (`machine_seq`, migration 0008); the actions of event `m` are numbered
//! `m << 16 | i`. Everything is derived from the journal, so a reconnect
//! replays from Postgres. Streamed text is not sent here: a model step
//! arrives whole when it is stored (the console streams it over SSE).

use std::collections::HashMap;

use ahp::ahp_types::actions::StateAction;
use ahp::ahp_types::state::{ChatState, SessionState};
use ahp::reducers::{ReduceOutcome, apply_action_to_chat, apply_action_to_session};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::threads::{StoredEvent, Thread};
use crate::{Error, Result};

pub const PROVIDER: &str = "hearth";
/// Actions one event may produce, in the low bits of `serverSeq`.
const INDEX_BITS: u32 = 16;

pub fn session_uri(thread: Uuid) -> String {
    format!("ahp-session:/{thread}")
}

pub fn chat_uri(thread: Uuid) -> String {
    format!("ahp-chat:/{thread}")
}

/// The thread a session or chat URI names.
pub fn thread_of(uri: &str) -> Option<Uuid> {
    uri.strip_prefix("ahp-session:/")
        .or_else(|| uri.strip_prefix("ahp-chat:/"))
        .and_then(|id| Uuid::parse_str(id).ok())
}

pub fn server_seq(machine_seq: i64, index: u16) -> u64 {
    ((machine_seq.max(0) as u64) << INDEX_BITS) | u64::from(index)
}

/// The `serverSeq` that covers every action of events up to `machine_seq`.
pub fn through(machine_seq: i64) -> u64 {
    server_seq(machine_seq, u16::MAX)
}

/// The machine event a `serverSeq` belongs to.
pub fn event_of(server_seq: u64) -> i64 {
    (server_seq >> INDEX_BITS) as i64
}

pub fn iso(unix: i64) -> String {
    jiff::Timestamp::from_second(unix)
        .map(|t| t.strftime("%Y-%m-%dT%H:%M:%S.000Z").to_string())
        .unwrap_or_else(|_| "1970-01-01T00:00:00.000Z".into())
}

/// What a client's own action becomes in the journal, so the host can echo it
/// with the client's `origin`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Echo {
    TurnStarted(String),
    Confirmed(String),
    Cancelled(String),
}

#[derive(Clone, Debug)]
pub struct Projected {
    pub channel: String,
    pub action: StateAction,
    pub server_seq: u64,
    pub echo: Option<Echo>,
}

struct Turn {
    id: String,
    started_unix: i64,
}

#[derive(Default)]
struct Call {
    tool: String,
    /// `chat/toolCallReady` was sent.
    ready: bool,
}

/// One thread, projected.
pub struct Projector {
    thread: Uuid,
    chat_uri: String,
    session_uri: String,
    pub chat: ChatState,
    pub session: SessionState,
    turn: Option<Turn>,
    calls: HashMap<String, Call>,
    /// The machine number of the last event applied.
    pub upto: i64,
    /// Actions the reducers found nothing to do for (a projection bug; debug
    /// builds refuse them instead).
    pub no_ops: usize,
}

impl Projector {
    pub fn new(thread: &Thread) -> Result<Projector> {
        Self::empty(
            thread.id,
            &thread.title,
            thread.created_at_unix,
            &thread.workdir,
        )
    }

    /// A session that has no thread yet (created over AHP, before its first
    /// message).
    pub fn empty(id: Uuid, title: &str, created_unix: i64, workdir: &str) -> Result<Projector> {
        let chat_uri = chat_uri(id);
        let created = iso(created_unix);
        let chat = from_json(json!({
            "resource": chat_uri, "title": title, "status": 1, "modifiedAt": created, "turns": [],
        }))?;
        let session = from_json(json!({
            "provider": PROVIDER,
            "title": title,
            "status": 1,
            "lifecycle": "ready",
            "activeClients": [],
            "chats": [{"resource": chat_uri, "title": title, "status": 1, "modifiedAt": created}],
            "defaultChat": chat_uri,
            "workingDirectories": [format!("file://{workdir}")],
        }))?;
        Ok(Projector {
            thread: id,
            session_uri: session_uri(id),
            chat_uri,
            chat,
            session,
            turn: None,
            calls: HashMap::new(),
            upto: 0,
            no_ops: 0,
        })
    }

    pub fn chat_snapshot(&self) -> Result<Value> {
        Ok(json!({
            "resource": self.chat_uri,
            "state": serde_json::to_value(&self.chat).map_err(internal)?,
            "fromSeq": through(self.upto),
        }))
    }

    pub fn session_snapshot(&self) -> Result<Value> {
        Ok(json!({
            "resource": self.session_uri,
            "state": serde_json::to_value(&self.session).map_err(internal)?,
            "fromSeq": through(self.upto),
        }))
    }

    /// Apply one journal event of this thread; returns its actions in order.
    pub fn apply(&mut self, event: &StoredEvent) -> Result<Vec<Projected>> {
        let mut out = Vec::new();
        let mut chat = Vec::new();
        let p = &event.payload;
        match event.kind.as_str() {
            "user.message" | "fleet.ready" | "agents.ready" => {
                if let Some(turn) = self.turn.take() {
                    // A turn the journal never ended (it cannot happen now:
                    // every run ends with a terminal event).
                    chat.push((cancelled(&turn, event.at_unix), None));
                }
                let id = p["turn_id"]
                    .as_str()
                    .map_or_else(|| format!("turn-{}", event.seq), str::to_owned);
                chat.push((
                    json!({
                        "type": "chat/turnStarted",
                        "turnId": id,
                        "startedAt": iso(event.at_unix),
                        "message": {"text": p["text"].as_str().unwrap_or(""), "origin": {"kind": if event.kind == "user.message" && event.actor_kind != "agent" { "user" } else { "systemNotification" }}},
                    }),
                    Some(Echo::TurnStarted(id.clone())),
                ));
                self.turn = Some(Turn {
                    id,
                    started_unix: event.at_unix,
                });
                self.calls.clear();
            }
            "assistant.message" => {
                if let Some(turn) = &self.turn {
                    let text = p["text"].as_str().unwrap_or("");
                    if !text.is_empty() {
                        chat.push((
                            json!({
                                "type": "chat/responsePart",
                                "turnId": turn.id,
                                "part": {"kind": "markdown", "id": format!("text-{}", event.seq), "content": text},
                            }),
                            None,
                        ));
                    }
                    for call in p["tool_calls"].as_array().into_iter().flatten() {
                        let id = call["id"].as_str().unwrap_or_default().to_owned();
                        let tool = call["name"].as_str().unwrap_or_default().to_owned();
                        chat.push((
                            json!({
                                "type": "chat/toolCallStart",
                                "turnId": turn.id,
                                "toolCallId": id,
                                "toolName": tool,
                                "displayName": tool,
                            }),
                            None,
                        ));
                        self.calls.insert(id, Call { tool, ready: false });
                    }
                }
            }
            "tool.pending" => {
                if let Some(turn) = &self.turn {
                    let id = p["call_id"].as_str().unwrap_or_default();
                    let tool = p["tool"].as_str().unwrap_or_default();
                    chat.push((
                        json!({
                            "type": "chat/toolCallReady",
                            "turnId": turn.id,
                            "toolCallId": id,
                            "invocationMessage": invocation(tool, &p["arguments"]),
                            "toolInput": p["arguments"].to_string(),
                            "confirmationTitle": format!("Allow {tool}?"),
                        }),
                        None,
                    ));
                    self.calls.entry(id.to_owned()).or_default().ready = true;
                }
            }
            "tool.approved" | "tool.denied" => {
                if let Some(turn) = &self.turn {
                    let id = p["call_id"].as_str().unwrap_or_default();
                    let call = self.calls.entry(id.to_owned()).or_default();
                    if !call.ready {
                        // A team's deny rule refused it before it ever waited
                        // (docs/plans/approval-rules.md): it is made ready to
                        // confirm first, as a call that waited was.
                        call.ready = true;
                        let tool = p["tool"].as_str().unwrap_or_default();
                        chat.push((
                            json!({
                                "type": "chat/toolCallReady",
                                "turnId": turn.id,
                                "toolCallId": id,
                                "invocationMessage": tool,
                                "confirmationTitle": format!("Allow {tool}?"),
                            }),
                            None,
                        ));
                    }
                    let action = if event.kind == "tool.approved" {
                        json!({
                            "type": "chat/toolCallConfirmed", "turnId": turn.id, "toolCallId": id,
                            "approved": true, "confirmed": "user-action",
                        })
                    } else {
                        json!({
                            "type": "chat/toolCallConfirmed", "turnId": turn.id, "toolCallId": id,
                            "approved": false, "reason": "denied",
                        })
                    };
                    chat.push((action, Some(Echo::Confirmed(id.to_owned()))));
                }
            }
            "tool.started" => {
                if let Some(turn) = &self.turn {
                    let id = p["call_id"].as_str().unwrap_or_default();
                    let call = self.calls.entry(id.to_owned()).or_default();
                    if !call.ready {
                        call.ready = true;
                        let tool = p["tool"].as_str().unwrap_or_default();
                        chat.push((
                            json!({
                                "type": "chat/toolCallReady",
                                "turnId": turn.id,
                                "toolCallId": id,
                                "invocationMessage": invocation(tool, &p["arguments"]),
                                "toolInput": p["arguments"].to_string(),
                                "confirmed": "not-needed",
                            }),
                            None,
                        ));
                    }
                }
            }
            "tool.result" => {
                if let Some(turn) = &self.turn
                    && p["denied"].as_bool() != Some(true)
                {
                    let id = p["call_id"].as_str().unwrap_or_default();
                    let tool = p["tool"].as_str().unwrap_or_default();
                    let call = self.calls.entry(id.to_owned()).or_default();
                    if call.tool.is_empty() {
                        call.tool = tool.to_owned();
                    }
                    if !call.ready {
                        // It failed before it ran (an unknown tool, bad
                        // arguments, lost access).
                        call.ready = true;
                        chat.push((
                            json!({
                                "type": "chat/toolCallReady",
                                "turnId": turn.id,
                                "toolCallId": id,
                                "invocationMessage": tool,
                                "confirmed": "not-needed",
                            }),
                            None,
                        ));
                    }
                    let ok = p["is_error"].as_bool() != Some(true);
                    let state = p["state"]
                        .as_str()
                        .unwrap_or(if ok { "done" } else { "failed" });
                    chat.push((
                        json!({
                            "type": "chat/toolCallComplete",
                            "turnId": turn.id,
                            "toolCallId": id,
                            "result": {
                                "success": ok,
                                "pastTenseMessage": past_tense(tool, state),
                                "content": [{"type": "text", "text": p["output"].as_str().unwrap_or("")}],
                            },
                        }),
                        None,
                    ));
                }
            }
            "verify.failed" | "verify.passed" => {
                if let Some(turn) = &self.turn {
                    let command = p["command"].as_str().unwrap_or("");
                    let content = if event.kind == "verify.passed" {
                        format!("Hearth ran `{command}`: it passed.")
                    } else {
                        format!(
                            "Hearth ran `{command}`: it failed (exit {}).\n\n```\n{}\n```",
                            p["exit"]
                                .as_i64()
                                .map_or("unknown".into(), |e| e.to_string()),
                            p["output"].as_str().unwrap_or("").trim_end()
                        )
                    };
                    chat.push((
                        json!({
                            "type": "chat/responsePart",
                            "turnId": turn.id,
                            "part": {"kind": "markdown", "id": format!("verify-{}", event.seq), "content": content},
                        }),
                        None,
                    ));
                }
            }
            "turn.completed" | "turn.failed" | "turn.cancelled" | "turn.stopped" => {
                if let Some(turn) = self.turn.take() {
                    let duration = (event.at_unix - turn.started_unix).max(0) * 1000;
                    let action = match event.kind.as_str() {
                        "turn.completed" => json!({
                            "type": "chat/turnComplete", "turnId": turn.id, "duration": duration,
                        }),
                        "turn.cancelled" => cancelled(&turn, event.at_unix),
                        kind => json!({
                            "type": "chat/error",
                            "turnId": turn.id,
                            "duration": duration,
                            "part": {
                                "kind": "error",
                                "error": {
                                    "errorType": if kind == "turn.failed" { "turnFailed" } else { "stopped" },
                                    "message": p["error"].as_str().or(p["reason"].as_str()).unwrap_or(kind),
                                },
                            },
                        }),
                    };
                    let echo =
                        (event.kind == "turn.cancelled").then(|| Echo::Cancelled(turn.id.clone()));
                    chat.push((action, echo));
                    self.calls.clear();
                }
            }
            "changes.snapshot" => {
                if let Some(turn) = &self.turn
                    && p["repo"] == true
                {
                    let status: Vec<&str> = p["status"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect();
                    let commits = p["commits"].as_array().map_or(0, Vec::len);
                    let mut content = format!(
                        "Changes on `{}`: {} file{} not committed",
                        p["branch"].as_str().unwrap_or("?"),
                        status.len(),
                        if status.len() == 1 { "" } else { "s" }
                    );
                    if commits > 0 {
                        content.push_str(&format!(
                            ", {commits} commit{} since it started",
                            if commits == 1 { "" } else { "s" }
                        ));
                    }
                    if !status.is_empty() {
                        content.push_str(&format!(
                            "\n\n```\n{}\n```",
                            status
                                .iter()
                                .take(20)
                                .copied()
                                .collect::<Vec<_>>()
                                .join("\n")
                        ));
                    }
                    chat.push((
                        json!({
                            "type": "chat/responsePart",
                            "turnId": turn.id,
                            "part": {"kind": "markdown", "id": format!("changes-{}", event.seq), "content": content},
                        }),
                        None,
                    ));
                }
            }
            "agent.waiting" => {
                if let Some(turn) = &self.turn {
                    let tool = p["tool"].as_str().unwrap_or_default();
                    let agent = p["agent"].as_str().unwrap_or_default();
                    chat.push((
                        json!({
                            "type": "chat/responsePart",
                            "turnId": turn.id,
                            "part": {
                                "kind": "markdown",
                                "id": format!("agent-waiting-{}", event.seq),
                                "content": format!(
                                    "Subagent “{}” waits for a person to allow {}: `hearth thread approve {agent} {}`",
                                    p["title"].as_str().unwrap_or(agent),
                                    invocation(tool, &p["arguments"]),
                                    p["call_id"].as_str().unwrap_or_default()
                                ),
                            },
                        }),
                        None,
                    ));
                }
            }
            // thread.created, turn.started, turn.resumed, thread.mode,
            // thread.budget, thread.succeeded: nothing a client's state holds.
            _ => {}
        }

        let mut index: u16 = 0;
        for (action, echo) in chat {
            let action = to_action(action)?;
            match apply_action_to_chat(&mut self.chat, &action) {
                ReduceOutcome::Applied => {}
                ReduceOutcome::NoOp | ReduceOutcome::OutOfScope => {
                    // The projection sent something the client's state has no
                    // place for: a bug here. Tests (debug builds) fail on it;
                    // a release build leaves it out and carries on.
                    if cfg!(debug_assertions) {
                        return Err(Error::Internal(format!(
                            "thread {}: AHP action {} did nothing in the reducer (journal seq {})",
                            self.thread,
                            serde_json::to_value(&action)
                                .map_or_else(|_| "?".into(), |v| v["type"].to_string()),
                            event.seq
                        )));
                    }
                    self.no_ops += 1;
                    continue;
                }
                ReduceOutcome::Invalid(err) => {
                    return Err(Error::Internal(format!(
                        "thread {}: AHP action refused by the reducer: {err}",
                        self.thread
                    )));
                }
            }
            out.push(Projected {
                channel: self.chat_uri.clone(),
                action,
                server_seq: server_seq(event.machine_seq, index),
                echo,
            });
            index = index.saturating_add(1);
        }
        // Keep the session's catalog entry for the chat in step.
        if let Some(entry) = self.session.chats.first()
            && (entry.status != self.chat.status || entry.modified_at != self.chat.modified_at)
        {
            let action = to_action(json!({
                "type": "session/chatUpdated",
                "chat": self.chat_uri,
                "changes": {"status": self.chat.status, "modifiedAt": self.chat.modified_at},
            }))?;
            if apply_action_to_session(&mut self.session, &action) == ReduceOutcome::Applied {
                out.push(Projected {
                    channel: self.session_uri.clone(),
                    action,
                    server_seq: server_seq(event.machine_seq, index),
                    echo: None,
                });
            } else {
                self.no_ops += 1;
            }
        }
        self.upto = event.machine_seq;
        Ok(out)
    }
}

fn cancelled(turn: &Turn, at_unix: i64) -> Value {
    json!({
        "type": "chat/turnCancelled",
        "turnId": turn.id,
        "duration": (at_unix - turn.started_unix).max(0) * 1000,
    })
}

/// A one-line description of a call, for its confirmation and its card.
pub fn invocation(tool: &str, arguments: &Value) -> String {
    let detail = match tool {
        "bash" => arguments["command"].as_str().map(str::to_owned),
        "read_file" | "write_file" | "edit_file" => arguments["path"].as_str().map(str::to_owned),
        _ => None,
    }
    .unwrap_or_else(|| arguments.to_string());
    let line = detail.lines().next().unwrap_or("");
    let mut short: String = line.chars().take(200).collect();
    if short.len() < detail.len() {
        short.push('…');
    }
    format!("{tool}: {short}")
}

fn past_tense(tool: &str, state: &str) -> String {
    match state {
        "done" => format!("{tool} finished"),
        "uncertain" => format!("{tool} was cut short; its result is unknown"),
        "cancelled" => format!("{tool} was cancelled"),
        _ => format!("{tool} failed"),
    }
}

/// A projected action as the protocol's type; an unknown one is a bug here.
pub fn to_action(value: Value) -> Result<StateAction> {
    let kind = value["type"].as_str().unwrap_or("").to_owned();
    match serde_json::from_value::<StateAction>(value) {
        Ok(StateAction::Unknown(_)) | Err(_) => Err(Error::Internal(format!(
            "projected AHP action {kind} does not match the protocol types"
        ))),
        Ok(action) => Ok(action),
    }
}

fn from_json<T: serde::de::DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(internal)
}

fn internal(err: serde_json::Error) -> Error {
    Error::Internal(format!("AHP state: {err}"))
}
