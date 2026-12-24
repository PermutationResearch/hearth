#![cfg(feature = "synthetic-provider")]
use crate::common;
use common::{TempDir, TestDb};
use hearth_control::gateway_accounting::GatewayAccounting;
use hearth_control::gateway_grants::{GATEWAY_AUDIENCE, GATEWAY_ISSUER, GatewayGrants};
use hearth_control::threads::ProviderSessions;
use hearth_provider_registry::*;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde_json::Value;
use serde_json::json;
use std::collections::BTreeSet;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use uuid::Uuid;

struct Fixture {
    db: TestDb,
    keys: KeyFiles,
    store: ProviderSessions,
    thread: Uuid,
    person: Uuid,
    machine: Uuid,
    team: Uuid,
}
async fn fixture() -> Fixture {
    let db = TestDb::new().await;
    let c = db.connect().await;
    let person = Uuid::new_v4();
    let team = Uuid::new_v4();
    let host = Uuid::new_v4();
    let machine = Uuid::new_v4();
    let thread = Uuid::new_v4();
    c.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,unix_name,unix_uid) VALUES($1,'test','person','alice',2000)",&[&person]).await.unwrap();
    c.execute(
        "INSERT INTO teams(id,slug,name) VALUES($1,'runtime','Runtime')",
        &[&team],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'owner')",
        &[&team, &person],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'host','operator','localhost',22,'fixture-key','test','aarch64')",&[&host]).await.unwrap();
    c.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-0123456789ab','ubuntu',1,512,'running')",&[&machine,&team,&host]).await.unwrap();
    c.execute(
        "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
        &[&machine, &person],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO machine_accounts(machine_id,user_id,last_written_at) VALUES($1,$2,clock_timestamp())",&[&machine,&person]).await.unwrap();
    let registry = ProviderRegistry::synthetic_fixture();
    let binding = registry
        .resolve(&SelectionRequest {
            provider: Some(ProviderId::Synthetic),
            platform: Platform::LINUX_AARCH64,
            route: ModelRoute {
                id: "managed".into(),
                api: ModelApi::OpenaiResponses,
                authorized: true,
            },
            authorized_providers: BTreeSet::from([ProviderId::Synthetic]),
            negotiated: Some(CapabilitySet::all()),
            policy: PolicySnapshot::new("policy-v1", CapabilitySet::all()).unwrap(),
            required: CapabilitySet::from([Capability::TextPrompt]),
        })
        .unwrap();
    let binding: serde_json::Value = serde_json::from_str(&binding.encode().unwrap()).unwrap();
    c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,provider,provider_binding,workdir,state,lease_owner,lease_expires_at) VALUES($1,$2,$3,$4,'work','managed','fixture','synthetic',$5,'/home/alice/project','running','control-tests',clock_timestamp()+interval '5 minutes')",&[&thread,&team,&machine,&person,&binding]).await.unwrap();
    c.execute(
        "INSERT INTO machine_event_counters(machine_id,seq) VALUES($1,1)",
        &[&machine],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,actor_user,kind,payload) VALUES($1,1,$2,1,'user',$3,'user.message',$4)",&[&thread,&machine,&person,&json!({"text":"work"})]).await.unwrap();
    c.execute(
        "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1",
        &[&machine],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,2,$2,2,'system','turn.started','{}')",&[&thread,&machine]).await.unwrap();
    let store = ProviderSessions::new(
        db.pool.clone(),
        "control-tests",
        registry,
        Duration::from_secs(30),
    )
    .unwrap();
    Fixture {
        keys: KeyFiles::new(),
        db,
        store,
        thread,
        person,
        machine,
        team,
    }
}

struct KeyFiles {
    _dir: TempDir,
    private: PathBuf,
    public: PathBuf,
}
impl KeyFiles {
    fn new() -> Self {
        let dir = TempDir::new();
        std::fs::set_permissions(&dir.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        let private = dir.0.join("gateway.pem");
        let public = dir.0.join("gateway.pub.pem");
        assert!(
            Command::new("/usr/bin/openssl")
                .args(["genpkey", "-algorithm", "ED25519", "-out"])
                .arg(&private)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            Command::new("/usr/bin/openssl")
                .args(["pkey", "-in"])
                .arg(&private)
                .args(["-pubout", "-out"])
                .arg(&public)
                .status()
                .unwrap()
                .success()
        );
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&public, std::fs::Permissions::from_mode(0o644)).unwrap();
        Self {
            _dir: dir,
            private,
            public,
        }
    }
}
impl Fixture {
    fn grants(&self) -> GatewayGrants {
        GatewayGrants::from_pem_files(
            self.db.pool.clone(),
            GatewayAccounting::new(self.db.pool.clone(), "control-tests").unwrap(),
            &self.keys.private,
            &self.keys.public,
        )
        .unwrap()
    }
}
fn claims(token: &str, keys: &KeyFiles) -> Value {
    let mut validation = Validation::new(Algorithm::EdDSA);
    validation.set_audience(&["gateway"]);
    validation.set_issuer(&["hearth-native-gateway/v1"]);
    validation.leeway = 0;
    validation.validate_nbf = true;
    decode::<Value>(
        token,
        &DecodingKey::from_ed_pem(&std::fs::read(&keys.public).unwrap()).unwrap(),
        &validation,
    )
    .unwrap()
    .claims
}
fn signed(value: &Value, keys: &KeyFiles) -> String {
    encode(
        &Header::new(Algorithm::EdDSA),
        value,
        &EncodingKey::from_ed_pem(&std::fs::read(&keys.private).unwrap()).unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn grants_sign_full_hearth_scope_and_cap_expiry_without_recording_bearer_secrets() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let grants = f.grants();
    let issued = grants.mint(&lease).await.unwrap();
    let c = claims(issued.token(), &f.keys);
    assert_eq!(GATEWAY_AUDIENCE, "gateway");
    assert_eq!(GATEWAY_ISSUER, "hearth-native-gateway/v1");
    for (name, id) in [
        ("sub", f.person),
        ("team", f.team),
        ("machine", f.machine),
        ("thread", f.thread),
        ("session", lease.scope().session),
        ("run", lease.scope().run),
        ("jti", issued.jti()),
    ] {
        assert_eq!(c[name], id.to_string(), "claim {name}");
    }
    assert_eq!(c["epoch"], lease.scope().epoch);
    assert_eq!(c["model_route"], "managed");
    assert!(
        c.get("uid").is_none(),
        "grant identity is not a UID assertion"
    );
    assert!(c.get("login").is_none());
    assert_eq!(c["iat"], c["nbf"]);
    let exp = c["exp"].as_i64().unwrap();
    assert!(exp > c["iat"].as_i64().unwrap());
    assert!(exp - c["iat"].as_i64().unwrap() <= 300);
    assert_eq!(issued.expires_at_unix(), exp);
    let db = f.db.connect().await;
    let ceiling:i64=db.query_one("SELECT floor(extract(epoch FROM LEAST(s.expires_at,t.lease_expires_at)))::bigint FROM provider_runtime_sessions s JOIN threads t ON t.id=s.thread_id WHERE s.id=$1",&[&lease.scope().session]).await.unwrap().get(0);
    assert!(exp <= ceiling);
    let scope = grants.verify(issued.token(), f.machine).await.unwrap();
    assert_eq!(scope.scope(), lease.scope());
    let row = db
        .query_one(
            "SELECT count(*),max(claims_digest) FROM native_gateway_grants WHERE jti=$1",
            &[&issued.jti()],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, i64>(0), 1);
    assert_eq!(row.get::<_, Option<String>>(1).unwrap().len(), 64);
    let audit: Value = db
        .query_one(
            "SELECT detail FROM audit_events WHERE action='gateway.grant.mint'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert!(
        !audit.to_string().contains(issued.token()),
        "audit never contains bearer credentials"
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn modified_or_unregistered_signed_claims_and_wrong_algorithm_are_rejected() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let grants = f.grants();
    let issued = grants.mint(&lease).await.unwrap();
    let original = claims(issued.token(), &f.keys);
    for (field, value) in [
        ("aud", json!("otlp")),
        ("iss", json!("other")),
        ("sub", json!(Uuid::new_v4())),
        ("machine", json!(Uuid::new_v4())),
        ("thread", json!(Uuid::new_v4())),
        ("session", json!(Uuid::new_v4())),
        ("run", json!(Uuid::new_v4())),
        ("epoch", json!(2)),
        ("model_route", json!("other-route")),
        ("jti", json!(Uuid::new_v4())),
        ("nbf", json!(original["iat"].as_i64().unwrap() + 600)),
        ("exp", json!(original["iat"].as_i64().unwrap() - 1)),
    ] {
        let mut changed = original.clone();
        changed[field] = value;
        assert!(
            grants
                .verify(&signed(&changed, &f.keys), f.machine)
                .await
                .is_err(),
            "changed {field} must fail"
        );
    }
    let attacker = KeyFiles::new();
    assert!(
        grants
            .verify(&signed(&original, &attacker), f.machine)
            .await
            .is_err(),
        "correct claims signed by another key must fail"
    );
    let wrong_algorithm = encode(
        &Header::new(Algorithm::HS256),
        &original,
        &EncodingKey::from_secret(b"test-only-hmac-key"),
    )
    .unwrap();
    assert!(grants.verify(&wrong_algorithm, f.machine).await.is_err());
    assert!(grants.verify("not-a-jwt", f.machine).await.is_err());
    f.db.drop_db().await;
}

#[tokio::test]
async fn ingress_machine_is_transport_authority_independent_of_the_signed_machine_claim() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let grants = f.grants();
    let issued = grants.mint(&lease).await.unwrap();
    assert!(grants.verify(issued.token(), Uuid::new_v4()).await.is_err());
    assert!(
        grants.verify(issued.token(), f.machine).await.is_ok(),
        "failed wrong-ingress verification must not revoke the real grant"
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn current_access_revocation_blocks_existing_grants_and_new_mints() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let grants = f.grants();
    let issued = grants.mint(&lease).await.unwrap();
    f.db.connect()
        .await
        .execute(
            "DELETE FROM team_members WHERE team_id=$1 AND user_id=$2",
            &[&f.team, &f.person],
        )
        .await
        .unwrap();
    assert!(grants.verify(issued.token(), f.machine).await.is_err());
    assert!(grants.mint(&lease).await.is_err());
    f.db.drop_db().await;
}

#[tokio::test]
async fn interrupted_or_expired_session_cannot_use_or_refresh_a_grant() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let grants = f.grants();
    let issued = grants.mint(&lease).await.unwrap();
    f.db.connect().await.execute("UPDATE provider_runtime_sessions SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1",&[&lease.scope().session]).await.unwrap();
    assert!(grants.verify(issued.token(), f.machine).await.is_err());
    assert!(grants.mint(&lease).await.is_err());
    // A separate live session is interrupted through Hearth's public store.
    let g = fixture().await;
    let live = g.store.begin(g.thread).await.unwrap();
    let gs = g.grants();
    let token = gs.mint(&live).await.unwrap();
    g.store
        .interrupt(&live, "transport lost; cleanup uncertain")
        .await
        .unwrap();
    assert!(gs.verify(token.token(), g.machine).await.is_err());
    assert!(gs.mint(&live).await.is_err());
    f.db.drop_db().await;
    g.db.drop_db().await;
}

#[tokio::test]
async fn revocation_is_durable_idempotent_and_audited_without_mutating_the_mint() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let grants = f.grants();
    let issued = grants.mint(&lease).await.unwrap();
    let bound_scope = grants.verify(issued.token(), f.machine).await.unwrap();
    grants
        .revoke(issued.jti(), "operator stopped run")
        .await
        .unwrap();
    grants
        .revoke(issued.jti(), "operator stopped run")
        .await
        .unwrap();
    assert!(grants.verify(issued.token(), f.machine).await.is_err());
    let accounting = GatewayAccounting::new(f.db.pool.clone(), "control-tests").unwrap();
    assert!(
        accounting.revalidate_scope(&bound_scope).await.is_err(),
        "an already verified scope must retain grant revocation authority"
    );
    assert!(
        accounting
            .reserve(&bound_scope, Uuid::new_v4(), 1, Duration::from_secs(30))
            .await
            .is_err(),
        "a revoked grant-bound scope cannot admit a new upstream request"
    );
    let db = f.db.connect().await;
    assert_eq!(
        db.query_one(
            "SELECT count(*) FROM native_gateway_grant_revocations WHERE jti=$1",
            &[&issued.jti()]
        )
        .await
        .unwrap()
        .get::<_, i64>(0),
        1
    );
    assert_eq!(
        db.query_one(
            "SELECT count(*) FROM audit_events WHERE action='gateway.grant.revoke'",
            &[]
        )
        .await
        .unwrap()
        .get::<_, i64>(0),
        1
    );
    for sql in [
        "UPDATE native_gateway_grants SET expires_at=clock_timestamp()",
        "DELETE FROM native_gateway_grants",
        "TRUNCATE native_gateway_grants CASCADE",
        "UPDATE native_gateway_grant_revocations SET reason='changed'",
        "DELETE FROM native_gateway_grant_revocations",
    ] {
        assert!(
            db.execute(sql, &[]).await.is_err(),
            "{sql}: grant records are append-only"
        );
    }
    f.db.drop_db().await;
}

#[tokio::test]
async fn unprotected_symlink_missing_relative_and_mismatched_keys_are_refused() {
    let f = fixture().await;
    let create = |private: &std::path::Path, public: &std::path::Path| {
        GatewayGrants::from_pem_files(
            f.db.pool.clone(),
            GatewayAccounting::new(f.db.pool.clone(), "control-tests").unwrap(),
            private,
            public,
        )
    };
    std::fs::set_permissions(&f.keys.private, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        create(&f.keys.private, &f.keys.public).is_err(),
        "private signing key must not be group/world readable"
    );
    std::fs::set_permissions(&f.keys.private, std::fs::Permissions::from_mode(0o600)).unwrap();
    let link = f.keys._dir.0.join("symlink.pem");
    std::os::unix::fs::symlink(&f.keys.private, &link).unwrap();
    assert!(create(&link, &f.keys.public).is_err());
    assert!(create(&f.keys._dir.0.join("missing.pem"), &f.keys.public).is_err());
    assert!(create(std::path::Path::new("gateway.pem"), &f.keys.public).is_err());
    let other = KeyFiles::new();
    assert!(
        create(&f.keys.private, &other.public).is_err(),
        "sign and verify PEMs must form one keypair"
    );
    std::fs::set_permissions(&f.keys.public, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert!(
        create(&f.keys.private, &f.keys.public).is_err(),
        "public verification key must not be group/world writable"
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn failed_mint_audit_rolls_back_the_grant_record_atomically() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let grants = f.grants();
    let _existing = grants.mint(&lease).await.unwrap();
    let db = f.db.connect().await;
    db.batch_execute("CREATE FUNCTION reject_test_grant_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.action='gateway.grant.mint' THEN RAISE EXCEPTION 'test mint audit rejection'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_test_grant_audit BEFORE INSERT ON audit_events FOR EACH ROW EXECUTE FUNCTION reject_test_grant_audit();").await.unwrap();
    assert!(grants.mint(&lease).await.is_err());
    assert_eq!(
        db.query_one("SELECT count(*) FROM native_gateway_grants", &[])
            .await
            .unwrap()
            .get::<_, i64>(0),
        1,
        "a new grant is not retained when its audit fails"
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn verification_rechecks_expiry_after_the_grant_share_lock_waits() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let mut blocker = f.db.connect().await;
    blocker.execute("UPDATE provider_runtime_sessions SET expires_at=clock_timestamp()+interval '3 seconds' WHERE id=$1",&[&lease.scope().session]).await.unwrap();
    let grants = f.grants();
    let issued = grants.mint(&lease).await.unwrap();
    let observer = f.db.connect().await;
    let tx = blocker.transaction().await.unwrap();
    tx.query_one(
        "SELECT jti FROM native_gateway_grants WHERE jti=$1 FOR UPDATE",
        &[&issued.jti()],
    )
    .await
    .unwrap();
    let blocker_pid: i32 = tx
        .query_one("SELECT pg_backend_pid()", &[])
        .await
        .unwrap()
        .get(0);
    let release = async {
        tokio::time::timeout(Duration::from_secs(8),async {
            loop {
                let blocked:bool=observer.query_one("SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE datname=current_database() AND $1=ANY(pg_blocking_pids(pid)))",&[&blocker_pid]).await.unwrap().get(0);
                if blocked { break; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.expect("verification must reach the held grant SHARE lock");
        assert!(
            observer
                .query_one(
                    "SELECT expires_at>clock_timestamp() FROM native_gateway_grants WHERE jti=$1",
                    &[&issued.jti()]
                )
                .await
                .unwrap()
                .get::<_, bool>(0),
            "verification must wait while its signed grant is still live"
        );
        tokio::time::timeout(Duration::from_secs(8),async {
            loop {
                if observer.query_one("SELECT expires_at<=clock_timestamp() FROM native_gateway_grants WHERE jti=$1",&[&issued.jti()]).await.unwrap().get::<_,bool>(0) { break; }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.expect("real database time must pass the signed grant deadline");
        tx.commit().await.unwrap();
    };
    let (result, ()) = tokio::join!(grants.verify(issued.token(), f.machine), release);
    assert!(
        result.is_err(),
        "a signature validated before a row-lock wait does not authorize an expired grant afterward"
    );
    f.db.drop_db().await;
}
