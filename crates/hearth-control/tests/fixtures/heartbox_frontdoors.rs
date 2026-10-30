//! Compose the built CLI/MCP process with the real authenticated HTTP router.
//! Native lifecycle is FakeSys and guest execution is the explicitly scripted boundary.
use super::{Fixture, STANDARD, WAIT, output, with_fixture};
use crate::common::TempDir;
use base64::Engine;
use futures_util::FutureExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;
use uuid::Uuid;

fn executable() -> PathBuf {
    std::env::var_os("HEARTH_TEST_CLI_BIN")
        .map(PathBuf::from)
        .expect("set HEARTH_TEST_CLI_BIN to the matching built hearth binary")
}

fn config(root: &Path, server: &str, token: &str) {
    std::fs::create_dir_all(root.join("hearth")).unwrap();
    std::fs::write(root.join("hearth/session.json"),json!({"server":server,"token":token,"expires_at_unix":i64::MAX,"email":"alice@example.test"}).to_string()).unwrap();
}

fn capture<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    pipe: R,
) -> tokio::task::JoinHandle<std::io::Result<Vec<u8>>> {
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        const LIMIT: u64 = 8 * 1024 * 1024;
        let mut bytes = Vec::new();
        pipe.take(LIMIT + 1).read_to_end(&mut bytes).await?;
        if bytes.len() > LIMIT as usize {
            return Err(std::io::Error::other("CLI capture exceeds 8 MiB"));
        }
        Ok(bytes)
    })
}
async fn cli(root: &Path, args: &[&str]) -> std::process::Output {
    let mut child = Command::new(executable())
        .env("XDG_CONFIG_HOME", root)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let stdout = capture(child.stdout.take().unwrap());
    let stderr = capture(child.stderr.take().unwrap());
    // Only the wait future borrows the child; it is dropped before timeout cleanup.
    let waited = { tokio::time::timeout(Duration::from_secs(20), child.wait()).await };
    if !matches!(&waited, Ok(Ok(_))) {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    let (stdout, stderr) = tokio::join!(stdout, stderr);
    let stdout = stdout
        .expect("join CLI stdout reader")
        .expect("capture CLI stdout");
    let stderr = stderr
        .expect("join CLI stderr reader")
        .expect("capture CLI stderr");
    let status = waited
        .expect("CLI did not finish within its test bound")
        .expect("wait for CLI child");
    std::process::Output {
        status,
        stdout,
        stderr,
    }
}

fn value(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "CLI JSON {e}: {} / {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}
async fn cli_status(root: &Path, id: &str, operation: Option<&str>, expected: &str) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let mut argv = vec!["heartbox", "status", id, "--json"];
        if let Some(op) = operation {
            argv.extend(["--command", op]);
        }
        // Do not wrap this future in an outer timeout: cli owns and joins its child.
        let output = cli(root, &argv).await;
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value = value(&output);
        if value["state"] == expected {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "CLI state did not settle: {value}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn collection(f: &Fixture, bytes: &[u8]) {
    f.host.returns(output(json!({"archive_base64":STANDARD.encode(bytes),"sha256":format!("{:x}",Sha256::digest(bytes)),"manifest":[{"path":"result.bin","bytes":3}]}).to_string().into_bytes(),Vec::new(),0));
}

async fn served(f: &Fixture, scenario: impl std::ops::AsyncFnOnce(String)) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = format!("http://{}", listener.local_addr().unwrap());
    let router = f.h.router.clone();
    let (stop, stopped) = oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap()
    });
    let result = AssertUnwindSafe(scenario(server)).catch_unwind().await;
    let _ = stop.send(());
    task.await.unwrap();
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}

fn repository(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    std::fs::write(repo.join("main.txt"), "initial\n").unwrap();
    for args in [
        vec!["init", "--quiet", "--template="],
        vec!["add", "--", "main.txt"],
        vec!["commit", "-qm", "seed"],
    ] {
        let git = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
            ])
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .args(args)
            .output()
            .unwrap();
        assert!(
            git.status.success(),
            "{}",
            String::from_utf8_lossy(&git.stderr)
        );
    }
    repo
}

#[tokio::test]
#[ignore = "needs matching HEARTH_TEST_CLI_BIN; execute explicitly after building hearth"]
async fn actual_cli_process_uses_the_real_http_session_and_artifact_lifecycle() {
    with_fixture(async |f| {
        served(f, async |server| {
            let directory = TempDir::new();
            let root = directory.0.canonicalize().unwrap();
            config(&root, &server, &f.token);
            let repo = repository(&root);
            let id = Uuid::new_v4().to_string();
            let created = cli(
                &root,
                &[
                    "heartbox",
                    "create",
                    "hb-runtime",
                    "--repo",
                    repo.to_str().unwrap(),
                    "--id",
                    &id,
                    "--json",
                ],
            )
            .await;
            assert!(
                created.status.success(),
                "{}",
                String::from_utf8_lossy(&created.stderr)
            );
            assert_eq!(value(&created)["state"], "ready");
            f.host
                .returns(output(vec![0, 0xff], b"intentional exit\n".to_vec(), 7));
            let executed = cli(&root, &["heartbox", "exec", &id, "--json", "--", "false"]).await;
            assert!(!executed.status.success());
            assert_eq!(value(&executed)["exit_code"], 7);
            let bytes = vec![0xff, 0, 1];
            std::fs::write(root.join("result.bin"), &bytes).unwrap();
            f.host.returns(output(b"written\n".to_vec(), Vec::new(), 0));
            assert!(
                cli(
                    &root,
                    &[
                        "heartbox",
                        "write",
                        &id,
                        "result.bin",
                        "--file",
                        root.join("result.bin").to_str().unwrap()
                    ]
                )
                .await
                .status
                .success()
            );
            f.host.returns(output(
                json!({"content_base64":STANDARD.encode(&bytes)})
                    .to_string()
                    .into_bytes(),
                Vec::new(),
                0,
            ));
            let read = cli(&root, &["heartbox", "read", &id, "result.bin"]).await;
            assert!(read.status.success());
            let captured: Value = serde_json::from_slice(
                &STANDARD
                    .decode(value(&read)["stdout_base64"].as_str().unwrap())
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(
                STANDARD
                    .decode(captured["content_base64"].as_str().unwrap())
                    .unwrap(),
                bytes
            );
            f.host
                .returns(output(b"result.bin\n".to_vec(), Vec::new(), 0));
            assert!(
                cli(&root, &["heartbox", "diff", &id])
                    .await
                    .status
                    .success()
            );
            let archive = b"retained software fixture archive";
            collection(f, archive);
            let collected = cli(&root, &["heartbox", "collect", &id]).await;
            assert!(collected.status.success());
            let artifact = value(&collected)["artifact_id"]
                .as_str()
                .unwrap()
                .to_owned();
            assert!(
                cli(&root, &["heartbox", "destroy", &id])
                    .await
                    .status
                    .success()
            );
            cli_status(&root, &id, None, "destroyed").await;
            let destination = root.join("collected.tar.gz");
            assert!(
                cli(
                    &root,
                    &[
                        "heartbox",
                        "artifact",
                        &id,
                        &artifact,
                        "--output",
                        destination.to_str().unwrap()
                    ]
                )
                .await
                .status
                .success()
            );
            assert_eq!(std::fs::read(destination).unwrap(), archive);
        })
        .await;
    })
    .await;
}

struct Mcp {
    child: Child,
    input: Option<tokio::process::ChildStdin>,
    output: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    sequence: u32,
}
impl Mcp {
    async fn new(root: &Path) -> Self {
        let mut child = Command::new(executable())
            .env("XDG_CONFIG_HOME", root)
            .args(["heartbox", "mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            child,
            input,
            output,
            sequence: 0,
        }
    }
    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.sequence += 1;
        let id = self.sequence;
        let value = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        self.input
            .as_mut()
            .unwrap()
            .write_all(format!("{value}\n").as_bytes())
            .await
            .unwrap();
        let line = tokio::time::timeout(WAIT, self.output.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], id);
        assert!(response.get("error").is_none(), "{response}");
        response["result"].clone()
    }
    async fn tool(&mut self, name: &str, args: Value) -> Value {
        let result = self
            .request("tools/call", json!({"name":name,"arguments":args}))
            .await;
        assert_ne!(result["isError"], true, "{result}");
        result["structuredContent"].clone()
    }
    async fn status(&mut self, id: &str, operation: Option<&str>, state: &str) -> Value {
        tokio::time::timeout(WAIT, async {
            loop {
                let mut args = json!({"session_id":id});
                if let Some(op) = operation {
                    args["operation_id"] = json!(op);
                }
                let value = self.tool("heartbox_status", args).await;
                if value["state"] == state {
                    return value;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap()
    }
    async fn close(mut self) {
        drop(self.input.take());
        let exited = tokio::time::timeout(WAIT, self.child.wait()).await;
        if exited.is_err() {
            let _ = self.child.kill().await;
            let _ = self.child.wait().await;
        }
        assert!(exited.unwrap().unwrap().success());
    }
}

#[tokio::test]
#[ignore = "needs matching HEARTH_TEST_CLI_BIN; execute explicitly after building hearth"]
async fn actual_mcp_process_uses_the_real_http_session_and_artifact_lifecycle() {
    with_fixture(async|f| {served(f,async|server|{
        let directory=TempDir::new();let root=directory.0.canonicalize().unwrap();config(&root,&server,&f.token);
        let mut mcp=Mcp::new(&root).await;
        let result=AssertUnwindSafe(async {
            mcp.request("initialize",json!({"protocolVersion":"2025-11-25"})).await;
            mcp.input.as_mut().unwrap().write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n").await.unwrap();
            let repo=repository(&root);let id=Uuid::new_v4().to_string();
            let created=mcp.tool("heartbox_create",json!({"id":id,"team":"hb-runtime","repo":repo})).await;assert_eq!(created["id"],id);mcp.status(&id,None,"ready").await;
            let op=Uuid::new_v4().to_string();f.host.returns(output(vec![0xff],b"intentional exit".to_vec(),7));
            mcp.tool("heartbox_exec",json!({"session_id":id,"id":op,"argv":["false"]})).await;let done=mcp.status(&id,Some(&op),"completed").await;assert_eq!(done["exit_code"],7);
            let bytes=vec![0,0xfe];let write=Uuid::new_v4().to_string();f.host.returns(output(b"written".to_vec(),Vec::new(),0));mcp.tool("heartbox_write_file",json!({"session_id":id,"id":write,"path":"result.bin","content_base64":STANDARD.encode(&bytes)})).await;mcp.status(&id,Some(&write),"completed").await;
            let read=Uuid::new_v4().to_string();f.host.returns(output(json!({"content_base64":STANDARD.encode(&bytes)}).to_string().into_bytes(),Vec::new(),0));mcp.tool("heartbox_read_file",json!({"session_id":id,"id":read,"path":"result.bin"})).await;let read=mcp.status(&id,Some(&read),"completed").await;let captured:Value=serde_json::from_slice(&STANDARD.decode(read["stdout_base64"].as_str().unwrap()).unwrap()).unwrap();assert_eq!(STANDARD.decode(captured["content_base64"].as_str().unwrap()).unwrap(),bytes);
            let diff=Uuid::new_v4().to_string();f.host.returns(output(b"result.bin".to_vec(),Vec::new(),0));mcp.tool("heartbox_diff",json!({"session_id":id,"id":diff})).await;mcp.status(&id,Some(&diff),"completed").await;
            let collect=Uuid::new_v4().to_string();let archive=b"MCP retained archive";collection(f,archive);mcp.tool("heartbox_collect",json!({"session_id":id,"id":collect})).await;let collected=mcp.status(&id,Some(&collect),"completed").await;let artifact=collected["artifact_id"].as_str().unwrap();
            mcp.tool("heartbox_destroy",json!({"session_id":id})).await;mcp.status(&id,None,"destroyed").await;
            let chunk=mcp.tool("heartbox_artifact",json!({"session_id":id,"artifact_id":artifact})).await;assert_eq!(STANDARD.decode(chunk["data_base64"].as_str().unwrap()).unwrap(),archive);
        }).catch_unwind().await;
        mcp.close().await;if let Err(error)=result{std::panic::resume_unwind(error);}
    }).await;}).await;
}
