//! Compact JSONL MCP server; only authenticated API calls perform effects.
use super::api;
use crate::Result;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

pub async fn serve() -> Result<()> {
    let mut input = BufReader::new(tokio::io::stdin());
    let mut output = tokio::io::stdout();
    let mut state = State::default();
    let mut frame = String::new();
    loop {
        frame.clear();
        let mut limited = (&mut input).take(90 * 1024 * 1024 + 1);
        if limited
            .read_line(&mut frame)
            .await
            .map_err(|e| format!("MCP stdin: {e}"))?
            == 0
        {
            return Ok(());
        }
        let oversized = frame.len() > 90 * 1024 * 1024;
        let reply = if oversized {
            Some(error(
                Value::Null,
                -32600,
                "MCP frame exceeds the 90 MiB input bound",
            ))
        } else {
            match serde_json::from_str(&frame) {
                Ok(message) => state.handle(message).await,
                Err(_) => Some(error(Value::Null, -32700, "Parse error")),
            }
        };
        if let Some(reply) = reply {
            let mut bytes = serde_json::to_vec(&reply).map_err(|e| format!("MCP reply: {e}"))?;
            bytes.push(b'\n');
            output
                .write_all(&bytes)
                .await
                .map_err(|e| format!("MCP stdout: {e}"))?;
            output
                .flush()
                .await
                .map_err(|e| format!("MCP flush: {e}"))?;
        }
        if oversized {
            return Ok(());
        }
    }
}
#[derive(Default)]
struct State {
    initialized: bool,
    ready: bool,
}
impl State {
    async fn handle(&mut self, message: Value) -> Option<Value> {
        if !message.is_object() || message["jsonrpc"] != "2.0" || !message["method"].is_string() {
            return Some(error(Value::Null, -32600, "Invalid Request"));
        }
        let method = message["method"].as_str().unwrap_or_default();
        if message.get("id").is_none() {
            if method == "notifications/initialized" && self.initialized {
                self.ready = true;
            }
            // Every notification is effect-free, including tools/call without an id.
            return None;
        }
        let id = message["id"].clone();
        if !id.is_string() && !id.is_number() && !id.is_null() {
            return Some(error(Value::Null, -32600, "Invalid Request id"));
        }
        let params = &message["params"];
        let reply = match method {
            "initialize" if !self.initialized => {
                self.initialized = true;
                let requested = params["protocolVersion"].as_str().unwrap_or_default();
                let version = if ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"]
                    .contains(&requested)
                {
                    requested
                } else {
                    "2025-11-25"
                };
                result(
                    id,
                    json!({"protocolVersion":version,"capabilities":{"tools":{"listChanged":false}},
                    "serverInfo":{"name":"hearth-heartbox","version":env!("CARGO_PKG_VERSION")}}),
                )
            }
            "ping" => result(id, json!({})),
            "tools/list" if self.ready => result(id, json!({"tools":tools()})),
            "tools/call" if self.ready => {
                let name = params["name"].as_str().unwrap_or_default();
                if !tools().iter().any(|tool| tool["name"] == name) {
                    error(id, -32602, "Unknown Heartbox tool")
                } else {
                    let args = params
                        .get("arguments")
                        .cloned()
                        .unwrap_or_else(|| json!({}));
                    match api::call(name, &args).await {
                        Ok(value) => result(
                            id,
                            json!({"content":[{"type":"text","text":value.to_string()}],
                            "structuredContent":value,"isError":operation_failed(name, &value)}),
                        ),
                        Err(reason) => result(
                            id,
                            json!({"content":[{"type":"text","text":reason}],"isError":true}),
                        ),
                    }
                }
            }
            "initialize" => error(id, -32600, "Already initialized"),
            "tools/list" | "tools/call" => error(
                id,
                -32000,
                "Initialize and send notifications/initialized first",
            ),
            _ => error(id, -32601, "Method not found"),
        };
        Some(reply)
    }
}
fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}
fn result(id: Value, value: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":value})
}
pub(super) fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({"name":name,"description":description,"inputSchema":{"type":"object",
        "properties":properties,"required":required,"additionalProperties":false}})
}
pub(super) fn uuid() -> Value {
    json!({"type":"string","format":"uuid"})
}
pub(super) fn string() -> Value {
    json!({"type":"string"})
}
pub(super) fn chunk(mut properties: Value) -> Value {
    properties["offset"] = json!({"type":"integer","minimum":0,"default":0});
    properties["limit"] = json!({"type":"integer","minimum":1,"maximum":1048576,"default":65536});
    properties
}
fn tools() -> Vec<Value> {
    let mut create = tool(
        "heartbox_create",
        "Create from this MCP process's local repo committed HEAD, or an explicit complete seed_head/bundle_base64 pair. repo is never sent to the server. Supply one stable UUID per request; poll heartbox_status. Uncommitted files/config/hooks are not imported.",
        json!({"id":uuid(),"team":string(),"repo":string(),"seed_head":string(),"bundle_base64":string()}),
        &["id", "team"],
    );
    create["inputSchema"]["oneOf"] = json!([
        {"required":["repo"],"not":{"anyOf":[{"required":["seed_head"]},{"required":["bundle_base64"]}]}},
        {"required":["seed_head","bundle_base64"],"not":{"required":["repo"]}}
    ]);
    let mut tools = vec![
        create,
        tool(
            "heartbox_exec",
            "Run argv in the disposable workspace. Returns an operation ID promptly. Poll status; an uncertain result must not be replayed with a new ID.",
            json!({"session_id":uuid(),"id":uuid(),"argv":{"type":"array","items":{"type":"string"},"minItems":1},
                "timeout_secs":{"type":"integer","minimum":1,"maximum":3600}}),
            &["session_id", "id", "argv"],
        ),
        tool(
            "heartbox_read_file",
            "Read a relative guest file through a retained asynchronous operation; poll status and output.",
            json!({"session_id":uuid(),"id":uuid(),"path":string()}),
            &["session_id", "id", "path"],
        ),
        tool(
            "heartbox_write_file",
            "Write at most 1 MiB of base64-decoded bytes to a relative guest file only. Returns an operation ID; poll status.",
            json!({"session_id":uuid(),"id":uuid(),"path":string(),"content_base64":string()}),
            &["session_id", "id", "path", "content_base64"],
        ),
        tool(
            "heartbox_diff",
            "Capture the guest changes through an asynchronous operation. This never applies or publishes changes.",
            json!({"session_id":uuid(),"id":uuid()}),
            &["session_id", "id"],
        ),
        tool(
            "heartbox_collect",
            "Persist a bounded archive and manifest outside the disposable guest. Poll status for artifact_id; never assume a queued collection completed.",
            json!({"session_id":uuid(),"id":uuid()}),
            &["session_id", "id"],
        ),
        tool(
            "heartbox_status",
            "Inspect an owned session or its retained command; no execution is replayed.",
            json!({"session_id":uuid(),"operation_id":uuid()}),
            &["session_id"],
        ),
        tool(
            "heartbox_cancel",
            "Persist cancellation for an exact operation. Poll status for observed completion and cleanup.",
            json!({"session_id":uuid(),"operation_id":uuid()}),
            &["session_id", "operation_id"],
        ),
        tool(
            "heartbox_output",
            "Read one bounded output chunk. Follow next_offset; dropped_bytes reports uncaptured output.",
            chunk(
                json!({"session_id":uuid(),"operation_id":uuid(),"stream":{"type":"string","enum":["stdout","stderr"],"default":"stdout"}}),
            ),
            &["session_id", "operation_id"],
        ),
        tool(
            "heartbox_artifact",
            "Read one base64 retained-archive chunk. Follow next_offset and verify the full SHA256. Does not write local files.",
            chunk(json!({"session_id":uuid(),"artifact_id":uuid()})),
            &["session_id", "artifact_id"],
        ),
        tool(
            "heartbox_destroy",
            "Request exact cleanup after collection. discard_uncollected_changes explicitly authorizes loss of uncollected changes. Poll status; admission is not deletion proof.",
            json!({"session_id":uuid(),"discard_uncollected_changes":{"type":"boolean","default":false}}),
            &["session_id"],
        ),
    ];
    tools.extend(super::review_tools::tools());
    tools
}

fn operation_failed(name: &str, value: &Value) -> bool {
    if matches!(name, "heartbox_import" | "heartbox_undo") {
        return matches!(
            value["state"].as_str(),
            Some("uncertain" | "not_published" | "rejected" | "conflict" | "cancelled")
        );
    }
    matches!(
        name,
        "heartbox_create"
            | "heartbox_exec"
            | "heartbox_read_file"
            | "heartbox_write_file"
            | "heartbox_diff"
            | "heartbox_collect"
            | "heartbox_review"
    ) && (value["state"] == "uncertain"
        || value["timed_out"] == true
        || value["cancelled"] == true
        || value["exit_code"].as_i64().is_some_and(|code| code != 0)
        || value["error"]
            .as_str()
            .is_some_and(|error| !error.is_empty()))
}
