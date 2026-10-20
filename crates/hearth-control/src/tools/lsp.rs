//! Language-server tools: `lsp_find` (where a symbol is defined or used)
//! and `lsp_rename` (rename it everywhere the server says).
//!
//! **One server, one call.** Each call runs the server configured for the
//! file's type ([`ToolSetup::lsp`]; the model never chooses a command). It
//! runs in the thread's working directory, as the person, over stdio through
//! the call's SSH session: no port, nothing left running. The helper is sent
//! with the call (`lsp_helper.py`). The process group is killed on timeout or
//! cancel, like any machine tool.
//!
//! **A rename applies fully or not at all.**
//! - Each file's content must still hash to what the server read.
//! - Every write goes through the hash-pinned write path, and its hashes are
//!   journaled.
//! - If any write fails, the files already written are restored, newest
//!   first.
//! - A file that cannot be restored makes the call uncertain, so it is never
//!   re-run.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::{
    FileChange, Outcome, ToolSetup, read_raw, runner_failed, sha256_hex, text_arg, write_raw,
};
use crate::sshexec::{AgentKey, SshTarget, group_script, quote};

const HELPER: &str = include_str!("lsp_helper.py");
/// How long one server may take, start to answer (a server that indexes a
/// large project on start needs this).
pub(super) const LSP_TIMEOUT_SECS: u64 = 180;
const SHOWN: usize = 200;

#[derive(Deserialize)]
struct Place {
    path: String,
    line: u64,
    column: u64,
    text: String,
}

#[derive(Deserialize)]
struct Edit {
    start: usize,
    end: usize,
    new_text: String,
}

#[derive(Deserialize)]
struct FileEdits {
    path: String,
    sha256: String,
    edits: Vec<Edit>,
}

/// Ask the configured server; the helper's one JSON line, or the outcome
/// to return instead.
async fn ask(
    key: &AgentKey,
    target: &SshTarget,
    workdir: &str,
    setup: &ToolSetup,
    request: Value,
    cancel: &mut watch::Receiver<bool>,
) -> Result<Value, Outcome> {
    let path = request["path"].as_str().unwrap_or_default();
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    let Some(server) = setup.lsp.get(extension) else {
        return Err(Outcome::error(format!(
            "no language server is configured for .{extension} files"
        )));
    };
    let mut request = request;
    request["server"] = json!(server);
    request["timeout"] = json!(LSP_TIMEOUT_SECS);
    let script = format!("exec python3 - {}", quote(&request.to_string()));
    let output = key
        .run(
            target,
            &group_script(workdir, &script),
            Some(HELPER.as_bytes().to_vec()),
            Duration::from_secs(LSP_TIMEOUT_SECS + 15),
            cancel,
        )
        .await
        .map_err(|e| runner_failed(&e.to_string()))?;
    if output.ssh_failed() {
        return Err(runner_failed(&String::from_utf8_lossy(&output.stderr)));
    }
    if output.cancelled {
        return Err(Outcome {
            cancelled: true,
            ..Outcome::error("the language server call was cancelled")
        });
    }
    if output.status == Some(127) {
        return Err(Outcome::error("the lsp tools need python3 on the machine"));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let reply: Value = stdout
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str(line).ok())
        .ok_or_else(|| {
            Outcome::error(format!(
                "the language server gave no answer{}: {}",
                if output.timed_out { " in time" } else { "" },
                super::cut(String::from_utf8_lossy(&output.stderr).trim(), 500)
            ))
        })?;
    if reply["ok"] != true {
        return Err(Outcome::error(
            reply["error"]
                .as_str()
                .unwrap_or("the language server failed")
                .to_owned(),
        ));
    }
    Ok(reply)
}

fn place_args(args: &Value) -> Result<(String, u64, String), Outcome> {
    let path = text_arg(args, "path")?.to_owned();
    let symbol = text_arg(args, "symbol")?.to_owned();
    let line = args
        .get("line")
        .and_then(Value::as_u64)
        .filter(|l| *l >= 1)
        .ok_or_else(|| Outcome::error("`line` must be a line number, from 1"))?;
    if symbol.is_empty() {
        return Err(Outcome::error("`symbol` must not be empty"));
    }
    Ok((path, line, symbol))
}

/// `lsp_find`: the definition or references of the symbol at `path:line`.
pub(super) async fn find(
    key: &AgentKey,
    target: &SshTarget,
    workdir: &str,
    setup: &ToolSetup,
    args: &Value,
    cancel: &mut watch::Receiver<bool>,
) -> Outcome {
    let (path, line, symbol) = match place_args(args) {
        Ok(place) => place,
        Err(e) => return e,
    };
    let op = match args.get("kind").and_then(Value::as_str) {
        Some(op @ ("definition" | "references")) => op,
        _ => return Outcome::error("`kind` must be definition or references"),
    };
    let request = json!({"op": op, "path": path, "line": line, "symbol": symbol});
    let reply = match ask(key, target, workdir, setup, request, cancel).await {
        Ok(reply) => reply,
        Err(e) => return e,
    };
    let places: Vec<Place> = serde_json::from_value(reply["places"].clone()).unwrap_or_default();
    if places.is_empty() {
        return Outcome::ok(format!("the language server found no {op} of `{symbol}`"));
    }
    let mut text: Vec<String> = places
        .iter()
        .take(SHOWN)
        .map(|p| format!("{}:{}:{}  {}", p.path, p.line, p.column, p.text))
        .collect();
    if places.len() > SHOWN {
        text.push(format!("… and {} more", places.len() - SHOWN));
    }
    Outcome::ok(text.join("\n"))
}

/// `content` with `edits` applied: byte ranges into it, which must be in
/// bounds, on character boundaries and not overlap.
pub fn apply_edits(content: &[u8], edits: &[(usize, usize, String)]) -> Result<Vec<u8>, String> {
    let text = std::str::from_utf8(content).map_err(|_| "the file is not UTF-8 text".to_owned())?;
    let mut sorted: Vec<&(usize, usize, String)> = edits.iter().collect();
    sorted.sort_by_key(|(start, end, _)| (*start, *end));
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end, new_text) in sorted {
        if *start < at || start > end || *end > text.len() {
            return Err("the language server sent overlapping or out-of-range edits".into());
        }
        if !text.is_char_boundary(*start) || !text.is_char_boundary(*end) {
            return Err("the language server sent an edit inside a character".into());
        }
        out.push_str(&text[at..*start]);
        out.push_str(new_text);
        at = *end;
    }
    out.push_str(&text[at..]);
    Ok(out.into_bytes())
}

/// `lsp_rename`: rename the symbol at `path:line` to `new_name` in every
/// file the server names, all or nothing (see the module documentation).
pub(super) async fn rename(
    key: &AgentKey,
    target: &SshTarget,
    workdir: &str,
    setup: &ToolSetup,
    args: &Value,
    cancel: &mut watch::Receiver<bool>,
) -> Outcome {
    let (path, line, symbol) = match place_args(args) {
        Ok(place) => place,
        Err(e) => return e,
    };
    let new_name = match text_arg(args, "new_name") {
        Ok(n) if !n.is_empty() => n.to_owned(),
        Ok(_) => return Outcome::error("`new_name` must not be empty"),
        Err(e) => return e,
    };
    let request =
        json!({"op": "rename", "path": path, "line": line, "symbol": symbol, "new_name": new_name});
    let reply = match ask(key, target, workdir, setup, request, cancel).await {
        Ok(reply) => reply,
        Err(e) => return e,
    };
    let files: Vec<FileEdits> = match serde_json::from_value(reply["files"].clone()) {
        Ok(files) => files,
        Err(e) => {
            return Outcome::error(format!("the language server's rename was malformed: {e}"));
        }
    };
    if files.is_empty() {
        return Outcome::error(format!(
            "the language server found nothing to rename for `{symbol}`"
        ));
    }
    // Plan every file before writing any: each must still be what the
    // server read, and each edit must apply.
    let mut planned = Vec::new();
    for file in &files {
        let old = match read_raw(key, target, workdir, &file.path, cancel).await {
            Ok(bytes) => bytes,
            Err(e) => return e,
        };
        if sha256_hex(&old) != file.sha256 {
            return Outcome::error(format!(
                "{} changed since the language server read it; nothing was renamed",
                file.path
            ));
        }
        let edits: Vec<(usize, usize, String)> = file
            .edits
            .iter()
            .map(|e| (e.start, e.end, e.new_text.clone()))
            .collect();
        match apply_edits(&old, &edits) {
            Ok(new) => planned.push((file.path.clone(), old, new)),
            Err(why) => {
                return Outcome::error(format!("{}: {why}; nothing was renamed", file.path));
            }
        }
    }
    let mut done: Vec<(String, Vec<u8>, FileChange)> = Vec::new();
    for (file, old, new) in planned {
        match write_raw(
            key,
            target,
            workdir,
            &file,
            new,
            Some(&sha256_hex(&old)),
            cancel,
        )
        .await
        {
            Ok(change) => done.push((file, old, change)),
            Err(failure) => return roll_back(key, target, workdir, &file, failure, done).await,
        }
    }
    let names: Vec<&str> = done.iter().map(|(file, _, _)| file.as_str()).collect();
    Outcome {
        changes: done.iter().map(|(_, _, change)| change.clone()).collect(),
        ..Outcome::ok(format!(
            "renamed `{symbol}` to `{new_name}` in {} file{}: {}",
            names.len(),
            if names.len() == 1 { "" } else { "s" },
            names.join(", ")
        ))
    }
}

/// A write failed at `failed`: restore the files already written, newest
/// first, each only if it still holds what the rename wrote. The rollback
/// runs to the end even if the call was cancelled.
async fn roll_back(
    key: &AgentKey,
    target: &SshTarget,
    workdir: &str,
    failed: &str,
    failure: Outcome,
    done: Vec<(String, Vec<u8>, FileChange)>,
) -> Outcome {
    let (_keep, mut uncancelled) = watch::channel(false);
    let mut unrestored = Vec::new();
    for (file, old, change) in done.into_iter().rev() {
        if write_raw(
            key,
            target,
            workdir,
            &file,
            old,
            Some(&change.after_sha256),
            &mut uncancelled,
        )
        .await
        .is_err()
        {
            unrestored.push(file);
        }
    }
    let why = super::cut(&failure.text, 300);
    if failure.reconciliation_required || !unrestored.is_empty() {
        let mut unknown = unrestored;
        if failure.reconciliation_required {
            unknown.push(failed.to_owned());
        }
        return Outcome::uncertain(format!(
            "the rename failed at {failed} ({why}) and {} may be partly renamed; inspect before retrying",
            unknown.join(", ")
        ));
    }
    Outcome::error(format!(
        "the rename failed at {failed} ({why}); every file it had changed was restored, so nothing was renamed"
    ))
}
