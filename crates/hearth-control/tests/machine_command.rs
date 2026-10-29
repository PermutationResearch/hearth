//! Machine tools consume a transport seam; only the external machine is faked.
use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use hearth_control::Result;
use hearth_control::sshexec::{Output, SshTarget};
use hearth_control::tools::{MachineCommand, run_machine_tool};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::watch;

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
