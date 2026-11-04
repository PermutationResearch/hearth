//! A local stand-in for GitHub, driven by a script the test owns.
#![allow(dead_code, reason = "each test binary uses a different part of this")]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hearth_actions::{Client, ClientConfig, RetryOptions, Secret, Target};
use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};
use url::Url;

#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl Seen {
    pub fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", String::as_str)
    }

    pub fn is(&self, method: &str, path_end: &str) -> bool {
        self.method == method && self.path.ends_with(path_end)
    }
}

#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
    pub delay: Duration,
}

pub fn reply(status: u16, body: impl Into<String>) -> Reply {
    Reply {
        status,
        headers: Vec::new(),
        body: body.into(),
        delay: Duration::ZERO,
    }
}

type Script = dyn Fn(&Seen) -> Reply + Send + Sync;
type Shared = (Arc<Mutex<Vec<Seen>>>, Arc<Script>);

pub struct Fake {
    pub base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Fake {
    pub async fn start(script: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let state = (seen.clone(), Arc::new(script) as Arc<Script>);
        let app = axum::Router::new().fallback(handle).with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self { base, seen, server }
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    pub fn count(&self, method: &str, path_end: &str) -> usize {
        self.seen()
            .iter()
            .filter(|s| s.is(method, path_end))
            .count()
    }

    /// Stops the stand-in and waits for it to end.
    pub async fn stop(self) {
        self.server.abort();
        let _ = self.server.await;
    }
}

async fn handle(
    State((seen, script)): State<Shared>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request = Seen {
        method: method.to_string(),
        path: uri.path().to_string(),
        query: uri.query().unwrap_or("").to_string(),
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
            .collect(),
        body: body.to_vec(),
    };
    seen.lock().unwrap().push(request.clone());
    let answer = script(&request);
    tokio::time::sleep(answer.delay).await;
    let mut map = HeaderMap::new();
    for (name, value) in answer.headers {
        map.insert(name, value.parse().unwrap());
    }
    (
        StatusCode::from_u16(answer.status).unwrap(),
        map,
        answer.body,
    )
        .into_response()
}

/// An unsigned token with this expiry, in seconds since the epoch.
pub fn admin_jwt(exp: u64) -> String {
    format!(
        "{}.{}.c2ln",
        URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#),
        URL_SAFE_NO_PAD.encode(format!(r#"{{"exp":{exp}}}"#))
    )
}

pub const FAR_FUTURE: u64 = 4_102_444_800;

/// Answers the three sign-in requests, or `None` for anything else.
pub fn sign_in(seen: &Seen, base: &str, exp: u64) -> Option<Reply> {
    if seen.path.ends_with("/access_tokens") {
        return Some(reply(201, r#"{"token":"fake-installation-token"}"#));
    }
    if seen.path.ends_with("/registration-token") {
        return Some(reply(201, r#"{"token":"fake-registration-token"}"#));
    }
    if seen.path.ends_with("/actions/runner-registration") {
        return Some(reply(
            200,
            format!(r#"{{"url":"{base}/tenant/","token":"{}"}}"#, admin_jwt(exp)),
        ));
    }
    None
}

/// A throwaway key, generated once per test binary: (private PEM, public PEM).
pub fn test_key() -> &'static (String, String) {
    static KEY: OnceLock<(String, String)> = OnceLock::new();
    KEY.get_or_init(|| {
        let key = rsa::RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 2048).unwrap();
        let private = key.to_pkcs8_pem(LineEnding::LF).unwrap().to_string();
        let public = key
            .to_public_key()
            .to_public_key_pem(LineEnding::LF)
            .unwrap();
        (private, public)
    })
}

pub fn fast_retry() -> RetryOptions {
    RetryOptions {
        max_retries: 4,
        wait_min: Duration::from_millis(5),
        wait_max: Duration::from_millis(50),
        attempt_timeout: Duration::from_secs(10),
        poll_timeout: Duration::from_secs(10),
    }
}

pub fn client_for(base: &str, retry: RetryOptions) -> Client {
    Client::new(ClientConfig {
        target: Target::parse(&format!("{base}/acme/app")).unwrap(),
        client_id: "Iv1.test".into(),
        installation_id: 42,
        private_key_pem: Secret::new(test_key().0.clone()),
        system: "hearth-test".into(),
        subsystem: "tests".into(),
        api_base: Some(Url::parse(&format!("{base}/api/v3")).unwrap()),
        retry,
    })
    .unwrap()
}
