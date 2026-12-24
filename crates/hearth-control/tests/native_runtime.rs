use ed25519_dalek::SigningKey;
use hearth_control::threads::{NativeMachineTrust, NativeRuntime};
use hearth_provider_registry::{NativeInstallation, Platform, ProviderId};
use uuid::Uuid;

fn installation() -> NativeInstallation {
    NativeInstallation {
        provider: ProviderId::Codex,
        platform: Platform::LINUX_AARCH64,
        name: "hearth-acp-v1".into(),
        manifest_sha256: "a".repeat(64),
    }
}
fn trust(machine: Uuid, boot: Uuid) -> NativeMachineTrust {
    NativeMachineTrust::new(
        machine,
        boot,
        SigningKey::from_bytes(&[42; 32]).verifying_key().to_bytes(),
    )
    .unwrap()
}
#[test]
fn explicit_native_installation_retains_machine_incarnation_and_bundle_pin() {
    let machine = Uuid::new_v4();
    let boot = Uuid::new_v4();
    let runtime = NativeRuntime::new(vec![installation()], vec![trust(machine, boot)]).unwrap();
    assert_eq!(runtime.machine(machine).unwrap().boot(), boot);
    assert!(runtime.machine(Uuid::new_v4()).is_err());
    let descriptor = runtime.registry().descriptor(ProviderId::Codex).unwrap();
    assert!(
        matches!(descriptor.artifact(), hearth_provider_registry::ArtifactReference::NativeBundle { name, manifest_sha256 }
        if name == "hearth-acp-v1" && manifest_sha256 == &"a".repeat(64))
    );
}
#[test]
fn duplicate_machine_enrollment_cannot_silently_replace_trust() {
    let machine = Uuid::new_v4();
    assert!(
        NativeRuntime::new(
            vec![installation()],
            vec![
                trust(machine, Uuid::new_v4()),
                trust(machine, Uuid::new_v4())
            ]
        )
        .is_err()
    );
}
#[test]
fn native_composition_requires_both_installation_and_machine_trust() {
    assert!(NativeRuntime::new(vec![], vec![trust(Uuid::new_v4(), Uuid::new_v4())]).is_err());
    assert!(NativeRuntime::new(vec![installation()], vec![]).is_err());
    assert!(
        NativeMachineTrust::new(
            Uuid::nil(),
            Uuid::new_v4(),
            SigningKey::from_bytes(&[42; 32]).verifying_key().to_bytes()
        )
        .is_err()
    );
}

#[test]
fn gateway_scope_rejects_same_machine_different_session_authority() {
    use hearth_control::threads::{SessionScope, validate_gateway_scope};
    use hearth_guest_session::{Artifact, GuestUid, LaunchBinding};
    let machine = Uuid::new_v4();
    let scope = SessionScope {
        thread: Uuid::new_v4(),
        team: Uuid::new_v4(),
        machine,
        person: Uuid::new_v4(),
        login: "alice".into(),
        uid: 2000,
        workspace: "/home/alice/project".into(),
        provider: "codex".into(),
        model_route: "managed".into(),
        binding_digest: "fixture".into(),
        session: Uuid::new_v4(),
        run: Uuid::new_v4(),
        run_seq: 1,
        epoch: 1,
    };
    let binding = LaunchBinding {
        team: scope.team,
        person: scope.person,
        machine,
        thread: scope.thread,
        run: scope.run,
        epoch: 1,
        uid: GuestUid::new(2000).unwrap(),
        login: scope.login.clone(),
        workspace: scope.workspace.clone(),
        state_directory: format!("/home/alice/.local/state/hearth/{}", scope.run),
        artifact: Artifact {
            name: "hearth-acp-v1".into(),
            sha256: "a".repeat(64),
        },
        policy_sha256: "b".repeat(64),
        model_route: scope.model_route.clone(),
    };
    let trust = trust(machine, Uuid::new_v4());
    validate_gateway_scope(&scope, &binding, &trust).unwrap();
    let mut foreign = binding.clone();
    foreign.person = Uuid::new_v4();
    assert!(validate_gateway_scope(&scope, &foreign, &trust).is_err());
    foreign = binding.clone();
    foreign.run = Uuid::new_v4();
    assert!(validate_gateway_scope(&scope, &foreign, &trust).is_err());
    foreign = binding.clone();
    foreign.epoch += 1;
    assert!(validate_gateway_scope(&scope, &foreign, &trust).is_err());
    foreign = binding.clone();
    foreign.thread = Uuid::new_v4();
    assert!(validate_gateway_scope(&scope, &foreign, &trust).is_err());
    foreign = binding.clone();
    foreign.model_route = "other".into();
    assert!(validate_gateway_scope(&scope, &foreign, &trust).is_err());
    assert!(
        validate_gateway_scope(
            &scope,
            &binding,
            &NativeMachineTrust::new(
                Uuid::new_v4(),
                Uuid::new_v4(),
                SigningKey::from_bytes(&[42; 32]).verifying_key().to_bytes()
            )
            .unwrap()
        )
        .is_err()
    );
}

#[cfg(feature = "synthetic-provider")]
use crate::common;
#[cfg(feature = "synthetic-provider")]
#[path = "provider_native/common.rs"]
mod native_fixture;

#[cfg(feature = "synthetic-provider")]
#[tokio::test]
async fn missing_person_agent_key_fails_before_launch_persistence_or_gateway_admission() {
    use hearth_control::models::Models;
    use hearth_control::threads::{
        NativeGatewayFactory, NativeGatewaySession, SessionLease, Threads,
    };
    use hearth_guest_session::LaunchBinding;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    struct Gateway(Arc<AtomicUsize>);
    #[async_trait::async_trait]
    impl NativeGatewayFactory for Gateway {
        async fn open(
            &self,
            _: &SessionLease,
            _: &LaunchBinding,
            _: &NativeMachineTrust,
        ) -> hearth_control::Result<Box<dyn NativeGatewaySession>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(hearth_control::Error::Conflict(
                "gateway must not be admitted without the person's SSH key".into(),
            ))
        }
    }
    let install = installation();
    let registry = hearth_provider_registry::ProviderRegistry::with_native_installations(vec![
        install.clone(),
    ])
    .unwrap();
    let fixture = native_fixture::fixture_for(registry, ProviderId::Codex).await;
    let opens = Arc::new(AtomicUsize::new(0));
    let native = NativeRuntime::new(vec![install], vec![trust(fixture.machine, Uuid::new_v4())])
        .unwrap()
        .with_services(
            SigningKey::from_bytes(&[99; 32]),
            Arc::new(Gateway(opens.clone())),
        )
        .unwrap();
    let threads = Threads::new(
        fixture.db.pool.clone(),
        Models::default(),
        Duration::from_secs(30),
    )
    .with_native_runtime(native)
    .unwrap();
    let c = fixture.db.connect().await;
    c.execute(
        "UPDATE threads SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1",
        &[&fixture.thread],
    )
    .await
    .unwrap();
    assert_eq!(threads.recover().await.unwrap(), 1);
    threads.idle_for_tests().await;
    let failed = c
        .query(
            "SELECT payload FROM thread_events WHERE thread_id=$1 AND kind='turn.failed'",
            &[&fixture.thread],
        )
        .await
        .unwrap();
    assert_eq!(
        failed.len(),
        1,
        "a missing configured person key ends the owned run exactly once"
    );
    let payload: serde_json::Value = failed[0].get(0);
    assert!(
        payload
            .to_string()
            .contains("native execution requires the configured person agent key"),
        "{payload}"
    );
    assert_eq!(
        opens.load(Ordering::SeqCst),
        0,
        "gateway admission must happen after person transport prerequisites"
    );
    let launches:i64 = c.query_one("SELECT count(*) FROM provider_runtime_launches l JOIN provider_runtime_sessions s ON s.id=l.session_id WHERE s.thread_id=$1",&[&fixture.thread]).await.unwrap().get(0);
    assert_eq!(
        launches, 0,
        "no launch intent or execution authority precedes the person transport prerequisite"
    );
}

#[cfg(feature = "synthetic-provider")]
#[tokio::test]
async fn public_native_creation_negotiates_only_an_explicit_composed_installation() {
    use hearth_control::models::{ModelKind, Models};
    use hearth_control::principal::Principal;
    use hearth_control::service::Control;
    use hearth_control::threads::{
        NativeGatewayFactory, NativeGatewaySession, NewThread, SessionLease, Threads,
    };
    use hearth_guest_session::LaunchBinding;
    use hearth_testmodel::ScriptedModel;
    use std::sync::Arc;
    use std::time::Duration;
    struct NoGateway;
    #[async_trait::async_trait]
    impl NativeGatewayFactory for NoGateway {
        async fn open(
            &self,
            _: &SessionLease,
            _: &LaunchBinding,
            _: &NativeMachineTrust,
        ) -> hearth_control::Result<Box<dyn NativeGatewaySession>> {
            Err(hearth_control::Error::Conflict(
                "unused gateway in provider selection proof".into(),
            ))
        }
    }
    let install = installation();
    let registry = hearth_provider_registry::ProviderRegistry::with_native_installations(vec![
        install.clone(),
    ])
    .unwrap();
    let fixture = native_fixture::fixture_for(registry, ProviderId::Codex).await;
    let upstream = ScriptedModel::start(vec![]).await.unwrap();
    let mut config = common::agent::model("managed", &upstream);
    config.kind = ModelKind::OpenaiResponses;
    let models = Models::from_config(&[config], Some("managed"), None).unwrap();
    let native = NativeRuntime::new(vec![install], vec![trust(fixture.machine, Uuid::new_v4())])
        .unwrap()
        .with_services(SigningKey::from_bytes(&[99; 32]), Arc::new(NoGateway))
        .unwrap();
    let threads = Threads::new(
        fixture.db.pool.clone(),
        models.clone(),
        Duration::from_secs(30),
    )
    .with_native_runtime(native)
    .unwrap();
    let control = Control::new(fixture.db.pool.clone(), common::FakeRpc::new());
    let who = Principal::User {
        id: fixture.person,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    let request = || NewThread {
        message: "selection proof; do not invoke a model".into(),
        title: None,
        model: Some("managed".into()),
        token_budget: None,
        mode: None,
        workdir: Some("/home/alice/project".into()),
        verify: None,
        id: None,
        turn_id: None,
    };
    let selected = threads
        .create_with_provider(&control, &who, "runtime", "dev", request(), Some("codex"))
        .await;
    assert!(
        selected.is_ok(),
        "explicitly composed native selection must use its pinned negotiated profile: {selected:?}"
    );
    assert_eq!(selected.unwrap().provider, "codex");
    threads.idle_for_tests().await;
    let unconfigured = Threads::new(fixture.db.pool.clone(), models, Duration::from_secs(30));
    assert!(
        unconfigured
            .create_with_provider(&control, &who, "runtime", "dev", request(), Some("codex"))
            .await
            .is_err(),
        "native selection remains disabled by default"
    );
    assert!(
        upstream.requests().is_empty(),
        "provider selection confers no upstream execution authority"
    );
}

#[cfg(feature = "synthetic-provider")]
#[tokio::test]
async fn native_composition_rejects_unsupported_parent_lease_intervals() {
    use hearth_control::models::Models;
    use hearth_control::threads::{
        NativeGatewayFactory, NativeGatewaySession, SessionLease, Threads,
    };
    use hearth_guest_session::LaunchBinding;
    use std::sync::Arc;
    use std::time::Duration;
    struct NoGateway;
    #[async_trait::async_trait]
    impl NativeGatewayFactory for NoGateway {
        async fn open(
            &self,
            _: &SessionLease,
            _: &LaunchBinding,
            _: &NativeMachineTrust,
        ) -> hearth_control::Result<Box<dyn NativeGatewaySession>> {
            Err(hearth_control::Error::Conflict(
                "composition checks cannot admit a gateway".into(),
            ))
        }
    }
    let db = common::TestDb::new().await;
    let runtime = NativeRuntime::new(
        vec![installation()],
        vec![trust(Uuid::new_v4(), Uuid::new_v4())],
    )
    .unwrap()
    .with_services(SigningKey::from_bytes(&[99; 32]), Arc::new(NoGateway))
    .unwrap();
    let admitted: Vec<_> = [
        Duration::from_millis(1),
        Duration::from_secs(301),
        Duration::from_secs(30),
    ]
    .into_iter()
    .map(|lease| {
        Threads::new(db.pool.clone(), Models::default(), lease)
            .with_native_runtime(runtime.clone())
            .is_ok()
    })
    .collect();
    assert_eq!(
        admitted,
        vec![false, false, true],
        "native admission requires the bounded 3..=300-second parent lease profile"
    );
}

#[cfg(feature = "synthetic-provider")]
#[tokio::test]
async fn native_prompt_constraint_is_persisted_before_compaction_or_transport() {
    use hearth_control::authz::Action;
    use hearth_control::memory;
    use hearth_control::models::{ModelKind, Models};
    use hearth_control::principal::Principal;
    use hearth_control::service::{Control, IssuedCertificate, TunnelTicket};
    use hearth_control::sshexec::AgentKey;
    use hearth_control::threads::{
        MachineAccess, NativeGatewayFactory, NativeGatewaySession, SessionLease, Threads,
    };
    use hearth_guest_session::LaunchBinding;
    use hearth_optchat::{Limits, LogEntry, MessageKind, Tree};
    use hearth_testmodel::{Reply, ScriptedModel};
    use serde_json::Value;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    struct NoRemote(Arc<AtomicUsize>);
    #[async_trait::async_trait]
    impl MachineAccess for NoRemote {
        async fn open(
            &self,
            _: &Principal,
            _: &str,
            _: &str,
        ) -> hearth_control::Result<TunnelTicket> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(hearth_control::Error::Conflict(
                "unexpected machine transport".into(),
            ))
        }
        async fn certificate(
            &self,
            _: &Principal,
            _: &str,
            _: &str,
            _: &str,
            _: Uuid,
            _: &str,
        ) -> hearth_control::Result<IssuedCertificate> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(hearth_control::Error::Conflict(
                "unexpected certificate request".into(),
            ))
        }
        async fn allowed(
            &self,
            _: &Principal,
            _: &str,
            _: &str,
            _: Action,
        ) -> hearth_control::Result<()> {
            Ok(())
        }
        async fn dispatch_teammate(&self, _: Uuid) -> hearth_control::Result<bool> {
            Ok(false)
        }
        async fn record(
            &self,
            _: &Principal,
            _: Action,
            _: Uuid,
            _: Uuid,
            _: Value,
        ) -> hearth_control::Result<()> {
            Ok(())
        }
    }
    #[async_trait::async_trait]
    impl NativeGatewayFactory for NoRemote {
        async fn open(
            &self,
            _: &SessionLease,
            _: &LaunchBinding,
            _: &NativeMachineTrust,
        ) -> hearth_control::Result<Box<dyn NativeGatewaySession>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(hearth_control::Error::Conflict(
                "unexpected gateway admission".into(),
            ))
        }
    }

    let install = installation();
    let registry = hearth_provider_registry::ProviderRegistry::with_native_installations(vec![
        install.clone(),
    ])
    .unwrap();
    let fixture = native_fixture::fixture_for(registry, ProviderId::Codex).await;
    let upstream = ScriptedModel::start(vec![Reply::text("bounded summary").slow(30_000)])
        .await
        .unwrap();
    let mut config = common::agent::model("managed", &upstream);
    config.kind = ModelKind::OpenaiResponses;
    let models = Models::from_config(&[config], Some("managed"), None).unwrap();
    let remote_attempts = Arc::new(AtomicUsize::new(0));
    let remote = Arc::new(NoRemote(remote_attempts.clone()));
    let authority: Arc<dyn MachineAccess> = remote.clone();
    let native = NativeRuntime::new(vec![install], vec![trust(fixture.machine, Uuid::new_v4())])
        .unwrap()
        .with_services(SigningKey::from_bytes(&[99; 32]), remote)
        .unwrap();
    let keys = common::TempDir::new();
    let threads = Threads::new(fixture.db.pool.clone(), models, Duration::from_secs(30))
        .with_agent_key(AgentKey::ensure(&keys.0.join("agent")).unwrap())
        .with_native_runtime(native)
        .unwrap();
    threads.attach(Arc::downgrade(&authority));

    let c = fixture.db.connect().await;
    let entries: Vec<_> = (0..256)
        .map(|i| {
            LogEntry::new(
                MessageKind::Tool,
                format!("file {i}: {}", "x".repeat(380)),
                i,
            )
        })
        .collect();
    let historical: Vec<_> = entries
        .iter()
        .enumerate()
        .map(|(seq, entry)| {
            (
                seq as i64,
                entry.kind.tag().to_owned(),
                entry.text.clone().unwrap(),
                entry.at,
            )
        })
        .collect();
    let mut tree = Tree::new(Limits::default());
    memory::append(&c, fixture.thread, &mut tree, entries)
        .await
        .unwrap();
    for resolved in tree.plan(4, &Default::default()).verbatim {
        memory::save_node(&c, fixture.thread, &tree, &resolved, None)
            .await
            .unwrap();
    }
    memory::save_view(&c, fixture.thread, &tree).await.unwrap();
    assert_eq!(
        tree.pending(),
        0,
        "the fixture has no preexisting summary work"
    );
    assert_eq!(tree.view_target(), None);
    assert!(
        tree.render().unwrap().len() > 60 * 1024,
        "the fixture exceeds the native prompt frame"
    );

    c.execute(
        "UPDATE threads SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1",
        &[&fixture.thread],
    )
    .await
    .unwrap();
    assert_eq!(threads.recover().await.unwrap(), 1);
    // The local compressor holds its reply. Observe either its request or a
    // terminal run, then cancel and join before asserting so no work leaks.
    let compacting = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if !upstream.requests().is_empty() {
                return true;
            }
            let state: String = c
                .query_one("SELECT state FROM threads WHERE id=$1", &[&fixture.thread])
                .await
                .unwrap()
                .get(0);
            if state == "idle" {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let control = Control::new(fixture.db.pool.clone(), common::FakeRpc::new());
    let who = Principal::User {
        id: fixture.person,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    let cancellation = threads.cancel(&control, &who, fixture.thread).await;
    threads.idle_for_tests().await;

    let restored = memory::load(&c, fixture.thread, Limits::default())
        .await
        .unwrap();
    assert!(
        restored
            .view_target()
            .is_some_and(|target| target < 60 * 1024),
        "the native prompt constraint must survive a reload before any summary completes"
    );
    assert!(
        matches!(compacting, Ok(true)),
        "bounded native context needs the compressor before transport: {compacting:?}"
    );
    assert!(
        cancellation.is_ok(),
        "the owned compaction run can be cancelled: {cancellation:?}"
    );
    let recorded: Vec<(i64, String, String, i64)> = c
        .query(
            "SELECT seq,kind,text,at FROM thread_memory_log WHERE thread_id=$1 ORDER BY seq",
            &[&fixture.thread],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3)))
        .collect();
    assert_eq!(
        &recorded[..historical.len()],
        historical.as_slice(),
        "compaction must preserve every historical message"
    );
    assert_eq!(
        recorded.len(),
        historical.len() + 1,
        "only the current request is appended when its run ends"
    );
    assert_eq!(recorded.last().unwrap().1, "user");
    assert_eq!(recorded.last().unwrap().2, "work");
    assert_eq!(
        remote_attempts.load(Ordering::SeqCst),
        0,
        "compaction must precede any remote execution authority"
    );
    let launches: i64 = c
        .query_one("SELECT count(*) FROM provider_runtime_launches l JOIN provider_runtime_sessions s ON s.id=l.session_id WHERE s.thread_id=$1", &[&fixture.thread])
        .await
        .unwrap()
        .get(0);
    assert_eq!(launches, 0);
    let cancelled: i64 = c
        .query_one(
            "SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='turn.cancelled'",
            &[&fixture.thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        cancelled, 1,
        "the recovered run is joined after its cancellation"
    );
}
