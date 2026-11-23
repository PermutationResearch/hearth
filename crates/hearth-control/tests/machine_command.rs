//! Machine tools consume a transport seam; only the external machine is faked.
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use hearth_control::Result;
use hearth_control::sshexec::{Output, SshTarget};
use hearth_control::tools::{MachineCommand, Permit, run_machine_tool};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

/// These tests run a tool directly, with no thread or call behind it: the
/// test stands for the person, as a person's own command does.
fn permit() -> Permit {
    Permit::persons_own("test".to_owned())
}

struct Transport {
    replies: Mutex<VecDeque<Output>>,
    inputs: Mutex<Vec<Option<Vec<u8>>>>,
}
impl Transport {
    fn new(replies: impl IntoIterator<Item = Output>) -> Self {
        Self {
            replies: Mutex::new(replies.into_iter().collect()),
            inputs: Mutex::new(Vec::new()),
        }
    }
}
#[async_trait::async_trait]
impl MachineCommand for Transport {
    async fn run(
        &self,
        _target: &SshTarget,
        _script: &str,
        stdin: Option<Vec<u8>>,
        _timeout: Duration,
        _cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        self.inputs.lock().unwrap().push(stdin);
        Ok(self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("machine reply"))
    }
}
fn target() -> SshTarget {
    SshTarget {
        addr: "127.0.0.1:1".parse().unwrap(),
        user: "fixture".into(),
        host_key: "not-an-ssh-key".into(),
        certificate: "not-an-ssh-certificate".into(),
    }
}
#[tokio::test]
async fn read_file_uses_the_admitted_transport_without_opening_an_ssh_connection() {
    let transport = Transport::new([Output {
        stdout: b"worker file\n".to_vec(),
        status: Some(0),
        ..Output::default()
    }]);
    let (_send, mut cancel) = watch::channel(false);
    let outcome = run_machine_tool(
        &permit(),
        &transport,
        &target(),
        "/workspace",
        "read_file",
        &json!({"path":"file.txt"}),
        &mut cancel,
    )
    .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    // read_file anchors each line as `N:hash text`; the hash is the first
    // 3 bytes of the line's SHA-256 (docs/plans/hashline-edits.md).
    let hash = Sha256::digest(b"worker file");
    let anchor = format!("1:{:02x}{:02x}{:02x}", hash[0], hash[1], hash[2]);
    assert_eq!(outcome.text, format!("{anchor} worker file"));
}
#[tokio::test]
async fn write_file_preserves_binary_utf8_input_and_reports_the_transport_receipt() {
    let content = "hello\0héarth\n";
    let digest = Sha256::digest(content.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let transport = Transport::new([Output {
        stdout: format!("hearth-change - {digest}\n").into_bytes(),
        status: Some(0),
        ..Output::default()
    }]);
    let (_send, mut cancel) = watch::channel(false);
    let outcome = run_machine_tool(
        &permit(),
        &transport,
        &target(),
        "/workspace",
        "write_file",
        &json!({"path":"file.txt","content":content}),
        &mut cancel,
    )
    .await;
    assert!(!outcome.is_error, "{}", outcome.text);
    assert_eq!(outcome.changes.len(), 1);
    assert_eq!(outcome.changes[0].path, "file.txt");
    assert_eq!(outcome.changes[0].after_sha256, digest);
    assert_eq!(
        transport.inputs.lock().unwrap()[0].as_deref(),
        Some(content.as_bytes())
    );
}
#[tokio::test]
async fn an_interrupted_transport_cannot_report_a_successful_write() {
    let transport = Transport::new([Output {
        timed_out: true,
        ..Output::default()
    }]);
    let (_send, mut cancel) = watch::channel(false);
    let outcome = run_machine_tool(
        &permit(),
        &transport,
        &target(),
        "/workspace",
        "write_file",
        &json!({"path":"file.txt","content":"changed"}),
        &mut cancel,
    )
    .await;
    assert!(outcome.is_error, "interrupted write must fail");
    assert!(
        outcome.reconciliation_required,
        "interrupted write must retain uncertainty"
    );
}

#[tokio::test]
async fn incomplete_helper_results_cannot_be_accepted_as_success() {
    for (name, args) in [
        (
            "lsp_find",
            json!({"path":"main.rs","line":1,"symbol":"x","kind":"definition"}),
        ),
        (
            "debug",
            json!({"program":"./app","breakpoints":[{"path":"main.rs","line":1}]}),
        ),
    ] {
        for (status, timed_out, dropped) in [
            (None, true, 0),
            (Some(1), false, 0),
            (Some(127), false, 0),
            (Some(0), false, 1),
            (None, false, 0),
        ] {
            let transport = Transport::new([Output {
                stdout: b"{\"ok\":true,\"places\":[],\"stops\":[]}\n".to_vec(),
                status,
                timed_out,
                dropped,
                group_started: true,
                ..Output::default()
            }]);
            let (_send, mut cancel) = watch::channel(false);
            let outcome = run_machine_tool(
                &permit(),
                &transport,
                &target(),
                "/workspace",
                name,
                &args,
                &mut cancel,
            )
            .await;
            assert!(
                outcome.is_error,
                "{name}: status={status:?}, timeout={timed_out}, dropped={dropped}"
            );
            if name == "debug" {
                assert!(
                    outcome.reconciliation_required,
                    "debug may have affected the program"
                );
            }
        }
    }
}

/// The debug helper prints its answer and then kills its own process group,
/// so `setsid -w` reports 9 for a session that finished. Only that status
/// counts as finished for it: a 0 means the group kill never ran. The
/// language server helper exits normally, so a 9 from it is a kill.
#[tokio::test]
async fn a_debug_session_finishes_by_killing_its_own_group() {
    let debug = json!({"program":"./app","breakpoints":[{"path":"main.rs","line":1}]});
    let find = json!({"path":"main.rs","line":1,"symbol":"x","kind":"definition"});
    for (name, args, status, finished) in [
        ("debug", &debug, Some(9), true),
        ("debug", &debug, Some(0), false),
        ("lsp_find", &find, Some(9), false),
    ] {
        let transport = Transport::new([Output {
            stdout: b"{\"ok\":true,\"places\":[],\"stops\":[],\"ended\":\"program exited\"}\n"
                .to_vec(),
            status,
            group_started: true,
            ..Output::default()
        }]);
        let (_send, mut cancel) = watch::channel(false);
        let outcome = run_machine_tool(
            &permit(),
            &transport,
            &target(),
            "/workspace",
            name,
            args,
            &mut cancel,
        )
        .await;
        assert_eq!(
            !outcome.is_error, finished,
            "{name} ending with {status:?}: {}",
            outcome.text
        );
    }
}

#[tokio::test]
async fn successful_helper_result_is_accepted() {
    let transport = Transport::new([Output {
        stdout: b"{\"ok\":true,\"places\":[]}\n".to_vec(),
        status: Some(0),
        ..Output::default()
    }]);
    let (_send, mut cancel) = watch::channel(false);
    let outcome = run_machine_tool(
        &permit(),
        &transport,
        &target(),
        "/workspace",
        "lsp_find",
        &json!({"path":"main.rs","line":1,"symbol":"x","kind":"definition"}),
        &mut cancel,
    )
    .await;
    assert!(!outcome.is_error, "{}", outcome.text);
}

#[tokio::test]
async fn cancelled_debugger_reports_uncertain_effects() {
    let transport = Transport::new([Output {
        cancelled: true,
        group_started: true,
        ..Output::default()
    }]);
    let (_send, mut cancel) = watch::channel(false);
    let outcome = run_machine_tool(
        &permit(),
        &transport,
        &target(),
        "/workspace",
        "debug",
        &json!({"program":"./app","breakpoints":[{"path":"main.rs","line":1}]}),
        &mut cancel,
    )
    .await;
    assert!(outcome.cancelled);
    assert!(outcome.reconciliation_required);
}

#[tokio::test]
async fn rename_requires_reconciliation_when_a_successful_write_has_no_receipt() {
    let old = b"old";
    let digest = format!("{:x}", Sha256::digest(old));
    let reply = json!({"ok":true,"files":[{"path":"main.rs","sha256":digest,
        "edits":[{"start":0,"end":3,"new_text":"new"}]}]});
    let transport = Transport::new([
        Output {
            stdout: format!("{reply}\n").into_bytes(),
            status: Some(0),
            ..Output::default()
        },
        Output {
            stdout: old.to_vec(),
            status: Some(0),
            ..Output::default()
        },
        Output {
            stdout: Vec::new(),
            status: Some(0),
            ..Output::default()
        },
    ]);
    let (_send, mut cancel) = watch::channel(false);
    let outcome = run_machine_tool(
        &permit(),
        &transport,
        &target(),
        "/workspace",
        "lsp_rename",
        &json!({"path":"main.rs","line":1,"symbol":"old","new_name":"new"}),
        &mut cancel,
    )
    .await;
    assert!(outcome.is_error);
    assert!(outcome.reconciliation_required, "{}", outcome.text);
    assert!(outcome.text.contains("main.rs"));
}

#[tokio::test]
async fn unverified_write_hashes_require_reconciliation() {
    let actual = format!("{:x}", Sha256::digest(b"new"));
    for receipt in [
        format!("hearth-change bad {actual}\n"),
        format!("hearth-change - {actual} extra\n"),
        format!("hearth-change - {}\n", "0".repeat(64)),
    ] {
        let transport = Transport::new([Output {
            stdout: receipt.into_bytes(),
            status: Some(0),
            ..Output::default()
        }]);
        let (_send, mut cancel) = watch::channel(false);
        let outcome = run_machine_tool(
            &permit(),
            &transport,
            &target(),
            "/workspace",
            "write_file",
            &json!({"path":"main.rs","content":"new"}),
            &mut cancel,
        )
        .await;
        assert!(
            outcome.is_error && outcome.reconciliation_required,
            "{}",
            outcome.text
        );
    }
}
