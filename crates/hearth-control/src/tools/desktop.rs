//! The machine's desktop (docs/plans/in-machine-desktop.md, phase 2): three
//! tools that run the operator-configured driver (`hearth-desktop`) on the
//! thread's machine, as the person, over the person-bound command path.
//!
//! - `desktop_look` reads (status, windows, a snapshot, `find`, one element);
//! - `desktop_act` changes something (start or stop the desktop, launch an
//!   app, act on an element, press keys): it waits for a person in ask mode
//!   and is never replayed;
//! - `desktop_wait` waits, bounded, for a window or text.
//!
//! Every agent value becomes one quoted argument. The driver's own JSON
//! reply is the result; one whose delivery is `uncertain`, or a lost reply
//! to an action, needs reconciliation rather than a retry.
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::watch;

use super::{Class, MachineCommand, Outcome, Replay, Spec, ToolSetup, cut};
use crate::sshexec::{SshTarget, group_script, quote};

pub const LOOK: &str = "desktop_look";
pub const ACT: &str = "desktop_act";
pub const WAIT: &str = "desktop_wait";

/// The longest a wait may last, plus room for the driver to answer.
const MAX_WAIT_MS: u64 = 60_000;
const MACHINE_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_TEXT: usize = 4096;
const MAX_NAME: usize = 256;
const MAX_ARGV: usize = 32;

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
}

pub fn specs() -> Vec<Spec> {
    let target = json!({"type": "string", "maxLength": MAX_NAME});
    vec![
        Spec {
            name: LOOK.into(),
            description: "Look at the desktop of your machine through the accessibility tree (no pixels). `status`: whether a desktop is running and its windows. `windows`: every app window. `snapshot`: one window's elements as a tree; each element you can act on has a reference like s1a2b3c4:e7, valid until your next snapshot or find. `find`: only the actionable elements whose name or role contains `name`. `get`: one element of the latest snapshot, with its current value. Choose the window with `app` and `window` (substrings of the app name and title); without them, the active window.".into(),
            parameters: object(
                json!({
                    "what": {"type": "string", "enum": ["status", "windows", "snapshot", "find", "get"]},
                    "app": target, "window": target,
                    "name": target,
                    "ref": {"type": "string", "maxLength": 40},
                    "bounds": {"type": "boolean", "description": "include each element's screen rectangle"}
                }),
                &["what"],
            ),
            class: Class::Inside,
            changes: false,
            machine: true,
            replay: Replay::Safe,
        },
        Spec {
            name: ACT.into(),
            description: "Change something on your machine's desktop. `start` it (once; `stop` ends it), `launch` an app (`command` as a list of arguments; `wait_app` waits for its window), act on an element of your latest snapshot by `ref` (`click`, `select`, `toggle`, `type` text at the caret, `set_value` to replace its text or number, `focus`, `scroll_to`), or `press` keys on whatever has the focus (`keys` like ctrl+s, Return, shift+Tab). Actions go through the element's own accessibility interface; `physical` uses the real pointer and keyboard instead, after checking the element is under the pointer. The reply's `delivery` says how far it got: only `not_delivered` is safe to try again. Shortcuts that act on the desktop itself (Alt+F4, Alt+Tab, Super, Ctrl+Alt+F1…) are refused.".into(),
            parameters: object(
                json!({
                    "action": {"type": "string", "enum": ["start", "stop", "launch", "click", "select", "toggle", "type", "set_value", "focus", "scroll_to", "press"]},
                    "ref": {"type": "string", "maxLength": 40},
                    "text": {"type": "string", "maxLength": MAX_TEXT},
                    "keys": {"type": "string", "maxLength": 64},
                    "command": {"type": "array", "items": {"type": "string", "maxLength": 1024}, "minItems": 1, "maxItems": MAX_ARGV},
                    "wait_app": target,
                    "physical": {"type": "boolean"}
                }),
                &["action"],
            ),
            class: Class::Inside,
            changes: true,
            machine: true,
            replay: Replay::Never,
        },
        Spec {
            name: WAIT.into(),
            description: "Wait until a window whose title contains `window`, or text containing `text`, appears on your machine's desktop; at most `timeout_ms` (default 10000, at most 60000). Waiting does not change your latest snapshot.".into(),
            parameters: object(
                json!({
                    "window": target, "text": target, "app": target,
                    "timeout_ms": {"type": "integer", "minimum": 100, "maximum": MAX_WAIT_MS}
                }),
                &[],
            ),
            class: Class::Inside,
            changes: false,
            machine: true,
            replay: Replay::Safe,
        },
    ]
}

fn field<'a>(args: &'a Value, name: &str, max: usize) -> Result<Option<&'a str>, Outcome> {
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.chars().count() <= max && !s.contains('\0') => Ok(Some(s)),
        Some(_) => Err(Outcome::error(format!(
            "`{name}` must be a string of at most {max} characters without NUL"
        ))),
    }
}

fn need<'a>(value: Option<&'a str>, name: &str, action: &str) -> Result<&'a str, Outcome> {
    value.ok_or_else(|| Outcome::error(format!("{action} needs `{name}`")))
}

fn known(args: &Value, allowed: &[&str]) -> Result<(), Outcome> {
    let object = args
        .as_object()
        .ok_or_else(|| Outcome::error("the arguments must be an object"))?;
    match object.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => Err(Outcome::error(format!("unknown argument `{k}`"))),
        None => Ok(()),
    }
}

fn window_flags(args: &Value, argv: &mut Vec<String>) -> Result<(), Outcome> {
    for name in ["app", "window"] {
        if let Some(v) = field(args, name, MAX_NAME)? {
            argv.extend([format!("--{name}"), v.to_owned()]);
        }
    }
    Ok(())
}

/// The driver's arguments for one call, from the agent's JSON. Nothing the
/// agent sends becomes anything but a whole argument.
pub fn argv(tool: &str, args: &Value) -> Result<Vec<String>, Outcome> {
    let mut argv = Vec::new();
    match tool {
        LOOK => {
            known(args, &["what", "app", "window", "name", "ref", "bounds"])?;
            let what = need(field(args, "what", 16)?, "what", LOOK)?;
            match what {
                "status" | "windows" => argv.push(what.to_owned()),
                "snapshot" | "find" => {
                    argv.push(what.to_owned());
                    if what == "find" {
                        argv.push(need(field(args, "name", MAX_NAME)?, "name", "find")?.to_owned());
                    }
                    window_flags(args, &mut argv)?;
                    if args.get("bounds") == Some(&Value::Bool(true)) {
                        argv.push("--bounds".into());
                    }
                }
                "get" => argv.extend([
                    "get".to_owned(),
                    need(field(args, "ref", 40)?, "ref", "get")?.to_owned(),
                ]),
                other => return Err(Outcome::error(format!("unknown `what` {other:?}"))),
            }
        }
        ACT => {
            known(
                args,
                &[
                    "action", "ref", "text", "keys", "command", "wait_app", "physical",
                ],
            )?;
            let action = need(field(args, "action", 16)?, "action", ACT)?;
            match action {
                "start" | "stop" => argv.push(action.to_owned()),
                "launch" => {
                    argv.push("launch".into());
                    if let Some(app) = field(args, "wait_app", MAX_NAME)? {
                        argv.extend(["--wait-app".to_owned(), app.to_owned()]);
                    }
                    let command = args
                        .get("command")
                        .and_then(Value::as_array)
                        .filter(|c| !c.is_empty() && c.len() <= MAX_ARGV)
                        .ok_or_else(|| {
                            Outcome::error("launch needs `command`, a list of 1 to 32 arguments")
                        })?;
                    argv.push("--".into());
                    for part in command {
                        let part = part
                            .as_str()
                            .filter(|p| p.len() <= 1024 && !p.contains('\0'))
                            .ok_or_else(|| Outcome::error("each `command` argument must be a string of at most 1024 bytes"))?;
                        argv.push(part.to_owned());
                    }
                }
                "press" => argv.extend([
                    "press".to_owned(),
                    need(field(args, "keys", 64)?, "keys", "press")?.to_owned(),
                ]),
                "click" | "select" | "toggle" | "type" | "set_value" | "focus" | "scroll_to" => {
                    let reference = need(field(args, "ref", 40)?, "ref", action)?;
                    argv.extend([
                        "act".to_owned(),
                        action.replace('_', "-"),
                        reference.to_owned(),
                    ]);
                    if let Some(text) = field(args, "text", MAX_TEXT)? {
                        argv.extend(["--text".to_owned(), text.to_owned()]);
                    } else if matches!(action, "type" | "set_value") {
                        return Err(Outcome::error(format!("{action} needs `text`")));
                    }
                    if args.get("physical") == Some(&Value::Bool(true)) {
                        argv.push("--physical".into());
                    }
                }
                other => return Err(Outcome::error(format!("unknown `action` {other:?}"))),
            }
        }
        WAIT => {
            known(args, &["window", "text", "app", "timeout_ms"])?;
            argv.push("wait".into());
            match (
                field(args, "window", MAX_NAME)?,
                field(args, "text", MAX_NAME)?,
            ) {
                (Some(w), None) => argv.extend(["--window".to_owned(), w.to_owned()]),
                (None, Some(t)) => argv.extend(["--text".to_owned(), t.to_owned()]),
                _ => {
                    return Err(Outcome::error(
                        "desktop_wait needs exactly one of `window` or `text`",
                    ));
                }
            }
            if let Some(app) = field(args, "app", MAX_NAME)? {
                argv.extend(["--app".to_owned(), app.to_owned()]);
            }
            if let Some(ms) = args.get("timeout_ms") {
                let ms = ms
                    .as_u64()
                    .filter(|ms| (100..=MAX_WAIT_MS).contains(ms))
                    .ok_or_else(|| Outcome::error("`timeout_ms` must be between 100 and 60000"))?;
                argv.extend(["--timeout-ms".to_owned(), ms.to_string()]);
            }
        }
        other => return Err(Outcome::error(format!("no desktop tool {other}"))),
    }
    Ok(argv)
}

/// The driver's reply as a tool outcome. A failure that may have reached the
/// desktop needs reconciliation; one that certainly did not is a plain error.
pub fn outcome(tool: &str, reply: &str) -> Outcome {
    let changes = tool == ACT;
    let Ok(value) = serde_json::from_str::<Value>(reply.trim()) else {
        return if changes {
            Outcome::uncertain(
                "the desktop driver gave no readable reply; the action may have happened; look before trying again",
            )
        } else {
            Outcome::error(format!(
                "the desktop driver gave no readable reply: {}",
                cut(reply.trim(), 500)
            ))
        };
    };
    let text = value.to_string();
    if value["ok"] == true {
        return Outcome::structured(text);
    }
    let delivered = value["error"]["delivery"].as_str();
    if changes && delivered != Some("not_delivered") {
        Outcome::uncertain(text)
    } else {
        Outcome::error(text)
    }
}

pub(super) async fn run(
    setup: &ToolSetup,
    key: &dyn MachineCommand,
    target: &SshTarget,
    workdir: &str,
    tool: &str,
    args: &Value,
    cancel: &mut watch::Receiver<bool>,
) -> Outcome {
    let Some(driver) = setup.desktop_driver.as_deref() else {
        return Outcome::error("no desktop driver is configured");
    };
    if driver.trim().is_empty() || driver.contains('\0') {
        return Outcome::error("the configured desktop driver command is empty or invalid");
    }
    let argv = match argv(tool, args) {
        Ok(argv) => argv,
        Err(error) => return error,
    };
    if *cancel.borrow() {
        return Outcome {
            cancelled: true,
            ..Outcome::error("the desktop call was cancelled before dispatch")
        };
    }
    // The driver is operator configuration; every agent value is one quoted
    // argument.
    let quoted: Vec<String> = argv.iter().map(|a| quote(a)).collect();
    let command = format!("exec {driver} {}", quoted.join(" "));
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
        Err(error) if tool == ACT => {
            return Outcome::uncertain(format!(
                "the desktop action may have happened; look before trying again: {}",
                cut(&error.to_string(), 1500)
            ));
        }
        Err(error) => {
            return Outcome::error(format!(
                "the desktop driver did not run: {}",
                cut(&error.to_string(), 1500)
            ));
        }
    };
    if output.completion_uncertain() || output.dropped > 0 {
        let partial = Outcome::uncertain(format!(
            "the desktop driver did not finish cleanly (status {:?}, timed out {}, dropped {} bytes)",
            output.status, output.timed_out, output.dropped
        ));
        return Outcome {
            cancelled: output.cancelled,
            ..if tool == ACT {
                partial
            } else {
                Outcome::error(partial.text)
            }
        };
    }
    outcome(tool, &String::from_utf8_lossy(&output.stdout))
}
