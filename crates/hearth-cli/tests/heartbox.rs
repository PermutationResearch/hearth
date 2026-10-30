//! Public CLI and stdio MCP fixtures; each process and HTTP server is joined.
mod common;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::{Config, Request, accept, read_request, respond};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const SESSION: &str = "11111111-1111-4111-8111-111111111111";
const OPERATION: &str = "22222222-2222-4222-8222-222222222222";
const ARTIFACT: &str = "33333333-3333-4333-8333-333333333333";
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "hearth-heartbox-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn server(replies: Vec<(u16, Value)>) -> (Config, thread::JoinHandle<Vec<Request>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = Config::new(&format!("http://{}", listener.local_addr().unwrap()));
    let server = thread::spawn(move || {
        replies
            .into_iter()
            .map(|(status, reply)| {
                let mut stream = accept(&listener);
                let request = read_request(&mut stream);
                assert!(
                    request
                        .headers
                        .to_ascii_lowercase()
                        .contains("authorization: bearer synthetic-test-session")
                );
                respond(&mut stream, status, reply);
                request
            })
            .collect()
    });
    (config, server)
}
fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}
fn mcp(config: &Config, messages: &[Value]) -> Output {
    let mut child = config.spawn(&["heartbox", "mcp"]);
    {
        let input = child.stdin.as_mut().unwrap();
        for message in messages {
            writeln!(input, "{message}").unwrap();
        }
    }
    drop(child.stdin.take());
    let deadline = Instant::now() + Duration::from_secs(15);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}
fn handshake() -> Vec<Value> {
    vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    ]
}
fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn create_exports_only_committed_head_and_full_history_without_touching_source_index() {
    let scratch = Scratch::new();
    let repo = scratch.0.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "--quiet"]);
    fs::write(repo.join("tracked.txt"), "first\n").unwrap();
    git(&repo, &["add", "tracked.txt"]);
    git(&repo, &["commit", "--quiet", "-m", "first"]);
    fs::write(repo.join("tracked.txt"), "committed\n").unwrap();
    git(&repo, &["add", "tracked.txt"]);
    git(&repo, &["commit", "--quiet", "-m", "second"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("tracked.txt"), "uncommitted secret\n").unwrap();
    fs::write(repo.join("untracked.env"), "not imported").unwrap();
    let index = fs::read(repo.join(".git/index")).unwrap();
    let (config, http) = server(vec![
        (202, json!({"id":SESSION,"state":"creating"})),
        (200, json!({"id":SESSION,"state":"ready"})),
    ]);
    let output = config.run(&[
        "heartbox",
        "create",
        "acme",
        "--repo",
        repo.to_str().unwrap(),
        "--id",
        SESSION,
        "--json",
    ]);
    let requests = http.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(requests[0].line, "POST /api/v1/heartboxes HTTP/1.1");
    assert_eq!(requests[0].body["id"], SESSION);
    assert_eq!(requests[0].body["seed_head"], head);
    assert_eq!(
        requests[1].line,
        format!("GET /api/v1/heartboxes/{SESSION} HTTP/1.1")
    );
    let bundle = scratch.0.join("seed.bundle");
    fs::write(
        &bundle,
        STANDARD
            .decode(requests[0].body["bundle_base64"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    let imported = scratch.0.join("imported");
    git(
        &scratch.0,
        &[
            "clone",
            "--quiet",
            bundle.to_str().unwrap(),
            imported.to_str().unwrap(),
        ],
    );
    assert_eq!(git(&imported, &["rev-list", "--count", "HEAD"]), "2");
    assert_eq!(
        fs::read_to_string(imported.join("tracked.txt")).unwrap(),
        "committed\n"
    );
    assert!(!imported.join("untracked.env").exists());
    assert_eq!(fs::read(repo.join(".git/index")).unwrap(), index);
    assert!(String::from_utf8_lossy(&output.stderr).contains(SESSION));
}
#[test]
fn exec_uses_stable_id_exact_argv_and_reports_nonzero_guest_exit() {
    let (config, http) = server(vec![
        (
            202,
            json!({"id":OPERATION,"session_id":SESSION,"state":"running"}),
        ),
        (
            200,
            json!({"id":OPERATION,"session_id":SESSION,"state":"completed","exit_code":7,"stderr_base64":"ZmFpbGVk"}),
        ),
    ]);
    let output = config.run(&[
        "heartbox",
        "exec",
        SESSION,
        "--id",
        OPERATION,
        "--timeout",
        "90",
        "--json",
        "--",
        "python3",
        "-c",
        "print('x')",
        "--json",
        "--help",
    ]);
    let requests = http.join().unwrap();
    assert!(!output.status.success());
    assert_eq!(
        requests[0].body,
        json!({"id":OPERATION,"argv":["python3","-c","print('x')","--json","--help"],"timeout_secs":90})
    );
    assert_eq!(
        requests[1].line,
        format!("GET /api/v1/heartboxes/{SESSION}/commands/{OPERATION} HTTP/1.1")
    );
    assert_eq!(
        serde_json::from_str::<Value>(&stdout(&output)).unwrap()["exit_code"],
        7
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains(OPERATION));
}
#[test]
fn uncertainty_is_retained_without_replaying_execution() {
    let (config, http) = server(vec![(
        202,
        json!({"id":OPERATION,"state":"uncertain","error":"lost guest reply"}),
    )]);
    let output = config.run(&["heartbox", "diff", SESSION, "--id", OPERATION]);
    assert!(!output.status.success());
    assert_eq!(http.join().unwrap().len(), 1);
    assert!(stdout(&output).contains("lost guest reply"));
}
#[test]
fn cancellation_targets_the_exact_record_without_supplying_another_person() {
    let (output, request) = common::call(
        &["heartbox", "cancel", SESSION, OPERATION],
        json!({"id":OPERATION,"cancelled":true,"state":"running"}),
    );
    assert_eq!(
        request.line,
        format!("POST /api/v1/heartboxes/{SESSION}/commands/{OPERATION}/cancel HTTP/1.1")
    );
    assert!(request.body.is_null());
    assert!(stdout(&output).contains("running"));
}
#[test]
fn output_preserves_byte_accounting_and_server_errors_are_visible() {
    let reply =
        json!({"data_base64":"AAE=","offset":4,"next_offset":6,"total_bytes":6,"dropped_bytes":9});
    let (output, request) = common::call(
        &[
            "heartbox", "output", SESSION, OPERATION, "--stream", "stderr", "--offset", "4",
            "--limit", "2", "--json",
        ],
        reply.clone(),
    );
    assert_eq!(
        serde_json::from_str::<Value>(&stdout(&output)).unwrap(),
        reply
    );
    assert_eq!(
        request.line,
        format!(
            "GET /api/v1/heartboxes/{SESSION}/commands/{OPERATION}/output?stream=stderr&offset=4&limit=2 HTTP/1.1"
        )
    );
    let (output, _) = common::call_status(
        &["heartbox", "status", SESSION],
        403,
        json!({"error":"owner permission denied"}),
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("owner permission denied"));
}
#[test]
fn invalid_arguments_fail_before_http() {
    let config = Config::new("http://127.0.0.1:1");
    for args in [
        vec!["heartbox", "status", "not-a-uuid"],
        vec!["heartbox", "read", SESSION, "../escape"],
        vec![
            "heartbox",
            "exec",
            SESSION,
            "--timeout",
            "3601",
            "--",
            "true",
        ],
        vec![
            "heartbox", "output", SESSION, OPERATION, "--stream", "other",
        ],
    ] {
        let output = config.run(&args);
        assert!(!output.status.success(), "{args:?}");
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("127.0.0.1:1"),
            "validation must precede dispatch"
        );
    }
}
#[test]
fn artifact_download_checks_sha256_and_refuses_to_overwrite_evidence() {
    let scratch = Scratch::new();
    let path = scratch.0.join("artifact.tar");
    let bytes = b"archive bytes";
    let sha = format!("{:x}", Sha256::digest(bytes));
    let (config, http) = server(vec![(
        200,
        json!({"data_base64":STANDARD.encode(bytes),"sha256":sha,"total_bytes":bytes.len(),"next_offset":bytes.len()}),
    )]);
    let output = config.run(&[
        "heartbox",
        "artifact",
        SESSION,
        ARTIFACT,
        "--output",
        path.to_str().unwrap(),
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    http.join().unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let output = Config::new("http://127.0.0.1:1").run(&[
        "heartbox",
        "artifact",
        SESSION,
        ARTIFACT,
        "--output",
        path.to_str().unwrap(),
    ]);
    assert!(!output.status.success());
    assert_eq!(fs::read(&path).unwrap(), bytes);
}
#[test]
fn mcp_compact_handshake_effects_status_and_cancellation_share_authenticated_api() {
    let (config, http) = server(vec![
        (
            202,
            json!({"id":OPERATION,"session_id":SESSION,"state":"queued"}),
        ),
        (200, json!({"id":OPERATION,"state":"running"})),
        (
            200,
            json!({"id":OPERATION,"state":"running","cancelled":true}),
        ),
    ]);
    let mut messages = handshake();
    messages.extend([
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","method":"tools/call","params":{"name":"heartbox_destroy","arguments":{"session_id":SESSION,"discard_uncollected_changes":true}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"heartbox_exec","arguments":{"session_id":SESSION,"id":OPERATION,"argv":["printf","hello"]}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"heartbox_status","arguments":{"session_id":SESSION,"operation_id":OPERATION}}}),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"heartbox_cancel","arguments":{"session_id":SESSION,"operation_id":OPERATION}}}),
    ]);
    let output = mcp(&config, &messages);
    let requests = http.join().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let replies = stdout(&output)
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 5);
    assert_eq!(
        replies[0]["result"]["serverInfo"]["name"],
        "hearth-heartbox"
    );
    assert_eq!(replies[1]["result"]["tools"].as_array().unwrap().len(), 22);
    assert_eq!(replies[2]["result"]["structuredContent"]["state"], "queued");
    assert_eq!(
        replies[4]["result"]["isError"], false,
        "persisting cancellation is a successful request"
    );
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].body["id"], OPERATION);
    assert_eq!(
        requests[0].line,
        format!("POST /api/v1/heartboxes/{SESSION}/exec HTTP/1.1")
    );
    assert!(requests[0].body.get("owner_id").is_none());
    assert!(
        requests[2]
            .line
            .ends_with(&format!("/{OPERATION}/cancel HTTP/1.1"))
    );
}
#[test]
fn mcp_foreign_ids_get_server_denial_without_switching_identity() {
    let (config, http) = server(vec![(403, json!({"error":"foreign Heartbox owner"}))]);
    let mut messages = handshake();
    messages.push(json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":"heartbox_status","arguments":{"session_id":SESSION}}}));
    let output = mcp(&config, &messages);
    let requests = http.join().unwrap();
    let replies = stdout(&output)
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(replies[1]["result"]["isError"], true);
    assert!(
        replies[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("foreign Heartbox owner")
    );
    assert_eq!(
        requests[0].line,
        format!("GET /api/v1/heartboxes/{SESSION} HTTP/1.1")
    );
    assert!(!stdout(&output).contains("synthetic-test-session"));
}

#[test]
fn mcp_output_rejects_non_string_streams_before_network_access() {
    let mut messages = handshake();
    for (id, stream) in [(2, json!(null)), (3, json!(5)), (4, json!("other"))] {
        messages.push(json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
        "params":{"name":"heartbox_output","arguments":{
            "session_id":SESSION,"operation_id":OPERATION,"stream":stream
        }}}));
    }
    let output = mcp(&Config::new("http://127.0.0.1:1"), &messages);
    let replies = stdout(&output)
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(replies.len(), 4);
    for reply in &replies[1..] {
        assert_eq!(reply["result"]["isError"], true);
        assert!(
            reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("stream must be stdout or stderr")
        );
    }
}

#[test]
fn mcp_output_defaults_to_stdout_and_accepts_stderr() {
    let (config, http) = server(vec![(200, json!({})), (200, json!({}))]);
    let mut messages = handshake();
    messages.push(json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":"heartbox_output","arguments":{"session_id":SESSION,"operation_id":OPERATION}}}));
    messages.push(json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":"heartbox_output","arguments":{"session_id":SESSION,"operation_id":OPERATION,"stream":"stderr"}}}));
    let output = mcp(&config, &messages);
    assert!(output.status.success());
    let requests = http.join().unwrap();
    assert!(requests[0].line.contains("stream=stdout"));
    assert!(requests[1].line.contains("stream=stderr"));
}

#[test]
fn client_wait_deadline_bounds_a_slow_status_request_without_replaying_work() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = Config::new(&format!("http://{}", listener.local_addr().unwrap()));
    let http = thread::spawn(move || {
        let mut first = accept(&listener);
        let initial = read_request(&mut first);
        respond(&mut first, 202, json!({"id":OPERATION,"state":"running"}));
        drop(first);
        let mut second = accept(&listener);
        let poll = read_request(&mut second);
        thread::sleep(Duration::from_secs(2));
        let reply = json!({"id":OPERATION,"state":"completed","exit_code":0}).to_string();
        let _ = write!(
            second,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            reply.len(),
            reply
        );
        (initial, poll)
    });
    let output = config.run(&[
        "heartbox",
        "exec",
        SESSION,
        "--id",
        OPERATION,
        "--wait-secs",
        "1",
        "--",
        "true",
    ]);
    let (initial, poll) = http.join().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("wait expired"));
    assert_eq!(
        initial.line,
        format!("POST /api/v1/heartboxes/{SESSION}/exec HTTP/1.1")
    );
    assert_eq!(
        poll.line,
        format!("GET /api/v1/heartboxes/{SESSION}/commands/{OPERATION} HTTP/1.1")
    );
}

#[test]
fn omitted_exec_timeout_stays_absent_for_the_operator_default() {
    let (_, request) = common::call(
        &["heartbox", "exec", SESSION, "--id", OPERATION, "--", "true"],
        json!({"id":OPERATION,"state":"completed","exit_code":0}),
    );
    assert_eq!(request.body, json!({"id":OPERATION,"argv":["true"]}));
}

#[test]
fn mcp_local_repo_exports_committed_head_without_forwarding_a_server_path() {
    let scratch = Scratch::new();
    let repo = scratch.0.join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "--quiet"]);
    fs::write(repo.join("main.txt"), "committed source\n").unwrap();
    git(&repo, &["add", "main.txt"]);
    git(&repo, &["commit", "--quiet", "-m", "seed"]);
    let seed = git(&repo, &["rev-parse", "HEAD"]);
    fs::write(repo.join("main.txt"), "uncommitted source\n").unwrap();
    let (config, http) = server(vec![(202, json!({"id":SESSION,"state":"creating"}))]);
    let mut messages = handshake();
    messages.push(json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
        "params":{"name":"heartbox_create","arguments":{"id":SESSION,"team":"acme","repo":repo}}}));
    let output = mcp(&config, &messages);
    let requests = http.join().unwrap();
    assert!(output.status.success());
    assert_eq!(requests[0].line, "POST /api/v1/heartboxes HTTP/1.1");
    assert_eq!(requests[0].body["id"], SESSION);
    assert_eq!(requests[0].body["seed_head"], seed);
    assert!(
        requests[0].body.get("repo").is_none(),
        "local paths must never reach the server"
    );
    let bundle = scratch.0.join("mcp.bundle");
    fs::write(
        &bundle,
        STANDARD
            .decode(requests[0].body["bundle_base64"].as_str().unwrap())
            .unwrap(),
    )
    .unwrap();
    let imported = scratch.0.join("imported");
    git(
        &scratch.0,
        &[
            "clone",
            "--quiet",
            bundle.to_str().unwrap(),
            imported.to_str().unwrap(),
        ],
    );
    assert_eq!(
        fs::read_to_string(imported.join("main.txt")).unwrap(),
        "committed source\n"
    );
    let mut invalid = handshake();
    invalid.push(json!({"jsonrpc":"2.0","id":3,"method":"tools/call",
        "params":{"name":"heartbox_create","arguments":{"id":SESSION,"team":"acme","repo":repo,
            "seed_head":seed,"bundle_base64":"eA=="}}}));
    let output = mcp(&Config::new("http://127.0.0.1:1"), &invalid);
    let replies = stdout(&output)
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(replies[1]["result"]["isError"], true);
    assert!(
        replies[1]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("not both")
    );
}
