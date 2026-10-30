//! Standalone Heartboxes use the same authenticated API from CLI and MCP.
mod api;
mod artifact;
mod bundle;
mod export_journal;
mod exports;
mod mcp;
mod review_api;
mod review_cli;
mod review_tools;

use crate::{Result, done, positional, print_json, take_flag, take_num, take_switch};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use uuid::Uuid;

pub async fn run(mut args: Vec<String>) -> Result<()> {
    let command = positional(&mut args, "heartbox command")?;
    if command == "mcp" {
        done(&args)?;
        return mcp::serve().await;
    }
    if review_cli::handles(&command) {
        return review_cli::run(&command, args).await;
    }
    let argv = if command == "exec" {
        let index = args
            .iter()
            .position(|value| value == "--")
            .ok_or("exec requires -- followed by argv")?;
        let tail = args.split_off(index);
        tail.into_iter().skip(1).collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    // Flags before the exec separator belong to the client; guest argv stays exact.
    let _json = take_switch(&mut args, "--json");
    let wait = take_num(&mut args, "--wait-secs")?.unwrap_or(600);
    if !(1..=86_400).contains(&wait) {
        return Err("--wait-secs must be between 1 and 86400".into());
    }
    let (tool, fields, waits) = match command.as_str() {
        "list" => {
            done(&args)?;
            ("heartbox_list", json!({}), false)
        }
        "create" => {
            let team = positional(&mut args, "team")?;
            let repo = take_flag(&mut args, "--repo")?.ok_or("create requires --repo PATH")?;
            let id = client_id(&mut args)?;
            done(&args)?;
            let (seed, bytes) = bundle::committed_head(PathBuf::from(repo)).await?;
            (
                "heartbox_create",
                json!({"id":id,"team":team,"seed_head":seed,"bundle_base64":bytes}),
                true,
            )
        }
        "exec" => {
            let session = positional(&mut args, "session UUID")?;
            let id = client_id(&mut args)?;
            let timeout = take_num(&mut args, "--timeout")?;
            done(&args)?;
            let mut fields = json!({"session_id":session,"id":id,"argv":argv});
            if let Some(timeout) = timeout {
                fields["timeout_secs"] = json!(timeout);
            }
            ("heartbox_exec", fields, true)
        }
        "read" | "write" => {
            let session = positional(&mut args, "session UUID")?;
            let path = positional(&mut args, "relative guest path")?;
            let id = client_id(&mut args)?;
            let mut fields = json!({"session_id":session,"id":id,"path":path});
            let tool = if command == "write" {
                let file =
                    take_flag(&mut args, "--file")?.ok_or("write requires --file LOCAL_PATH")?;
                let length = tokio::fs::metadata(&file)
                    .await
                    .map_err(|e| format!("{file}: {e}"))?
                    .len();
                if length > api::MAX_FILE_BYTES as u64 {
                    return Err("file content exceeds the 1 MiB limit".into());
                }
                let bytes = tokio::fs::read(&file)
                    .await
                    .map_err(|e| format!("{file}: {e}"))?;
                fields["content_base64"] = json!(STANDARD.encode(bytes));
                "heartbox_write_file"
            } else {
                "heartbox_read_file"
            };
            done(&args)?;
            (tool, fields, true)
        }
        "diff" | "collect" => {
            let session = positional(&mut args, "session UUID")?;
            let id = client_id(&mut args)?;
            done(&args)?;
            (
                if command == "diff" {
                    "heartbox_diff"
                } else {
                    "heartbox_collect"
                },
                json!({"session_id":session,"id":id}),
                true,
            )
        }
        "status" => {
            let session = positional(&mut args, "session UUID")?;
            let operation = take_flag(&mut args, "--command")?;
            done(&args)?;
            let mut fields = json!({"session_id":session});
            if let Some(operation) = operation {
                fields["operation_id"] = json!(operation);
            }
            ("heartbox_status", fields, false)
        }
        "cancel" => {
            let session = positional(&mut args, "session UUID")?;
            let operation = positional(&mut args, "operation UUID")?;
            done(&args)?;
            (
                "heartbox_cancel",
                json!({"session_id":session,"operation_id":operation}),
                false,
            )
        }
        "output" => {
            let session = positional(&mut args, "session UUID")?;
            let operation = positional(&mut args, "operation UUID")?;
            let stream = take_flag(&mut args, "--stream")?.unwrap_or("stdout".into());
            let offset = take_num(&mut args, "--offset")?.unwrap_or(0);
            let limit = take_num(&mut args, "--limit")?.unwrap_or(api::CHUNK_BYTES);
            done(&args)?;
            (
                "heartbox_output",
                json!({"session_id":session,"operation_id":operation,
                "stream":stream,"offset":offset,"limit":limit}),
                false,
            )
        }
        "artifact" => {
            let session = positional(&mut args, "session UUID")?;
            let artifact = positional(&mut args, "artifact UUID")?;
            let output =
                take_flag(&mut args, "--output")?.ok_or("artifact requires --output PATH")?;
            done(&args)?;
            // Validate IDs before creating an output file.
            let ids = json!({"session_id":session,"artifact_id":artifact});
            let session = api::id(&ids, "session_id")?;
            let artifact = api::id(&ids, "artifact_id")?;
            let reply = artifact::download(&session, &artifact, &PathBuf::from(output)).await?;
            print_json(&reply);
            return Ok(());
        }
        "destroy" => {
            let session = positional(&mut args, "session UUID")?;
            let discard = take_switch(&mut args, "--discard-uncollected-changes");
            done(&args)?;
            (
                "heartbox_destroy",
                json!({"session_id":session,"discard_uncollected_changes":discard}),
                false,
            )
        }
        other => return Err(format!("unknown heartbox command {other:?}")),
    };
    if waits {
        let id = api::id(&fields, "id")?;
        errln!(
            "Heartbox {} ID: {id}",
            if tool == "heartbox_create" {
                "session"
            } else {
                "operation"
            }
        );
    }
    let mut reply = api::call(tool, &fields).await?;
    if waits {
        reply = wait_for(tool, &fields, reply, Duration::from_secs(wait)).await?;
    }
    print_json(&reply);
    if waits {
        completed(&reply, tool)?;
    }
    Ok(())
}
fn client_id(args: &mut Vec<String>) -> Result<String> {
    match take_flag(args, "--id")? {
        Some(value) => Uuid::parse_str(&value)
            .map(|id| id.to_string())
            .map_err(|_| "--id must be a UUID".into()),
        None => Ok(Uuid::new_v4().to_string()),
    }
}
async fn wait_for(
    tool: &str,
    fields: &Value,
    mut reply: Value,
    timeout: Duration,
) -> Result<Value> {
    let creating = tool == "heartbox_create";
    let session = if creating {
        api::id(fields, "id")?
    } else {
        api::id(fields, "session_id")?
    };
    let operation = if creating {
        None
    } else {
        Some(api::id(fields, "id")?)
    };
    let mut status = json!({"session_id":session});
    if let Some(id) = &operation {
        status["operation_id"] = json!(id);
    }
    let started = Instant::now();
    loop {
        let state = reply["state"]
            .as_str()
            .ok_or("Heartbox response lacks state")?;
        if (creating && matches!(state, "ready" | "uncertain" | "destroyed"))
            || (!creating && matches!(state, "completed" | "uncertain"))
        {
            return Ok(reply);
        }
        if !matches!(state, "creating" | "initializing" | "queued" | "running") {
            return Err(format!(
                "unexpected Heartbox state {state}; inspect status for session {session}"
            ));
        }
        let expired = || {
            format!(
                "wait expired; work remains owned by the server; inspect session {session}{}",
                operation
                    .as_ref()
                    .map(|id| format!(" operation {id}"))
                    .unwrap_or_default()
            )
        };
        let remaining = timeout.checked_sub(started.elapsed()).ok_or_else(expired)?;
        tokio::time::sleep(Duration::from_millis(250).min(remaining)).await;
        let remaining = timeout.checked_sub(started.elapsed()).ok_or_else(expired)?;
        reply = tokio::time::timeout(remaining, api::call("heartbox_status", &status))
            .await
            .map_err(|_| expired())?
            .map_err(|e| {
                format!(
                    "{e}; inspect session {session}{}; request was not replayed",
                    operation
                        .as_ref()
                        .map(|id| format!(" operation {id}"))
                        .unwrap_or_default()
                )
            })?;
    }
}
fn completed(reply: &Value, tool: &str) -> Result<()> {
    if reply["state"] == "uncertain" {
        return Err(
            "Heartbox outcome is uncertain; inspect the retained operation before retrying".into(),
        );
    }
    if tool == "heartbox_create" {
        return if reply["state"] == "ready" {
            Ok(())
        } else {
            Err("Heartbox did not become ready".into())
        };
    }
    if reply["timed_out"] == true || reply["cancelled"] == true {
        return Err("Heartbox command timed out or was cancelled; result is retained".into());
    }
    if let Some(code) = reply["exit_code"].as_i64().filter(|code| *code != 0) {
        return Err(format!(
            "Heartbox guest command exited {code}; result is retained"
        ));
    }
    if let Some(error) = reply["error"].as_str().filter(|error| !error.is_empty()) {
        return Err(error.into());
    }
    Ok(())
}
