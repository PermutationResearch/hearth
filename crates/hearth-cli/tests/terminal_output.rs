//! Exercise the actual CLI's human, JSON, AHP and raw tunnel boundaries.
mod common;

use common::{Config, accept, call, call_status, read_request, respond};
use serde_json::{Value, json};
use std::io::Read;
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::{Message, accept as websocket};

const HOSTILE: &str = "café\u{1b}]52;c;fixture\u{7}\u{9b}2J\rback\u{8}";

fn human(bytes: &[u8]) -> String {
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(
        text.chars()
            .all(|c| !c.is_control() || matches!(c, '\n' | '\t')),
        "active terminal control in CLI output: {text:?}"
    );
    assert!(text.contains("café"), "readable Unicode retained: {text:?}");
    assert!(
        text.contains("\\u{1b}") && text.contains("\\u{9b}"),
        "controls must be visible: {text:?}"
    );
    text
}

#[test]
fn human_tables_escape_untrusted_metadata() {
    let cases = [
        (
            vec!["thread", "list", "acme/dev"],
            json!([{"id": HOSTILE, "state": HOSTILE, "mode": HOSTILE, "title": HOSTILE}]),
        ),
        (
            vec!["thread", "calls", "t1"],
            json!([{"call_id": HOSTILE, "state": HOSTILE, "class": HOSTILE, "tool": HOSTILE, "arguments": {}}]),
        ),
        (
            vec!["team", "list"],
            json!([{"slug": HOSTILE, "role": HOSTILE, "name": HOSTILE}]),
        ),
        (
            vec!["machine", "list", "acme"],
            json!([{"name": HOSTILE, "state": HOSTILE, "guest_ip": HOSTILE, "image": HOSTILE}]),
        ),
        (
            vec!["routine", "list", "acme/dev"],
            json!([{"id": HOSTILE, "name": HOSTILE, "schedule": HOSTILE, "runs_as_email": HOSTILE}]),
        ),
        (
            vec!["teammate", "list", "acme"],
            json!([{"handle": HOSTILE, "machine": HOSTILE, "status": HOSTILE, "current": {"title": HOSTILE}}]),
        ),
        (
            vec!["inbox"],
            json!({"unread": 1, "items": [{"id": 1, "kind": HOSTILE, "title": HOSTILE, "thread": HOSTILE}]}),
        ),
    ];
    for (args, reply) in cases {
        let (output, request) = call(&args, reply);
        assert!(request.line.starts_with("GET ") && request.body.is_null());
        human(&output.stdout);
    }
}

#[test]
fn errors_escape_server_messages_on_stderr() {
    let (output, _) = call_status(&["team", "list"], 503, json!({"error": HOSTILE}));
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(human(&output.stderr).contains("503 Service Unavailable"));
}

#[test]
fn json_is_terminal_safe_and_round_trips_exact_values() {
    let reply = json!({"id": HOSTILE, "title": HOSTILE, "nested": [HOSTILE], HOSTILE: "key", "escaped": "literal \\u{9b}", "layout": "one\n\ttwo"});
    let (output, _) = call(&["machine", "show", "acme/dev"], reply.clone());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.chars()
            .all(|c| !c.is_control() || matches!(c, '\n' | '\t')),
        "active control in JSON: {text:?}"
    );
    assert_eq!(
        serde_json::from_str::<Value>(&text).unwrap(),
        reply,
        "JSON remains machine readable without changing values"
    );
    assert!(text.contains("café"));
}

fn ahp(live: bool) -> std::process::Output {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = Config::new(&format!("http://{}", listener.local_addr().unwrap()));
    let server = thread::spawn(move || {
        let mut http = accept(&listener);
        let request = read_request(&mut http);
        assert!(request.line.starts_with("GET /api/v1/threads/"));
        respond(&mut http, 200, json!({"team": "acme", "machine": "dev"}));
        drop(http);
        let mut socket = websocket(accept(&listener)).unwrap();
        let init = socket.read().unwrap();
        let init: Value = serde_json::from_str(init.to_text().unwrap()).unwrap();
        assert_eq!(init["method"], "initialize");
        assert_eq!(
            init["params"]["initialSubscriptions"],
            json!([format!("ahp-chat:/{HOSTILE}")])
        );
        let call = json!({"toolCallId": HOSTILE, "status": "pending-confirmation", "invocationMessage": "safe invocation"});
        let state = if live {
            json!({"turns": [], "activeTurn": {"message": {"text": "safe"}, "responseParts": []}})
        } else {
            json!({"turns": [], "activeTurn": {"message": {"text": HOSTILE}, "responseParts": [{"kind": "toolCall", "toolCall": call}]}})
        };
        socket
            .send(Message::Text(
                json!({"jsonrpc": "2.0", "id": 1, "result": {"snapshots": [{"state": state}]}})
                    .to_string()
                    .into(),
            ))
            .unwrap();
        if live {
            socket.send(Message::Text(json!({"jsonrpc": "2.0", "method": "action", "params": {"channel": format!("ahp-chat:/{HOSTILE}"), "action": {"type": "chat/toolCallReady", "toolCallId": HOSTILE, "invocationMessage": "safe invocation"}}}).to_string().into())).unwrap();
        }
    });
    let output = config.run(&["thread", "attach", HOSTILE]);
    server.join().unwrap();
    assert!(output.status.success(), "AHP fixture failed: {output:?}");
    output
}

#[test]
fn ahp_snapshot_approval_ids_are_safe_at_the_terminal_boundary() {
    let output = ahp(false);
    assert!(human(&output.stdout).contains("waiting for a decision: hearth thread approve"));
}

#[test]
fn ahp_streamed_approval_ids_are_safe_at_the_terminal_boundary() {
    let output = ahp(true);
    assert!(human(&output.stdout).contains("waiting for a decision: hearth thread approve"));
}

#[test]
fn proxy_preserves_every_binary_byte() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = Config::new(&format!("http://{}", listener.local_addr().unwrap()));
    let payload: Vec<u8> = (0..=255).collect();
    let sent = payload.clone();
    let server = thread::spawn(move || {
        let mut socket = websocket(accept(&listener)).unwrap();
        socket.send(Message::Binary(sent.into())).unwrap();
        socket.close(None).unwrap();
    });
    let mut child = config.spawn(&["proxy", "dev.acme.hearth"]);
    let stdin = child.stdin.take();
    let mut stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = thread::spawn(move || {
        let mut bytes = vec![0; 256];
        let result = stdout.read_exact(&mut bytes).map(|()| bytes);
        tx.send(result).unwrap();
    });
    let received = rx.recv_timeout(Duration::from_secs(5));
    // Tokio's stdin reader must see EOF so its blocking task can join at exit.
    drop(stdin);
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let mut output = child.wait_with_output().unwrap();
    reader.join().unwrap();
    server.join().unwrap();
    output.stdout = received.expect("relay fixture timed out").unwrap();
    assert!(output.status.success(), "binary relay failed: {output:?}");
    assert_eq!(
        output.stdout, payload,
        "SSH tunnel bytes are protocol data, not human output"
    );
}
