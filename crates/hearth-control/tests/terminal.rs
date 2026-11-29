//! The browser terminal end to end: a WebSocket to the control plane, a
//! real sshd standing for the machine, a login with a per-session key and a
//! recorded five-minute certificate, window resizes reaching the shell, and
//! the session ending when access does.
use crate::common;

use std::time::Duration;

use common::agent::{World, world};
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{WebSocketStream, client_async};

const WAIT: Duration = Duration::from_secs(15);

async fn serve(w: &World) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = w.h.router.clone();
    tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    addr
}

async fn dial(
    addr: std::net::SocketAddr,
    token: &str,
    query: &str,
) -> Result<WebSocketStream<TcpStream>, u16> {
    let mut request = format!("ws://{addr}/api/v1/teams/acme/machines/dev/terminal{query}")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    let stream = TcpStream::connect(addr).await.unwrap();
    match client_async(request, stream).await {
        Ok((ws, _)) => Ok(ws),
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            Err(response.status().as_u16())
        }
        Err(err) => panic!("{err}"),
    }
}

/// Read terminal output until `want` appears; returns everything read.
async fn until(ws: &mut WebSocketStream<TcpStream>, want: &str) -> String {
    let mut seen = String::new();
    let found = tokio::time::timeout(WAIT, async {
        while let Some(message) = ws.next().await {
            match message.unwrap() {
                Message::Binary(bytes) => {
                    seen.push_str(&String::from_utf8_lossy(&bytes));
                    if seen.contains(want) {
                        return true;
                    }
                }
                Message::Close(_) => return false,
                _ => {}
            }
        }
        false
    })
    .await;
    assert!(matches!(found, Ok(true)), "never saw {want:?} in {seen:?}");
    seen
}

async fn type_line(ws: &mut WebSocketStream<TcpStream>, line: &str) {
    ws.send(Message::Binary(format!("{line}\n").into_bytes().into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_terminal_logs_in_as_the_person_and_follows_the_window_size() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let addr = serve(&w).await;
    let mut ws = dial(addr, &w.alice, "?cols=100&rows=30").await.unwrap();
    // Arithmetic, so the typed command's echo cannot satisfy the wait.
    type_line(&mut ws, "stty size; echo ready-$((40+2))").await;
    let out = until(&mut ws, "ready-42").await;
    assert!(out.contains("30 100"), "{out:?}");
    ws.send(Message::Text(
        r#"{"type":"resize","cols":132,"rows":41}"#.into(),
    ))
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    type_line(&mut ws, "stty size; echo again-$((40+3))").await;
    let out = until(&mut ws, "again-43").await;
    assert!(out.contains("41 132"), "{out:?}");

    // The login used a certificate for alice's principal on the machine,
    // recorded with this terminal session in its key id.
    let client = w.h.db.connect().await;
    let rows = client
        .query(
            "SELECT c.principal, c.key_id, c.valid_before - c.valid_after
               FROM ssh_certificates c JOIN users u ON u.id = c.user_id
              WHERE u.oidc_subject = 'alice' AND c.key_id LIKE '%terminal=%'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "one certificate for the session");
    let principal: String = rows[0].get(0);
    assert!(principal.ends_with(".alice"), "{principal}");

    type_line(&mut ws, "exit").await;
    let closed = tokio::time::timeout(WAIT, async {
        while let Some(message) = ws.next().await {
            if matches!(message, Ok(Message::Close(_)) | Err(_)) {
                return;
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "the socket closes when the shell exits");
}

#[tokio::test]
async fn a_viewer_gets_no_terminal_and_a_member_losing_access_is_cut_off() {
    let w = world(vec![], Duration::from_secs(30)).await;
    let addr = serve(&w).await;
    // bob holds a viewer grant: he may look, not log in.
    let refused = dial(addr, &w.bob, "").await.unwrap_err();
    assert!(refused == 403 || refused == 404, "{refused}");

    let mut ws = dial(addr, &w.alice, "").await.unwrap();
    type_line(&mut ws, "echo in-$((1+1))").await;
    until(&mut ws, "in-2").await;
    // alice leaves the team: her open terminal ends within the authority
    // check's second, whatever the shell is doing.
    let (status, _) = w
        .call(
            &w.carol,
            "DELETE",
            "/api/v1/teams/acme/members/alice@example.test",
            None,
        )
        .await;
    assert!(status.is_success(), "{status}");
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(message) = ws.next().await {
            if matches!(message, Ok(Message::Close(_)) | Err(_)) {
                return;
            }
        }
    })
    .await;
    assert!(ended.is_ok(), "the terminal outlived the access");
}
