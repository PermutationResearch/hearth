mod common;

use std::io::Write;
use std::net::TcpListener;
use std::thread;

#[test]
fn watch_replays_resumes_and_escapes_journal_events() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = common::Config::new(&format!("http://{}", listener.local_addr().unwrap()));
    let server = thread::spawn(move || {
        let mut first = common::accept(&listener);
        let first_request = common::read_request(&mut first);
        let body = "event: event\ndata: {\"seq\":1,\"kind\":\"assistant.message\",\"payload\":{\"text\":\"hi\\u001b[2J\"}}\n\nevent: delta\ndata: {\"text\":\"ignored\"}\n\n";
        write!(first, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
        drop(first);
        let mut second = common::accept(&listener);
        let second_request = common::read_request(&mut second);
        common::respond(&mut second, 403, serde_json::json!({"error":"forbidden"}));
        (first_request, second_request)
    });
    let output = config.run(&["watch", "thread-1"]);
    let (first, second) = server.join().unwrap();
    assert_eq!(
        first.line,
        "GET /api/v1/threads/thread-1/events?after=0 HTTP/1.1"
    );
    assert_eq!(
        second.line,
        "GET /api/v1/threads/thread-1/events?after=1 HTTP/1.1"
    );
    assert!(
        first
            .headers
            .to_ascii_lowercase()
            .contains("authorization: bearer synthetic-test-session")
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("[1] assistant.message"), "{stdout}");
    assert!(stdout.contains("\\u001b"), "{stdout}");
    assert!(!stdout.contains('\u{1b}'), "{stdout:?}");
    assert!(!stdout.contains("ignored"), "{stdout}");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("403"));
}
