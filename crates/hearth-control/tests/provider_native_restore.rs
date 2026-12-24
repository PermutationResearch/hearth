#![cfg(feature = "synthetic-provider")]
//! Fencing and restore (docs/plans/session-restore.md). A host-confirmed stop
//! retires a session whose guest can no longer sign cleanup; a restore swaps
//! the disk for a clone of a published checkpoint, keeps the replaced one, and
//! says so in every journal it affects. No thread is resumed: the next human turn opens a new epoch.
use crate::common;
#[path = "provider_native/common.rs"]
mod fixture;
use common::{FakeRpc, TempDir};
use ed25519_dalek::SigningKey;
use fixture::*;
use hearth_control::models::Models;
use hearth_control::principal::Principal;
use hearth_control::service::Control;
use hearth_control::sshexec::AgentKey;
use hearth_control::threads::{
    NativeGatewayFactory, NativeGatewaySession, NativeMachineTrust, NativeRuntime,
    ProviderObservation, PublishedCheckpoint, SessionLease, SessionScope, Threads,
};
use hearth_control::{Error, Result};
use hearth_guest_session::{Artifact, GuestUid, LaunchBinding};
use hearth_host::sys::Sys;
use hearth_provider_registry::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const HOST_MACHINE: &str = "m-0123456789ab";
const ARTIFACT: &str = "native-restore-fixture";

fn installation() -> NativeInstallation {
    NativeInstallation {
        provider: ProviderId::Codex,
        platform: Platform::LINUX_AARCH64,
        name: ARTIFACT.into(),
        manifest_sha256: "ab".repeat(32),
    }
}

async fn native_fixture() -> Fixture {
    let registry = ProviderRegistry::with_native_installations(vec![installation()]).unwrap();
    fixture_for(registry, ProviderId::Codex).await
}

fn root_key() -> SigningKey {
    SigningKey::from_bytes(&[71; 32])
}

fn fingerprint() -> String {
    format!(
        "{:x}",
        Sha256::digest(root_key().verifying_key().as_bytes())
    )
}

fn binding(s: &SessionScope) -> LaunchBinding {
    LaunchBinding {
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
            name: ARTIFACT.into(),
            sha256: "ab".repeat(32),
        },
        policy_sha256: PolicySnapshot::new("policy-v1", CapabilitySet::all())
            .unwrap()
            .digest()
            .trim_start_matches("sha256:")
            .into(),
        model_route: s.model_route.clone(),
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

fn person(f: &Fixture) -> Principal {
    Principal::User {
        id: f.person,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    }
}

async fn events(f: &Fixture, thread: Uuid, kind: &str) -> Vec<(i64, String, Value)> {
    f.db.connect()
        .await
        .query(
            "SELECT seq, actor_kind, payload FROM thread_events WHERE thread_id=$1 AND kind=$2 ORDER BY seq",
            &[&thread, &kind],
        )
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.get(0), row.get(1), row.get(2)))
        .collect()
}

async fn session_state(f: &Fixture, session: Uuid) -> String {
    f.db.connect()
        .await
        .query_one(
            "SELECT state FROM provider_runtime_sessions WHERE id=$1",
            &[&session],
        )
        .await
        .unwrap()
        .get(0)
}

async fn fences(f: &Fixture) -> Vec<(Uuid, Option<Uuid>, Option<String>, String)> {
    f.db.connect()
        .await
        .query(
            "SELECT session_id, machine_boot_id, root_key_sha256, stop_outcome FROM provider_runtime_fences ORDER BY created_at",
            &[],
        )
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3)))
        .collect()
}

/// Append journal events as the system, after whatever is there.
async fn append(f: &Fixture, thread: Uuid, entries: &[(&str, Option<Uuid>, &str, Value)]) {
    let mut client = f.db.connect().await;
    let tx = client.transaction().await.unwrap();
    for (actor, user, kind, payload) in entries {
        let machine_seq: i64 = tx
            .query_one(
                "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1 RETURNING seq",
                &[&f.machine],
            )
            .await
            .unwrap()
            .get(0);
        tx.execute(
            "INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,actor_user,kind,payload)
             VALUES($1,(SELECT coalesce(max(seq),0)+1 FROM thread_events WHERE thread_id=$1),$2,$3,$4,$5,$6,$7)",
            &[&thread, &f.machine, &machine_seq, actor, user, kind, payload],
        )
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
}

/// A second thread on the same machine, idle, with one event of its own.
async fn neighbour(f: &Fixture) -> Uuid {
    let id = Uuid::new_v4();
    f.db.connect().await.execute(
        "INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,provider,provider_binding,workdir,state)
         SELECT $2,team_id,machine_id,started_by,'neighbour',model,profile_digest,provider,provider_binding,workdir,'idle'
           FROM threads WHERE id=$1",
        &[&f.thread, &id],
    ).await.unwrap();
    append(
        f,
        id,
        &[(
            "user",
            Some(f.person),
            "user.message",
            json!({"text": "edit files"}),
        )],
    )
    .await;
    id
}

/// What the scheduler does when a person sends the next message: a new
/// human turn, run under this control process's lease.
async fn next_human_turn(f: &Fixture) {
    f.db.connect().await.execute(
        "UPDATE threads SET state='running',lease_owner='control-tests',lease_expires_at=clock_timestamp()+interval '5 minutes' WHERE id=$1",
        &[&f.thread],
    ).await.unwrap();
    append(
        f,
        f.thread,
        &[
            (
                "user",
                Some(f.person),
                "user.message",
                json!({"text": "carry on from the restored disk"}),
            ),
            ("system", None, "turn.started", json!({})),
        ],
    )
    .await;
}

/// The run ended without proven cleanup, as recovery leaves it.
async fn settled(f: &Fixture) {
    append(
        f,
        f.thread,
        &[("system", None, "turn.failed", json!({"error": "cut off"}))],
    )
    .await;
    f.db.connect()
        .await
        .execute(
            "UPDATE threads SET state='idle',lease_owner=NULL,lease_expires_at=NULL WHERE id=$1",
            &[&f.thread],
        )
        .await
        .unwrap();
}

/// A launched native session whose transport was lost: its cleanup is uncertain.
async fn uncertain_session(f: &Fixture) -> (SessionLease, Uuid) {
    let lease = f.store.begin(f.thread).await.unwrap();
    let boot = Uuid::new_v4();
    f.store
        .record_launch(&lease, &binding(lease.scope()), boot, &fingerprint())
        .await
        .unwrap();
    f.store.interrupt(&lease, "transport lost").await.unwrap();
    (lease, boot)
}

struct NoGateway;

#[async_trait::async_trait]
impl NativeGatewayFactory for NoGateway {
    async fn open(
        &self,
        _: &SessionLease,
        _: &LaunchBinding,
        _: &NativeMachineTrust,
    ) -> Result<Box<dyn NativeGatewaySession>> {
        Err(Error::Conflict("no turn is launched in these tests".into()))
    }
}

/// The control plane after a restart, with `boot` enrolled for the machine.
fn restarted_threads(f: &Fixture, boot: Uuid, dir: &TempDir) -> Threads {
    let trust =
        NativeMachineTrust::new(f.machine, boot, root_key().verifying_key().to_bytes()).unwrap();
    let native = NativeRuntime::new(vec![installation()], vec![trust])
        .unwrap()
        .with_services(SigningKey::from_bytes(&[99; 32]), Arc::new(NoGateway))
        .unwrap();
    Threads::new(
        f.db.pool.clone(),
        Models::default(),
        Duration::from_secs(30),
    )
    .with_native_runtime(native)
    .unwrap()
    .with_agent_key(AgentKey::ensure(&dir.0.join("agent")).unwrap())
}

/// The zfs commands that could lose data: a rollback or any destroy.
fn losses(rpc: &FakeRpc) -> Vec<String> {
    rpc.host()
        .sys()
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("zfs rollback") || call.starts_with("zfs destroy"))
        .collect()
}

/// The snapshot `dataset` was cloned from, as `zfs list -o origin` reports it.
fn origin_of(rpc: &FakeRpc, dataset: &str) -> String {
    rpc.host()
        .sys()
        .run("zfs", &["list", "-H", "-t", "volume", "-o", "name,origin"])
        .unwrap()
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{dataset}\t")).map(String::from))
        .unwrap_or_else(|| panic!("no volume {dataset}"))
}

fn disk_snapshots(rpc: &FakeRpc) -> Vec<String> {
    rpc.host()
        .sys()
        .run(
            "zfs",
            &[
                "list",
                "-H",
                "-t",
                "snapshot,bookmark",
                "-d",
                "1",
                "-s",
                "createtxg",
                "-o",
                "name",
                "tank/machines/m-0123456789ab",
            ],
        )
        .unwrap()
        .stdout
        .lines()
        .map(String::from)
        .collect()
}

#[tokio::test]
async fn an_interrupted_native_turn_is_fenced_restored_and_handed_back_to_its_person() {
    let f = native_fixture().await;
    let control = Control::new(f.db.pool.clone(), running_host());
    let other = neighbour(&f).await;
    // A native turn launches, checkpoints, keeps working, checkpoints again,
    // and then its control process dies with the session active.
    let lease = f.store.begin(f.thread).await.unwrap();
    let boot = Uuid::new_v4();
    f.store
        .record_launch(&lease, &binding(lease.scope()), boot, &fingerprint())
        .await
        .unwrap();
    let first: PublishedCheckpoint = f.store.publish_checkpoint(&control, &lease).await.unwrap();
    f.store
        .observe(
            &lease,
            "after-first-checkpoint",
            ProviderObservation::AssistantMessage {
                text: "edited files".into(),
            },
        )
        .await
        .unwrap();
    let second = f.store.publish_checkpoint(&control, &lease).await.unwrap();
    append(
        &f,
        other,
        &[(
            "system",
            None,
            "user.note",
            json!({"text": "also on this disk"}),
        )],
    )
    .await;
    f.db.connect()
        .await
        .execute(
            "UPDATE threads SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1",
            &[&f.thread],
        )
        .await
        .unwrap();

    // The guest rebooted and its new boot was enrolled, so the launched boot
    // can never sign cleanup.
    let dir = TempDir::new();
    let threads = restarted_threads(&f, Uuid::new_v4(), &dir);
    let err = threads
        .restore_machine(&control, &person(&f), "runtime", "dev", first.id)
        .await
        .unwrap_err();
    assert!(err.message().contains("running"), "{err}");
    assert!(
        !control.rpc().ops().iter().any(|op| op == "stop"),
        "nothing is stopped while a run owns a thread"
    );

    // Recovery takes the expired run over and ends it without replay.
    assert_eq!(threads.recover().await.unwrap(), 1);
    threads.idle_for_tests().await;
    let failed = events(&f, f.thread, "turn.failed").await;
    assert_eq!(failed.len(), 1);
    assert!(
        failed[0].2.to_string().contains("incarnation differs"),
        "{:?}",
        failed[0]
    );
    assert_eq!(
        session_state(&f, lease.scope().session).await,
        "cleanup_uncertain"
    );

    let recovered = threads
        .restore_machine(&control, &person(&f), "runtime", "dev", first.id)
        .await
        .unwrap();
    assert_eq!(recovered.stop_outcome, "clean");
    assert_eq!(recovered.fenced.len(), 1);
    assert_eq!(recovered.fenced[0].session, lease.scope().session);
    assert_eq!(session_state(&f, lease.scope().session).await, "stopped");
    assert_eq!(
        fences(&f).await,
        [(
            lease.scope().session,
            Some(boot),
            Some(fingerprint()),
            "clean".to_string()
        )],
        "the fence names the launch incarnation it retired"
    );
    let restored = recovered.restored.expect("restored");
    assert_eq!((restored.checkpoint, restored.thread), (first.id, f.thread));
    let kept = format!("tank/kept/{HOST_MACHINE}/{}", restored.restore.simple());
    assert_eq!(restored.kept, kept);
    assert_eq!(
        restored.notified_threads,
        [other],
        "another thread with work after the watermark is told"
    );
    assert!(
        losses(control.rpc()).is_empty(),
        "a restore destroys nothing: {:?}",
        losses(control.rpc())
    );
    assert_eq!(
        origin_of(control.rpc(), &format!("tank/machines/{HOST_MACHINE}")),
        format!("{kept}@checkpoint-{}", first.id.simple()),
        "the machine's disk is a clone of the checkpoint"
    );
    assert!(disk_snapshots(control.rpc()).is_empty());
    let before = events(&f, f.thread, "provider.checkpoint.published")
        .await
        .into_iter()
        .chain(events(&f, other, "provider.checkpoint.published").await)
        .find(|event| event.2["turn"] == "pre_restore")
        .expect("the replaced disk's head is published as a checkpoint");
    assert_eq!(before.2["checkpoint"], json!(restored.before));
    assert_eq!(before.2["restore"], json!(restored.restore));
    assert_eq!(
        before.2["snapshot"]["snapshot"],
        format!("{kept}@checkpoint-{}", restored.before.simple())
    );

    let fenced = events(&f, f.thread, "provider.session.fenced").await;
    assert_eq!(fenced.len(), 1);
    assert_eq!(fenced[0].1, "user", "the person who asked is the actor");
    assert_eq!(fenced[0].2["boot_id"], json!(boot));
    let journal = events(&f, f.thread, "provider.checkpoint.restored").await;
    assert_eq!(journal.len(), 1);
    assert_eq!(journal[0].2["journal_seq"], json!(first.journal_seq));
    assert_eq!(journal[0].2["after_watermark"], "not_on_disk");
    assert_eq!(journal[0].2["discarded_checkpoints"], json!([]));
    assert_eq!(journal[0].2["kept"], json!(kept));
    assert_eq!(journal[0].2["before"], json!(restored.before));
    let told = events(&f, other, "machine.disk.restored").await;
    assert_eq!(
        told.len(),
        1,
        "another thread with work after the watermark is told"
    );
    assert_eq!(told[0].2["checkpoint"], json!(first.id));

    // Handed back: nothing resumes the thread or replays the interrupted turn.
    assert_eq!(threads.recover().await.unwrap(), 0);
    threads.idle_for_tests().await;
    assert_eq!(events(&f, f.thread, "turn.resumed").await.len(), 1);
    assert_eq!(events(&f, f.thread, "turn.failed").await.len(), 1);
    let state: String =
        f.db.connect()
            .await
            .query_one("SELECT state FROM threads WHERE id=$1", &[&f.thread])
            .await
            .unwrap()
            .get(0);
    assert_eq!(state, "idle");
    // The newer checkpoint was kept with the replaced disk: it is still
    // restorable, and so is the head the restore replaced.
    let newer = threads
        .restore_machine(&control, &person(&f), "runtime", "dev", second.id)
        .await
        .expect("a newer checkpoint survives a restore to an older one")
        .restored
        .expect("restored");
    assert_eq!(
        origin_of(control.rpc(), &format!("tank/machines/{HOST_MACHINE}")),
        format!("{kept}@checkpoint-{}", second.id.simple())
    );
    let undone = threads
        .restore_machine(&control, &person(&f), "runtime", "dev", restored.before)
        .await
        .expect("restoring the replaced head undoes the first restore")
        .restored
        .expect("restored");
    assert_eq!(
        origin_of(control.rpc(), &format!("tank/machines/{HOST_MACHINE}")),
        format!("{kept}@checkpoint-{}", restored.before.simple())
    );
    assert_ne!(undone.kept, newer.kept);
    assert!(losses(control.rpc()).is_empty());

    // The next human turn opens a fresh epoch.
    next_human_turn(&f).await;
    let next = f.store.begin(f.thread).await.unwrap();
    assert_eq!(next.scope().epoch, 2);
}

#[tokio::test]
async fn fencing_alone_keeps_the_disk_and_lets_the_next_human_turn_begin() {
    let f = native_fixture().await;
    let control = Control::new(f.db.pool.clone(), running_host());
    let (lease, _) = uncertain_session(&f).await;
    settled(&f).await;
    next_human_turn(&f).await;
    let err = f.store.begin(f.thread).await.unwrap_err();
    assert!(err.message().contains("no proven cleanup"), "{err}");
    settled(&f).await;

    let dir = TempDir::new();
    let threads = restarted_threads(&f, Uuid::new_v4(), &dir);
    let recovered = threads
        .fence_machine(&control, &person(&f), "runtime", "dev")
        .await
        .unwrap();
    assert_eq!(recovered.fenced.len(), 1);
    assert!(recovered.restored.is_none());
    assert_eq!(session_state(&f, lease.scope().session).await, "stopped");
    assert!(losses(control.rpc()).is_empty(), "fencing keeps the disk");
    assert!(
        events(&f, f.thread, "provider.checkpoint.restored")
            .await
            .is_empty()
    );
    next_human_turn(&f).await;
    assert_eq!(f.store.begin(f.thread).await.unwrap().scope().epoch, 2);
}

#[tokio::test]
async fn a_running_turn_blocks_fencing() {
    let f = native_fixture().await;
    let control = Control::new(f.db.pool.clone(), running_host());
    let lease = f.store.begin(f.thread).await.unwrap();
    let dir = TempDir::new();
    let threads = restarted_threads(&f, Uuid::new_v4(), &dir);
    let err = threads
        .fence_machine(&control, &person(&f), "runtime", "dev")
        .await
        .expect_err("a running turn blocks fencing");
    assert!(err.message().contains("running"), "{err}");
    assert!(
        control.rpc().ops().is_empty(),
        "the machine was not stopped"
    );
    assert_eq!(session_state(&f, lease.scope().session).await, "active");
}

#[tokio::test]
async fn an_unconfirmed_stop_fences_nothing() {
    let f = native_fixture().await;
    let rpc = running_host();
    let view: Value = serde_json::from_str::<Value>(&hearth_host::rpc::handle_json(
        &rpc.host(),
        &json!({"op": "show", "name": HOST_MACHINE}).to_string(),
    ))
    .unwrap()["result"]
        .clone();
    assert_eq!(view["power"]["state"], "running");
    // A host that says it stopped the machine but shows it still running.
    rpc.reply_next(json!({"outcome": "clean", "machine": view}));
    let control = Control::new(f.db.pool.clone(), rpc);
    let (lease, _) = uncertain_session(&f).await;
    settled(&f).await;
    let dir = TempDir::new();
    let threads = restarted_threads(&f, Uuid::new_v4(), &dir);
    let err = threads
        .fence_machine(&control, &person(&f), "runtime", "dev")
        .await
        .expect_err("a stop the host did not confirm fences nothing");
    assert!(err.message().contains("did not confirm"), "{err}");
    assert_eq!(
        session_state(&f, lease.scope().session).await,
        "cleanup_uncertain"
    );
    assert!(fences(&f).await.is_empty());
}

#[tokio::test]
async fn a_refused_restore_keeps_the_fences_it_made() {
    let f = native_fixture().await;
    let control = Control::new(f.db.pool.clone(), running_host());
    let lease = f.store.begin(f.thread).await.unwrap();
    f.store
        .record_launch(
            &lease,
            &binding(lease.scope()),
            Uuid::new_v4(),
            &fingerprint(),
        )
        .await
        .unwrap();
    let checkpoint = f.store.publish_checkpoint(&control, &lease).await.unwrap();
    f.store.interrupt(&lease, "transport lost").await.unwrap();
    settled(&f).await;
    control.rpc().host().sys().fail_next(
        "zfs clone",
        "cannot create 'tank/machines/m-0123456789ab.restoring': out of space",
        1,
    );
    let dir = TempDir::new();
    let threads = restarted_threads(&f, Uuid::new_v4(), &dir);
    let err = threads
        .restore_machine(&control, &person(&f), "runtime", "dev", checkpoint.id)
        .await
        .unwrap_err();
    assert!(err.message().contains("out of space"), "{err}");
    assert_eq!(
        session_state(&f, lease.scope().session).await,
        "stopped",
        "the fences of a refused restore stand"
    );
    assert_eq!(fences(&f).await.len(), 1);
    assert!(
        events(&f, f.thread, "provider.checkpoint.restored")
            .await
            .is_empty()
    );
    let audited: i64 = f
        .db
        .connect()
        .await
        .query_one(
            "SELECT count(*) FROM audit_events WHERE action='machine.restore' AND outcome='failed'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(audited, 1);
}

#[tokio::test]
async fn restoring_needs_a_checkpoint_of_this_machine_and_its_owner() {
    let f = native_fixture().await;
    let control = Control::new(f.db.pool.clone(), running_host());
    let (lease, _) = uncertain_session(&f).await;
    settled(&f).await;
    let dir = TempDir::new();
    let threads = restarted_threads(&f, Uuid::new_v4(), &dir);
    let err = threads
        .restore_machine(&control, &person(&f), "runtime", "dev", Uuid::new_v4())
        .await
        .unwrap_err();
    assert!(err.message().contains("no checkpoint"), "{err}");
    assert!(control.rpc().ops().is_empty(), "nothing was stopped");

    f.db.connect()
        .await
        .execute(
            "UPDATE machine_grants SET role='editor' WHERE machine_id=$1",
            &[&f.machine],
        )
        .await
        .unwrap();
    let err = threads
        .restore_machine(&control, &person(&f), "runtime", "dev", Uuid::new_v4())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Denied(_)), "{err}");
    // An editor may stop the machine, and so may fence it.
    threads
        .fence_machine(&control, &person(&f), "runtime", "dev")
        .await
        .unwrap();
    assert_eq!(session_state(&f, lease.scope().session).await, "stopped");
}
