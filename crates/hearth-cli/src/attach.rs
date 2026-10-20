//! Following a thread in the terminal, as an Agent Host Protocol client of
//! the machine (`/api/v1/teams/{team}/machines/{machine}/ahp`): subscribe to
//! the thread's chat, print what it holds, then print each action as it
//! arrives until the turn ends or waits for a decision.

use std::future::Future;
use std::pin::Pin;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use crate::Result;
use crate::session::Session;
use crate::threads::{escape_controls, one_line};

/// Something to do once subscribed, so everything it causes is seen live.
pub type Then<'a> = Pin<Box<dyn Future<Output = Result<()>> + 'a>>;

/// Lines of a tool's output shown under its call.
const OUTPUT_LINES: usize = 8;

pub async fn attach(
    session: &Session,
    id: &str,
    history: bool,
    follow: bool,
    then: Option<Then<'_>>,
) -> Result<()> {
    let thread = session
        .request(
            reqwest::Method::GET,
            &format!("/api/v1/threads/{}", crate::seg(id)),
            None,
        )
        .await?;
    let team = thread["team"].as_str().unwrap_or_default().to_owned();
    let machine = thread["machine"]
        .as_str()
        .ok_or("this thread's machine was deleted; its history is still in `hearth thread show`")?
        .to_owned();
    let mut socket = crate::sshcmd::websocket(
        session,
        &format!(
            "/api/v1/teams/{}/machines/{}/ahp",
            crate::seg(&team),
            crate::seg(&machine)
        ),
    )
    .await?;
    let chat = format!("ahp-chat:/{id}");
    socket
        .send(Message::Text(
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {
                    "channel": "ahp-root://", "protocolVersions": ["1.0.0"],
                    "clientId": format!("hearth-cli-{}", std::process::id()),
                    "clientInfo": {"name": "hearth", "version": env!("CARGO_PKG_VERSION")},
                    "initialSubscriptions": [chat],
                },
            })
            .to_string()
            .into(),
        ))
        .await
        .map_err(|e| format!("AHP: {e}"))?;
    let reply = loop {
        let frame = next(&mut socket)
            .await?
            .ok_or("the control plane closed the connection")?;
        if frame["id"] == 1 {
            break frame;
        }
    };
    if let Some(error) = reply.get("error") {
        return Err(format!(
            "AHP: {}",
            error["message"].as_str().unwrap_or("refused")
        ));
    }
    let state = reply["result"]["snapshots"][0]["state"].clone();
    if state.is_null() {
        return Err(format!("thread {id} is not on {team}/{machine}"));
    }
    if history {
        for turn in state["turns"].as_array().into_iter().flatten() {
            out!("{}", render_turn(turn, id, true));
        }
        if let Some(active) = state.get("activeTurn") {
            out!("{}", render_turn(active, id, false));
        }
    }
    // Nothing running, or it waits for a person: nothing more will come.
    let settled = state.get("activeTurn").is_none_or(paused);
    match then {
        Some(action) => action.await?,
        None if !follow && settled => return Ok(()),
        None => {}
    }
    while let Some(frame) = next(&mut socket).await? {
        if frame["method"] != "action" || frame["params"]["channel"] != chat {
            continue;
        }
        let action = &frame["params"]["action"];
        if let Some(text) = render_action(action, id) {
            out!("{text}");
        }
        let kind = action["type"].as_str().unwrap_or("");
        let ended = matches!(
            kind,
            "chat/turnComplete" | "chat/error" | "chat/turnCancelled"
        );
        let waits = kind == "chat/toolCallReady" && action.get("confirmed").is_none();
        if !follow && (ended || waits) {
            return Ok(());
        }
    }
    Ok(())
}

async fn next(
    socket: &mut tokio_tungstenite::WebSocketStream<Box<dyn crate::sshcmd::Io>>,
) -> Result<Option<Value>> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(text))) => {
                return serde_json::from_str(&text)
                    .map(Some)
                    .map_err(|e| format!("AHP: {e}"));
            }
            Some(Ok(Message::Close(_))) | None => return Ok(None),
            Some(Ok(_)) => continue,
            Some(Err(e)) => return Err(format!("AHP: {e}")),
        }
    }
}

/// The turn waits for a decision on one of its calls.
fn paused(turn: &Value) -> bool {
    turn["responseParts"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|p| p["toolCall"]["status"] == "pending-confirmation")
}

/// A turn from a snapshot.
pub fn render_turn(turn: &Value, thread: &str, ended: bool) -> String {
    let mut out = format!(
        "> {}\n",
        escape_controls(turn["message"]["text"].as_str().unwrap_or(""))
    );
    for part in turn["responseParts"].as_array().into_iter().flatten() {
        match part["kind"].as_str() {
            Some("markdown") => out.push_str(&with_newline(&escape_controls(
                part["content"].as_str().unwrap_or(""),
            ))),
            Some("toolCall") => {
                let call = &part["toolCall"];
                let what = escape_controls(
                    call["invocationMessage"]
                        .as_str()
                        .or(call["toolName"].as_str())
                        .unwrap_or(""),
                );
                match call["status"].as_str().unwrap_or("") {
                    "pending-confirmation" => out.push_str(&waiting(&what, thread, call)),
                    "completed" => {
                        out.push_str(&format!("→ {what}\n"));
                        out.push_str(&result(call));
                    }
                    "cancelled" => out.push_str(&format!("→ {what}  (did not run)\n")),
                    _ => out.push_str(&format!("→ {what}  (running)\n")),
                }
            }
            Some("error") => out.push_str(&format!(
                "(stopped: {})\n",
                escape_controls(part["error"]["message"].as_str().unwrap_or(""))
            )),
            _ => {}
        }
    }
    if ended {
        match turn["state"].as_str() {
            Some("complete") => out.push_str("(done)\n"),
            Some("cancelled") => out.push_str("(cancelled)\n"),
            _ => {}
        }
    }
    out
}

/// One live action, or nothing worth a line.
pub fn render_action(action: &Value, thread: &str) -> Option<String> {
    let text = |key: &str| action[key].as_str().unwrap_or("");
    match text("type") {
        "chat/turnStarted" => Some(format!(
            "> {}\n",
            escape_controls(action["message"]["text"].as_str().unwrap_or(""))
        )),
        "chat/responsePart" if action["part"]["kind"] == "markdown" => Some(with_newline(
            &escape_controls(action["part"]["content"].as_str().unwrap_or("")),
        )),
        "chat/toolCallReady" => {
            let what = escape_controls(text("invocationMessage"));
            Some(if action.get("confirmed").is_some() {
                format!("→ {what}\n")
            } else {
                waiting(&what, thread, action)
            })
        }
        "chat/toolCallConfirmed" => Some(if action["approved"] == true {
            "  approved\n".into()
        } else {
            "  denied\n".into()
        }),
        "chat/toolCallComplete" => Some(result(action)),
        "chat/turnComplete" => Some("(done)\n".into()),
        "chat/turnCancelled" => Some("(cancelled)\n".into()),
        "chat/error" => Some(format!(
            "(stopped: {})\n",
            escape_controls(action["part"]["error"]["message"].as_str().unwrap_or(""))
        )),
        _ => None,
    }
}

fn waiting(what: &str, thread: &str, call: &Value) -> String {
    let id = call["toolCallId"].as_str().unwrap_or("");
    format!("? {what}\n  waiting for a decision: hearth thread approve {thread} {id}   (or deny)\n")
}

/// A call's result: its summary and the head of its output.
fn result(holder: &Value) -> String {
    let result = holder.get("result").unwrap_or(holder);
    let mut out = format!(
        "← {}\n",
        escape_controls(result["pastTenseMessage"].as_str().unwrap_or(""))
    );
    let output: String = result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let lines: Vec<&str> = output.lines().collect();
    for line in lines.iter().take(OUTPUT_LINES) {
        out.push_str(&format!("    {}\n", one_line(line, 160)));
    }
    if lines.len() > OUTPUT_LINES {
        out.push_str(&format!(
            "    … {} more lines\n",
            lines.len() - OUTPUT_LINES
        ));
    }
    out
}

fn with_newline(text: &str) -> String {
    if text.ends_with('\n') || text.is_empty() {
        text.to_owned()
    } else {
        format!("{text}\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paused_call_says_how_to_decide_it() {
        let ready = json!({"type": "chat/toolCallReady", "turnId": "t", "toolCallId": "c9",
                           "invocationMessage": "deploy: {\"env\":\"prod\"}"});
        let line = render_action(&ready, "th-1").unwrap();
        assert!(line.starts_with("? deploy:"), "{line}");
        assert!(line.contains("hearth thread approve th-1 c9"), "{line}");
        let running = json!({"type": "chat/toolCallReady", "turnId": "t", "toolCallId": "c9",
                             "invocationMessage": "bash: ls", "confirmed": "not-needed"});
        assert_eq!(render_action(&running, "th-1").unwrap(), "→ bash: ls\n");
    }

    #[test]
    fn long_output_shows_its_head() {
        let text: Vec<String> = (1..=20).map(|n| format!("line {n}")).collect();
        let complete = json!({"type": "chat/toolCallComplete", "turnId": "t", "toolCallId": "c",
                              "result": {"success": true, "pastTenseMessage": "bash finished",
                                         "content": [{"type": "text", "text": text.join("\n")}]}});
        let out = render_action(&complete, "th").unwrap();
        assert!(out.starts_with("← bash finished\n    line 1\n"), "{out}");
        assert!(
            out.contains("    line 8\n") && !out.contains("line 9\n"),
            "{out}"
        );
        assert!(out.ends_with("    … 12 more lines\n"), "{out}");
    }

    #[test]
    fn a_finished_turn_reads_top_to_bottom() {
        let turn = json!({
            "id": "t", "state": "complete", "message": {"text": "list files", "origin": {"kind": "user"}},
            "responseParts": [
                {"kind": "markdown", "id": "a", "content": "Looking."},
                {"kind": "toolCall", "toolCall": {"status": "completed", "toolCallId": "c", "toolName": "bash",
                  "displayName": "bash", "invocationMessage": "bash: ls", "success": true,
                  "pastTenseMessage": "bash finished", "confirmed": "not-needed",
                  "content": [{"type": "text", "text": "exit 0\nREADME.md"}]}},
                {"kind": "markdown", "id": "b", "content": "One file."}
            ]
        });
        assert_eq!(
            render_turn(&turn, "th", true),
            "> list files\nLooking.\n→ bash: ls\n← bash finished\n    exit 0\n    README.md\nOne file.\n(done)\n"
        );
        assert!(!paused(&turn));
    }

    #[test]
    fn terminal_control_characters_are_escaped() {
        let action = json!({
            "type": "chat/turnStarted",
            "turnId": "t",
            "message": {"text": "ok \u{1b}]0;pwned\u{07} tail"}
        });
        let line = render_action(&action, "th").unwrap();
        assert!(!line.contains('\u{1b}'), "{line:?}");
        assert!(!line.contains('\u{07}'), "{line:?}");
        assert!(line.contains("\\u{1b}"), "{line:?}");
        assert!(line.contains("\\u{7}"), "{line:?}");
        assert!(line.starts_with("> ok "), "{line:?}");

        assert_eq!(one_line("a\u{1b}b", 10), "a\\u{1b}b");
        assert_eq!(escape_controls("a\tb\nc\u{00}"), "a\tb\nc\\u{0}");
    }
}
