//! `try_in_clone` (docs/plans/machine-aware-tools.md, slice 2): run one
//! command in a throwaway copy of the thread's machine and learn what it did,
//! without it reaching the machine. The control plane drives it
//! (`threads/trial.rs`); this module holds what the model sees.

use serde_json::{Value, json};

use super::{Class, FileChange, Replay, Spec};

pub const NAME: &str = "try_in_clone";

/// Default and largest `timeout_secs`.
pub const DEFAULT_TIMEOUT_SECS: u64 = 600;
pub const MAX_TIMEOUT_SECS: u64 = super::MAX_TIMEOUT_SECS;

/// What the copy's working directory looks like after the command, read in
/// the copy, pinned. Nothing in it writes.
pub const CHANGES_PROBE: &str = "if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then \
     echo '[git status --porcelain]'; git status --porcelain; \
     echo '[git diff --stat]'; git diff --stat; \
     else echo '[not a git repository]'; fi";

pub fn spec() -> Spec {
    Spec {
        name: NAME.into(),
        description: "Run a shell command in a throwaway copy of this machine, as you, in the same working directory, and get its exit status, its output (cut like bash's) and what it changed there: git status and git diff --stat in a repository, otherwise the files it wrote. The copy is deleted before the result comes back, so nothing the command does reaches this machine; apply what you learn with your usual tools. The copy is a power-cut copy: a file being written at that moment may be torn, so a build directory may need cleaning first. Each call costs machine minutes, counts toward the team's quota while it runs, and takes as long as booting a machine. timeout_secs defaults to 600, at most 1800.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "command": {"type": "string", "description": "The command line, run by sh in the copy."},
                "timeout_secs": {"type": "integer", "minimum": 1, "maximum": MAX_TIMEOUT_SECS}
            },
            "required": ["command"],
            "additionalProperties": false
        }),
        class: Class::Inside,
        changes: true,
        machine: false,
        replay: Replay::Never,
    }
}

/// The call's command and timeout, or why the call is refused.
pub fn arguments(args: &Value) -> Result<(String, u64), String> {
    let command = args["command"]
        .as_str()
        .filter(|c| !c.trim().is_empty())
        .ok_or_else(|| format!("{NAME} needs a command"))?;
    let timeout = match &args["timeout_secs"] {
        Value::Null => DEFAULT_TIMEOUT_SECS,
        value => value
            .as_u64()
            .filter(|t| (1..=MAX_TIMEOUT_SECS).contains(t))
            .ok_or_else(|| format!("timeout_secs must be from 1 to {MAX_TIMEOUT_SECS}"))?,
    };
    Ok((command.to_owned(), timeout))
}

/// The result text: what ran where, the command's own result, and what it
/// changed in the copy. `probe` is the changes probe's output (its first line
/// says whether it is a repository); `written` are the files the command
/// wrote, used when it is not one.
pub fn render(
    machine: &str,
    trial: &str,
    command_result: &str,
    probe: Result<&str, &str>,
    written: &[FileChange],
) -> String {
    let mut text = format!(
        "[ran in {trial}, a power-cut copy of {machine}; the copy is deleted and nothing reached {machine}]\n{}",
        command_result.trim_end()
    );
    text.push_str("\n[what the command changed in the copy]\n");
    match probe {
        Ok(out) if !out.contains("[not a git repository]") => {
            // `bash`'s result starts with its exit line; the listing follows.
            let listing = out
                .lines()
                .skip_while(|line| !line.starts_with("[git status"))
                .collect::<Vec<_>>()
                .join("\n");
            text.push_str(if listing.is_empty() {
                out.trim()
            } else {
                &listing
            });
        }
        Ok(_) if written.is_empty() => text.push_str("no files under the working directory"),
        Ok(_) => {
            let paths: Vec<&str> = written.iter().map(|c| c.path.as_str()).collect();
            text.push_str(&paths.join("\n"));
        }
        Err(why) => text.push_str(&format!("not read: {why}")),
    }
    text
}
