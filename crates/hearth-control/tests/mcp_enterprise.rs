#![cfg(feature = "enterprise-mcp")]
//! Enterprise access tokens use the real MCP route and existing person permissions.
mod common;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use hearth_control::auth::Auth;
use hearth_control::console::Console;
use hearth_control::enterprise_mcp::{EnterpriseMcpServer, ServerConfig};
use hearth_control::http::{App, Web, router};
use hearth_control::models::Models;
use hearth_control::service::Control;
use hearth_control::threads::Threads;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;
use uuid::Uuid;

use common::idp::{self, FakeIdp, Signer};
use common::{FakeRpc, TempDir, TestDb};

async fn request(router: &axum::Router, token: &str, message: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(message.to_string()))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn enterprise_token_maps_verified_subject_and_keeps_person_permissions() {
    let db = TestDb::new().await;
    let client = db.connect().await;
    let alice = Uuid::new_v4();
    client.execute(
        "INSERT INTO users(id,oidc_issuer,oidc_subject,email) VALUES($1,$2,'alice','alice@example.test')",
        &[&alice, &idp::ISSUER],
    ).await.unwrap();
    client
        .execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'other','Other')",
            &[&Uuid::new_v4()],
        )
        .await
        .unwrap();
    let cli_token = "existing-human-session";
    client.execute("INSERT INTO sessions(id,user_id,token_sha256,expires_at) VALUES($1,$2,$3,clock_timestamp()+interval '1 hour')", &[&Uuid::new_v4(), &alice, &hearth_control::secret::sha256_hex(cli_token)]).await.unwrap();
    let keys = TempDir::new();
    let key = keys.0.join("as.jwk");
    std::fs::write(&key, serde_json::to_vec(&idp::jwks().keys[0]).unwrap()).unwrap();
    let config = ServerConfig {
        authorization_issuer: "https://authz.test".into(),
        identity_issuer: idp::ISSUER.into(),
        resource: "https://control.test/mcp".into(),
        scope: "hearth.read".into(),
        jwk_file: key,
    };
    let mut web = Web::from_public_url("https://control.test", Console::Embedded).unwrap();
    web.enterprise_mcp_server = Some(
        EnterpriseMcpServer::new(
            db.pool.clone(),
            &config,
            idp::ISSUER,
            "https://control.test",
        )
        .unwrap(),
    );
    let app = Arc::new(App {
        control: Control::new(db.pool.clone(), FakeRpc::new()),
        auth: Auth::new(db.pool.clone(), FakeIdp::new(), idp::ISSUER, vec![], 12),
        threads: Threads::new(db.pool.clone(), Models::default(), Duration::from_secs(30)),
        web,
    });
    let router = router(app);
    let default_app = Arc::new(App {
        control: Control::new(db.pool.clone(), FakeRpc::new()),
        auth: Auth::new(db.pool.clone(), FakeIdp::new(), idp::ISSUER, vec![], 12),
        threads: Threads::new(db.pool.clone(), Models::default(), Duration::from_secs(30)),
        web: Web::from_public_url("https://control.test", Console::Embedded).unwrap(),
    });
    let default_router = hearth_control::http::router(default_app);
    let (status, _) = request(
        &default_router,
        cli_token,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "ordinary sessions still work when enterprise mode is absent"
    );
    let issued = idp::now();
    let token = |subject: &str, audience: &str, scope: &str, signer| {
        idp::sign(
            &json!({
                "iss": "https://authz.test", "aud": audience,
                "sub": format!("{}:{subject}", idp::ISSUER), "act": {"sub": idp::ISSUER},
                "iat": issued, "exp": issued+300, "scope": scope, "email": "alice@example.test"
            }),
            signer,
        )
    };
    let valid = token(
        "alice",
        "https://control.test/mcp",
        "hearth.read",
        Signer::Provider,
    );
    let list = json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
    let (status, _) = request(&router, cli_token, list.clone()).await;
    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "enterprise mode must not accept a personal Hearth session"
    );
    let (status, reply) = request(&router, &valid, list.clone()).await;
    assert_eq!(status, StatusCode::OK, "verified enterprise token: {reply}");
    assert_eq!(reply["result"]["tools"].as_array().unwrap().len(), 3);
    let other_api = Request::builder()
        .method("GET")
        .uri("/api/v1/me")
        .header(header::AUTHORIZATION, format!("Bearer {valid}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        router.clone().oneshot(other_api).await.unwrap().status(),
        StatusCode::UNAUTHORIZED,
        "an MCP token must not authenticate to the general API"
    );
    let (status, _) = request(&router, &valid, json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"machine.status","arguments":{"team":"other","machine":"dev"}}})).await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "mapped user must still need team access"
    );
    for bad in [
        token(
            "other",
            "https://control.test/mcp",
            "hearth.read",
            Signer::Provider,
        ),
        token(
            "alice",
            "https://elsewhere.test/mcp",
            "hearth.read",
            Signer::Provider,
        ),
        token(
            "alice",
            "https://control.test/mcp",
            "hearth.write",
            Signer::Provider,
        ),
        token(
            "alice",
            "https://control.test/mcp",
            "hearth.read",
            Signer::Attacker,
        ),
        idp::sign(
            &json!({"iss":"https://authz.test", "aud":"https://control.test/mcp",
            "sub":format!("{}:alice", idp::ISSUER), "act":{"sub":idp::ISSUER},
            "iat":idp::now(), "exp":idp::now()+3600, "scope":"hearth.read"}),
            Signer::Provider,
        ),
        idp::sign(
            &json!({"iss":"https://authz.test", "aud":"https://control.test/mcp",
            "sub":format!("{}:alice", idp::ISSUER), "act":{"sub":idp::ISSUER},
            "exp":issued+300, "scope":"hearth.read"}),
            Signer::Provider,
        ),
        idp::sign(
            &json!({"iss":"https://authz.test", "aud":"https://control.test/mcp",
            "sub":format!("{}:alice", idp::ISSUER), "act":{"sub":"https://other-idp.test"},
            "iat":issued, "exp":issued+300, "scope":"hearth.read"}),
            Signer::Provider,
        ),
        idp::sign(
            &json!({"iss":"https://authz.test", "aud":"https://control.test/mcp",
            "sub":format!("{}:alice", idp::ISSUER), "act":{"sub":idp::ISSUER},
            "iat":issued-300, "exp":issued-1, "scope":"hearth.read"}),
            Signer::Provider,
        ),
    ] {
        let (status, _) = request(&router, &bad, list.clone()).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "invalid or unmapped token must be refused"
        );
    }
    for authorization in [None, Some("not-a-bearer")] {
        let mut builder = Request::builder()
            .method("POST")
            .uri("/mcp")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(value) = authorization {
            builder = builder.header(header::AUTHORIZATION, value);
        }
        let request = builder.body(Body::from(list.to_string())).unwrap();
        assert_eq!(
            router.clone().oneshot(request).await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }
    let rows = client.query("SELECT actor_user_id,outcome,detail::text FROM audit_events WHERE action='mcp.enterprise.authenticate' ORDER BY id", &[]).await.unwrap();
    assert_eq!(rows.len(), 13);
    assert_eq!(rows[1].get::<_, Option<Uuid>>(0), Some(alice));
    assert!(
        rows.iter()
            .all(|row| !row.get::<_, String>(2).contains(&valid))
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row.get::<_, String>(1) == "denied")
            .count(),
        11
    );
    client.batch_execute("CREATE FUNCTION deny_enterprise_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.action = 'mcp.enterprise.authenticate' THEN RAISE EXCEPTION 'audit unavailable'; END IF; RETURN NEW; END $$; CREATE TRIGGER deny_enterprise_audit BEFORE INSERT ON audit_events FOR EACH ROW EXECUTE FUNCTION deny_enterprise_audit();").await.unwrap();
    let (status, _) = request(&router, &valid, list).await;
    assert_eq!(
        status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "audit failure must fail closed"
    );
}

#[test]
fn serving_rejects_enterprise_configuration_until_security_gates_pass() {
    let text = r#"
state_dir = "/tmp/hearth"
database_url = "host=/tmp"
public_url = "https://control.test"
[oidc]
issuer = "https://idp.test"
client_id = "hearth"
client_secret_file = "/tmp/secret"
[enterprise_mcp_server]
authorization_issuer = "https://authz.test"
identity_issuer = "https://idp.test"
resource = "https://control.test/mcp"
scope = "hearth.read"
jwk_file = "/tmp/as.jwk"
"#;
    let config: hearth_control::config::Config = toml::from_str(text).unwrap();
    let error = config
        .check_serving()
        .expect_err("enterprise MCP is not qualified for serving");
    assert!(error.to_string().contains("enterprise MCP"), "{error}");
}

#[tokio::test]
#[ignore = "requires the isolated live AuthPlane provider fixture"]
async fn live_authplane_token_authenticates_through_mcp_route() {
    let token = std::env::var("HEARTH_TEST_AUTHPLANE_TOKEN").expect("fixture access token");
    let keys: Value =
        serde_json::from_str(&std::env::var("HEARTH_TEST_AUTHPLANE_JWKS").expect("fixture JWKS"))
            .unwrap();
    let db = TestDb::new().await;
    let client = db.connect().await;
    client.execute(
        "INSERT INTO users(id,oidc_issuer,oidc_subject) VALUES($1,'https://8.8.8.8:18443','alice')",
        &[&Uuid::new_v4()],
    ).await.unwrap();
    let dir = TempDir::new();
    let path = dir.0.join("authplane.jwk");
    std::fs::write(&path, serde_json::to_vec(&keys["keys"][0]).unwrap()).unwrap();
    let config = ServerConfig {
        authorization_issuer: "https://authz.example.test".into(),
        identity_issuer: "https://8.8.8.8:18443".into(),
        resource: "https://resource.example.test/mcp".into(),
        scope: "tools/echo".into(),
        jwk_file: path,
    };
    let mut web = Web::from_public_url("https://resource.example.test", Console::Embedded).unwrap();
    web.enterprise_mcp_server = Some(
        EnterpriseMcpServer::new(
            db.pool.clone(),
            &config,
            &config.identity_issuer,
            "https://resource.example.test",
        )
        .unwrap(),
    );
    let app = Arc::new(App {
        control: Control::new(db.pool.clone(), FakeRpc::new()),
        auth: Auth::new(
            db.pool.clone(),
            FakeIdp::new(),
            &config.identity_issuer,
            vec![],
            12,
        ),
        threads: Threads::new(db.pool.clone(), Models::default(), Duration::from_secs(30)),
        web,
    });
    let (status, _) = request(
        &router(app),
        &token,
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "live provider token must pass through the real MCP route"
    );
    println!("AUTHPLANE_LIVE_ROUTE_OK");
}
