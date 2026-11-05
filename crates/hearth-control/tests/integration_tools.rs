//! The integration builtin uses only the admitted machine-command boundary.
mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use common::TempDir;
use common::agent::{world, world_integrated};
use hearth_control::sshexec::{Output, SshTarget};
use hearth_control::tools::{self, Class, MachineCommand, Replay, ToolSetup};
use hearth_testmodel::Reply;
use serde_json::{Value, json};
use tokio::sync::watch;

const LEASE: Duration = Duration::from_secs(30);

#[derive(Debug)]
struct Call {
    user: String,
    stdin: Option<Vec<u8>>,
    timeout: Duration,
}

#[derive(Default)]
struct Transport {
    calls: Mutex<Vec<Call>>,
    output: Output,
    fail: bool,
    mock_bin: Option<PathBuf>,
}

#[async_trait::async_trait]
impl MachineCommand for Transport {
    async fn run(
        &self,
        target: &SshTarget,
        script: &str,
        stdin: Option<Vec<u8>>,
        timeout: Duration,
        _cancel: &mut watch::Receiver<bool>,
    ) -> hearth_control::Result<Output> {
        self.calls.lock().unwrap().push(Call {
            user: target.user.clone(),
            stdin,
            timeout,
        });
        if let Some(bin) = &self.mock_bin {
            // Mock only the external guest. Execute the received shell script so
            // parsing/quoting is observable; the shim supplies no group isolation.
            let previous = std::env::var_os("PATH").unwrap_or_default();
            let path = std::env::join_paths(
                std::iter::once(bin.clone()).chain(std::env::split_paths(&previous)),
            )
            .unwrap();
            let output = tokio::process::Command::new("/bin/sh")
                .args(["-c", script])
                .env("PATH", path)
                .stdin(Stdio::null())
                .kill_on_drop(true)
                .output()
                .await
                .expect("mock guest shell must start");
            Ok(Output {
                stdout: output.stdout,
                stderr: output.stderr,
                status: output.status.code(),
                ..Output::default()
            })
        } else if self.fail {
            Err(hearth_control::Error::Host("lost remote reply".into()))
        } else {
            Ok(self.output.clone())
        }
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

fn setup() -> ToolSetup {
    ToolSetup {
        integration_factory: Some("node /operator/factory.mjs".into()),
        ..ToolSetup::default()
    }
}

fn valid_arguments() -> Value {
    json!({"artifact":"/approved/version","input":{"query":"fixture"}})
}

async fn run(setup: &ToolSetup, transport: &Transport, arguments: Value) -> tools::Outcome {
    let (_keep, mut cancel) = watch::channel(false);
    tools::run_machine_tool_with(
        setup,
        transport,
        &target(),
        "/workspace",
        "integration_run",
        &arguments,
        &mut cancel,
    )
    .await
}

#[test]
fn integration_call_requires_a_person_and_never_replays() {
    let spec = tools::integration_spec();
    assert_eq!(spec.name, "integration_run");
    assert_eq!(spec.class, Class::Outside);
    assert!(spec.changes);
    assert!(spec.machine);
    assert_eq!(spec.replay, Replay::Never);
    assert_eq!(spec.replay_on_restart(), Replay::Never);
    for mode in ["ask", "auto"] {
        assert!(tools::needs_approval(&spec, mode, &json!({})), "{mode}");
    }
}

#[test]
fn factory_command_is_operator_configuration_and_disabled_by_default() {
    assert!(ToolSetup::default().integration_factory.is_none());
    let configured: ToolSetup =
        toml::from_str("integration_factory = 'node /operator/factory.mjs'").unwrap();
    assert_eq!(
        configured.integration_factory.as_deref(),
        Some("node /operator/factory.mjs")
    );
}

#[tokio::test]
async fn integration_run_is_offered_only_with_a_factory() {
    for (w, offered) in [
        (world(vec![Reply::text("ok")], LEASE).await, false),
        (world_integrated(vec![Reply::text("ok")], LEASE).await, true),
    ] {
        let id = w.start("what can you do?", json!({})).await;
        w.settled(&id).await;
        let tools = w.chat.requests()[0].body["tools"].to_string();
        assert_eq!(
            tools.contains("\"integration_run\""),
            offered,
            "integration_run is offered only when the operator configured a factory: {tools}"
        );
    }
}

#[tokio::test]
async fn unconfigured_factory_refuses_before_machine_dispatch() {
    let transport = Transport::default();
    let outcome = run(&ToolSetup::default(), &transport, valid_arguments()).await;
    assert!(outcome.is_error);
    assert_eq!(outcome.text, "no integration factory is configured");
    assert!(!outcome.reconciliation_required);
    assert!(transport.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn malformed_or_oversized_agent_data_never_reaches_the_machine() {
    let transport = Transport::default();
    let too_many: serde_json::Map<String, Value> = (0..13)
        .map(|index| (format!("q{index}"), json!("x")))
        .collect();
    let too_many_bytes: serde_json::Map<String, Value> = (0..12)
        .map(|index| (format!("q{index}"), json!("字".repeat(1024))))
        .collect();
    let cases = [
        json!({"artifact":"relative/version","input":{}}),
        json!({"artifact":"/bad\0path","input":{}}),
        json!({"artifact":format!("/{}", "a".repeat(4096)),"input":{}}),
        json!({"artifact":"/approved/version","input":[]}),
        json!({"artifact":"/approved/version","input":{"query":3}}),
        json!({"artifact":"/approved/version","input":{"Query":"x"}}),
        json!({"artifact":"/approved/version","input":{"constructor":"x"}}),
        json!({"artifact":"/approved/version","input":{"query":"x".repeat(1025)}}),
        json!({"artifact":"/approved/version","input":too_many}),
        json!({"artifact":"/approved/version","input":too_many_bytes}),
        json!({"artifact":"/approved/version","input":{},"command":"agent-selected"}),
    ];
    for arguments in cases {
        let outcome = run(&setup(), &transport, arguments).await;
        assert!(outcome.is_error, "malformed arguments must fail");
        assert!(!outcome.reconciliation_required, "nothing was dispatched");
    }
    assert!(transport.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn approved_tool_call_uses_the_person_bound_transport_with_quoted_data() {
    let directory = TempDir::new();
    let shim = directory.0.join("setsid");
    std::fs::write(
        &shim,
        "#!/bin/sh\nif [ \"$1\" = -w ]; then shift; fi\nexec \"$@\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o700)).unwrap();
    let recorder = directory.0.join("record.py");
    std::fs::write(
        &recorder,
        "import json, sys\nprint(json.dumps({'argv': sys.argv[1:]}))\n",
    )
    .unwrap();
    let configured = ToolSetup {
        integration_factory: Some(format!("python3 {}", recorder.display())),
        ..ToolSetup::default()
    };
    let transport = Transport {
        mock_bin: Some(directory.0.clone()),
        ..Transport::default()
    };
    let artifact = "/approved/O'Reilly $(literal)/version";
    let input = json!({"query":"O'Reilly & $(echo data)\0"});
    let (_keep, mut cancel) = watch::channel(false);
    let outcome = tools::run_machine_tool_with(
        &configured,
        &transport,
        &target(),
        directory.0.to_str().unwrap(),
        "integration_run",
        &json!({"artifact":artifact,"input":input}),
        &mut cancel,
    )
    .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    #[cfg(feature = "script-exec")]
    assert!(
        outcome.script_output_json,
        "JSON tool output must retain its type"
    );
    let observed: Value = serde_json::from_str(&outcome.text).unwrap();
    let argv = observed["argv"].as_array().unwrap();
    assert_eq!(argv.len(), 5, "agent data must remain single arguments");
    assert_eq!(argv[0], "call");
    assert_eq!(argv[1], "--artifact");
    assert_eq!(
        argv[2], artifact,
        "apostrophe and command substitution remain data"
    );
    assert_eq!(argv[3], "--input");
    let decoded: Value = serde_json::from_str(argv[4].as_str().unwrap()).unwrap();
    assert_eq!(
        decoded, input,
        "JSON preserves apostrophe, $() and embedded NUL"
    );
    let calls = transport.calls.lock().unwrap();
    assert_eq!(calls.len(), 1, "one admitted machine call, no retry");
    assert_eq!(calls[0].user, "fixture-person");
    assert!(calls[0].stdin.is_none());
    assert_eq!(calls[0].timeout, Duration::from_secs(60));
}

#[tokio::test]
async fn interrupted_failed_or_invalid_machine_replies_preserve_dispatch_uncertainty() {
    for output in [
        Output::default(),
        Output {
            timed_out: true,
            ..Output::default()
        },
        Output {
            cancelled: true,
            ..Output::default()
        },
        Output {
            status: Some(1),
            stderr: b"{\"error\":{\"code\":\"CANCELLED\"}}".to_vec(),
            ..Output::default()
        },
        Output {
            status: Some(255),
            ..Output::default()
        },
        Output {
            status: Some(0),
            stdout: b"{}".to_vec(),
            dropped: 1,
            ..Output::default()
        },
        Output {
            status: Some(0),
            stdout: b"not JSON".to_vec(),
            ..Output::default()
        },
    ] {
        let cancelled = output.cancelled;
        let transport = Transport {
            output,
            ..Transport::default()
        };
        let outcome = run(&setup(), &transport, valid_arguments()).await;
        assert!(outcome.is_error, "{}", outcome.text);
        assert!(outcome.reconciliation_required, "{}", outcome.text);
        assert_eq!(outcome.cancelled, cancelled);
        assert!(outcome.text.contains("no automatic retry"));
        assert_eq!(transport.calls.lock().unwrap().len(), 1);
    }
}

#[tokio::test]
async fn lost_remote_reply_is_uncertain_and_not_retried() {
    let transport = Transport {
        fail: true,
        ..Transport::default()
    };
    let outcome = run(&setup(), &transport, valid_arguments()).await;
    assert!(outcome.reconciliation_required);
    assert!(outcome.text.contains("lost remote reply"));
    assert_eq!(transport.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn cancellation_already_requested_never_dispatches() {
    let transport = Transport::default();
    let (_keep, mut cancel) = watch::channel(true);
    let outcome = tools::run_machine_tool_with(
        &setup(),
        &transport,
        &target(),
        "/workspace",
        "integration_run",
        &valid_arguments(),
        &mut cancel,
    )
    .await;
    assert!(outcome.cancelled);
    assert!(outcome.is_error);
    assert!(!outcome.reconciliation_required);
    assert!(transport.calls.lock().unwrap().is_empty());
}
