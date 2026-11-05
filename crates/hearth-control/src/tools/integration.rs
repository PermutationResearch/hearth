//! Call one approved browser integration through the machine's configured factory.
//!
//! The operator owns the command and the machine transport owns identity and
//! process-group cleanup. Agent-selected paths and input are quoted data; the
//! control plane never starts a local factory or browser.
use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::watch;

use super::{Class, MachineCommand, Outcome, Replay, Spec, ToolSetup, cut};
use crate::sshexec::{SshTarget, group_script, quote};

/// The factory v1 accepts at most twelve bounded string inputs.
const MAX_FIELDS: usize = 12;
const MAX_INPUT_CHARS: usize = 1024;
/// Keep the serialized argument below the remote command's small input budget.
const MAX_INPUT_BYTES: usize = 16 * 1024;
const MAX_ARTIFACT_BYTES: usize = 4096;
/// The factory call deadline is 45 seconds, with bounded subprocess shutdown.
const MACHINE_TIMEOUT: Duration = Duration::from_secs(60);

pub(super) fn spec() -> Spec {
    Spec {
        name: "integration_run".into(),
        description: "Call a locally approved Hearth browser integration through the operator-configured factory on your machine. Give its absolute version directory and bounded string input object. A person approves each call; failures may have dispatched page actions and are never retried. Does not mint or approve integrations.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "artifact": {"type": "string", "minLength": 1, "maxLength": MAX_ARTIFACT_BYTES, "description": "absolute approved artifact version directory on the machine; at most 4096 UTF-8 bytes"},
                "input": {"type": "object", "maxProperties": MAX_FIELDS, "additionalProperties": {"type": "string", "maxLength": MAX_INPUT_CHARS}, "description": "v1 input fields: lowercase identifiers, string values only, at most 16 KiB serialized JSON"}
            },
            "required": ["artifact", "input"],
            "additionalProperties": false
        }),
        class: Class::Outside,
        changes: true,
        machine: true,
        replay: Replay::Never,
    }
}

fn arguments(args: &Value) -> Result<(&str, String), Outcome> {
    let object = args
        .as_object()
        .filter(|object| {
            object.len() == 2 && object.contains_key("artifact") && object.contains_key("input")
        })
        .ok_or_else(|| Outcome::error("integration_run requires only `artifact` and `input`"))?;
    let artifact = object["artifact"]
        .as_str()
        .filter(|path| {
            Path::new(path).is_absolute()
                && path.len() <= MAX_ARTIFACT_BYTES
                && !path.chars().any(char::is_control)
        })
        .ok_or_else(|| {
            Outcome::error("`artifact` must be an absolute path of at most 4096 UTF-8 bytes without control characters")
        })?;
    let input = object["input"]
        .as_object()
        .filter(|input| input.len() <= MAX_FIELDS)
        .ok_or_else(|| Outcome::error("`input` must be an object of at most 12 string fields"))?;
    for (name, value) in input {
        let valid_name = name.len() <= 48
            && name.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            && !matches!(name.as_str(), "__proto__" | "constructor" | "prototype");
        if !valid_name
            || !value
                .as_str()
                .is_some_and(|value| value.chars().count() <= MAX_INPUT_CHARS)
        {
            return Err(Outcome::error(
                "`input` needs lowercase identifier fields and string values of at most 1024 characters",
            ));
        }
    }
    let serialized = object["input"].to_string();
    if serialized.len() > MAX_INPUT_BYTES {
        return Err(Outcome::error("`input` exceeds 16 KiB of serialized JSON"));
    }
    Ok((artifact, serialized))
}

pub(super) async fn run(
    setup: &ToolSetup,
    key: &dyn MachineCommand,
    target: &SshTarget,
    workdir: &str,
    args: &Value,
    cancel: &mut watch::Receiver<bool>,
) -> Outcome {
    let Some(factory) = &setup.integration_factory else {
        return Outcome::error("no integration factory is configured");
    };
    if factory.trim().is_empty() || factory.contains('\0') {
        return Outcome::error("the configured integration factory command is empty or invalid");
    }
    let (artifact, input) = match arguments(args) {
        Ok(arguments) => arguments,
        Err(error) => return error,
    };
    if *cancel.borrow() {
        return Outcome {
            cancelled: true,
            ..Outcome::error("integration call was cancelled before dispatch")
        };
    }
    // The command is operator-owned configuration, like the debug adapter.
    // Both agent-selected values remain single shell arguments, never code.
    let command = format!(
        "exec {factory} call --artifact {} --input {}",
        quote(artifact),
        quote(&input)
    );
    let output = match key
        .run(
            target,
            &group_script(workdir, &command),
            None,
            MACHINE_TIMEOUT,
            cancel,
        )
        .await
    {
        Ok(output) => output,
        Err(error) => {
            return Outcome::uncertain(format!(
                "integration dispatch may have occurred; no automatic retry: {}",
                cut(&error.to_string(), 1500)
            ));
        }
    };
    if output.completion_uncertain() || output.status != Some(0) || output.dropped > 0 {
        let detail = cut(String::from_utf8_lossy(&output.stderr).trim(), 2000);
        return Outcome {
            cancelled: output.cancelled,
            ..Outcome::uncertain(format!(
                "integration call did not return a complete successful reply; page actions may have been dispatched; no automatic retry (status {:?}, timed out {}, dropped {} bytes): {detail}",
                output.status, output.timed_out, output.dropped
            ))
        };
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    match serde_json::from_str::<Value>(stdout.trim()) {
        Ok(Value::Object(_)) => Outcome::structured(stdout.trim().to_owned()),
        _ => Outcome::uncertain(
            "integration call returned no valid result object; page actions may have been dispatched; no automatic retry",
        ),
    }
}
