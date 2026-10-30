//! The `debug` tool: run a program under the machine's debugger, stop at
//! breakpoints, and report where it stopped, its stack and its locals.
//!
//! The session lasts one call and is held to the same rules as any tool:
//! - **Configured adapter.** It comes from [`ToolSetup::debug_adapter`]
//!   (`gdb -q -i=dap` by default); the model never chooses a command.
//! - **No more privilege than the person.** It runs in the thread's working
//!   directory, as the person, over stdio through the call's SSH session. No
//!   port is opened. An attach reaches only processes the person may already
//!   trace.
//! - **Ends with the call.** When the call ends, the helper disconnects: a
//!   program it launched is stopped (`terminateDebuggee`); a process it
//!   attached to was running before the call, so it is detached and keeps
//!   running. Then the helper ends its whole process group, so nothing the
//!   session started outlives the call. A timeout or cancel kills the group
//!   as for any machine tool. A call cut short by a restart is uncertain and
//!   never re-run.
//! - **Journaled.** What it saw is the call's result.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::watch;

use super::MachineCommand;
use super::{Outcome, ToolSetup, text_arg};
use crate::sshexec::SshTarget;

const HELPER: &str = include_str!("dap_helper.py");
const DEFAULT_TIMEOUT_SECS: u64 = 60;
pub(super) const MAX_TIMEOUT_SECS: u64 = 300;
pub(super) const MAX_BREAKPOINTS: usize = 20;
pub(super) const MAX_STOPS: u64 = 5;

pub(super) async fn debug(
    key: &dyn MachineCommand,
    target: &SshTarget,
    workdir: &str,
    setup: &ToolSetup,
    args: &Value,
    cancel: &mut watch::Receiver<bool>,
) -> Outcome {
    let Some(adapter) = &setup.debug_adapter else {
        return Outcome::error("no debug adapter is configured");
    };
    let pid = args.get("pid").and_then(Value::as_u64);
    let program = match (args.get("program"), pid) {
        (Some(_), _) => match text_arg(args, "program") {
            Ok(p) => Some(p.to_owned()),
            Err(e) => return e,
        },
        (None, Some(_)) => None,
        (None, None) => return Outcome::error("give `program` to launch, or `pid` to attach to"),
    };
    let program_args: Vec<String> = match args.get("args") {
        None => Vec::new(),
        Some(Value::Array(items)) if items.iter().all(Value::is_string) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        Some(_) => return Outcome::error("`args` must be a list of strings"),
    };
    let breakpoints = match args.get("breakpoints").and_then(Value::as_array) {
        Some(list) if !list.is_empty() && list.len() <= MAX_BREAKPOINTS => list,
        _ => {
            return Outcome::error(format!(
                "`breakpoints` must list 1 to {MAX_BREAKPOINTS} places as path and line"
            ));
        }
    };
    let mut places = Vec::new();
    for bp in breakpoints {
        match (
            bp.get("path").and_then(Value::as_str),
            bp.get("line").and_then(Value::as_u64),
        ) {
            (Some(path), Some(line)) if line >= 1 && !path.is_empty() => {
                places.push(json!({"path": path, "line": line}));
            }
            _ => return Outcome::error("each breakpoint needs a `path` and a `line` from 1"),
        }
    }
    let stops = args
        .get("stops")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .clamp(1, MAX_STOPS);
    let timeout = args
        .get("timeout_secs")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_TIMEOUT_SECS)
        .clamp(1, MAX_TIMEOUT_SECS);
    let request = json!({
        "adapter": adapter, "program": program, "args": program_args, "pid": pid,
        "breakpoints": places, "stops": stops, "timeout": timeout,
    });
    let reply = match super::run_helper(
        key,
        target,
        workdir,
        HELPER,
        &request,
        Duration::from_secs(timeout + 15),
        "the debugger",
        true,
        super::HelperEnd::KillsItsGroup,
        cancel,
    )
    .await
    {
        Ok(reply) => reply,
        Err(e) => return e,
    };
    let text = describe(&reply, pid.is_some());
    // The session ended because the debugger did (it crashed, or refused
    // the program): nothing was debugged, so the call failed.
    if reply["ended"] == "adapter exited" {
        return Outcome::error(text);
    }
    Outcome::ok(text)
}

/// What the session saw, for the model and the journal: each stop's place,
/// stack and locals, how the session ended, and the program's output.
fn describe(reply: &Value, attached: bool) -> String {
    let left = if attached {
        "the process was detached and keeps running"
    } else {
        "the program was stopped"
    };
    let mut text = Vec::new();
    let stops = reply["stops"].as_array().cloned().unwrap_or_default();
    for (i, stop) in stops.iter().enumerate() {
        let frames = stop["frames"].as_array().cloned().unwrap_or_default();
        let place = frames
            .first()
            .map(|f| {
                format!(
                    "{}:{} in {}",
                    f["path"].as_str().unwrap_or("?"),
                    f["line"],
                    f["name"].as_str().unwrap_or("?")
                )
            })
            .unwrap_or_else(|| "an unknown place".into());
        text.push(format!(
            "stop {} ({}): {place}",
            i + 1,
            stop["reason"].as_str().unwrap_or("stopped")
        ));
        for frame in frames.iter().skip(1) {
            text.push(format!(
                "  called from {}:{} in {}",
                frame["path"].as_str().unwrap_or("?"),
                frame["line"],
                frame["name"].as_str().unwrap_or("?")
            ));
        }
        for local in stop["locals"].as_array().cloned().unwrap_or_default() {
            text.push(format!(
                "  {} = {}{}",
                local["name"].as_str().unwrap_or("?"),
                local["value"].as_str().unwrap_or("?"),
                local["type"]
                    .as_str()
                    .map(|t| format!(" ({t})"))
                    .unwrap_or_default()
            ));
        }
    }
    if stops.is_empty() {
        text.push("no breakpoint was hit".into());
    }
    text.push(match reply["ended"].as_str().unwrap_or("") {
        "stops" => format!("the session ended after the stops asked for; {left}"),
        "terminated" => match reply["exit_code"].as_i64() {
            Some(code) => format!("the program exited with status {code}"),
            None => "the program ended".into(),
        },
        "timeout" => format!("the session reached its time limit; {left}"),
        other => format!(
            "the debugger ended the session ({other}){}",
            reply["adapter_error"]
                .as_str()
                .filter(|e| !e.is_empty())
                .map(|e| format!(": {e}"))
                .unwrap_or_default()
        ),
    });
    let output = reply["output"].as_str().unwrap_or_default();
    if !output.trim().is_empty() {
        text.push(format!("program output:\n{}", super::cut(output, 4000)));
    }
    text.join("\n")
}
