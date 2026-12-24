#![cfg(feature = "synthetic-provider")]
use crate::common;
#[path = "provider_native/common.rs"]
mod native;
#[path = "native_gateway/support.rs"]
mod support;
use axum::body::Body;
use axum::http::{Request, Response, StatusCode};
use ed25519_dalek::SigningKey;
use futures_util::FutureExt;
use hearth_control::gateway_accounting::GatewayAccounting;
use hearth_control::gateway_grants::GatewayGrants;
use hearth_control::models::Models;
use hearth_control::native_gateway::{NativeGateway, ROOT_RECEIPT_HEADER};
use hearth_control::principal::Principal;
use hearth_control::threads::{NativeGatewayFactory, NativeMachineTrust, SessionLease};
use hearth_guest_session::*;
use hearth_provider_registry::*;
use http_body_util::BodyExt;
use sha2::{Digest, Sha256};
use support::*;
use tower::ServiceExt;
use uuid::Uuid;

struct Fixture {
    native: native::Fixture,
    _keys: KeyFiles,
    gateway: NativeGateway,
    lease: SessionLease,
    binding: LaunchBinding,
    trust: NativeMachineTrust,
    key: SigningKey,
    upstream: Upstream,
}
async fn fixture() -> Fixture {
    let registry = ProviderRegistry::with_native_installations(vec![NativeInstallation {
        provider: ProviderId::Codex,
        platform: Platform::LINUX_AARCH64,
        name: "native-ingress-fixture".into(),
        manifest_sha256: "ab".repeat(32),
    }])
    .unwrap();
    let f = native::fixture_for(registry, ProviderId::Codex).await;
    let keys = KeyFiles::new();
    let upstream = Upstream::start().await;
    let accounting = GatewayAccounting::new(f.db.pool.clone(), "one-accounting-process").unwrap();
    let who = Principal::User {
        id: f.person,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    accounting
        .set_limit(&who, f.team, None, 1000000)
        .await
        .unwrap();
    accounting
        .set_limit(&who, f.team, Some(f.person), 1000000)
        .await
        .unwrap();
    f.db.connect().await.execute("INSERT INTO machine_accounts(machine_id,user_id,last_written_at) VALUES($1,$2,clock_timestamp())",&[&f.machine,&f.person]).await.unwrap();
    let grants = GatewayGrants::from_pem_files(
        f.db.pool.clone(),
        accounting.clone(),
        &keys.private,
        &keys.public,
    )
    .unwrap();
    let config = keys.config(&upstream);
    let models = Models::from_config(&[config], Some("managed"), None).unwrap();
    let gateway =
        NativeGateway::new(f.db.pool.clone(), grants, accounting, models, limits()).unwrap();
    let lease = f.store.begin(f.thread).await.unwrap();
    let s = lease.scope();
    let binding = LaunchBinding {
        team: s.team,
        person: s.person,
        machine: s.machine,
        thread: s.thread,
        run: s.run,
        epoch: s.epoch as u64,
        uid: GuestUid::new(s.uid as u32).unwrap(),
        login: s.login.clone(),
        workspace: s.workspace.clone(),
        state_directory: format!("/home/{}/.local/state/hearth/{}", s.login, s.run),
        artifact: Artifact {
            name: "native-ingress-fixture".into(),
            sha256: "ab".repeat(32),
        },
        policy_sha256: PolicySnapshot::new("policy-v1", CapabilitySet::all())
            .unwrap()
            .digest()
            .trim_start_matches("sha256:")
            .into(),
        model_route: s.model_route.clone(),
    };
    let key = SigningKey::from_bytes(&[71; 32]);
    let boot = Uuid::new_v4();
    let trust = NativeMachineTrust::new(s.machine, boot, key.verifying_key().to_bytes()).unwrap();
    f.store
        .record_launch(
            &lease,
            &binding,
            boot,
            &format!("{:x}", Sha256::digest(key.verifying_key().as_bytes())),
        )
        .await
        .unwrap();
    Fixture {
        native: f,
        _keys: keys,
        gateway,
        lease,
        binding,
        trust,
        key,
        upstream,
    }
}
fn signed(f: &Fixture, token: &str, body: &[u8], key: &SigningKey, boot: Uuid) -> String {
    let headers = vec![
        (
            "authorization".into(),
            format!("Bearer {token}").into_bytes(),
        ),
        ("content-type".into(), b"application/json".to_vec()),
    ];
    let metadata = RootGatewayRequest::from_http("POST", "/v1/responses", &headers, body).unwrap();
    let now = native::unix() as u64;
    let receipt = SignedRootReceipt::sign(
        RootReceiptClaims {
            version: 1,
            machine: f.binding.machine,
            boot_id: boot,
            binding: f.binding.clone(),
            handle: f.binding.handle(),
            challenge: RootChallenge {
                nonce: Uuid::new_v4().simple().to_string() + &Uuid::new_v4().simple().to_string(),
                issued_at: now,
                expires_at: now + 15,
            },
            issued_at: now,
            payload: RootReceiptPayload::GatewayRequest { request: metadata },
        },
        key,
    )
    .unwrap();
    serde_json::to_vec(&receipt)
        .unwrap()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
async fn call(f: &Fixture, token: &str, body: Vec<u8>, proof: Option<&str>) -> Response<Body> {
    let mut req = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json");
    if let Some(p) = proof {
        req = req.header(ROOT_RECEIPT_HEADER, p);
    }
    f.gateway
        .router()
        .oneshot(req.body(Body::from(body)).unwrap())
        .await
        .unwrap()
}
async fn counts(f: &Fixture) -> (i64, i64) {
    let c = f.native.db.connect().await;
    (
        c.query_one("SELECT count(*) FROM gateway_reservations", &[])
            .await
            .unwrap()
            .get(0),
        c.query_one("SELECT count(*) FROM gateway_finalizations", &[])
            .await
            .unwrap()
            .get(0),
    )
}
async fn close(mut f: Fixture, session: Box<dyn hearth_control::threads::NativeGatewaySession>) {
    let shutdown = session.shutdown().await;
    f.upstream.close().await;
    f.native.db.drop_db().await;
    shutdown.unwrap();
}
async fn open_fixture() -> (
    Fixture,
    Box<dyn hearth_control::threads::NativeGatewaySession>,
) {
    let mut f = fixture().await;
    match f.gateway.open(&f.lease, &f.binding, &f.trust).await {
        Ok(session) => (f, session),
        Err(error) => {
            f.upstream.close().await;
            f.native.db.drop_db().await;
            panic!("production ingress must retain exact enrolled session identity: {error}");
        }
    }
}
#[tokio::test]
async fn signed_ingress_preserves_body_and_accounts_once_while_durable_nonce_refuses_replay() {
    let (f, session) = open_fixture().await;
    let outcome = std::panic::AssertUnwindSafe(async {
        let token = session.token().to_owned();
        let raw = request();
        let proof = signed(&f, &token, &raw, &f.key, f.trust.boot());
        let response = call(&f, &token, raw.clone(), Some(&proof)).await;
        let status = response.status();
        let _ = response.into_body().collect().await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(f.upstream.seen().await[0].body, raw);
        let response = call(&f, &token, raw, Some(&proof)).await;
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let _ = response.into_body().collect().await;
        assert_eq!(f.upstream.seen().await.len(), 1);
        assert_eq!(counts(&f).await, (1, 1));
    })
    .catch_unwind()
    .await;
    close(f, session).await;
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}
#[tokio::test]
async fn token_alone_wrong_root_boot_and_changed_body_cannot_reach_accounting_or_upstream() {
    let (f, session) = open_fixture().await;
    let outcome = std::panic::AssertUnwindSafe(async {
        let token = session.token().to_owned();
        let raw = request();
        let forged = SigningKey::from_bytes(&[72; 32]);
        for proof in [
            None,
            Some(signed(&f, &token, &raw, &forged, f.trust.boot())),
            Some(signed(&f, &token, &raw, &f.key, Uuid::new_v4())),
        ] {
            let response = call(&f, &token, raw.clone(), proof.as_deref()).await;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            let _ = response.into_body().collect().await;
        }
        let proof = signed(&f, &token, &raw, &f.key, f.trust.boot());
        let response = call(&f, &token, b"{}".to_vec(), Some(&proof)).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let _ = response.into_body().collect().await;
        assert!(f.upstream.seen().await.is_empty());
        assert_eq!(counts(&f).await, (0, 0));
    })
    .catch_unwind()
    .await;
    close(f, session).await;
    if let Err(payload) = outcome {
        std::panic::resume_unwind(payload);
    }
}
