//! Only the files and joined loopback SSE server needed by native ingress tests.
use super::common::TempDir;
use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::State;
use axum::http::{Request, Response};
use hearth_control::gateway_proxy::GatewayLimits;
use hearth_control::models::{ModelConfig, ModelKind};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{Mutex, oneshot};
use tokio::task::JoinHandle;

// Public RFC8032 test vector, never a deployment credential.
const PRIVATE_PEM: &str = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIJ1hsZ3v/VpguoRK9JLsLMREScVpezJpGXA7rAMcrn9g\n-----END PRIVATE KEY-----\n";
const PUBLIC_PEM: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=\n-----END PUBLIC KEY-----\n";

pub(super) struct KeyFiles {
    dir: TempDir,
    pub(super) private: PathBuf,
    pub(super) public: PathBuf,
}
impl KeyFiles {
    pub(super) fn new() -> Self {
        let dir = TempDir::new();
        std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        let private = dir.0.join("gateway.pem");
        let public = dir.0.join("gateway.pub.pem");
        std::fs::write(&private, PRIVATE_PEM).unwrap();
        std::fs::write(&public, PUBLIC_PEM).unwrap();
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&public, std::fs::Permissions::from_mode(0o644)).unwrap();
        Self {
            dir,
            private,
            public,
        }
    }
    pub(super) fn config(&self, upstream: &Upstream) -> ModelConfig {
        let key = self.dir.0.join("provider-key");
        std::fs::write(&key, "upstream-test-secret").unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        ModelConfig {
            name: "managed".into(),
            kind: ModelKind::OpenaiResponses,
            base_url: format!("{}/v1", upstream.url),
            model: "native-fixture".into(),
            key_file: Some(key),
            input_usd_per_mtok: 1.0,
            output_usd_per_mtok: 2.0,
            cache_read_usd_per_mtok: 1.0,
            cache_write_usd_per_mtok: 1.0,
            context_window_tokens: Some(10000),
            max_output_tokens: 1024,
            timeout_secs: 10,
            prompt_cache: None,
            edit_format: None,
        }
    }
}

#[derive(Clone)]
pub(super) struct Seen {
    pub(super) body: Vec<u8>,
}
pub(super) struct Upstream {
    url: String,
    requests: Arc<Mutex<Vec<Seen>>>,
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}
impl Upstream {
    pub(super) async fn start() -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let router = Router::new()
            .fallback(upstream)
            .with_state(requests.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        Self {
            url,
            requests,
            stop: Some(stop),
            task: Some(task),
        }
    }
    pub(super) async fn seen(&self) -> Vec<Seen> {
        self.requests.lock().await.clone()
    }
    pub(super) async fn close(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(mut task) = self.task.take() {
            let result = tokio::time::timeout(Duration::from_secs(5), &mut task).await;
            if result.is_err() {
                task.abort();
                let _ = task.await;
                panic!("test upstream did not join after native gateway shutdown");
            }
            result.unwrap().unwrap();
        }
    }
}
impl Drop for Upstream {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}
async fn upstream(
    State(requests): State<Arc<Mutex<Vec<Seen>>>>,
    request: Request<Body>,
) -> Response<Body> {
    let bytes = to_bytes(request.into_body(), 10 * 1024 * 1024)
        .await
        .unwrap();
    requests.lock().await.push(Seen {
        body: bytes.to_vec(),
    });
    let chunks = vec![
        b": ping\n\n".to_vec(),
        b"event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"object\":\"response\",\"status\":\"completed\",\"usage\":{\"input_tokens\":12,\"output_tokens\":3,\"total_tokens\":15}}}\n\n".to_vec(),
    ];
    let body = Body::from_stream(futures_util::stream::iter(
        chunks
            .into_iter()
            .map(|chunk| Ok::<_, std::io::Error>(Bytes::from(chunk))),
    ));
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(body)
        .unwrap()
}
pub(super) fn limits() -> GatewayLimits {
    GatewayLimits {
        authority_poll: Duration::from_millis(25),
        idle_timeout: Duration::from_secs(2),
        ..GatewayLimits::default()
    }
}
pub(super) fn request() -> Vec<u8> {
    br#"{  "model" : "native-fixture", "input":[{"role":"user","content":"hi"}], "stream":true,"max_output_tokens":32,"opaque":{"keep":"exact"} }"#.to_vec()
}
