#![cfg(feature = "synthetic-provider")]
use crate::common;
use common::TestDb;
use hearth_control::models::Models;
use hearth_control::principal::Principal;
use hearth_control::service::Control;
use hearth_control::threads::{Live, SyntheticProgram, SyntheticStep, Threads};
use hearth_control::threads::{ProviderObservation, ProviderSessions};
use hearth_provider_registry::*;
use serde_json::json;
use std::collections::BTreeSet;
use std::time::Duration;
use uuid::Uuid;

struct Fixture {
    db: TestDb,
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
    // Being a team owner is no role on the machine: whoever creates one is
    // granted owner, as `Control::create_machine` does.
    c.execute(
        "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
        &[&machine, &person],
    )
    .await
    .unwrap();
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
        db,
        store,
        thread,
        person,
        machine,
        team,
    }
}
fn text(s: &str) -> ProviderObservation {
    ProviderObservation::AssistantMessage { text: s.into() }
}

#[tokio::test]
async fn session_identity_and_epoch_are_derived_from_hearth() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let s = lease.scope();
    assert_eq!(
        (s.thread, s.person, s.machine, s.team),
        (f.thread, f.person, f.machine, f.team)
    );
    assert_eq!(
        (
            s.uid,
            s.login.as_str(),
            s.workspace.as_str(),
            s.provider.as_str(),
            s.model_route.as_str()
        ),
        (2000, "alice", "/home/alice/project", "synthetic", "managed")
    );
    assert_eq!((s.epoch, s.run_seq), (1, 2));
    assert!(s.binding_digest.starts_with("sha256:"));
}
#[tokio::test]
async fn identical_replay_returns_one_durable_journal_event() {
    let f = fixture().await;
    let l = f.store.begin(f.thread).await.unwrap();
    let first = f
        .store
        .observe(&l, "native-event", text("candidate answer"))
        .await
        .unwrap();
    assert_eq!(
        f.store
            .observe(&l, "native-event", text("candidate answer"))
            .await
            .unwrap(),
        first
    );
    let c = f.db.connect().await;
    let count: i64 = c
        .query_one(
            "SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='assistant.message'",
            &[&f.thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 1);
    let completed: i64 = c
        .query_one(
            "SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='turn.completed'",
            &[&f.thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(completed, 0, "provider output is not Hearth completion");
}
#[tokio::test]
async fn a_reused_event_id_cannot_change_the_recorded_effect() {
    let f = fixture().await;
    let l = f.store.begin(f.thread).await.unwrap();
    f.store.observe(&l, "event", text("first")).await.unwrap();
    assert!(
        f.store
            .observe(&l, "event", text("different"))
            .await
            .is_err()
    );
}
#[tokio::test]
async fn active_or_uncertain_sessions_are_never_implicitly_replaced() {
    let f = fixture().await;
    let l = f.store.begin(f.thread).await.unwrap();
    assert!(f.store.begin(f.thread).await.is_err());
    f.store.interrupt(&l, "transport lost").await.unwrap();
    assert!(f.store.begin(f.thread).await.is_err());
    assert!(
        f.store
            .observe(&l, "late", text("late success"))
            .await
            .is_err()
    );
}
#[tokio::test]
async fn expired_leases_cannot_renew_or_append_late_output() {
    let f = fixture().await;
    let l = f.store.begin(f.thread).await.unwrap();
    f.db.connect().await.execute("UPDATE provider_runtime_sessions SET expires_at=clock_timestamp()-interval '1 second' WHERE thread_id=$1",&[&f.thread]).await.unwrap();
    assert!(f.store.renew(&l).await.is_err());
    assert!(f.store.observe(&l, "late", text("late")).await.is_err());
}
#[tokio::test]
async fn revocation_blocks_events_and_lease_renewal() {
    let f = fixture().await;
    let l = f.store.begin(f.thread).await.unwrap();
    f.db.connect()
        .await
        .execute(
            "DELETE FROM team_members WHERE team_id=$1 AND user_id=$2",
            &[&f.team, &f.person],
        )
        .await
        .unwrap();
    assert!(f.store.renew(&l).await.is_err());
    assert!(f.store.observe(&l, "late", text("late")).await.is_err());
}
#[tokio::test]
async fn every_team_role_needs_a_live_editor_or_owner_machine_grant() {
    for role in ["member", "admin", "owner"] {
        let f = fixture().await;
        let c = f.db.connect().await;
        c.execute(
            "UPDATE team_members SET role=$3 WHERE team_id=$1 AND user_id=$2",
            &[&f.team, &f.person, &role],
        )
        .await
        .unwrap();
        c.execute(
            "DELETE FROM machine_grants WHERE machine_id=$1 AND user_id=$2",
            &[&f.machine, &f.person],
        )
        .await
        .unwrap();
        assert!(
            f.store.begin(f.thread).await.is_err(),
            "{role} without a grant"
        );
        c.execute(
            "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'viewer')",
            &[&f.machine, &f.person],
        )
        .await
        .unwrap();
        assert!(
            f.store.begin(f.thread).await.is_err(),
            "{role} with only viewer"
        );
        c.execute(
            "UPDATE machine_grants SET role='editor' WHERE machine_id=$1 AND user_id=$2",
            &[&f.machine, &f.person],
        )
        .await
        .unwrap();
        let lease = f.store.begin(f.thread).await.unwrap();
        f.store
            .observe(&lease, "before", text("authorized"))
            .await
            .unwrap();
        c.execute(
            "DELETE FROM machine_grants WHERE machine_id=$1 AND user_id=$2",
            &[&f.machine, &f.person],
        )
        .await
        .unwrap();
        assert!(f.store.renew(&lease).await.is_err(), "revoked {role}");
        assert!(
            f.store
                .observe(&lease, "after", text("late"))
                .await
                .is_err()
        );
        let count: i64 = c.query_one(
            "SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='assistant.message'",
            &[&f.thread],
        ).await.unwrap().get(0);
        assert_eq!(count, 1);
    }
}

#[tokio::test]
async fn another_quarantined_account_blocks_new_and_existing_provider_sessions() {
    let f = fixture().await;
    let lease = f.store.begin(f.thread).await.unwrap();
    let c = f.db.connect().await;
    let other = common::insert_user(&f.db.pool, "historical@test").await;
    c.execute(
        "INSERT INTO machine_accounts(machine_id,user_id,reprovision_required) VALUES($1,$2,true)",
        &[&f.machine, &other],
    )
    .await
    .unwrap();
    assert!(f.store.begin(f.thread).await.is_err());
    assert!(f.store.renew(&lease).await.is_err());
    assert!(
        f.store
            .observe(&lease, "late", text("late output"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn malformed_or_oversized_observations_are_not_journaled() {
    let f = fixture().await;
    let l = f.store.begin(f.thread).await.unwrap();
    assert!(f.store.observe(&l, "", text("a")).await.is_err());
    assert!(
        f.store
            .observe(&l, "event", text(&"x".repeat(65537)))
            .await
            .is_err()
    );
    assert!(
        f.store
            .observe(
                &l,
                "event",
                ProviderObservation::ToolUpdate {
                    call_id: "call".into(),
                    title: "x".into(),
                    status: "verified".into()
                }
            )
            .await
            .is_err()
    );
}

async fn publishing_fixture() -> (Fixture, Threads, Control<common::FakeRpc>, Principal) {
    let f = fixture().await;
    let threads = Threads::new(
        f.db.pool.clone(),
        Models::default(),
        Duration::from_secs(30),
    )
    .with_synthetic_driver(
        SyntheticProgram::new(vec![SyntheticStep::Text("unused fixture".into())]).unwrap(),
    );
    f.db.connect()
        .await
        .execute(
            "UPDATE threads SET lease_owner=$2 WHERE id=$1",
            &[&f.thread, &threads.instance()],
        )
        .await
        .unwrap();
    let control = Control::new(f.db.pool.clone(), common::FakeRpc::new());
    let who = Principal::User {
        id: f.person,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    (f, threads, control, who)
}

async fn next_committed(
    receiver: &mut tokio::sync::broadcast::Receiver<Live>,
) -> hearth_control::threads::StoredEvent {
    let event = tokio::time::timeout(Duration::from_secs(1), receiver.recv())
        .await
        .expect("a committed provider event must wake the thread subscriber")
        .unwrap();
    match event {
        Live::Event(event) => event,
        Live::Delta { .. } => panic!("a committed observation is not an ephemeral delta"),
    }
}

#[tokio::test]
async fn thread_factory_publishes_once_replays_once_and_rejects_without_delivery() {
    let (f, threads, control, who) = publishing_fixture().await;
    let (_, mut live) = threads
        .subscribe(&control, &who, f.thread, 0)
        .await
        .unwrap();
    let store = threads.provider_sessions().unwrap();
    let lease = store.begin(f.thread).await.unwrap();
    assert_eq!(
        next_committed(&mut live).await.kind,
        "provider.session.started"
    );
    let seq = store
        .observe(&lease, "message", text("committed candidate"))
        .await
        .unwrap();
    let delivered = next_committed(&mut live).await;
    assert_eq!(
        (
            delivered.seq,
            delivered.kind.as_str(),
            delivered.payload["text"].as_str()
        ),
        (seq, "assistant.message", Some("committed candidate"))
    );
    assert_eq!(
        store
            .observe(&lease, "message", text("committed candidate"))
            .await
            .unwrap(),
        seq
    );
    assert!(matches!(
        live.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    let (history, _) = threads
        .subscribe(&control, &who, f.thread, 0)
        .await
        .unwrap();
    let messages: Vec<_> = history
        .iter()
        .filter(|event| event.kind == "assistant.message")
        .collect();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0], &delivered);
    assert!(
        threads
            .subscribe(&control, &who, f.thread, seq)
            .await
            .unwrap()
            .0
            .is_empty()
    );
    assert!(
        store
            .observe(&lease, "message", text("changed content"))
            .await
            .is_err()
    );
    assert!(matches!(
        live.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    f.db.connect()
        .await
        .execute(
            "DELETE FROM team_members WHERE team_id=$1 AND user_id=$2",
            &[&f.team, &f.person],
        )
        .await
        .unwrap();
    assert!(
        store
            .observe(&lease, "revoked", text("late output"))
            .await
            .is_err()
    );
    assert!(matches!(
        live.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    assert!(
        threads
            .subscribe(&control, &who, f.thread, 0)
            .await
            .is_err()
    );
    let count: i64 = f
        .db
        .connect()
        .await
        .query_one(
            "SELECT count(*) FROM thread_events WHERE thread_id=$1 AND kind='assistant.message'",
            &[&f.thread],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 1);
}

#[tokio::test]
async fn thread_factory_publishes_interruption_once_and_fences_late_output() {
    let (f, threads, control, who) = publishing_fixture().await;
    let store = threads.provider_sessions().unwrap();
    let lease = store.begin(f.thread).await.unwrap();
    let (_, mut live) = threads
        .subscribe(&control, &who, f.thread, 0)
        .await
        .unwrap();
    store.interrupt(&lease, "transport lost").await.unwrap();
    let interrupted = next_committed(&mut live).await;
    assert_eq!(interrupted.kind, "provider.session.interrupted");
    assert_eq!(interrupted.payload["cleanup"], "uncertain");
    store.interrupt(&lease, "transport lost").await.unwrap();
    assert!(matches!(
        live.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    assert!(
        store
            .observe(&lease, "late", text("late output"))
            .await
            .is_err()
    );
    assert!(matches!(
        live.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    // The factory store must not keep the service/hub alive through a cycle,
    // and may not silently fall back to persistence-only operation afterward.
    drop(threads);
    assert!(matches!(
        live.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Closed)
    ));
    assert!(store.interrupt(&lease, "transport lost").await.is_err());
}
