//! Watching a thread's desktop (docs/plans/in-machine-desktop.md, phase 3):
//! the relay is view-only whatever the browser sends, only people who may
//! view the thread get a picture, and a machine without a desktop says so.
use crate::common;

use std::time::Duration;

use common::TempDir;
use common::agent::{World, world, world_desktop};
use futures_util::{SinkExt, StreamExt};
use hearth_control::desktop_view::{Refused, ViewOnly};
use hearth_testmodel::Reply;
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const LEASE: Duration = Duration::from_secs(30);
const HANDSHAKE: &[u8] = b"RFB 003.008\n\x01\x00";
const KEY_EVENT: [u8; 8] = [4, 1, 0, 0, 0, 0, 0x00, 0x61];
const POINTER_EVENT: [u8; 6] = [5, 1, 0, 10, 0, 20];
const UPDATE_REQUEST: [u8; 10] = [3, 0, 0, 0, 0, 0, 4, 0, 3, 0];

#[test]
fn a_view_passes_the_handshake_and_picture_requests_and_drops_input() {
    let mut view = ViewOnly::default();
    let mut sent = HANDSHAKE.to_vec();
    sent.extend(KEY_EVENT);
    sent.extend(POINTER_EVENT);
    sent.extend([6, 0, 0, 0, 0, 0, 0, 3, b'a', b'b', b'c']);
    sent.extend(UPDATE_REQUEST);
    let mut forwarded = Vec::new();
    // Byte by byte: messages split across WebSocket frames still parse.
    for b in &sent {
        forwarded.extend(view.feed(std::slice::from_ref(b)).unwrap());
    }
    let mut want = b"RFB 003.008\n\x01\x01".to_vec();
    want.extend(UPDATE_REQUEST);
    assert_eq!(
        forwarded, want,
        "the shared flag is set, and keys, pointer and clipboard never pass"
    );
}

#[test]
fn a_view_refuses_what_it_does_not_know() {
    for (sent, why) in [
        (b"RFB 003.003\n".to_vec(), Refused::Version),
        (b"RFB 003.008\n\x02".to_vec(), Refused::Security(2)),
        (
            [HANDSHAKE, &[150, 0, 0, 0, 0, 0, 0, 0, 0, 0]].concat(),
            Refused::Message(150),
        ),
        (
            [HANDSHAKE, &[6, 0, 0, 0, 0x7f, 0xff, 0xff, 0xff]].concat(),
            Refused::TooLong,
        ),
    ] {
        assert_eq!(ViewOnly::default().feed(&sent), Err(why));
    }
}

/// A stand-in for `hearth-desktop vnc` on the test machine: it greets like a
/// VNC server and appends everything it receives to `log`.
fn fake_driver(dir: &TempDir, log: &std::path::Path) -> String {
    let script = dir.0.join("fake_vnc.py");
    std::fs::write(
        &script,
        format!(
            "import sys\nsys.stdout.buffer.write(b'RFB 003.008\\n'); sys.stdout.flush()\n\
             with open({log:?}, 'ab') as f:\n    while True:\n        b = sys.stdin.buffer.read1(4096)\n        if not b: break\n        f.write(b); f.flush()\n",
        ),
    )
    .unwrap();
    format!("python3 {}", script.display())
}

async fn serve(w: &World) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = w.h.router.clone();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    addr
}

async fn open(
    addr: std::net::SocketAddr,
    token: &str,
    thread: &str,
) -> Result<
    tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    tokio_tungstenite::tungstenite::Error,
> {
    let mut request = format!("ws://{addr}/api/v1/threads/{thread}/desktop")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    tokio_tungstenite::client_async(request, tokio::net::TcpStream::connect(addr).await.unwrap())
        .await
        .map(|(ws, _)| ws)
}

fn status(result: Result<impl Sized, tokio_tungstenite::tungstenite::Error>) -> u16 {
    match result {
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => response.status().as_u16(),
        Err(other) => panic!("not an HTTP refusal: {other}"),
        Ok(_) => 101,
    }
}

#[tokio::test]
async fn the_owner_watches_the_desktop_and_input_never_reaches_it() {
    let dir = TempDir::new();
    let log = dir.0.join("vnc-received.bin");
    // The driver command is operator configuration; point it at the stand-in.
    let w = world_desktop(vec![Reply::text("ready")], LEASE, &fake_driver(&dir, &log)).await;
    let id = w.start("use the desktop", json!({})).await;
    w.settled(&id).await;
    let addr = serve(&w).await;
    let mut ws = open(addr, &w.alice, &id)
        .await
        .expect("the owner may watch");
    let greeting = tokio::time::timeout(Duration::from_secs(10), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(greeting, Message::Binary(b"RFB 003.008\n".to_vec().into()));
    let mut sent = HANDSHAKE.to_vec();
    sent.extend(KEY_EVENT);
    sent.extend(UPDATE_REQUEST);
    ws.send(Message::Binary(sent.into())).await.unwrap();
    let mut want = b"RFB 003.008\n\x01\x01".to_vec();
    want.extend(UPDATE_REQUEST);
    let mut received = Vec::new();
    for _ in 0..50 {
        received = std::fs::read(&log).unwrap_or_default();
        if received.len() >= want.len() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        received, want,
        "the desktop got the handshake and the request, not the key"
    );
    ws.close(None).await.unwrap();
}

#[tokio::test]
async fn only_people_who_may_view_the_thread_get_a_picture() {
    let w = world_desktop(vec![Reply::text("ready")], LEASE, "true").await;
    let id = w.start("use the desktop", json!({})).await;
    w.settled(&id).await;
    let addr = serve(&w).await;
    let erin = w.h.login("erin").await;
    assert_eq!(
        status(open(addr, &erin, &id).await),
        403,
        "someone outside the team"
    );
}

#[tokio::test]
async fn a_thread_without_the_desktop_tools_has_no_view() {
    let w = world(vec![Reply::text("ready")], LEASE).await;
    let id = w.start("hello", json!({})).await;
    w.settled(&id).await;
    let addr = serve(&w).await;
    assert_eq!(status(open(addr, &w.alice, &id).await), 404);
}

#[tokio::test]
async fn a_machine_without_a_running_desktop_closes_the_view_and_says_why() {
    // `true vnc` ends at once without a byte, like a driver with no session.
    let w = world_desktop(vec![Reply::text("ready")], LEASE, "true").await;
    let id = w.start("use the desktop", json!({})).await;
    w.settled(&id).await;
    let addr = serve(&w).await;
    let mut ws = open(addr, &w.alice, &id)
        .await
        .expect("the owner may watch");
    let frame = tokio::time::timeout(Duration::from_secs(10), ws.next())
        .await
        .unwrap();
    match frame {
        Some(Ok(Message::Close(Some(close)))) => {
            assert_eq!(u16::from(close.code), 4004, "{close:?}");
            assert_eq!(
                close.reason.as_str(),
                "no desktop is running on the machine"
            );
        }
        other => panic!("expected a close frame, got {other:?}"),
    }
}
