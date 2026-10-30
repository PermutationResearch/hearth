#![cfg(target_os = "linux")]
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use uuid::Uuid;

struct Peer {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    root: PathBuf,
    workspace: PathBuf,
    binding: Value,
}
impl Peer {
    fn spawn() -> Self {
        let root =
            std::env::temp_dir().join(format!("hearth-guest-acp-fixture-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let workspace = root.join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let binding = json!({
            "person":Uuid::new_v4(), "machine":Uuid::new_v4(),
            "thread":Uuid::new_v4(), "run":Uuid::new_v4(), "epoch":1,
            "modelRoute":"synthetic-route", "policyDigest":format!("sha256:{}", "cd".repeat(32)),
        });
        let credential = root.join("launch.json");
        std::fs::write(
            &credential,
            serde_json::to_vec(&json!({
                "version":1, "provider":"synthetic", "binding":binding,
                "workspace":workspace, "stateDirectory":root.join("state"),
                "model":"native-fixture-model",
                "gateway":{"url":"http://127.0.0.1:1","token":"synthetic-only-never-used"},
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::set_permissions(&credential, std::fs::Permissions::from_mode(0o400)).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_hearth-guest-fixture"))
            .args(["--synthetic-acp", "--launch-credential"])
            .arg(&credential)
            .current_dir(&workspace)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        Self {
            input: child.stdin.take(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            root,
            workspace,
            binding,
        }
    }
    async fn send(&mut self, value: Value) {
        let mut bytes = serde_json::to_vec(&value).unwrap();
        bytes.push(b'\n');
        self.input
            .as_mut()
            .unwrap()
            .write_all(&bytes)
            .await
            .unwrap();
    }
    async fn receive(&mut self) -> Value {
        let mut bytes = Vec::new();
        let count = tokio::time::timeout(
            Duration::from_secs(2),
            (&mut self.output).take(65537).read_until(b'\n', &mut bytes),
        )
        .await
        .expect("fixture protocol deadline")
        .unwrap();
        assert!(
            count > 0 && count <= 65536 && bytes.last() == Some(&b'\n'),
            "bounded ACP frame absent"
        );
        serde_json::from_slice(&bytes).unwrap()
    }
    async fn ready(&mut self) -> String {
        self.send(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}})).await;
        let init = self.receive().await;
        assert_eq!(init["id"], 1);
        assert_eq!(init["result"]["protocolVersion"], 1);
        assert_eq!(init["result"]["agentCapabilities"]["loadSession"], false);
        self.send(json!({"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":self.workspace,"mcpServers":[]}})).await;
        let created = self.receive().await;
        assert_eq!(created["id"], 2);
        assert_eq!(created["result"]["_meta"]["hearth"], self.binding);
        created["result"]["sessionId"].as_str().unwrap().to_owned()
    }
    async fn permission(&mut self, session: &str) -> Value {
        self.send(json!({"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"sessionId":session,"prompt":[{"type":"text","text":"write"}]}})).await;
        let update = self.receive().await;
        assert_eq!(update["method"], "session/update");
        assert_eq!(update["params"]["sessionId"], session);
        assert_eq!(update["params"]["_meta"]["hearth"], self.binding);
        assert_eq!(
            update["params"]["update"]["sessionUpdate"],
            "agent_message_chunk"
        );
        let permission = self.receive().await;
        assert_eq!(permission["method"], "session/request_permission");
        assert_eq!(permission["params"]["sessionId"], session);
        assert_eq!(permission["params"]["_meta"]["hearth"], self.binding);
        assert_eq!(permission["params"]["options"][0]["kind"], "allow_once");
        assert_eq!(permission["params"]["options"][1]["kind"], "reject_once");
        assert!(
            !self.artifact().exists(),
            "effect happened before permission"
        );
        permission
    }
    fn artifact(&self) -> PathBuf {
        self.workspace.join("artifact.txt")
    }
    async fn finish(&mut self, success: bool) {
        self.input.take();
        let mut tail = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), self.output.read_to_end(&mut tail))
            .await
            .expect("fixture EOF must complete")
            .unwrap();
        assert!(
            tail.is_empty(),
            "unexpected protocol output after settlement"
        );
        let status = match tokio::time::timeout(Duration::from_secs(2), self.child.wait()).await {
            Ok(status) => status.unwrap(),
            Err(_) => {
                let _ = self.child.kill().await;
                let _ = self.child.wait().await;
                panic!("fixture join timed out")
            }
        };
        assert_eq!(status.success(), success);
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
        for _ in 0..100 {
            if self.child.try_wait().ok().flatten().is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn selected(id: Value, option: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"selected","optionId":option}}})
}

#[tokio::test]
async fn actual_stdio_emits_bound_callbacks_before_one_allowed_effect() {
    let mut peer = Peer::spawn();
    let session = peer.ready().await;
    let permission = peer.permission(&session).await;
    assert!(
        permission["params"]["toolCall"]["toolCallId"]
            .as_str()
            .unwrap()
            .starts_with(peer.binding["run"].as_str().unwrap())
    );
    peer.send(selected(permission["id"].clone(), "allow")).await;
    let result = peer.receive().await;
    assert_eq!(result["id"], 3);
    assert_eq!(result["result"]["stopReason"], "end_turn");
    assert_eq!(std::fs::read(peer.artifact()).unwrap(), b"qualified\n");
    peer.finish(true).await;
    assert_eq!(std::fs::read(peer.artifact()).unwrap(), b"qualified\n");
}
#[tokio::test]
async fn actual_stdio_deny_settles_without_writing() {
    let mut peer = Peer::spawn();
    let session = peer.ready().await;
    let permission = peer.permission(&session).await;
    peer.send(selected(permission["id"].clone(), "deny")).await;
    assert_eq!(peer.receive().await["result"]["stopReason"], "end_turn");
    assert!(!peer.artifact().exists());
    peer.finish(true).await;
    assert!(!peer.artifact().exists(), "effect appeared after join");
}
#[tokio::test]
async fn actual_stdio_cancel_fences_late_allow_without_writing() {
    let mut peer = Peer::spawn();
    let session = peer.ready().await;
    let permission = peer.permission(&session).await;
    peer.send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}}))
        .await;
    assert_eq!(peer.receive().await["result"]["stopReason"], "cancelled");
    peer.send(selected(permission["id"].clone(), "allow")).await;
    assert!(!peer.artifact().exists());
    peer.finish(true).await;
    assert!(!peer.artifact().exists(), "effect appeared after join");
}
#[tokio::test]
async fn actual_stdio_unknown_option_fails_closed() {
    let mut peer = Peer::spawn();
    let session = peer.ready().await;
    let permission = peer.permission(&session).await;
    peer.send(selected(permission["id"].clone(), "allow_always"))
        .await;
    assert!(!peer.artifact().exists());
    peer.finish(false).await;
    assert!(
        !peer.artifact().exists(),
        "effect appeared after refusal and join"
    );
}
#[tokio::test]
async fn actual_stdio_wrong_session_fails_closed() {
    let mut peer = Peer::spawn();
    peer.ready().await;
    peer.send(json!({"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"sessionId":"wrong","prompt":[{"type":"text","text":"write"}]}})).await;
    assert!(!peer.artifact().exists());
    peer.finish(false).await;
    assert!(
        !peer.artifact().exists(),
        "effect appeared after refusal and join"
    );
}
#[tokio::test]
async fn actual_stdio_oversized_frame_fails_closed() {
    let mut peer = Peer::spawn();
    peer.ready().await;
    let bytes = vec![b'x'; 65537];
    let _ = peer.input.as_mut().unwrap().write_all(&bytes).await;
    assert!(!peer.artifact().exists());
    peer.finish(false).await;
    assert!(
        !peer.artifact().exists(),
        "effect appeared after refusal and join"
    );
}
#[tokio::test]
async fn actual_stdio_eof_joins_with_pending_permission_and_no_effect() {
    let mut peer = Peer::spawn();
    let session = peer.ready().await;
    peer.permission(&session).await;
    assert!(!peer.artifact().exists());
    peer.finish(true).await;
    assert!(!peer.artifact().exists(), "effect appeared after join");
}
