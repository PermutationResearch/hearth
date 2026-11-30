//! Bounded public CLI fixtures; every child and server is joined.
// Shared by several test binaries; not every one uses every fixture.
#![allow(dead_code)]
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static RUN: AtomicUsize = AtomicUsize::new(0);
pub struct Config(PathBuf);
impl Config {
    pub fn new(server: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "hearth-provider-cli-{}-{}",
            std::process::id(),
            RUN.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("hearth")).unwrap();
        fs::write(root.join("hearth/session.json"), json!({
            "server": server, "token": "synthetic-test-session", "expires_at_unix": i64::MAX, "email": "alice@example.test",
        }).to_string()).unwrap();
        Self(root)
    }
    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hearth"));
        command
            .env("XDG_CONFIG_HOME", &self.0)
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        command
    }
    pub fn spawn(&self, args: &[&str]) -> std::process::Child {
        self.command(args).spawn().unwrap()
    }
    pub fn run(&self, args: &[&str]) -> Output {
        Self::wait(self.spawn(args))
    }
    pub fn wait(mut child: std::process::Child) -> Output {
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
}
impl Drop for Config {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Request {
    pub line: String,
    pub headers: String,
    pub body: Value,
}
pub fn accept(listener: &TcpListener) -> std::net::TcpStream {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                return stream;
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("CLI did not issue expected request: {error}"),
        }
    }
}

pub fn read_request(stream: &mut std::net::TcpStream) -> Request {
    let mut bytes = Vec::new();
    let header_end = loop {
        let mut buffer = [0; 4096];
        let count = stream.read(&mut buffer).unwrap();
        assert!(count > 0, "HTTP headers ended prematurely");
        bytes.extend_from_slice(&buffer[..count]);
        assert!(bytes.len() < 64 * 1024, "bounded test request");
        if let Some(position) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
    };
    let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
    let length: usize = headers
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|n| n.trim().parse().unwrap())
        })
        .unwrap_or(0);
    assert!(header_end + length <= 64 * 1024, "bounded test body");
    while bytes.len() < header_end + length {
        let mut buffer = [0; 4096];
        let count = stream.read(&mut buffer).unwrap();
        assert!(count > 0, "HTTP body ended prematurely");
        bytes.extend_from_slice(&buffer[..count]);
    }
    Request {
        line: headers.lines().next().unwrap().to_owned(),
        headers,
        body: if length == 0 {
            Value::Null
        } else {
            serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap()
        },
    }
}

pub fn respond(stream: &mut std::net::TcpStream, status: u16, reply: Value) {
    let response = reply.to_string();
    write!(stream, "HTTP/1.1 {status} Fixture\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", response.len(), response).unwrap();
}

pub fn call_status(args: &[&str], status: u16, reply: Value) -> (Output, Request) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = Config::new(&format!("http://{}", listener.local_addr().unwrap()));
    let server = thread::spawn(move || {
        let mut stream = accept(&listener);
        let request = read_request(&mut stream);
        respond(&mut stream, status, reply);
        request
    });
    let output = config.run(args);
    let request = server.join().unwrap();
    assert!(
        request
            .headers
            .to_ascii_lowercase()
            .contains("authorization: bearer synthetic-test-session"),
        "request uses explicit fixture session"
    );
    (output, request)
}

pub fn call(args: &[&str], reply: Value) -> (Output, Request) {
    let (output, request) = call_status(args, 200, reply);
    assert!(
        output.status.success(),
        "CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    (output, request)
}
