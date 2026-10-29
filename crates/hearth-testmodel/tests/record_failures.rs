//! Recording failures are observable at the server boundary.
use hearth_testmodel::{Reply, ScriptedModel};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

struct Dir(PathBuf);
impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "hearth-testmodel-record-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn request(server: &ScriptedModel) -> u16 {
    let mut stream = tokio::net::TcpStream::connect(server.addr()).await.unwrap();
    let body = br#"{"model":"test","messages":[],"stream":false}"#;
    let head = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    std::str::from_utf8(&response)
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn invalid_record_destination_is_rejected_at_startup() {
    let dir = Dir::new();
    let result =
        ScriptedModel::serve(([127, 0, 0, 1], 0).into(), vec![], Some(dir.0.clone())).await;
    let failed = result.is_err();
    if let Ok(server) = result {
        server.shutdown().await;
    }
    assert!(failed, "a directory cannot be a recording file");
}

#[tokio::test]
async fn recording_failure_returns_error_without_consuming_the_reply() {
    let dir = Dir::new();
    let path = dir.0.join("requests.jsonl");
    let server = ScriptedModel::serve(
        ([127, 0, 0, 1], 0).into(),
        vec![Reply::text("first"), Reply::text("second")],
        Some(path.clone()),
    )
    .await
    .unwrap();
    let first = request(&server).await;
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let failed = request(&server).await;
    let remaining = server.remaining();
    let again = request(&server).await;
    server.shutdown().await;
    assert_eq!(first, 200);
    assert_eq!(
        failed, 500,
        "a failed record must not look like a successful reply"
    );
    assert_eq!(remaining, 1, "a failed record must not consume its reply");
    assert_eq!(again, 500, "a recording failure must remain visible");
}
