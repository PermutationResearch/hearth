//! Public processes exercise Phase 2 HTTP identity and local undo behavior.
mod common;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::{Config, Request, accept, read_request, respond};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::net::TcpListener;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::Output;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const SESSION: &str = "11111111-1111-4111-8111-111111111111";
const REVIEW: &str = "22222222-2222-4222-8222-222222222222";
const EXPORT: &str = "33333333-3333-4333-8333-333333333333";
const PUBLICATION: &str = "44444444-4444-4444-8444-444444444444";
const REVERSE: &str = "55555555-5555-4555-8555-555555555555";
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "hearth-phase2-cli-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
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
    let task = thread::spawn(move || {
        replies
            .into_iter()
            .map(|(status, reply)| {
                let mut stream = accept(&listener);
                let request = read_request(&mut stream);
                assert!(
                    request
                        .headers
                        .to_lowercase()
                        .contains("authorization: bearer synthetic-test-session")
                );
                respond(&mut stream, status, reply);
                request
            })
            .collect()
    });
    (config, task)
}
fn run_state(config: &Config, args: &[&str], state: &std::path::Path) -> Output {
    Config::wait(
        config
            .command(args)
            .env("XDG_STATE_HOME", state)
            .spawn()
            .unwrap(),
    )
}
fn parsed(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap()
}
fn good(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn metadata(bytes: &[u8]) -> Value {
    json!({"id":REVIEW,"session_id":SESSION,"command_id":REVIEW,"generation":2,"base":"a".repeat(40),"head":"b".repeat(40),"sha256":sha(bytes),"total_bytes":bytes.len(),"files":[{"path":"src/a & b.bin","status":"modified","kind":"binary","before":null,"after":{"sha256":sha(bytes),"bytes":bytes.len(),"mode":33261},"diff":null,"truncated":false}]})
}
fn chunk(bytes: &[u8]) -> Value {
    json!({"data_base64":STANDARD.encode(bytes),"offset":0,"next_offset":bytes.len(),"total_bytes":bytes.len(),"sha256":sha(bytes)})
}
fn export_args(output: &str, replace: bool) -> Vec<&str> {
    let mut args = vec![
        "heartbox",
        "export",
        SESSION,
        REVIEW,
        "--path",
        "src/a & b.bin",
        "--side",
        "after",
        "--output",
        output,
        "--id",
        EXPORT,
    ];
    if replace {
        args.push("--replace");
    }
    args
}
fn handshake() -> Vec<Value> {
    vec![
        json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    ]
}
fn call(id: u64, name: &str, args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":args}})
}
fn mcp(config: &Config, state: &std::path::Path, messages: &[Value]) -> Vec<Value> {
    let mut child = config
        .command(&["heartbox", "mcp"])
        .env("XDG_STATE_HOME", state)
        .spawn()
        .unwrap();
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
    let output = child.wait_with_output().unwrap();
    good(&output);
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn review_waits_for_exact_operation_then_reads_immutable_metadata() {
    let (config, http) = server(vec![
        (202, json!({"id":REVIEW,"kind":"review","state":"queued"})),
        (
            200,
            json!({"id":REVIEW,"kind":"review","state":"completed","exit_code":0}),
        ),
        (200, metadata(b"review")),
    ]);
    let output = config.run(&[
        "heartbox", "review", SESSION, "--path", "z.rs", "--path", "a.rs", "--id", REVIEW,
    ]);
    good(&output);
    assert_eq!(parsed(&output)["id"], REVIEW);
    let requests = http.join().unwrap();
    assert_eq!(
        requests[0].line,
        format!("POST /api/v1/heartboxes/{SESSION}/reviews HTTP/1.1")
    );
    assert_eq!(
        requests[0].body,
        json!({"id":REVIEW,"paths":["a.rs","z.rs"]})
    );
    assert_eq!(
        requests[1].line,
        format!("GET /api/v1/heartboxes/{SESSION}/commands/{REVIEW} HTTP/1.1")
    );
    assert_eq!(
        requests[2].line,
        format!("GET /api/v1/heartboxes/{SESSION}/reviews/{REVIEW} HTTP/1.1")
    );
}
#[test]
fn binary_file_export_checks_bytes_mode_and_undo_removes_only_its_new_file() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let path = scratch.0.join("binary");
    let bytes = b"\0\xff\x01binary\n";
    let (config, http) = server(vec![(200, metadata(bytes)), (200, chunk(bytes))]);
    let mut args = export_args(path.to_str().unwrap(), false);
    let side = args.iter().position(|arg| *arg == "--side").unwrap();
    args.drain(side..side + 2);
    let output = run_state(&config, &args, &state);
    // Join the fixture even when the client rejects arguments before dispatch.
    let requests = http.join();
    good(&output);
    let requests = requests.unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert!(
        requests[1]
            .line
            .contains("/file?path=src%2Fa+%26+b.bin&side=after&offset=0&limit=65536")
    );
    assert!(
        !requests
            .iter()
            .any(|r| r.body.get("output").is_some() || r.body.get("replace").is_some())
    );
    let offline = Config::new("http://127.0.0.1:1");
    good(&run_state(
        &offline,
        &export_args(path.to_str().unwrap(), false),
        &state,
    ));
    good(&run_state(
        &offline,
        &["heartbox", "undo-export", EXPORT],
        &state,
    ));
    assert!(!path.exists());
    let again = run_state(&offline, &["heartbox", "undo-export", EXPORT], &state);
    good(&again);
    assert_eq!(parsed(&again)["state"], "undone");
}
#[test]
fn replace_saves_beforeimage_and_undo_refuses_later_content_or_mode_edits() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let path = scratch.0.join("existing");
    fs::write(&path, b"original\0").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    let offline = Config::new("http://127.0.0.1:1");
    let refused = run_state(
        &offline,
        &export_args(path.to_str().unwrap(), false),
        &state,
    );
    assert!(!refused.status.success());
    assert_eq!(fs::read(&path).unwrap(), b"original\0");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("--replace"));
    let bytes = b"replacement\0";
    let (config, http) = server(vec![(200, metadata(bytes)), (200, chunk(bytes))]);
    good(&run_state(
        &config,
        &export_args(path.to_str().unwrap(), true),
        &state,
    ));
    http.join().unwrap();
    fs::write(&path, b"later work").unwrap();
    let refused = run_state(&offline, &["heartbox", "undo-export", EXPORT], &state);
    assert!(!refused.status.success());
    assert_eq!(fs::read(&path).unwrap(), b"later work");
    fs::write(&path, bytes).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        !run_state(&offline, &["heartbox", "undo-export", EXPORT], &state)
            .status
            .success()
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    good(&run_state(
        &offline,
        &["heartbox", "undo-export", EXPORT],
        &state,
    ));
    assert_eq!(fs::read(&path).unwrap(), b"original\0");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
    let journal = state.join(format!("hearth/heartbox-exports/{EXPORT}.json"));
    assert_eq!(
        fs::metadata(journal).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
#[test]
fn corrupt_review_chunk_never_creates_output_or_export_receipt() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let path = scratch.0.join("output");
    let mut corrupted = chunk(b"wrong");
    corrupted["sha256"] = json!(sha(b"right"));
    let (config, http) = server(vec![(200, metadata(b"right")), (200, corrupted)]);
    let output = run_state(&config, &export_args(path.to_str().unwrap(), false), &state);
    http.join().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("SHA256 mismatch"));
    assert!(!path.exists());
    assert!(
        !state
            .join(format!("hearth/heartbox-exports/{EXPORT}.json"))
            .exists()
    );
}
#[test]
fn local_export_refuses_symlinks_and_reusing_an_id_for_another_destination() {
    let scratch = Scratch::new();
    let state = scratch.0.join("state");
    let target = scratch.0.join("target");
    fs::write(&target, b"private").unwrap();
    let link = scratch.0.join("link");
    symlink(&target, &link).unwrap();
    let offline = Config::new("http://127.0.0.1:1");
    assert!(
        !run_state(&offline, &export_args(link.to_str().unwrap(), true), &state)
            .status
            .success()
    );
    assert_eq!(fs::read(&target).unwrap(), b"private");
    let path = scratch.0.join("new");
    let (config, http) = server(vec![(200, metadata(b"ok")), (200, chunk(b"ok"))]);
    good(&run_state(
        &config,
        &export_args(path.to_str().unwrap(), false),
        &state,
    ));
    http.join().unwrap();
    let other = scratch.0.join("other");
    let output = run_state(
        &offline,
        &export_args(other.to_str().unwrap(), false),
        &state,
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("different arguments"));
    assert!(!other.exists());
}
#[test]
fn import_polls_publication_and_preserves_rejection_evidence_with_nonzero_exit() {
    let (config, http) = server(vec![
        (202, json!({"id":PUBLICATION,"state":"queued"})),
        (
            200,
            json!({"id":PUBLICATION,"state":"rejected","error":"configured checks failed","evidence":{"exit_code":7}}),
        ),
    ]);
    let output = config.run(&[
        "heartbox",
        "import",
        SESSION,
        REVIEW,
        "--project",
        "canonical",
        "--id",
        PUBLICATION,
    ]);
    let requests = http.join().unwrap();
    assert!(!output.status.success());
    assert_eq!(parsed(&output)["error"], "configured checks failed");
    assert_eq!(
        requests[0].body,
        json!({"id":PUBLICATION,"project":"canonical"})
    );
    assert_eq!(
        requests[0].line,
        format!("POST /api/v1/heartboxes/{SESSION}/reviews/{REVIEW}/import HTTP/1.1")
    );
    assert_eq!(
        requests[1].line,
        format!("GET /api/v1/heartboxes/{SESSION}/publications/{PUBLICATION} HTTP/1.1")
    );
}
#[test]
fn publication_undo_cancel_reconcile_use_exact_ids_and_never_accept_host_paths() {
    for (args, path, body) in [
        (
            vec!["heartbox", "undo", SESSION, PUBLICATION, "--id", REVERSE],
            format!("/publications/{PUBLICATION}/undo"),
            json!({"id":REVERSE}),
        ),
        (
            vec!["heartbox", "cancel-publication", SESSION, PUBLICATION],
            format!("/publications/{PUBLICATION}/cancel"),
            Value::Null,
        ),
        (
            vec!["heartbox", "reconcile", SESSION, PUBLICATION],
            format!("/publications/{PUBLICATION}/reconcile"),
            Value::Null,
        ),
    ] {
        let (output, request) = common::call(&args, json!({"id":REVERSE,"state":"published"}));
        good(&output);
        assert_eq!(
            request.line,
            format!("POST /api/v1/heartboxes/{SESSION}{path} HTTP/1.1")
        );
        assert_eq!(request.body, body);
    }
    let offline = Config::new("http://127.0.0.1:1");
    for args in [
        vec![
            "heartbox",
            "import",
            SESSION,
            REVIEW,
            "--repo",
            "/tmp/canonical",
            "--project",
            "p",
        ],
        vec!["heartbox", "review", SESSION, "--path", "../escape"],
        vec!["heartbox", "review", SESSION, "--path", "a", "--path", "a"],
    ] {
        let output = offline.run(&args);
        assert!(!output.status.success());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("127.0.0.1:1"));
    }
}
#[test]
fn mcp_phase2_returns_accepted_records_and_reads_selected_metadata_without_local_paths() {
    let scratch = Scratch::new();
    let (config, http) = server(vec![
        (202, json!({"id":REVIEW,"state":"queued","kind":"review"})),
        (200, metadata(b"x")),
        (200, chunk(b"x")),
        (200, chunk(b"x")),
        (202, json!({"id":PUBLICATION,"state":"queued"})),
        (202, json!({"id":REVERSE,"state":"queued"})),
        (200, json!({"id":PUBLICATION,"state":"uncertain"})),
        (
            202,
            json!({"id":PUBLICATION,"state":"preparing","cancel_requested":true}),
        ),
        (409, json!({"error":"recorded publication proof missing"})),
    ]);
    let mut messages = handshake();
    messages.extend([
        call(2,"heartbox_review",json!({"session_id":SESSION,"id":REVIEW,"paths":["src/a & b.bin"]})),
        call(3,"heartbox_review_status",json!({"session_id":SESSION,"review_id":REVIEW})),
        call(4,"heartbox_review_content",json!({"session_id":SESSION,"review_id":REVIEW,"offset":0,"limit":1})),
        call(5,"heartbox_review_file",json!({"session_id":SESSION,"review_id":REVIEW,"path":"src/a & b.bin","side":"before","offset":0,"limit":1})),
        call(6,"heartbox_import",json!({"session_id":SESSION,"review_id":REVIEW,"id":PUBLICATION,"project":"canonical"})),
        call(7,"heartbox_undo",json!({"session_id":SESSION,"publication_id":PUBLICATION,"id":REVERSE})),
        call(8,"heartbox_publication_status",json!({"session_id":SESSION,"publication_id":PUBLICATION})),
        call(9,"heartbox_publication_cancel",json!({"session_id":SESSION,"publication_id":PUBLICATION})),
        call(10,"heartbox_publication_reconcile",json!({"session_id":SESSION,"publication_id":PUBLICATION})),
        call(11,"heartbox_import",json!({"session_id":SESSION,"review_id":REVIEW,"id":REVERSE,"project":"canonical","repository":"/private/canonical"})),
    ]);
    let replies = mcp(&config, &scratch.0.join("state"), &messages);
    let requests = http.join().unwrap();
    assert_eq!(requests.len(), 9);
    assert_eq!(replies[1]["result"]["structuredContent"]["state"], "queued");
    assert_eq!(replies[5]["result"]["structuredContent"]["state"], "queued");
    assert_eq!(replies[9]["result"]["isError"], true);
    assert_eq!(replies[10]["result"]["isError"], true);
    assert!(!requests.iter().any(|r| r.body.get("repository").is_some()));
}
#[test]
fn mcp_export_and_undo_are_local_effects_and_notifications_are_effect_free() {
    let scratch = Scratch::new();
    let path = scratch.0.join("mcp-export");
    let file = scratch.0.join("mcp-file-export");
    let (config, http) = server(vec![
        (200, metadata(b"exact package JSON")),
        (200, chunk(b"exact package JSON")),
        (200, metadata(b"default after image")),
        (200, chunk(b"default after image")),
    ]);
    let args = json!({"session_id":SESSION,"review_id":REVIEW,"id":EXPORT,"output":path});
    let mut messages = handshake();
    messages.extend([
        json!({"jsonrpc":"2.0","method":"tools/call","params":{"name":"heartbox_export","arguments":args}}),
        call(2,"heartbox_export",args),call(3,"heartbox_undo_export",json!({"id":EXPORT})),
        call(4,"heartbox_export",json!({"session_id":SESSION,"review_id":REVIEW,"id":REVERSE,"output":file,"path":"src/a & b.bin"})),
        call(5,"heartbox_undo_export",json!({"id":REVERSE})),
        call(6,"heartbox_export",json!({"session_id":SESSION,"review_id":REVIEW,"id":PUBLICATION,"output":file,"side":"after"})),
    ]);
    let replies = mcp(&config, &scratch.0.join("state"), &messages);
    let requests = http.join().unwrap();
    assert_eq!(replies.len(), 6);
    assert_eq!(
        replies[1]["result"]["structuredContent"]["state"],
        "exported"
    );
    assert_eq!(replies[2]["result"]["structuredContent"]["state"], "undone");
    assert_eq!(replies[3]["result"]["structuredContent"]["side"], "after");
    assert_eq!(replies[4]["result"]["structuredContent"]["state"], "undone");
    assert_eq!(
        replies[5]["result"]["isError"], true,
        "side without path must be rejected before HTTP"
    );
    assert!(!path.exists());
    assert!(!file.exists());
    assert!(requests.iter().all(|r| r.body.is_null()));
    assert!(requests[1].line.contains("/content?"));
    assert!(
        requests[3]
            .line
            .contains("/file?path=src%2Fa+%26+b.bin&side=after&")
    );
}
