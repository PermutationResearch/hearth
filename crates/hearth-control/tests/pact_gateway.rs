//! Real router/Postgres against an awaitable external PACT Provider fixture.
use crate::common;

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};

use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use common::harness::Harness;
use hearth_control::auth::SessionKind;
use hearth_control::pact::{Config, Gateway};
use hearth_control::threads::MachineAccess;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use uuid::Uuid;

const ISSUER: &str = "http://127.0.0.1:43123";
const AUDIENCE: &str = "urn:assigned:provider:audience";

#[derive(Clone)]
struct Call {
    path: String,
    headers: HeaderMap,
    body: String,
}

#[derive(Default)]
struct ProviderState {
    origin: String,
    calls: Vec<Call>,
    tokens: VecDeque<(StatusCode, Value)>,
    messages: VecDeque<(StatusCode, Value)>,
}

struct Provider {
    state: Arc<Mutex<ProviderState>>,
    origin: String,
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl Provider {
    async fn new() -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(ProviderState {
            origin: origin.clone(),
            ..Default::default()
        }));
        let app = Router::new().fallback(provider).with_state(state.clone());
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        Self {
            state,
            origin,
            stop: Some(stop),
            task: Some(task),
        }
    }

    fn calls(&self, path: &str) -> Vec<Call> {
        self.state
            .lock()
            .unwrap()
            .calls
            .iter()
            .filter(|call| call.path == path)
            .cloned()
            .collect()
    }

    fn token(&self, status: StatusCode, body: Value) {
        self.state.lock().unwrap().tokens.push_back((status, body));
    }

    async fn finish(mut self) {
        self.stop.take().unwrap().send(()).unwrap();
        self.task.take().unwrap().await.unwrap();
    }
}

impl Drop for Provider {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn provider(State(state): State<Arc<Mutex<ProviderState>>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = to_bytes(body, 1024 * 1024).await.unwrap();
    let mut state = state.lock().unwrap();
    let path = parts.uri.path().to_owned();
    state.calls.push(Call {
        path: path.clone(),
        headers: parts.headers,
        body: String::from_utf8(body.to_vec()).unwrap(),
    });
    let origin = &state.origin;
    match path.as_str() {
        "/card" => Json(json!({
            "name":"Fixture Brand",
            "supportedInterfaces":[
                {"url":"https://unused.test/grpc","protocolBinding":"GRPC","protocolVersion":"1.0"},
                {"url":format!("{origin}/a2a/brand"),"protocolBinding":"HTTP+JSON","protocolVersion":"1.0"}
            ],
            "securitySchemes":{
                "paJwt":{"httpAuthSecurityScheme":{"scheme":"Bearer","bearerFormat":"JWT"}},
                "userDelegation":{"oauth2SecurityScheme":{
                    "flows":{"deviceCode":{
                        "deviceAuthorizationUrl":format!("{origin}/device"),
                        "tokenUrl":format!("{origin}/token"),
                        "scopes":{"orders:read":"Read orders","orders:cancel":"Cancel orders"}
                    }},
                    "oauth2MetadataUrl":format!("{origin}/metadata")
                }}
            },
            "securityRequirements":[{"schemes":{"paJwt":{"list":[]}}},{"schemes":{"paJwt":{"list":[]},"userDelegation":{"list":[]}}}],
            "skills":[{"id":"orders","description":"Keep card extensions"}]
        })).into_response(),
        "/device" => Json(json!({
            "device_code":"private-device-credential",
            "user_code":"ABCD-EFGH",
            "verification_uri":format!("{origin}/login"),
            "verification_uri_complete":format!("{origin}/login?user_code=ABCD-EFGH"),
            "expires_in":600,"interval":5
        })).into_response(),
        "/token" => {
            let (status, token) = state.tokens.pop_front().expect("test must script every token response");
            (status, Json(token)).into_response()
        }
        "/a2a/brand/message:send" => {
            let (status, message) = state.messages.pop_front().unwrap_or_else(|| (StatusCode::OK, json!({
                "message":{"messageId":"reply-1","contextId":"context-1","role":"ROLE_AGENT","parts":[{"text":"Order found"}],"metadata":{"pact.receipt":{"jws":"signed-provider-receipt","claims":{"grantId":"grant-1"}}}}
            })));
            (status, [("content-type", "application/a2a+json")], Json(message)).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response()
    }
}

async fn enabled() -> Harness {
    let Harness {
        db,
        keys,
        app,
        router,
        ..
    } = Harness::new().await;
    drop(router);
    let mut app = Arc::try_unwrap(app).unwrap_or_else(|_| panic!("harness app still shared"));
    fs::set_permissions(&keys.0, fs::Permissions::from_mode(0o700)).unwrap();
    let key = keys.0.join("pact_es256.pem");
    fs::write(&key, include_str!("fixtures/attacker.p8.pem")).unwrap();
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    let gateway = Gateway::from_config(
        db.pool.clone(),
        &Config {
            issuer: ISSUER.into(),
        },
        &key,
    )
    .unwrap();
    app.control = app.control.with_pact(Some(gateway));
    let app = Arc::new(app);
    let access: Arc<dyn MachineAccess> = app.clone();
    app.threads.attach(Arc::downgrade(&access));
    let router = hearth_control::http::router(app.clone());
    Harness {
        db,
        keys,
        app,
        router,
        browsers: Default::default(),
    }
}

async fn register(h: &Harness, p: &Provider, token: &str) -> String {
    let (status, brand, _) = h
        .call(
            "POST",
            "/api/v1/pact/brands",
            Some(token),
            Some(json!({"card_url":format!("{}/card",p.origin),"audience":AUDIENCE})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{brand}");
    assert_eq!(brand["audience"], AUDIENCE);
    brand["id"].as_str().unwrap().to_owned()
}

async fn start(h: &Harness, brand: &str, token: &str) -> Value {
    let (status, consent, _) = h
        .call(
            "POST",
            &format!("/api/v1/pact/brands/{brand}/device-code"),
            Some(token),
            Some(json!({"scopes":["orders:read","orders:cancel"]})),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{consent}");
    assert!(!consent.to_string().contains("private-device-credential"));
    assert_eq!(consent["authorization"]["user_code"], "ABCD-EFGH");
    let stored: Vec<u8> =
        h.db.connect()
            .await
            .query_one(
                "SELECT credential FROM pact_device_codes WHERE id=$1",
                &[&Uuid::parse_str(consent["id"].as_str().unwrap()).unwrap()],
            )
            .await
            .unwrap()
            .get(0);
    assert!(
        !stored
            .windows(b"private-device-credential".len())
            .any(|part| part == b"private-device-credential"),
        "pending code must also be encrypted"
    );
    consent
}

async fn due(h: &Harness, id: &str) {
    h.db.connect()
        .await
        .execute(
            "UPDATE pact_device_codes SET next_poll_at=0 WHERE id=$1",
            &[&Uuid::parse_str(id).unwrap()],
        )
        .await
        .unwrap();
}

async fn poll(h: &Harness, token: &str, id: &str) -> Value {
    due(h, id).await;
    let (status, consent, _) = h
        .call(
            "POST",
            &format!("/api/v1/pact/device-codes/{id}/poll"),
            Some(token),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{consent}");
    consent
}

fn grant(access: &str, refresh: &str, scopes: &str) -> Value {
    json!({"token_type":"Bearer","access_token":access,"refresh_token":refresh,"expires_in":3600,"scope":scopes})
}

fn message(delegation: Option<&str>) -> Value {
    let mut value = json!({"message":{"messageId":"message-1","contextId":"context-1","role":"ROLE_USER","parts":[{"text":"Find my order"}]},"metadata":{"client":"kept"}});
    if let Some(id) = delegation {
        value["delegation_id"] = json!(id);
    }
    value
}

fn form(call: &Call) -> HashMap<String, String> {
    url::form_urlencoded::parse(call.body.as_bytes())
        .into_owned()
        .collect()
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn message_audit_failure_reports_that_the_provider_was_reached() {
    let h = enabled().await;
    let p = Provider::new().await;
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let brand = register(&h, &p, &admin).await;
    let client = h.db.connect().await;
    client.batch_execute(r#"
        CREATE FUNCTION reject_pact_message_audit() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN
            IF NEW.action = 'pact.message.send' THEN RAISE EXCEPTION 'injected audit failure'; END IF;
            RETURN NEW;
        END $$;
        CREATE TRIGGER reject_pact_message_audit BEFORE INSERT ON audit_events
            FOR EACH ROW EXECUTE FUNCTION reject_pact_message_audit();
    "#).await.unwrap();
    let (status, body, _) = h
        .call(
            "POST",
            &format!("/api/v1/pact/brands/{brand}/message:send"),
            Some(&alice),
            Some(message(None)),
        )
        .await;
    assert_eq!(
        p.calls("/a2a/brand/message:send").len(),
        1,
        "the provider received the message"
    );
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    let error = body["error"].as_str().unwrap();
    assert!(
        error.contains("provider responded")
            && error.contains("may have taken effect")
            && error.contains("reconcile"),
        "{error}"
    );
    assert!(
        !error.contains("injected audit failure"),
        "database diagnostics stay private"
    );
    drop(client);
    p.finish().await;
    h.db.drop_db().await;
}

#[tokio::test]
async fn public_keys_and_admin_registration_do_not_expose_credentials_or_open_user_egress() {
    let h = enabled().await;
    let p = Provider::new().await;
    let alice = h.login("alice").await;
    let admin = h.login("root-admin").await;
    let (status, public, _) = h.call("GET", "/.well-known/jwks.json", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(public["keys"][0]["alg"], "ES256");
    assert!(public["keys"][0].get("d").is_none());
    assert_eq!(
        h.call("GET", "/api/v1/pact/brands", None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let request = json!({"card_url":format!("{}/card",p.origin),"audience":AUDIENCE});
    assert_eq!(
        h.call("POST", "/api/v1/pact/brands", Some(&alice), Some(request))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert!(
        p.calls("/card").is_empty(),
        "authorization must precede egress"
    );
    let brand = register(&h, &p, &admin).await;
    let (status, brands, _) = h
        .call("GET", "/api/v1/pact/brands", Some(&alice), None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        brands["brands"][0]["card"]["skills"][0]["description"],
        "Keep card extensions"
    );
    assert_eq!(brands["brands"][0]["audience"], AUDIENCE);
    assert!(p.calls("/card")[0].headers.get("authorization").is_none());
    let (status, _, _) = h
        .call(
            "POST",
            &format!("/api/v1/pact/brands/{brand}/device-code"),
            Some(&alice),
            Some(json!({"scopes":["undeclared:scope"]})),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        p.calls("/device").is_empty(),
        "undeclared scope must not reach provider"
    );
    p.finish().await;
    h.db.drop_db().await;
}

#[tokio::test]
async fn device_polling_persists_backoff_and_narrowed_grant_then_relays_and_refreshes() {
    let h = enabled().await;
    let p = Provider::new().await;
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let brand = register(&h, &p, &admin).await;
    let consent = start(&h, &brand, &alice).await;
    let id = consent["id"].as_str().unwrap();
    let route = format!("/api/v1/pact/device-codes/{id}");
    assert_eq!(
        h.call("POST", &format!("{route}/poll"), Some(&alice), None)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert!(p.calls("/token").is_empty());
    p.token(
        StatusCode::BAD_REQUEST,
        json!({"error":"authorization_pending"}),
    );
    assert_eq!(
        poll(&h, &alice, id).await["oauth_error"],
        "authorization_pending"
    );
    p.token(StatusCode::BAD_REQUEST, json!({"error":"slow_down"}));
    let slowed = poll(&h, &alice, id).await;
    assert_eq!(slowed["interval_secs"], 10);
    assert_eq!(slowed["oauth_error"], "slow_down");
    let (_, listed, _) = h
        .call("GET", "/api/v1/pact/device-codes", Some(&alice), None)
        .await;
    assert_eq!(
        listed["consents"][0]["interval_secs"], 10,
        "backoff survives another request"
    );
    p.token(
        StatusCode::OK,
        grant("delegation-one", "refresh-one", "orders:read"),
    );
    let granted = poll(&h, &alice, id).await;
    assert_eq!(granted["state"], "granted");
    assert_eq!(granted["granted_scopes"], json!(["orders:read"]));
    assert!(!granted.to_string().contains("delegation-one"));
    let (status, reply, headers) = h
        .send(
            "POST",
            &format!("/api/v1/pact/brands/{brand}/message:send"),
            &[("authorization", &format!("Bearer {alice}"))],
            Some(message(Some(id))),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(headers["content-type"], "application/a2a+json");
    assert_eq!(
        reply["message"]["metadata"]["pact.receipt"]["jws"],
        "signed-provider-receipt"
    );
    let sent = &p.calls("/a2a/brand/message:send")[0];
    assert_eq!(
        sent.headers["x-a2a-user-delegation"],
        "Bearer delegation-one"
    );
    assert_eq!(sent.headers["a2a-version"], "1.0");
    assert_eq!(
        serde_json::from_str::<Value>(&sent.body).unwrap()["message"]["contextId"],
        "context-1"
    );
    assert!(
        serde_json::from_str::<Value>(&sent.body)
            .unwrap()
            .get("delegation_id")
            .is_none()
    );
    let (_, public, _) = h.call("GET", "/.well-known/jwks.json", None, None).await;
    let public = serde_json::from_value(public).unwrap();
    let person = h
        .app
        .auth
        .authenticate(&alice, SessionKind::Cli)
        .await
        .unwrap()
        .user_id()
        .unwrap();
    let mut signed_tokens = Vec::new();
    for call in p
        .calls("/device")
        .into_iter()
        .chain(p.calls("/token"))
        .chain(p.calls("/a2a/brand/message:send"))
    {
        let token = call.headers["authorization"]
            .to_str()
            .unwrap()
            .strip_prefix("Bearer ")
            .unwrap();
        let claims = hearth_pact::verify(token, &public, ISSUER, AUDIENCE).unwrap();
        assert_eq!(claims.sub, person.to_string());
        if call.path != "/a2a/brand/message:send" {
            assert_eq!(form(&call)["client_id"], ISSUER);
        }
        signed_tokens.push(token.to_owned());
    }
    let count = signed_tokens.len();
    signed_tokens.sort();
    signed_tokens.dedup();
    assert_eq!(
        signed_tokens.len(),
        count,
        "each request needs a fresh PA JWT"
    );
    due(&h, id).await;
    p.token(
        StatusCode::OK,
        grant("delegation-two", "refresh-two", "orders:read"),
    );
    assert_eq!(
        h.call("POST", &format!("{route}/refresh"), Some(&alice), None)
            .await
            .0,
        StatusCode::OK
    );
    due(&h, id).await;
    p.token(
        StatusCode::OK,
        grant("delegation-three", "refresh-three", "orders:read"),
    );
    assert_eq!(
        h.call("POST", &format!("{route}/refresh"), Some(&alice), None)
            .await
            .0,
        StatusCode::OK
    );
    let calls = p.calls("/token");
    assert_eq!(
        form(&calls[calls.len() - 2])["refresh_token"],
        "refresh-one"
    );
    assert_eq!(
        form(&calls[calls.len() - 1])["refresh_token"],
        "refresh-two",
        "rotated refresh is durable"
    );
    let client = h.db.connect().await;
    let stored: Vec<u8> = client
        .query_one(
            "SELECT credential FROM pact_device_codes WHERE id=$1",
            &[&Uuid::parse_str(id).unwrap()],
        )
        .await
        .unwrap()
        .get(0);
    for secret in [
        "private-device-credential",
        "delegation-three",
        "refresh-three",
    ] {
        assert!(
            !stored
                .windows(secret.len())
                .any(|part| part == secret.as_bytes())
        );
    }
    let audit = client
        .query("SELECT detail::text FROM audit_events", &[])
        .await
        .unwrap()
        .iter()
        .map(|row| row.get::<_, String>(0))
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        !audit.contains("delegation-")
            && !audit.contains("refresh-")
            && !audit.contains("private-device-credential")
    );
    p.finish().await;
    h.db.drop_db().await;
}

#[tokio::test]
async fn consent_ownership_expiry_and_forgetting_are_enforced_before_egress() {
    let h = enabled().await;
    let p = Provider::new().await;
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let bob = h.login("bob").await;
    let brand = register(&h, &p, &admin).await;
    let consent = start(&h, &brand, &alice).await;
    let id = consent["id"].as_str().unwrap();
    let route = format!("/api/v1/pact/device-codes/{id}");
    assert_eq!(
        h.call("POST", &format!("{route}/poll"), Some(&bob), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        h.call("POST", &format!("{route}/refresh"), Some(&bob), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        h.call("DELETE", &route, Some(&bob), None).await.0,
        StatusCode::NOT_FOUND
    );
    let (_, list, _) = h
        .call("GET", "/api/v1/pact/device-codes", Some(&bob), None)
        .await;
    assert_eq!(list["consents"], json!([]));
    let message_route = format!("/api/v1/pact/brands/{brand}/message:send");
    assert_eq!(
        h.call("POST", &message_route, Some(&bob), Some(message(Some(id))))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert!(p.calls("/token").is_empty() && p.calls("/a2a/brand/message:send").is_empty());
    p.token(
        StatusCode::OK,
        grant("owned-access", "owned-refresh", "orders:read"),
    );
    poll(&h, &alice, id).await;
    let client = h.db.connect().await;
    client
        .execute(
            "UPDATE pact_device_codes SET expires_at=0 WHERE id=$1",
            &[&Uuid::parse_str(id).unwrap()],
        )
        .await
        .unwrap();
    assert_eq!(
        h.call(
            "POST",
            &message_route,
            Some(&alice),
            Some(message(Some(id)))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        h.call(
            "POST",
            &message_route,
            Some(&alice),
            Some(message(Some(&Uuid::new_v4().to_string())))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert!(p.calls("/a2a/brand/message:send").is_empty());
    assert_eq!(
        h.call("DELETE", &route, Some(&alice), None).await.0,
        StatusCode::NO_CONTENT
    );
    let row = client
        .query_one(
            "SELECT state,credential FROM pact_device_codes WHERE id=$1",
            &[&Uuid::parse_str(id).unwrap()],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>(0), "denied");
    assert!(row.get::<_, Option<Vec<u8>>>(1).is_none());
    p.finish().await;
    h.db.drop_db().await;
}

#[tokio::test]
async fn token_scope_expansion_is_refused_and_terminal_oauth_errors_clear_credentials() {
    let h = enabled().await;
    let p = Provider::new().await;
    let admin = h.login("root-admin").await;
    let alice = h.login("alice").await;
    let brand = register(&h, &p, &admin).await;
    let consent = start(&h, &brand, &alice).await;
    let id = consent["id"].as_str().unwrap();
    due(&h, id).await;
    p.token(
        StatusCode::OK,
        grant("bad-access", "bad-refresh", "unrequested:scope"),
    );
    assert_eq!(
        h.call(
            "POST",
            &format!("/api/v1/pact/device-codes/{id}/poll"),
            Some(&alice),
            None
        )
        .await
        .0,
        StatusCode::BAD_GATEWAY
    );
    let calls = p.calls("/token").len();
    assert_eq!(
        h.call(
            "POST",
            &format!("/api/v1/pact/device-codes/{id}/poll"),
            Some(&alice),
            None
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        p.calls("/token").len(),
        calls,
        "overscoped response must still persist polling cadence"
    );
    p.token(
        StatusCode::OK,
        grant("narrow-access", "narrow-refresh", "orders:read"),
    );
    poll(&h, &alice, id).await;
    due(&h, id).await;
    p.token(
        StatusCode::OK,
        grant(
            "expanded-access",
            "expanded-refresh",
            "orders:read orders:cancel",
        ),
    );
    assert_eq!(
        h.call(
            "POST",
            &format!("/api/v1/pact/device-codes/{id}/refresh"),
            Some(&alice),
            None
        )
        .await
        .0,
        StatusCode::BAD_GATEWAY
    );
    let (_, list, _) = h
        .call("GET", "/api/v1/pact/device-codes", Some(&alice), None)
        .await;
    assert_eq!(
        list["consents"][0]["granted_scopes"],
        json!(["orders:read"])
    );
    let malformed = start(&h, &brand, &alice).await;
    let malformed_id = malformed["id"].as_str().unwrap();
    due(&h, malformed_id).await;
    p.token(
        StatusCode::OK,
        json!({"token_type":"Bearer","expires_in":3600,"scope":"orders:read"}),
    );
    let malformed_route = format!("/api/v1/pact/device-codes/{malformed_id}/poll");
    assert_eq!(
        h.call("POST", &malformed_route, Some(&alice), None).await.0,
        StatusCode::BAD_GATEWAY
    );
    let calls = p.calls("/token").len();
    assert_eq!(
        h.call("POST", &malformed_route, Some(&alice), None).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        p.calls("/token").len(),
        calls,
        "malformed success must not reset polling cadence"
    );
    for (error, state, expected_status) in [
        ("access_denied", "denied", StatusCode::OK),
        ("expired_token", "expired", StatusCode::OK),
        ("invalid_client", "denied", StatusCode::BAD_GATEWAY),
    ] {
        let consent = start(&h, &brand, &alice).await;
        let id = consent["id"].as_str().unwrap();
        p.token(StatusCode::BAD_REQUEST, json!({"error":error}));
        due(&h, id).await;
        let (status, body, _) = h
            .call(
                "POST",
                &format!("/api/v1/pact/device-codes/{id}/poll"),
                Some(&alice),
                None,
            )
            .await;
        assert_eq!(status, expected_status, "{error}: {body}");
        let row =
            h.db.connect()
                .await
                .query_one(
                    "SELECT credential,state FROM pact_device_codes WHERE id=$1",
                    &[&Uuid::parse_str(id).unwrap()],
                )
                .await
                .unwrap();
        assert!(
            row.get::<_, Option<Vec<u8>>>(0).is_none(),
            "{error} must erase device credential"
        );
        assert_eq!(row.get::<_, String>(1), state, "terminal error {error}");
    }
    let consent = start(&h, &brand, &alice).await;
    let id = consent["id"].as_str().unwrap();
    h.db.connect()
        .await
        .execute(
            "UPDATE pact_device_codes SET expires_at=0 WHERE id=$1",
            &[&Uuid::parse_str(id).unwrap()],
        )
        .await
        .unwrap();
    let before = p.calls("/token").len();
    assert_eq!(poll(&h, &alice, id).await["state"], "expired");
    assert_eq!(
        p.calls("/token").len(),
        before,
        "local expiry must avoid token egress"
    );
    p.finish().await;
    h.db.drop_db().await;
}

#[tokio::test]
async fn pact_upgrade_preserves_existing_people_and_grants_runtime_table_access() {
    use hearth_control::db::{self, MIGRATIONS};
    let boundary = MIGRATIONS
        .iter()
        .position(|migration| migration.version > 57)
        .unwrap();
    let db = common::TestDb::with_migrations(&MIGRATIONS[..boundary]).await;
    let mut owner = db.connect().await;
    let person = Uuid::new_v4();
    owner.execute("INSERT INTO users(id,oidc_issuer,oidc_subject) VALUES($1,'https://existing.test','existing-person')", &[&person]).await.unwrap();
    let expected: Vec<i32> = MIGRATIONS[boundary..]
        .iter()
        .map(|migration| migration.version)
        .collect();
    assert_eq!(db::migrate(&mut owner).await.unwrap(), expected);
    assert!(
        db::migrate(&mut owner).await.unwrap().is_empty(),
        "migration replay must be idempotent"
    );
    let runtime = db::pool_as(&db.url, 2, Some(db::RUNTIME_ROLE)).unwrap();
    let serving = runtime.get().await.unwrap();
    assert_eq!(
        serving
            .query_one("SELECT current_user::text", &[])
            .await
            .unwrap()
            .get::<_, String>(0),
        db::RUNTIME_ROLE
    );
    assert_eq!(
        serving
            .query_one("SELECT oidc_subject FROM users WHERE id=$1", &[&person])
            .await
            .unwrap()
            .get::<_, String>(0),
        "existing-person"
    );
    let brand = Uuid::new_v4();
    serving.execute("INSERT INTO pact_brands(id,card_url,audience,card) VALUES($1,'https://brand.test/card','assigned-audience','{}'::jsonb)", &[&brand]).await.unwrap();
    let consent = Uuid::new_v4();
    let encrypted_fixture = vec![1u8, 2, 3];
    serving.execute("INSERT INTO pact_device_codes(id,person_id,brand_id,requested_scopes,state,credential,authorization_info,expires_at,interval_secs,next_poll_at) VALUES($1,$2,$3,ARRAY['orders:read'],'pending',$4,'{}'::jsonb,600,5,5)", &[&consent,&person,&brand,&encrypted_fixture]).await.unwrap();
    assert_eq!(
        serving
            .query_one(
                "SELECT count(*) FROM pact_device_codes WHERE person_id=$1",
                &[&person]
            )
            .await
            .unwrap()
            .get::<_, i64>(0),
        1
    );
    serving
        .execute(
            "UPDATE pact_device_codes SET state='denied',credential=NULL WHERE id=$1",
            &[&consent],
        )
        .await
        .unwrap();
    drop(serving);
    runtime.close();
    db.drop_db().await;
}
