//! Actual HTTP plus CLI/MCP process journeys over selected review and verified import/undo.
use super::fixture::{Fixture, with_fixture};
use super::support;
use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::FutureExt;
use serde_json::{Value, json};
use std::ops::AsyncFnOnce;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::oneshot;
use uuid::Uuid;
const WAIT: Duration = Duration::from_secs(40);

async fn http_settled(f: &Fixture, path: &str) -> Value {
    tokio::time::timeout(WAIT, async {
        loop {
            let (status, body, _) = f.h.call("GET", path, Some(&f.token), None).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            if !matches!(
                body["state"].as_str(),
                Some("queued" | "running" | "preparing" | "verified" | "reconciling")
            ) {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("HTTP selected operation did not settle")
}
#[tokio::test]
async fn real_http_review_download_verified_import_and_reverse_journey() {
    with_fixture("true", async |f| {
        let bytes = b"formatter result\n";
        std::fs::write(f.db.world.worker.join("selected.txt"), bytes).unwrap();
        let base = format!("/api/v1/heartboxes/{}", f.db.session.id);
        let review = Uuid::new_v4();
        let (status, _, _) =
            f.h.call(
                "POST",
                &format!("{base}/reviews"),
                None,
                Some(json!({"id":review,"paths":["selected.txt"]})),
            )
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        let (status, body, _) =
            f.h.call(
                "POST",
                &format!("{base}/reviews"),
                Some(&f.token),
                Some(json!({"id":review,"paths":["selected.txt"]})),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(
            http_settled(f, &format!("{base}/commands/{review}")).await["state"],
            "completed"
        );
        let (status, metadata, _) =
            f.h.call(
                "GET",
                &format!("{base}/reviews/{review}"),
                Some(&f.token),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{metadata}");
        assert_eq!(metadata["files"][0]["status"], "modified");
        let (status, chunk, _) =
            f.h.call(
                "GET",
                &format!(
                    "{base}/reviews/{review}/file?path=selected.txt&side=after&offset=0&limit=1024"
                ),
                Some(&f.token),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{chunk}");
        assert_eq!(
            STANDARD
                .decode(chunk["data_base64"].as_str().unwrap())
                .unwrap(),
            bytes
        );
        let (status, _, _) =
            f.h.call(
                "GET",
                &format!("{base}/reviews/{review}"),
                Some(&f.bob),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let id = Uuid::new_v4();
        let (status, _, _) =
            f.h.call(
                "POST",
                &format!("{base}/reviews/{review}/import"),
                Some(&f.bob),
                Some(json!({"id":id,"project":"fixture"})),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) =
            f.h.call(
                "POST",
                &format!("{base}/reviews/{review}/import"),
                Some(&f.token),
                Some(json!({"id":id,"project":"fixture","verification":"true"})),
            )
            .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "caller cannot supply a verification bypass"
        );
        // A person's CLI token is sent to the review page (decisions-need-a-browser.md).
        let (status, body, _) =
            f.h.call_cli(
                "POST",
                &format!("{base}/reviews/{review}/import"),
                Some(&f.token),
                Some(json!({"id":id,"project":"fixture","manifest_sha256":metadata["manifest_sha256"]})),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert!(body.to_string().contains(&format!("/heartboxes/{}/reviews/{review}", f.db.session.id)), "{body}");
        let (status, body, _) =
            f.h.call(
                "POST",
                &format!("{base}/reviews/{review}/import"),
                Some(&f.token),
                Some(json!({"id":id,"project":"fixture","manifest_sha256":"0".repeat(64)})),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "a hash other than the review's: {body}");
        let (status, body, _) =
            f.h.call(
                "POST",
                &format!("{base}/reviews/{review}/import"),
                Some(&f.token),
                Some(json!({"id":id,"project":"fixture","manifest_sha256":metadata["manifest_sha256"]})),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(
            http_settled(f, &format!("{base}/publications/{id}")).await["state"],
            "published"
        );
        assert_eq!(
            std::fs::read(f.db.world.canonical.join("selected.txt")).unwrap(),
            bytes
        );
        let reverse = Uuid::new_v4();
        let (status, body, _) =
            f.h.call(
                "POST",
                &format!("{base}/publications/{id}/undo"),
                Some(&f.token),
                Some(json!({"id":reverse})),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(
            http_settled(f, &format!("{base}/publications/{reverse}")).await["state"],
            "published"
        );
        assert_eq!(
            std::fs::read(f.db.world.canonical.join("selected.txt")).unwrap(),
            b"seed\n"
        );
    })
    .await;
}

/// Import as the person in their browser, naming the manifest hash the review page shows,
/// and wait until it is published.
async fn browser_import(
    f: &Fixture,
    session: &str,
    review: &str,
    publication: &str,
    manifest: &Value,
) {
    let base = format!("/api/v1/heartboxes/{session}");
    let (status, body, _) =
        f.h.call(
            "POST",
            &format!("{base}/reviews/{review}/import"),
            Some(&f.token),
            Some(json!({"id":publication,"project":"fixture","manifest_sha256":manifest})),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(
        http_settled(f, &format!("{base}/publications/{publication}")).await["state"],
        "published"
    );
}
fn executable() -> PathBuf {
    std::env::var_os("HEARTH_TEST_CLI_BIN")
        .map(PathBuf::from)
        .expect("set HEARTH_TEST_CLI_BIN to the current hearth binary")
}
fn config(root: &Path, server: &str, token: &str) {
    std::fs::create_dir_all(root.join("hearth")).unwrap();
    std::fs::write(root.join("hearth/session.json"),json!({"server":server,"token":token,"expires_at_unix":i64::MAX,"email":"alice@example.test"}).to_string()).unwrap();
}
async fn served(f: &Fixture, scenario: impl AsyncFnOnce(String)) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let router = f.h.router.clone();
    let (stop, stopped) = oneshot::channel::<()>();
    let mut server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap()
    });
    let result = AssertUnwindSafe(scenario(url)).catch_unwind().await;
    let _ = stop.send(());
    if tokio::time::timeout(Duration::from_secs(10), &mut server)
        .await
        .is_err()
    {
        server.abort();
        let _ = server.await;
        panic!("fixture HTTP server did not join");
    }
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
fn reader(
    pipe: impl tokio::io::AsyncRead + Unpin + Send + 'static,
) -> tokio::task::JoinHandle<std::io::Result<Vec<u8>>> {
    tokio::spawn(async move {
        let mut b = Vec::new();
        pipe.take(8 * 1024 * 1024 + 1).read_to_end(&mut b).await?;
        if b.len() > 8 * 1024 * 1024 {
            return Err(std::io::Error::other("client capture bound"));
        }
        Ok(b)
    })
}
async fn cli(root: &Path, args: &[&str]) -> Value {
    let (status, out, err) = run_cli(root, args).await;
    assert!(status.success(), "CLI: {}", String::from_utf8_lossy(&err));
    serde_json::from_slice(&out).unwrap()
}
/// A CLI command that must fail; its standard error.
async fn cli_refused(root: &Path, args: &[&str]) -> String {
    let (status, _, err) = run_cli(root, args).await;
    assert!(!status.success(), "the CLI was expected to refuse {args:?}");
    String::from_utf8_lossy(&err).into_owned()
}
async fn run_cli(root: &Path, args: &[&str]) -> (std::process::ExitStatus, Vec<u8>, Vec<u8>) {
    let mut child = Command::new(executable())
        .env("XDG_CONFIG_HOME", root)
        .env("XDG_STATE_HOME", root.join("state"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let out = reader(child.stdout.take().unwrap());
    let err = reader(child.stderr.take().unwrap());
    let waited = { tokio::time::timeout(WAIT, child.wait()).await };
    if !matches!(&waited, Ok(Ok(_))) {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    let (out, err) = tokio::join!(out, err);
    let out = out.unwrap().unwrap();
    let err = err.unwrap().unwrap();
    let status = waited.unwrap().unwrap();
    (status, out, err)
}
#[tokio::test]
#[ignore = "needs matching HEARTH_TEST_CLI_BIN; run explicitly after building CLI"]
async fn actual_cli_selected_review_export_local_undo_import_and_verified_reverse() {
    with_fixture("true", async |f| {
        served(f, async |server| {
            let directory = super::common::TempDir::new();
            let root = directory.0.canonicalize().unwrap();
            config(&root, &server, &f.token);
            let bytes = [0, 255, 1];
            std::fs::write(f.db.world.worker.join("selected.txt"), bytes).unwrap();
            let session = f.db.session.id.to_string();
            let review = Uuid::new_v4().to_string();
            let metadata = cli(
                &root,
                &[
                    "heartbox",
                    "review",
                    &session,
                    "--path",
                    "selected.txt",
                    "--id",
                    &review,
                    "--json",
                ],
            )
            .await;
            assert_eq!(metadata["id"], review);
            let output = root.join("selected.bin");
            std::fs::write(&output, b"local before image").unwrap();
            let export = Uuid::new_v4().to_string();
            cli(
                &root,
                &[
                    "heartbox",
                    "export",
                    &session,
                    &review,
                    "--path",
                    "selected.txt",
                    "--side",
                    "after",
                    "--output",
                    output.to_str().unwrap(),
                    "--replace",
                    "--id",
                    &export,
                    "--json",
                ],
            )
            .await;
            assert_eq!(std::fs::read(&output).unwrap(), bytes);
            cli(&root, &["heartbox", "undo-export", &export, "--json"]).await;
            assert_eq!(std::fs::read(&output).unwrap(), b"local before image");
            let publication = Uuid::new_v4().to_string();
            let refused = cli_refused(
                &root,
                &[
                    "heartbox",
                    "import",
                    &session,
                    &review,
                    "--project",
                    "fixture",
                    "--id",
                    &publication,
                    "--json",
                ],
            )
            .await;
            assert!(
                refused.contains("needs a browser")
                    && refused.contains(&format!("/heartboxes/{session}/reviews/{review}")),
                "{refused}"
            );
            browser_import(
                f,
                &session,
                &review,
                &publication,
                &metadata["manifest_sha256"],
            )
            .await;
            assert_eq!(
                std::fs::read(f.db.world.canonical.join("selected.txt")).unwrap(),
                bytes
            );
            std::fs::write(f.db.world.canonical.join("later.txt"), b"later CLI edit").unwrap();
            let later = support::commit(&f.db.world.canonical, "later CLI edit");
            let reverse = Uuid::new_v4().to_string();
            assert_eq!(
                cli(
                    &root,
                    &[
                        "heartbox",
                        "undo",
                        &session,
                        &publication,
                        "--id",
                        &reverse,
                        "--json"
                    ]
                )
                .await["state"],
                "published"
            );
            assert_eq!(
                std::fs::read(f.db.world.canonical.join("selected.txt")).unwrap(),
                b"seed\n"
            );
            support::git(
                &f.db.world.canonical,
                &["merge-base", "--is-ancestor", &later, "HEAD"],
            );
        })
        .await;
    })
    .await;
}

struct Mcp {
    child: Child,
    input: Option<tokio::process::ChildStdin>,
    output: tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    stderr: tokio::task::JoinHandle<std::io::Result<Vec<u8>>>,
    sequence: u32,
}
impl Mcp {
    async fn new(root: &Path) -> Self {
        let mut child = Command::new(executable())
            .env("XDG_CONFIG_HOME", root)
            .env("XDG_STATE_HOME", root.join("state"))
            .args(["heartbox", "mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let input = child.stdin.take();
        let output = BufReader::new(child.stdout.take().unwrap()).lines();
        let stderr = reader(child.stderr.take().unwrap());
        Self {
            child,
            input,
            output,
            stderr,
            sequence: 0,
        }
    }
    async fn request(&mut self, method: &str, params: Value) -> Value {
        self.sequence += 1;
        let id = self.sequence;
        self.input
            .as_mut()
            .unwrap()
            .write_all(
                format!(
                    "{}\n",
                    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
                )
                .as_bytes(),
            )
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
    /// A tool call that must be refused; its result.
    async fn tool_refused(&mut self, name: &str, args: Value) -> Value {
        let result = self
            .request("tools/call", json!({"name":name,"arguments":args}))
            .await;
        assert_eq!(result["isError"], true, "{result}");
        result
    }
    async fn wait(&mut self, tool: &str, args: Value, state: &str) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let result = self.tool(tool, args.clone()).await;
            if result["state"] == state {
                return result;
            }
            assert!(Instant::now() < deadline, "MCP did not settle: {result}");
            assert!(
                !matches!(
                    result["state"].as_str(),
                    Some("uncertain" | "rejected" | "conflict" | "cancelled")
                ),
                "{result}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    async fn close(mut self) {
        drop(self.input.take());
        let waited = { tokio::time::timeout(WAIT, self.child.wait()).await };
        if !matches!(&waited, Ok(Ok(_))) {
            let _ = self.child.kill().await;
            let _ = self.child.wait().await;
        }
        let stderr = self.stderr.await.unwrap().unwrap();
        assert!(
            waited.unwrap().unwrap().success(),
            "MCP: {}",
            String::from_utf8_lossy(&stderr)
        );
    }
}
#[tokio::test]
#[ignore = "needs matching HEARTH_TEST_CLI_BIN; run explicitly after building CLI"]
async fn actual_mcp_selected_review_export_local_undo_import_and_verified_reverse() {
    with_fixture("true",async |f| {served(f,async |server|{
        let directory=super::common::TempDir::new();let root=directory.0.canonicalize().unwrap();config(&root,&server,&f.token);let mut mcp=Mcp::new(&root).await;
        let result=AssertUnwindSafe(async{
            mcp.request("initialize",json!({"protocolVersion":"2025-11-25"})).await;
            mcp.input.as_mut().unwrap().write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n").await.unwrap();
            let bytes=[255,0,2];std::fs::write(f.db.world.worker.join("selected.txt"),bytes).unwrap();let session=f.db.session.id.to_string();let review=Uuid::new_v4().to_string();
            mcp.tool("heartbox_review",json!({"session_id":session,"id":review,"paths":["selected.txt"]})).await;
            mcp.wait("heartbox_status",json!({"session_id":session,"operation_id":review}),"completed").await;
            let metadata=mcp.tool("heartbox_review_status",json!({"session_id":session,"review_id":review})).await;assert_eq!(metadata["files"][0]["kind"],"binary");
            let output=root.join("mcp-selected.bin");let export=Uuid::new_v4().to_string();
            mcp.tool("heartbox_export",json!({"session_id":session,"review_id":review,"id":export,"path":"selected.txt","output":output})).await;assert_eq!(std::fs::read(&output).unwrap(),bytes);
            mcp.tool("heartbox_undo_export",json!({"id":export})).await;assert!(!output.exists());
            let publication=Uuid::new_v4().to_string();let refused=mcp.tool_refused("heartbox_import",json!({"session_id":session,"review_id":review,"id":publication,"project":"fixture"})).await;
            assert!(refused.to_string().contains("needs a browser"),"{refused}");browser_import(f,&session,&review,&publication,&metadata["manifest_sha256"]).await;
            mcp.wait("heartbox_publication_status",json!({"session_id":session,"publication_id":publication}),"published").await;assert_eq!(std::fs::read(f.db.world.canonical.join("selected.txt")).unwrap(),bytes);
            let reverse=Uuid::new_v4().to_string();mcp.tool("heartbox_undo",json!({"session_id":session,"publication_id":publication,"id":reverse})).await;
            mcp.wait("heartbox_publication_status",json!({"session_id":session,"publication_id":reverse}),"published").await;assert_eq!(std::fs::read(f.db.world.canonical.join("selected.txt")).unwrap(),b"seed\n");
        }).catch_unwind().await;mcp.close().await;if let Err(panic)=result{std::panic::resume_unwind(panic);}
    }).await;}).await;
}
