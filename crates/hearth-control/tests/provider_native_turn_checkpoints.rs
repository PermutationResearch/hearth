#![cfg(feature = "synthetic-provider")]
//! A native turn's checkpoint (docs/plans/turn-checkpoints.md): taken after
//! the launch is recorded and before the gateway opens, and never a reason
//! for the turn to stop. The scheduler drives `drive_native` for real up to
//! the gateway, which records what the journal held and then refuses, so no
//! provider runs. The host is hearth-host's FakeSys behind `FakeRpc`.
use crate::common;
#[path = "provider_native/common.rs"]
mod fixture;
use common::FakeRpc;
use ed25519_dalek::SigningKey;
use fixture::*;
use hearth_control::authz::Action;
use hearth_control::models::{ModelKind, Models};
use hearth_control::principal::Principal;
use hearth_control::service::{Control, IssuedCertificate, TunnelTicket};
use hearth_control::sshexec::AgentKey;
use hearth_control::threads::{
    CheckpointTurn, MachineAccess, NativeGatewayFactory, NativeGatewaySession, NativeMachineTrust,
    NativeRuntime, Pruned, PublishedCheckpoint, SessionLease, Threads,
};
use hearth_guest_session::LaunchBinding;
use hearth_provider_registry::*;
use hearth_testmodel::ScriptedModel;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use uuid::Uuid;

const HOST_MACHINE: &str = "m-0123456789ab";

fn installation() -> NativeInstallation {
    NativeInstallation {
        provider: ProviderId::Codex,
        platform: Platform::LINUX_AARCH64,
        name: "native-turn-checkpoints".into(),
        manifest_sha256: "cd".repeat(32),
    }
}

/// The fixture's machine, created and running on the fake host it points at.
fn running_host() -> FakeRpc {
    let rpc = FakeRpc::new();
    for request in [
        json!({"op": "create", "name": HOST_MACHINE, "image": "ubuntu", "vcpus": 1, "mem_mib": 512}),
        json!({"op": "start", "name": HOST_MACHINE}),
    ] {
        let reply = hearth_host::rpc::handle_json(&rpc.host(), &request.to_string());
        assert!(reply.contains(r#""ok":true"#), "{reply}");
    }
    rpc.clear();
    rpc
}

/// The runner's way to the machine: a real tunnel ticket from `Control`, a
/// certificate for the fixture's person, and checkpoints the way `App`
/// takes them.
struct Access {
    control: Control<FakeRpc>,
    threads: OnceLock<Threads>,
}

#[async_trait::async_trait]
impl MachineAccess for Access {
    async fn open(
        &self,
        who: &Principal,
        team: &str,
        machine: &str,
    ) -> hearth_control::Result<TunnelTicket> {
        self.control.open_tunnel(who, team, machine).await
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
        Ok(IssuedCertificate {
            certificate: "ssh-ed25519-cert-v01@openssh.com unused".into(),
            principal: format!("{HOST_MACHINE}.alice"),
            login: "alice".into(),
            serial: 1,
            valid_before_unix: unix() + 3600,
            host_alias: "dev".into(),
            host_key: Some("ssh-ed25519 unused".into()),
            guest_ip: None,
            state: "running".into(),
        })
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
    async fn checkpoint_turn(
        &self,
        turn: CheckpointTurn<'_>,
    ) -> hearth_control::Result<PublishedCheckpoint> {
        self.threads
            .get()
            .unwrap()
            .provider_sessions()?
            .publish_turn_checkpoint(&self.control, turn)
            .await
    }
    async fn prune_checkpoints(
        &self,
        machine: Uuid,
        keep: usize,
    ) -> hearth_control::Result<Pruned> {
        self.threads
            .get()
            .unwrap()
            .provider_sessions()?
            .prune_checkpoints(&self.control, machine, keep)
            .await
    }
}

/// At each opening: the kinds the session's thread had journaled. Then it
/// refuses, so nothing is launched.
#[derive(Clone)]
struct Gateway {
    pool: deadpool_postgres::Pool,
    seen: Arc<Mutex<Vec<Vec<String>>>>,
}

#[async_trait::async_trait]
impl NativeGatewayFactory for Gateway {
    async fn open(
        &self,
        lease: &SessionLease,
        _: &LaunchBinding,
        _: &NativeMachineTrust,
    ) -> hearth_control::Result<Box<dyn NativeGatewaySession>> {
        let kinds = self
            .pool
            .get()
            .await
            .unwrap()
            .query(
                "SELECT kind FROM thread_events WHERE thread_id=$1 ORDER BY seq",
                &[&lease.scope().thread],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        self.seen.lock().unwrap().push(kinds);
        Err(hearth_control::Error::Conflict(
            "the test gateway admits nothing".into(),
        ))
    }
}

struct World {
    f: Fixture,
    access: Arc<Access>,
    threads: Threads,
    seen: Arc<Mutex<Vec<Vec<String>>>>,
    _model: ScriptedModel,
    _keys: common::TempDir,
}

async fn world(checkpoints: Option<usize>) -> World {
    let registry = ProviderRegistry::with_native_installations(vec![installation()]).unwrap();
    let f = fixture_for(registry, ProviderId::Codex).await;
    // The person's account on the guest, as provisioning records it: the
    // tunnel refuses a person without one.
    f.db.connect()
        .await
        .execute(
            "INSERT INTO machine_accounts(machine_id,user_id,last_written_at) VALUES($1,$2,clock_timestamp())",
            &[&f.machine, &f.person],
        )
        .await
        .unwrap();
    let model = ScriptedModel::start(vec![]).await.unwrap();
    let mut config = common::agent::model("managed", &model);
    config.kind = ModelKind::OpenaiResponses;
    let models = Models::from_config(&[config], Some("managed"), None).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let gateway = Gateway {
        pool: f.db.pool.clone(),
        seen: seen.clone(),
    };
    let trust = NativeMachineTrust::new(
        f.machine,
        Uuid::new_v4(),
        SigningKey::from_bytes(&[42; 32]).verifying_key().to_bytes(),
    )
    .unwrap();
    let native = NativeRuntime::new(vec![installation()], vec![trust])
        .unwrap()
        .with_services(SigningKey::from_bytes(&[99; 32]), Arc::new(gateway))
        .unwrap();
    let keys = common::TempDir::new();
    let mut threads = Threads::new(f.db.pool.clone(), models, Duration::from_secs(30))
        .with_agent_key(AgentKey::ensure(&keys.0.join("agent")).unwrap())
        .with_native_runtime(native)
        .unwrap();
    if let Some(keep) = checkpoints {
        threads = threads.with_checkpoints(keep).unwrap();
    }
    let access = Arc::new(Access {
        control: Control::new(f.db.pool.clone(), running_host()),
        threads: OnceLock::new(),
    });
    let _ = access.threads.set(threads.clone());
    let authority: Arc<dyn MachineAccess> = access.clone();
    threads.attach(Arc::downgrade(&authority));
    World {
        f,
        access,
        threads,
        seen,
        _model: model,
        _keys: keys,
    }
}

impl World {
    /// Take the fixture's running turn over, as recovery does after a
    /// control restart, and let it run to its end.
    async fn run_turn(&self) {
        self.f
            .db
            .connect()
            .await
            .execute(
                "UPDATE threads SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1",
                &[&self.f.thread],
            )
            .await
            .unwrap();
        assert_eq!(self.threads.recover().await.unwrap(), 1);
        self.threads.idle_for_tests().await;
    }

    async fn events(&self, kind: &str) -> Vec<Value> {
        self.f
            .db
            .connect()
            .await
            .query(
                "SELECT payload FROM thread_events WHERE thread_id=$1 AND kind=$2 ORDER BY seq",
                &[&self.f.thread, &kind],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect()
    }

    async fn session(&self) -> Uuid {
        self.f
            .db
            .connect()
            .await
            .query_one(
                "SELECT id FROM provider_runtime_sessions WHERE thread_id=$1",
                &[&self.f.thread],
            )
            .await
            .unwrap()
            .get(0)
    }

    /// What the gateway saw at each opening, after checking the turn got
    /// there at least `times` times (with why it ended otherwise).
    async fn gateway_saw(&self, times: usize) -> Vec<Vec<String>> {
        let saw = self.seen.lock().unwrap().clone();
        assert_eq!(
            saw.len(),
            times,
            "gateway openings; the turn ended with {:?}",
            self.events("turn.failed").await
        );
        saw
    }
}

#[tokio::test]
async fn a_native_turn_checkpoints_after_its_launch_is_recorded_and_before_the_gateway_opens() {
    let w = world(Some(10)).await;
    w.run_turn().await;
    let saw = w.gateway_saw(1).await;
    let kinds = &saw[0];
    let launch = kinds
        .iter()
        .position(|k| k == "provider.session.launch_recorded")
        .expect("the launch was recorded before the gateway opened");
    let published = kinds
        .iter()
        .position(|k| k == "provider.checkpoint.published")
        .expect("the checkpoint was published before the gateway opened");
    assert!(launch < published, "{kinds:?}");
    let events = w.events("provider.checkpoint.published").await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["session"], json!(w.session().await));
    assert_eq!(events[0]["machine"], json!(w.f.machine));
    assert_eq!(
        events[0]["snapshot"]["consistency"], "crash",
        "a running guest's disk is only crash consistent"
    );
    let ops = w.access.control.rpc().ops();
    assert!(
        ops.iter().any(|op| op == "checkpoints"),
        "retention ran after the turn: {ops:?}"
    );
    assert_eq!(
        w.events("turn.failed").await.len(),
        1,
        "the refused gateway ended the turn"
    );
}

#[tokio::test]
async fn a_native_turn_whose_checkpoint_fails_still_reaches_the_gateway() {
    let w = world(Some(10)).await;
    w.access.control.rpc().host().sys().fail_next(
        "zfs snapshot",
        "cannot create snapshot: out of space",
        1,
    );
    w.run_turn().await;
    let saw = w.gateway_saw(1).await;
    assert!(
        saw[0].iter().any(|k| k == "provider.checkpoint.failed"),
        "{:?}",
        saw[0]
    );
    let failed = w.events("provider.checkpoint.failed").await;
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["reason"], "host");
    assert_eq!(failed[0]["session"], json!(w.session().await));
    assert!(w.events("provider.checkpoint.published").await.is_empty());
    assert!(
        !w.access
            .control
            .rpc()
            .ops()
            .iter()
            .any(|op| op == "checkpoints"),
        "no retention without a new checkpoint"
    );
}

#[tokio::test]
async fn a_native_turn_takes_no_checkpoint_unless_the_operator_keeps_them() {
    let w = world(None).await;
    w.run_turn().await;
    w.gateway_saw(1).await;
    let ops = w.access.control.rpc().ops();
    assert!(!ops.iter().any(|op| op.contains("checkpoint")), "{ops:?}");
    assert!(w.events("provider.checkpoint.published").await.is_empty());
    assert!(w.events("provider.checkpoint.failed").await.is_empty());
}
