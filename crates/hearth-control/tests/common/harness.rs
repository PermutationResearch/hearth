//! An HTTP harness: the real router, real Postgres, the in-process
//! `hearth-host` behind `FakeRpc`, and `FakeIdp` signing real ID tokens.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use hearth_control::auth::Auth;
use hearth_control::config::AdminRef;
use hearth_control::console::Console;
use hearth_control::http::{App, Web, router};
use hearth_control::models::Models;
use hearth_control::principal::Principal;
use hearth_control::secret::pkce_challenge;
use hearth_control::service::{Control, HostEnrollment};
use hearth_control::threads::{MachineAccess, Threads};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::idp::{FakeIdp, ISSUER, Signer, claims, sign};
use super::{FakeRpc, TempDir, TestDb};

/// Where the control plane is served in these tests.
pub const ORIGIN: &str = "http://control.test";
/// The bearer token `/metrics` takes in tests.
pub const METRICS_TOKEN: &str = "test-metrics-token-0123456789abcdef";

pub const CLI_VERIFIER: &str = "cli-verifier-0123456789-abcdefghijklmnopqrstuvwxyz";
pub const CLI_REDIRECT: &str = "http://127.0.0.1:43123/callback";

pub struct Harness {
    pub db: TestDb,
    pub keys: TempDir,
    pub app: Arc<App<FakeRpc, FakeIdp>>,
    pub router: Router,
    /// Each `login`'s browser session, by its CLI token: `call` acts as the
    /// person in a browser, and `call_cli` as anything holding their token.
    pub browsers: std::sync::Mutex<std::collections::HashMap<String, String>>,
}

impl Harness {
    pub async fn new() -> Harness {
        Self::with_console(Console::Embedded).await
    }

    pub async fn with_console(console: Console) -> Harness {
        Self::with_setup(console, |pool, _| {
            Threads::new(pool, Models::default(), std::time::Duration::from_secs(30))
        })
        .await
    }

    /// A harness whose thread service `make` builds (models, lease, limits).
    pub async fn with_threads(make: impl FnOnce(deadpool_postgres::Pool) -> Threads) -> Harness {
        Self::with_setup(Console::Embedded, |pool, _| make(pool)).await
    }

    /// The same, and `make` also gets the directory holding the user CA
    /// (`user_ca`, `user_ca.pub`), for a test sshd to trust.
    pub async fn with_threads_and_keys(
        make: impl FnOnce(deadpool_postgres::Pool, &std::path::Path) -> Threads,
    ) -> Harness {
        Self::with_setup(Console::Embedded, make).await
    }

    /// A second control plane on a database another harness set up (a
    /// child process in a restart test): no host is enrolled, nothing is
    /// dropped.
    pub async fn attach(
        url: &str,
        make: impl FnOnce(deadpool_postgres::Pool) -> Threads,
    ) -> Harness {
        Self::assemble(
            TestDb::existing(url),
            Console::Embedded,
            false,
            |pool, _| make(pool),
            None,
            None,
        )
        .await
    }

    async fn with_setup(
        console: Console,
        make: impl FnOnce(deadpool_postgres::Pool, &std::path::Path) -> Threads,
    ) -> Harness {
        Self::assemble(TestDb::new().await, console, true, make, None, None).await
    }

    /// An explicitly configured offline ownership verifier, before application sharing.
    pub async fn with_wallet_proof(verifier: hearth_control::wallets::ProofVerifier) -> Harness {
        Self::assemble(
            TestDb::new().await,
            Console::Embedded,
            true,
            |pool, _| Threads::new(pool, Models::default(), std::time::Duration::from_secs(30)),
            Some(verifier),
            None,
        )
        .await
    }

    /// A broker-enabled application, configured before sharing the control plane.
    pub async fn with_payments(payments: hearth_control::commerce::PaymentsConfig) -> Harness {
        Self::assemble(
            TestDb::new().await,
            Console::Embedded,
            true,
            |pool, _| Threads::new(pool, Models::default(), std::time::Duration::from_secs(30)),
            None,
            Some(payments),
        )
        .await
    }

    /// Restart a payment-enabled application over an existing durable database.
    pub async fn attach_with_payments(
        url: &str,
        payments: hearth_control::commerce::PaymentsConfig,
    ) -> Harness {
        Self::assemble(
            TestDb::existing(url),
            Console::Embedded,
            false,
            |pool, _| Threads::new(pool, Models::default(), std::time::Duration::from_secs(30)),
            None,
            Some(payments),
        )
        .await
    }

    /// Configure both real ownership verification and purchase execution before sharing.
    pub async fn with_payments_and_wallet_proof(
        payments: hearth_control::commerce::PaymentsConfig,
        verifier: hearth_control::wallets::ProofVerifier,
    ) -> Harness {
        Self::assemble(
            TestDb::new().await,
            Console::Embedded,
            true,
            |pool, _| Threads::new(pool, Models::default(), std::time::Duration::from_secs(30)),
            Some(verifier),
            Some(payments),
        )
        .await
    }

    async fn assemble(
        db: TestDb,
        console: Console,
        enroll: bool,
        make: impl FnOnce(deadpool_postgres::Pool, &std::path::Path) -> Threads,
        wallet_proof: Option<hearth_control::wallets::ProofVerifier>,
        payments: Option<hearth_control::commerce::PaymentsConfig>,
    ) -> Harness {
        Self::assemble_with_heartboxes(db, console, enroll, make, wallet_proof, payments, None)
            .await
    }

    /// Standalone runtime is configured before sharing; caller attaches its qualified host.
    pub async fn with_heartboxes(settings: hearth_control::heartbox::Settings) -> Harness {
        Self::with_heartboxes_and_db(TestDb::new().await, settings).await
    }

    /// Reuse an isolated application database and attach only fixture external hosts.
    pub async fn with_heartboxes_and_db(
        db: TestDb,
        settings: hearth_control::heartbox::Settings,
    ) -> Harness {
        Self::assemble_with_heartboxes(
            db,
            Console::Embedded,
            true,
            |pool, _| Threads::new(pool, Models::default(), std::time::Duration::from_secs(30)),
            None,
            None,
            Some(settings),
        )
        .await
    }

    async fn assemble_with_heartboxes(
        db: TestDb,
        console: Console,
        enroll: bool,
        make: impl FnOnce(deadpool_postgres::Pool, &std::path::Path) -> Threads,
        wallet_proof: Option<hearth_control::wallets::ProofVerifier>,
        payments: Option<hearth_control::commerce::PaymentsConfig>,
        heartbox: Option<hearth_control::heartbox::Settings>,
    ) -> Harness {
        let keys = TempDir::new();
        let ca = hearth_control::sshca::SshCa::ensure(&keys.0.join("user_ca")).unwrap();
        let control = Control::new(db.pool.clone(), FakeRpc::new())
            .with_ssh_ca(ca)
            .with_wallet_proof(wallet_proof)
            .with_payments(payments)
            .with_heartboxes(heartbox)
            .unwrap();
        if enroll {
            control
                .enroll_host(
                    &Principal::LocalAdmin,
                    &HostEnrollment {
                        name: "h1".into(),
                        ssh_user: "root".into(),
                        ssh_address: "127.0.0.1".into(),
                        ssh_port: 22,
                        ssh_host_key:
                            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHostKeyForTests0123456789".into(),
                        region: "local".into(),
                        arch: "aarch64".into(),
                    },
                )
                .await
                .unwrap();
        }
        let auth = Auth::new(
            db.pool.clone(),
            FakeIdp::new(),
            ISSUER,
            vec![AdminRef {
                subject: "root-admin".into(),
            }],
            12,
        );
        let mut web = Web::from_public_url(ORIGIN, console).unwrap();
        web.metrics_token = Some(METRICS_TOKEN.to_owned());
        let threads = make(db.pool.clone(), &keys.0);
        let app = Arc::new(App {
            control,
            auth,
            web,
            threads,
        });
        let access: Arc<dyn MachineAccess> = app.clone();
        app.threads.attach(Arc::downgrade(&access));
        let router = router(app.clone());
        Harness {
            db,
            keys,
            app,
            router,
            browsers: Default::default(),
        }
    }

    /// As the person signed in with `token`, in their browser: their session
    /// cookie, with the Origin and CSRF header a change of state needs. A token
    /// no `login` issued goes as a bearer, so a test can present any string.
    pub async fn call(
        &self,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value, Option<String>) {
        let browser = token.and_then(|t| self.browsers.lock().unwrap().get(t).cloned());
        match browser {
            Some(session) => {
                let cookie = format!("hearth_session={session}");
                let csrf = hearth_control::auth::csrf_token(&session);
                let origin = self.app.web.origin.clone();
                self.request(
                    method,
                    uri,
                    &[
                        ("cookie", cookie.as_str()),
                        ("origin", origin.as_str()),
                        ("x-hearth-csrf", csrf.as_str()),
                    ],
                    body,
                )
                .await
            }
            None => self.call_cli(method, uri, token, body).await,
        }
    }

    /// As anything holding this person's CLI token: a bearer, as `hearth` sends.
    pub async fn call_cli(
        &self,
        method: &str,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value, Option<String>) {
        match token {
            Some(t) => {
                let bearer = format!("Bearer {t}");
                self.request(method, uri, &[("authorization", bearer.as_str())], body)
                    .await
            }
            None => self.request(method, uri, &[], body).await,
        }
    }

    async fn request(
        &self,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> (StatusCode, Value, Option<String>) {
        let mut req = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        let req = match body {
            Some(b) => req
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let resp = self.router.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let location = resp
            .headers()
            .get(header::LOCATION)
            .map(|v| v.to_str().unwrap().to_string());
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()));
        (status, value, location)
    }

    /// Like `call`, with arbitrary request headers, returning the response
    /// headers too.
    pub async fn send(
        &self,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> (StatusCode, Value, axum::http::HeaderMap) {
        let mut req = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            // A `login` token means the person in a browser here too, as in
            // `call`. `login_cli` gives a token that goes as a real bearer.
            let browser = (name.eq_ignore_ascii_case("authorization"))
                .then(|| value.strip_prefix("Bearer "))
                .flatten()
                .and_then(|t| self.browsers.lock().unwrap().get(t).cloned());
            if let Some(session) = browser {
                req = req
                    .header(header::COOKIE, format!("hearth_session={session}"))
                    .header(header::ORIGIN, self.app.web.origin.clone())
                    .header("x-hearth-csrf", hearth_control::auth::csrf_token(&session));
                continue;
            }
            req = req.header(*name, *value);
        }
        let req = match body {
            Some(b) => req
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(b.to_string())),
            None => req.body(Body::empty()),
        }
        .unwrap();
        let resp = self.router.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()));
        (status, value, headers)
    }

    /// Browser sign-in for `subject`, returning the session cookie's value,
    /// the full Set-Cookie header and where the browser was sent.
    pub async fn web_login(&self, subject: &str, return_to: &str) -> (String, String, String) {
        let uri = format!(
            "/auth/web/login?return_to={}",
            url::form_urlencoded::byte_serialize(return_to.as_bytes()).collect::<String>()
        );
        let (status, body, started) = self.send("GET", &uri, &[], None).await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
        let binding = started
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .find(|value| value.starts_with("hearth_login_state="))
            .expect("the browser login has a binding cookie")
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let (state, nonce, _) = self.app.auth.provider.last_authorize();
        self.app
            .auth
            .provider
            .issue("idp-code", sign(&claims(subject, &nonce), Signer::Provider));
        let (status, body, headers) = self
            .send(
                "GET",
                &format!("/auth/callback?code=idp-code&state={state}"),
                &[("cookie", &binding)],
                None,
            )
            .await;
        assert_eq!(status, StatusCode::SEE_OTHER, "{body}");
        let set_cookie = headers
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let token = set_cookie
            .split(';')
            .next()
            .unwrap()
            .strip_prefix("hearth_session=")
            .unwrap()
            .to_string();
        let location = headers
            .get(header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        (token, set_cookie, location)
    }

    pub fn login_uri(redirect: &str) -> String {
        let mut url = url::Url::parse("http://control.test/auth/login").unwrap();
        url.query_pairs_mut()
            .append_pair("redirect_uri", redirect)
            .append_pair("state", "cli-state-1")
            .append_pair("code_challenge", &pkce_challenge(CLI_VERIFIER))
            .append_pair("code_challenge_method", "S256");
        format!("{}?{}", url.path(), url.query().unwrap())
    }

    /// Steps 1 and 2: returns the provider state and the CLI's loopback URL.
    pub async fn sign_in_at_provider(
        &self,
        subject: &str,
        signer: Signer,
        nonce_override: Option<&str>,
    ) -> (String, (StatusCode, Value, Option<String>)) {
        let (status, _, location) = self
            .call("GET", &Self::login_uri(CLI_REDIRECT), None, None)
            .await;
        assert_eq!(
            status,
            StatusCode::SEE_OTHER,
            "login should redirect to the provider"
        );
        assert!(location.unwrap().starts_with("https://idp.test/authorize"));
        let (state, nonce, _) = self.app.auth.provider.last_authorize();
        self.app.auth.provider.issue(
            "idp-code",
            sign(&claims(subject, nonce_override.unwrap_or(&nonce)), signer),
        );
        let callback = self
            .call(
                "GET",
                &format!("/auth/callback?code=idp-code&state={state}"),
                None,
                None,
            )
            .await;
        (state, callback)
    }

    /// The whole flow; returns a session token.
    pub async fn login(&self, subject: &str) -> String {
        let token = self.login_cli(subject).await;
        let (browser, _, _) = self.web_login(subject, "/").await;
        self.browsers.lock().unwrap().insert(token.clone(), browser);
        token
    }

    /// A CLI session and nothing else: the token, with no browser behind `call`.
    pub async fn login_cli(&self, subject: &str) -> String {
        let (_, (status, body, location)) = self
            .sign_in_at_provider(subject, Signer::Provider, None)
            .await;
        assert_eq!(status, StatusCode::SEE_OTHER, "callback failed: {body}");
        let code = loopback_code(&location.unwrap());
        let (status, body, _) = self
            .call(
                "POST",
                "/auth/token",
                None,
                Some(json!({"code": code, "code_verifier": CLI_VERIFIER})),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body["token"].as_str().unwrap().to_string()
    }
}

/// The one-time code from a redirect to the CLI's loopback; checks the state.
pub fn loopback_code(location: &str) -> String {
    assert!(location.starts_with(CLI_REDIRECT), "{location}");
    let url = url::Url::parse(location).unwrap();
    let get = |k: &str| {
        url.query_pairs()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.into_owned())
            .unwrap()
    };
    assert_eq!(
        get("state"),
        "cli-state-1",
        "the CLI's state must come back unchanged"
    );
    get("code")
}
