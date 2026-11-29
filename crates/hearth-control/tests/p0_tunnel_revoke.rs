//! Public WebSocket transport acceptance; requires an isolated Linux network
//! namespace with loopback up and unprivileged loopback port22 enabled. The
//! Postgres URL must use its Unix socket. Run explicitly with --ignored and
//! --test-threads=1; this never binds a port on the host's shared network.
use crate::common;

use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use common::FakeRpc;
use common::harness::{Harness, ORIGIN};
use common::idp::{FakeIdp, ISSUER};
use futures_util::{SinkExt, StreamExt};
use hearth_control::auth::{Auth, SessionKind};
use hearth_control::console::Console;
use hearth_control::hostrpc::HostRpc;
use hearth_control::http::{App, Web, router};
use hearth_control::models::Models;
use hearth_control::registry::Host;
use hearth_control::service::Control;
use hearth_control::threads::Threads;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

struct LoopbackRpc(Arc<App<FakeRpc, FakeIdp>>);
impl HostRpc for LoopbackRpc {
    async fn call(&self, host: &Host, request: &Value) -> hearth_control::Result<Value> {
        let mut view = self.0.control.rpc().call(host, request).await?;
        if view.get("guest_ip").is_some() {
            view["guest_ip"] = json!("127.0.0.2");
        }
        Ok(view)
    }
}

struct Fixture {
    h: Harness,
    owner: String,
    viewer: String,
    address: std::net::SocketAddr,
    shutdown: oneshot::Sender<()>,
    server: JoinHandle<()>,
    guest: JoinHandle<()>,
}
impl Fixture {
    async fn start() -> Self {
        assert_eq!(
            std::env::var("HEARTH_TEST_TUNNEL_NETNS").as_deref(),
            Ok("1"),
            "run only in the isolated network namespace"
        );
        let outside = std::env::var("HEARTH_TEST_HOST_NETNS")
            .expect("capture readlink /proc/self/ns/net before entering the isolated namespace");
        assert!(
            outside.starts_with("net:["),
            "invalid outside namespace identity"
        );
        assert_ne!(
            std::fs::read_link("/proc/self/ns/net").unwrap(),
            std::path::PathBuf::from(outside),
            "refuse the host's shared network namespace"
        );
        let guest_listener = TcpListener::bind("127.0.0.2:22")
            .await
            .expect("dedicated namespace loopback port22");
        let guest = tokio::spawn(async move {
            let (mut stream, _) = guest_listener.accept().await.unwrap();
            let mut bytes = [0u8; 1024];
            loop {
                match stream.read(&mut bytes).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if stream.write_all(&bytes[..n]).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let h = Harness::new().await;
        let admin = h.login("root-admin").await;
        let owner = h.login("alice").await;
        let viewer = h.login("bob").await;
        let (status, body, _) = h
            .call(
                "POST",
                "/api/v1/teams",
                Some(&admin),
                Some(json!({"slug":"acme","name":"Acme"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        for email in ["alice@example.test", "bob@example.test"] {
            let (status, body, _) = h
                .call(
                    "POST",
                    "/api/v1/teams/acme/members",
                    Some(&admin),
                    Some(json!({"email":email,"role":"member"})),
                )
                .await;
            assert!(status.is_success(), "{body}");
        }
        let (status, body, _) = h
            .call(
                "POST",
                "/api/v1/teams/acme/machines",
                Some(&owner),
                Some(json!({"name":"dev","image":"ubuntu"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        let (status, body, _) = h
            .call(
                "PUT",
                "/api/v1/teams/acme/machines/dev/grants/bob%40example.test",
                Some(&owner),
                Some(json!({"role":"editor"})),
            )
            .await;
        assert!(status.is_success(), "{body}");
        let app = Arc::new(App {
            control: Control::new(h.db.pool.clone(), LoopbackRpc(h.app.clone())),
            auth: Auth::new(h.db.pool.clone(), FakeIdp::new(), ISSUER, vec![], 12),
            web: Web::from_public_url(ORIGIN, Console::Embedded).unwrap(),
            threads: Threads::new(
                h.db.pool.clone(),
                Models::default(),
                Duration::from_secs(30),
            ),
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (shutdown, stopped) = oneshot::channel();
        let server = tokio::spawn(async move {
            axum::serve(listener, router(app))
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        Self {
            h,
            owner,
            viewer,
            address,
            shutdown,
            server,
            guest,
        }
    }

    async fn connect(&self) -> WebSocketStream<TcpStream> {
        let mut request = format!(
            "ws://{}/api/v1/teams/acme/machines/dev/tunnel",
            self.address
        )
        .into_client_request()
        .unwrap();
        request.headers_mut().insert(
            "authorization",
            format!("Bearer {}", self.viewer).parse().unwrap(),
        );
        let stream = TcpStream::connect(self.address).await.unwrap();
        let (mut ws, _) = tokio_tungstenite::client_async(request, stream)
            .await
            .expect("authorized tunnel upgrade");
        ws.send(Message::Binary(b"authorized".to_vec().into()))
            .await
            .unwrap();
        let echo = tokio::time::timeout(Duration::from_secs(3), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            echo,
            Message::Binary(b"authorized".to_vec().into()),
            "healthy transport exchanges real TCP bytes before revocation"
        );
        ws
    }

    async fn stop(self) {
        let _ = self.shutdown.send(());
        for mut task in [self.server, self.guest] {
            if tokio::time::timeout(Duration::from_secs(3), &mut task)
                .await
                .is_err()
            {
                task.abort();
                let _ = task.await;
            }
        }
        self.h.db.drop_db().await;
    }
}

async fn closes_without_data(ws: &mut WebSocketStream<TcpStream>) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_secs(4), ws.next()).await,
        Ok(None) | Ok(Some(Err(_))) | Ok(Some(Ok(Message::Close(_))))
    )
}

#[tokio::test]
#[ignore = "requires isolated network namespace and Unix Postgres; see file header"]
async fn revoking_a_session_closes_an_idle_ssh_tunnel() {
    let fixture = Fixture::start().await;
    let mut ws = fixture.connect().await;
    fixture.h.app.auth.logout(&fixture.viewer).await.unwrap();
    let closed = closes_without_data(&mut ws).await;
    drop(ws);
    fixture.stop().await;
    assert!(
        closed,
        "a revoked session must lose even an idle tunnel within the authority polling bound"
    );
}

#[tokio::test]
#[ignore = "requires isolated network namespace and Unix Postgres; see file header"]
async fn revoking_machine_access_prevents_more_ssh_bytes() {
    let fixture = Fixture::start().await;
    let mut ws = fixture.connect().await;
    let owner = fixture
        .h
        .app
        .auth
        .authenticate(&fixture.owner, SessionKind::Cli)
        .await
        .unwrap();
    let bob = fixture
        .h
        .app
        .control
        .user_by_email("bob@example.test")
        .await
        .unwrap();
    fixture
        .h
        .app
        .control
        .revoke(&owner, "acme", "dev", bob)
        .await
        .unwrap();
    let _ = ws
        .send(Message::Binary(b"must not reach guest".to_vec().into()))
        .await;
    let closed = closes_without_data(&mut ws).await;
    drop(ws);
    fixture.stop().await;
    assert!(
        closed,
        "revoked machine access must close the tunnel instead of echoing new bytes"
    );
}
