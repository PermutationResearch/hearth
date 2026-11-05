//! The desktop tools (docs/plans/in-machine-desktop.md, phase 2): offered
//! only with a configured driver and only to the machine owner's threads;
//! every agent value reaches the driver as one quoted argument; an action
//! whose reply is lost or uncertain needs reconciliation, never a retry.
mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use common::TempDir;
use common::agent::{world, world_desktop};
use hearth_control::sshexec::{Output, SshTarget};
use hearth_control::tools::{self, MachineCommand, Replay, ToolSetup, desktop};
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use tokio::sync::watch;

const LEASE: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Transport {
    scripts: Mutex<Vec<String>>,
    reply: String,
    fail: bool,
    /// Run the received script with these programs first on PATH, so its
    /// quoting is observable (the shims stand in for the guest).
    shims: Option<PathBuf>,
}

#[async_trait::async_trait]
impl MachineCommand for Transport {
    async fn run(
        &self,
        _target: &SshTarget,
        script: &str,
        _stdin: Option<Vec<u8>>,
        _timeout: Duration,
        _cancel: &mut watch::Receiver<bool>,
    ) -> hearth_control::Result<Output> {
        self.scripts.lock().unwrap().push(script.to_owned());
        if self.fail {
            return Err(hearth_control::Error::Host("lost remote reply".into()));
        }
        if let Some(bin) = &self.shims {
            let previous = std::env::var_os("PATH").unwrap_or_default();
            let path = std::env::join_paths(
                std::iter::once(bin.clone()).chain(std::env::split_paths(&previous)),
            )
            .unwrap();
            let out = tokio::process::Command::new("/bin/sh")
                .args(["-c", script])
                .env("PATH", path)
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output()
                .await
                .expect("the stand-in guest shell starts");
            return Ok(Output {
                stdout: out.stdout,
                stderr: out.stderr,
                status: out.status.code(),
                ..Output::default()
            });
        }
        Ok(Output {
            stdout: self.reply.clone().into_bytes(),
            status: Some(0),
            ..Output::default()
        })
    }
}

fn target() -> SshTarget {
    SshTarget {
        addr: "127.0.0.1:1".parse().unwrap(),
        user: "fixture-person".into(),
        host_key: "unused".into(),
        certificate: "unused".into(),
    }
}

fn configured() -> ToolSetup {
    ToolSetup {
        desktop_driver: Some("hearth-desktop".into()),
        ..ToolSetup::default()
    }
}

async fn call(setup: &ToolSetup, transport: &Transport, tool: &str, args: Value) -> tools::Outcome {
    let (_keep, mut cancel) = watch::channel(false);
    tools::run_machine_tool_with(
        setup,
        transport,
        &target(),
        // A real directory: the stand-in guest runs the script's `cd`.
        transport
            .shims
            .as_deref()
            .and_then(|d| d.to_str())
            .unwrap_or("/work"),
        tool,
        &args,
        &mut cancel,
    )
    .await
}

fn spec(name: &str) -> tools::Spec {
    desktop::specs()
        .into_iter()
        .find(|s| s.name == name)
        .unwrap()
}

#[test]
fn acting_waits_for_a_person_in_ask_mode_and_is_never_replayed_looking_is_neither() {
    let act = spec(desktop::ACT);
    assert!(act.changes && act.machine);
    assert_eq!(act.replay_on_restart(), Replay::Never);
    assert!(
        tools::needs_approval(&act, "ask", &json!({})),
        "ask holds every desktop action"
    );
    for name in [desktop::LOOK, desktop::WAIT] {
        let s = spec(name);
        assert!(!s.changes, "{name}");
        assert_eq!(s.replay_on_restart(), Replay::Safe, "{name}");
        assert!(!tools::needs_approval(&s, "ask", &json!({})), "{name}");
    }
}

#[test]
fn agent_values_become_whole_driver_arguments() {
    let cases = [
        (
            desktop::LOOK,
            json!({"what": "find", "name": "Save; rm -rf ~", "app": "gedit"}),
            vec!["find", "Save; rm -rf ~", "--app", "gedit"],
        ),
        (
            desktop::LOOK,
            json!({"what": "get", "ref": "sab12:e3"}),
            vec!["get", "sab12:e3"],
        ),
        (
            desktop::ACT,
            json!({"action": "set_value", "ref": "sab12:e3", "text": "$(id)"}),
            vec!["act", "set-value", "sab12:e3", "--text", "$(id)"],
        ),
        (
            desktop::ACT,
            json!({"action": "click", "ref": "sab12:e3", "physical": true}),
            vec!["act", "click", "sab12:e3", "--physical"],
        ),
        (
            desktop::ACT,
            json!({"action": "launch", "command": ["gedit", "--new-window"], "wait_app": "gedit"}),
            vec![
                "launch",
                "--wait-app",
                "gedit",
                "--",
                "gedit",
                "--new-window",
            ],
        ),
        (
            desktop::ACT,
            json!({"action": "press", "keys": "ctrl+s"}),
            vec!["press", "ctrl+s"],
        ),
        (
            desktop::WAIT,
            json!({"text": "Saved", "timeout_ms": 5000}),
            vec!["wait", "--text", "Saved", "--timeout-ms", "5000"],
        ),
    ];
    for (tool, args, want) in cases {
        assert_eq!(desktop::argv(tool, &args).unwrap(), want, "{tool} {args}");
    }
}

#[test]
fn malformed_desktop_calls_are_refused_before_the_machine() {
    let cases = [
        (desktop::LOOK, json!({})),
        (desktop::LOOK, json!({"what": "screenshot"})),
        (desktop::LOOK, json!({"what": "find"})),
        (desktop::LOOK, json!({"what": "status", "extra": 1})),
        (desktop::ACT, json!({"action": "type", "ref": "sab12:e1"})),
        (desktop::ACT, json!({"action": "click"})),
        (desktop::ACT, json!({"action": "launch", "command": []})),
        (desktop::ACT, json!({"action": "launch", "command": [3]})),
        (
            desktop::ACT,
            json!({"action": "set_value", "ref": "s1:e1", "text": "a\u{0}b"}),
        ),
        (desktop::WAIT, json!({"window": "a", "text": "b"})),
        (desktop::WAIT, json!({"window": "a", "timeout_ms": 600000})),
    ];
    for (tool, args) in cases {
        assert!(desktop::argv(tool, &args).is_err(), "{tool} {args}");
    }
}

#[test]
fn only_an_action_that_never_reached_the_desktop_is_a_plain_error() {
    let ok = desktop::outcome(
        desktop::ACT,
        r#"{"ok":true,"data":{"delivery":"delivered"}}"#,
    );
    assert!(!ok.is_error && !ok.reconciliation_required);
    #[cfg(feature = "script-exec")]
    assert!(
        ok.script_output_json,
        "JSON tool output must retain its type"
    );
    let refused = desktop::outcome(
        desktop::ACT,
        r#"{"ok":false,"error":{"code":"STALE_REF","delivery":"not_delivered","retry":"safe"}}"#,
    );
    assert!(
        refused.is_error && !refused.reconciliation_required,
        "nothing was sent: {}",
        refused.text
    );
    let lost = desktop::outcome(
        desktop::ACT,
        r#"{"ok":false,"error":{"code":"ACTION_FAILED","delivery":"uncertain","retry":"unsafe"}}"#,
    );
    assert!(
        lost.reconciliation_required,
        "it may have clicked: {}",
        lost.text
    );
    assert!(
        desktop::outcome(desktop::ACT, "segfault").reconciliation_required,
        "no reply to an action is uncertain"
    );
    let look = desktop::outcome(desktop::LOOK, "garbage");
    assert!(
        look.is_error && !look.reconciliation_required,
        "a look changes nothing"
    );
}

/// A stand-in guest: `setsid` that just runs its command, and a
/// `hearth-desktop` that answers with the arguments it was given.
fn shims() -> TempDir {
    let dir = TempDir::new();
    for (name, body) in [
        (
            "setsid",
            "#!/bin/sh\nif [ \"$1\" = -w ]; then shift; fi\nexec \"$@\"\n",
        ),
        (
            "hearth-desktop",
            "#!/usr/bin/env python3\nimport json, sys\nprint(json.dumps({'ok': True, 'data': {'argv': sys.argv[1:]}}))\n",
        ),
    ] {
        let path = dir.0.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    dir
}

#[tokio::test]
async fn the_driver_gets_each_agent_value_as_one_argument_and_a_lost_action_is_uncertain() {
    let dir = shims();
    let transport = Transport {
        shims: Some(dir.0.clone()),
        ..Transport::default()
    };
    let text = "it's $(id) `id`; rm -rf ~ \"quoted\"";
    let outcome = call(
        &configured(),
        &transport,
        desktop::ACT,
        json!({"action": "set_value", "ref": "sab12:e3", "text": text}),
    )
    .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    let reply: Value = serde_json::from_str(&outcome.text).unwrap();
    assert_eq!(
        reply["data"]["argv"],
        json!(["act", "set-value", "sab12:e3", "--text", text])
    );

    let lost = Transport {
        fail: true,
        ..Transport::default()
    };
    let outcome = call(
        &configured(),
        &lost,
        desktop::ACT,
        json!({"action": "press", "keys": "Return"}),
    )
    .await;
    assert!(outcome.reconciliation_required, "{}", outcome.text);
    let outcome = call(
        &configured(),
        &lost,
        desktop::LOOK,
        json!({"what": "status"}),
    )
    .await;
    assert!(
        outcome.is_error && !outcome.reconciliation_required,
        "{}",
        outcome.text
    );
}

#[tokio::test]
async fn without_a_driver_nothing_reaches_the_machine() {
    let transport = Transport::default();
    let outcome = call(
        &ToolSetup::default(),
        &transport,
        desktop::LOOK,
        json!({"what": "status"}),
    )
    .await;
    assert_eq!(outcome.text, "no desktop driver is configured");
    assert!(transport.scripts.lock().unwrap().is_empty());
}

fn offered(w: &common::agent::World, request: usize) -> Vec<String> {
    w.chat.requests()[request].body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap().to_owned())
        .filter(|n| n.starts_with("desktop_"))
        .collect()
}

#[tokio::test]
async fn the_desktop_tools_are_offered_only_to_the_machine_owners_threads() {
    let w = world_desktop(
        vec![Reply::text("mine"), Reply::text("not mine")],
        LEASE,
        "/opt/hearth/bin/hearth-desktop",
    )
    .await;
    let owner = w.start("use the desktop", json!({})).await;
    w.settled(&owner).await;
    assert_eq!(
        offered(&w, 0),
        ["desktop_look", "desktop_act", "desktop_wait"]
    );

    w.grant("bob", "editor").await;
    let bob = w
        .start_as(&w.bob.clone(), "use alice's desktop", json!({}))
        .await;
    w.settled(&bob).await;
    assert!(
        offered(&w, 1).is_empty(),
        "the desktop runs as alice: bob's thread may not drive it"
    );
}

#[tokio::test]
async fn without_a_driver_no_thread_is_offered_the_desktop_tools() {
    let w = world(vec![Reply::text("ok")], LEASE).await;
    let id = w.start("use the desktop", json!({})).await;
    w.settled(&id).await;
    assert!(offered(&w, 0).is_empty());
}
