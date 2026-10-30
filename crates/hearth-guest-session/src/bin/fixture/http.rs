//! Fixed public HTTP traffic for disposable root-gateway tests, never arbitrary URLs/commands.
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;
const BODY: &[u8] = b"{\"model\":\"fixture\",\"messages\":[]}";
pub fn run(case: &str, path: &Path) -> Result<(), &'static str> {
    if !matches!(
        case,
        "valid" | "spoof" | "duplicate_auth" | "transfer_encoding" | "hold"
    ) {
        return Err("fixed HTTP fixture case required");
    }
    let bytes = std::fs::read(path).map_err(|_| "protected credential read")?;
    if bytes.len() > 16 * 1024 {
        return Err("credential bound");
    }
    let document: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "credential JSON")?;
    let address = document["gateway"]["url"]
        .as_str()
        .and_then(|v| v.strip_prefix("http://"))
        .ok_or("fixed loopback gateway")?;
    let mut stream =
        std::net::TcpStream::connect(address).map_err(|_| "private loopback connect")?;
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|_| "read deadline")?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|_| "write deadline")?;
    let mut head = format!(
        "POST /v1/messages HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nAuthorization: Bearer public-auth-fixture\r\nx-api-key: public-api-fixture\r\nanthropic-version: 2023-06-01\r\nanthropic-beta: public-beta-fixture\r\nidempotency-key: public-idempotency-fixture\r\nContent-Length: {}\r\nConnection: close\r\n",
        BODY.len()
    );
    match case {
        "spoof" => head.push_str("x-hearth-root-receipt: 00\r\n"),
        "duplicate_auth" => head.push_str("AUTHORIZATION: Bearer other-public-fixture\r\n"),
        "transfer_encoding" => head.push_str("Transfer-Encoding: chunked\r\n"),
        _ => {}
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .map_err(|_| "header write")?;
    for part in BODY.chunks(3) {
        if stream.write_all(part).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut reply = Vec::new();
    let read = (&mut stream).take(65537).read_to_end(&mut reply);
    if reply.len() > 65536 {
        return Err("response bound");
    }
    let status = std::str::from_utf8(&reply)
        .ok()
        .and_then(|s| s.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    println!(
        "{}",
        serde_json::json!({"httpCase":case,"status":status,"readCompleted":read.is_ok(),"responseBytes":reply.len()})
    );
    std::io::stdout().flush().map_err(|_| "stdout flush")?;
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}
