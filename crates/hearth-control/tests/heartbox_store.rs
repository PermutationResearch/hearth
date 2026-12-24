//! Standalone Heartbox contracts through real PostgreSQL, without native effects.
use crate::common;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::TestDb;
use hearth_control::heartbox::store::HeartboxStore;
use hearth_control::heartbox::types::*;
use hearth_control::principal::Principal;
use hearth_control::sshexec::Output;
use serde_json::json;
use uuid::Uuid;

struct Fixture {
    db: TestDb,
    store: HeartboxStore,
    alice: Principal,
    bob: Principal,
    team: Uuid,
    host: Uuid,
}
impl Fixture {
    async fn new() -> Self {
        let db = TestDb::new().await;
        let (a, b, team, host) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let c = db.connect().await;
        for (id, name) in [(a, "alice"), (b, "bob")] {
            c.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,email) VALUES($1,'heartbox-store',$2,$2)",&[&id,&name]).await.unwrap();
        }
        c.execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'hb-store','Heartbox store')",
            &[&team],
        )
        .await
        .unwrap();
        for user in [a, b] {
            c.execute(
                "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'member')",
                &[&team, &user],
            )
            .await
            .unwrap();
        }
        c.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'hb-store','root','127.0.0.1',22,'fixture','local','aarch64')",&[&host]).await.unwrap();
        let store = HeartboxStore::new(db.pool.clone());
        Self {
            db,
            store,
            alice: Principal::User {
                id: a,
                instance_admin: false,
                via: hearth_control::principal::Via::Internal,
            },
            bob: Principal::User {
                id: b,
                instance_admin: false,
                via: hearth_control::principal::Via::Internal,
            },
            team,
            host,
        }
    }
    fn settings() -> Settings {
        Settings {
            image: "clean-worker".into(),
            vcpus: 1,
            mem_mib: 128,
            disk_gib: None,
            region: None,
            max_sessions: 4,
            max_timeout_secs: 60,
            projects: Vec::new(),
        }
    }
    fn new_session() -> NewSession {
        NewSession {
            id: Uuid::new_v4(),
            team: "hb-store".into(),
            seed_head: "a".repeat(40),
            bundle: b"committed bundle fixture\0".to_vec(),
        }
    }
    fn request(kind: CommandKind) -> OperationRequest {
        OperationRequest {
            id: Uuid::new_v4(),
            kind,
            payload: json!({"argv":["true"]}),
            timeout_secs: 60,
        }
    }
    async fn reserve(&self) -> Session {
        self.store
            .reserve(&self.alice, &Self::new_session(), &Self::settings())
            .await
            .unwrap()
            .0
    }
    async fn ready(&self) -> Session {
        let s = self.reserve().await;
        let mut init = Self::request(CommandKind::Initialize);
        init.id = s.id;
        self.store
            .admit(&self.alice, s.id, &init, &Self::settings())
            .await
            .unwrap();
        self.store
            .mark_running(s.id, init.id, s.epoch)
            .await
            .unwrap();
        let c = self.db.connect().await;
        c.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,$3,$4,$5,'clean-worker',1,128,'running')",&[&s.id,&self.team,&format!("hb-{}",s.id.simple()),&self.host,&format!("m-{}",&s.id.simple().to_string()[..12])]).await.unwrap();
        c.execute(
            "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
            &[&s.id, &s.owner_id],
        )
        .await
        .unwrap();
        self.store
            .finish(
                s.id,
                init.id,
                s.epoch,
                &Output {
                    status: Some(0),
                    ..Output::default()
                },
                None,
            )
            .await
            .unwrap();
        self.store.get(&self.alice, s.id).await.unwrap()
    }
    async fn running(&self, s: &Session, kind: CommandKind) -> OperationRequest {
        let r = Self::request(kind);
        self.store
            .admit(&self.alice, s.id, &r, &Self::settings())
            .await
            .unwrap();
        self.store.mark_running(s.id, r.id, s.epoch).await.unwrap();
        r
    }
    async fn collect(&self, s: &Session) -> Uuid {
        let r = self.running(s, CommandKind::Collect).await;
        let a = self
            .store
            .collect_artifact(
                s.id,
                r.id,
                s.epoch,
                b"archive\0bytes\xff",
                json!({"seed":s.seed_head}),
            )
            .await
            .unwrap();
        self.store
            .finish(
                s.id,
                r.id,
                s.epoch,
                &Output {
                    status: Some(0),
                    ..Output::default()
                },
                None,
            )
            .await
            .unwrap();
        a.id
    }
}
#[tokio::test]
async fn stable_create_identity_is_owner_bound_and_never_reserves_again() {
    let f = Fixture::new().await;
    let n = Fixture::new_session();
    let (s, fresh) = f
        .store
        .reserve(&f.alice, &n, &Fixture::settings())
        .await
        .unwrap();
    assert!(fresh);
    let (again, fresh) = f
        .store
        .reserve(&f.alice, &n, &Fixture::settings())
        .await
        .unwrap();
    assert!(!fresh);
    assert_eq!(s.id, again.id);
    assert!(
        f.store.get(&f.bob, s.id).await.is_err(),
        "foreign historical inspection must be refused"
    );
    assert!(
        f.store
            .reserve(&f.bob, &n, &Fixture::settings())
            .await
            .is_err(),
        "ID cannot be adopted by another person"
    );
    let mut changed = n.clone();
    changed.bundle.push(1);
    assert!(
        f.store
            .reserve(&f.alice, &changed, &Fixture::settings())
            .await
            .is_err()
    );
    assert_eq!(f.store.seed_bundle(s.id).await.unwrap(), n.bundle);
}
#[tokio::test]
async fn concurrent_operations_admit_one_and_idempotent_retry_keeps_the_same_generation() {
    let f = Fixture::new().await;
    let s = f.ready().await;
    let a = Fixture::request(CommandKind::Exec);
    let b = Fixture::request(CommandKind::Exec);
    let settings = Fixture::settings();
    let (x, y) = tokio::join!(
        f.store.admit(&f.alice, s.id, &a, &settings),
        f.store.admit(&f.alice, s.id, &b, &settings)
    );
    assert_eq!(
        usize::from(x.is_ok()) + usize::from(y.is_ok()),
        1,
        "one active operation per native session"
    );
    let winner = if x.is_ok() { &a } else { &b };
    let (again, fresh) = f
        .store
        .admit(&f.alice, s.id, winner, &settings)
        .await
        .unwrap();
    assert!(!fresh);
    assert_eq!(again.generation, 1);
    let mut changed = winner.clone();
    changed.payload = json!({"argv":["false"]});
    assert!(
        f.store
            .admit(&f.alice, s.id, &changed, &settings)
            .await
            .is_err()
    );
}
#[tokio::test]
async fn revoked_owner_can_read_cancel_and_discard_but_cannot_start_new_effects() {
    let f = Fixture::new().await;
    let s = f.ready().await;
    let op = f.running(&s, CommandKind::Exec).await;
    let c = f.db.connect().await;
    c.execute(
        "DELETE FROM team_members WHERE team_id=$1 AND user_id=$2",
        &[&f.team, &s.owner_id],
    )
    .await
    .unwrap();
    assert!(f.store.require_current(s.id, s.epoch).await.is_err());
    assert!(f.store.cancel(&f.bob, s.id, op.id).await.is_err());
    assert!(
        f.store
            .cancel(&f.alice, s.id, op.id)
            .await
            .unwrap()
            .cancel_requested
    );
    assert!(f.store.request_cancelled(s.id, op.id).await.unwrap());
    f.store
        .finish(
            s.id,
            op.id,
            s.epoch,
            &Output {
                cancelled: true,
                ..Output::default()
            },
            None,
        )
        .await
        .unwrap();
    let (destroying, _) = f.store.begin_destroy(&f.alice, s.id, true).await.unwrap();
    assert_eq!(destroying.state, "destroying");
    assert!(f.store.deletion_allowed(s.id).await.unwrap());
    c.execute("DELETE FROM machines WHERE id=$1", &[&s.id])
        .await
        .unwrap();
    f.store.end_destroy(s.id, s.epoch).await.unwrap();
    assert_eq!(
        f.store.get(&f.alice, s.id).await.unwrap().state,
        "destroyed"
    );
    assert_eq!(
        f.store.command(&f.alice, s.id, op.id).await.unwrap().state,
        "uncertain"
    );
    assert!(
        !f.store.seed_bundle(s.id).await.unwrap().is_empty(),
        "machine deletion must not erase session evidence"
    );
}
#[tokio::test]
async fn binary_output_is_captured_with_bounded_preview_and_guest_exit_is_preserved() {
    let f = Fixture::new().await;
    let s = f.ready().await;
    let r = f.running(&s, CommandKind::Exec).await;
    let stdout = (0..PREVIEW_BYTES + 31)
        .map(|i| (i % 256) as u8)
        .collect::<Vec<_>>();
    let done = f
        .store
        .finish(
            s.id,
            r.id,
            s.epoch,
            &Output {
                status: Some(7),
                stdout: stdout.clone(),
                stderr: b"\0\xfferr".to_vec(),
                group_started: true,
                ..Output::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(done.state, "completed");
    assert_eq!(done.exit_code, Some(7));
    assert!(
        done.created_at_ms > 0 && done.updated_at_ms >= done.created_at_ms,
        "status exposes database timestamps for command elapsed time"
    );
    assert_eq!(done.stdout_bytes, stdout.len());
    assert_eq!(
        STANDARD.decode(done.stdout_base64).unwrap(),
        stdout[..PREVIEW_BYTES]
    );
    let part = f
        .store
        .output_chunk(&f.alice, s.id, r.id, "stdout", PREVIEW_BYTES, 100)
        .await
        .unwrap();
    assert_eq!(
        STANDARD
            .decode(part["data_base64"].as_str().unwrap())
            .unwrap(),
        stdout[PREVIEW_BYTES..]
    );
    assert!(
        f.store
            .output_chunk(&f.bob, s.id, r.id, "stdout", 0, 100)
            .await
            .is_err()
    );
}
#[tokio::test]
async fn publication_free_collection_must_match_the_latest_mutating_generation() {
    let f = Fixture::new().await;
    let s = f.ready().await;
    assert!(f.store.begin_destroy(&f.alice, s.id, false).await.is_err());
    let first = f.collect(&s).await;
    let r = f.running(&s, CommandKind::Write).await;
    f.store
        .finish(
            s.id,
            r.id,
            s.epoch,
            &Output {
                status: Some(0),
                ..Output::default()
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        f.store.begin_destroy(&f.alice, s.id, false).await.is_err(),
        "older collection cannot authorize disposal of newer writes"
    );
    let a = f
        .store
        .artifact_chunk(&f.alice, s.id, first, 0, 100)
        .await
        .unwrap();
    assert_eq!(
        STANDARD.decode(a["data_base64"].as_str().unwrap()).unwrap(),
        b"archive\0bytes\xff"
    );
    let latest = f.collect(&s).await;
    assert_ne!(first, latest);
    let (destroying, _) = f.store.begin_destroy(&f.alice, s.id, false).await.unwrap();
    assert_eq!(destroying.last_artifact, Some(latest));
    assert_eq!(
        destroying.destroy_receipt.unwrap()["discard_uncollected_changes"],
        false
    );
}
#[tokio::test]
async fn destruction_fences_new_effects_and_waits_for_active_completion() {
    let f = Fixture::new().await;
    let s = f.ready().await;
    let op = f.running(&s, CommandKind::Exec).await;
    f.store.begin_destroy(&f.alice, s.id, true).await.unwrap();
    assert!(
        f.store.deletion_allowed(s.id).await.is_err(),
        "active execution must remain owned before deletion"
    );
    assert!(f.store.request_cancelled(s.id, op.id).await.unwrap());
    assert!(
        f.store
            .admit(
                &f.alice,
                s.id,
                &Fixture::request(CommandKind::Read),
                &Fixture::settings()
            )
            .await
            .is_err()
    );
    f.store
        .finish(
            s.id,
            op.id,
            s.epoch,
            &Output {
                status: Some(0),
                ..Output::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        f.store.get(&f.alice, s.id).await.unwrap().state,
        "destroying",
        "late completion cannot revive a destroying session"
    );
    assert!(f.store.deletion_allowed(s.id).await.unwrap());
}
#[tokio::test]
async fn expired_persisted_operation_is_uncertain_and_late_output_does_not_rewrite_it() {
    let f = Fixture::new().await;
    let s = f.ready().await;
    let op = Uuid::new_v4();
    let c = f.db.connect().await;
    c.execute("INSERT INTO heartbox_commands(id,session_id,epoch,generation,kind,request_sha256,payload,timeout_secs,deadline_at,state) VALUES($1,$2,1,1,'exec',$3,'{}',1,clock_timestamp()-interval '1 second','running')",&[&op,&s.id,&"a".repeat(64)]).await.unwrap();
    c.execute(
        "UPDATE heartbox_sessions SET active_command=$2,generation=1 WHERE id=$1",
        &[&s.id, &op],
    )
    .await
    .unwrap();
    assert_eq!(
        f.store.get(&f.alice, s.id).await.unwrap().state,
        "uncertain"
    );
    let done = f
        .store
        .finish(
            s.id,
            op,
            s.epoch,
            &Output {
                status: Some(0),
                stdout: b"late evidence".to_vec(),
                ..Output::default()
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(done.state, "uncertain");
    assert_eq!(done.exit_code, None);
    let late:bool=c.query_one("SELECT EXISTS(SELECT 1 FROM heartbox_events WHERE command_id=$1 AND kind='command.late_completion' AND detail->>'stdout_base64'=$2)",&[&op,&STANDARD.encode(b"late evidence")]).await.unwrap().get(0);
    assert!(
        late,
        "late bytes must remain evidence without turning uncertainty into success"
    );
    assert!(
        f.store
            .admit(
                &f.alice,
                s.id,
                &Fixture::request(CommandKind::Exec),
                &Fixture::settings()
            )
            .await
            .is_err()
    );
}
#[tokio::test]
async fn database_guards_seal_owner_terminal_results_and_append_only_evidence() {
    let f = Fixture::new().await;
    let s = f.ready().await;
    let artifact = f.collect(&s).await;
    let c = f.db.connect().await;
    assert!(
        c.execute(
            "UPDATE heartbox_sessions SET owner_id=$2 WHERE id=$1",
            &[&s.id, &f.bob.user_id().unwrap()]
        )
        .await
        .is_err()
    );
    assert!(
        c.execute(
            "UPDATE heartbox_commands SET stdout='tampered'::bytea WHERE session_id=$1",
            &[&s.id]
        )
        .await
        .is_err()
    );
    assert!(
        c.execute(
            "UPDATE heartbox_artifacts SET archive='tampered'::bytea WHERE id=$1",
            &[&artifact]
        )
        .await
        .is_err()
    );
    assert!(
        c.execute("DELETE FROM heartbox_events WHERE session_id=$1", &[&s.id])
            .await
            .is_err()
    );
    assert!(c.execute("TRUNCATE heartbox_events", &[]).await.is_err());
}

#[tokio::test]
async fn a_queued_operation_is_claimed_for_dispatch_only_once() {
    let f = Fixture::new().await;
    let s = f.ready().await;
    let request = Fixture::request(CommandKind::Exec);
    f.store
        .admit(&f.alice, s.id, &request, &Fixture::settings())
        .await
        .unwrap();
    let (a, b) = tokio::join!(
        f.store.mark_running(s.id, request.id, s.epoch),
        f.store.mark_running(s.id, request.id, s.epoch)
    );
    assert_eq!(
        usize::from(a.is_ok()) + usize::from(b.is_ok()),
        1,
        "dispatch claim must never authorize the same operation twice"
    );
}

#[tokio::test]
async fn a_reserved_session_without_initialization_intent_can_admit_it_once() {
    let f = Fixture::new().await;
    let session = f.reserve().await;
    assert!(session.active_command.is_none());
    let mut init = Fixture::request(CommandKind::Initialize);
    init.id = session.id;
    let settings = Fixture::settings();
    let (a, b) = tokio::join!(
        f.store.admit(&f.alice, session.id, &init, &settings),
        f.store.admit(&f.alice, session.id, &init, &settings)
    );
    let (a, fresh_a) = a.unwrap();
    let (b, fresh_b) = b.unwrap();
    assert_eq!(a.id, b.id);
    assert_eq!(
        usize::from(fresh_a) + usize::from(fresh_b),
        1,
        "only the pre-intent creation gap may acquire a new initialization operation"
    );
    f.store
        .mark_running(session.id, init.id, session.epoch)
        .await
        .unwrap();
    assert!(
        !f.store
            .admit(&f.alice, session.id, &init, &settings)
            .await
            .unwrap()
            .1,
        "a running initializer must never be offered for redispatch"
    );
}

#[tokio::test]
async fn cleanup_failure_remains_visible_until_exact_destruction_is_recorded() {
    let f = Fixture::new().await;
    let s = f.ready().await;
    f.store.begin_destroy(&f.alice, s.id, true).await.unwrap();
    f.store
        .cleanup_error(s.id, s.epoch, "host inventory unavailable")
        .await
        .unwrap();
    let pending = f.store.get(&f.alice, s.id).await.unwrap();
    assert_eq!(pending.state, "destroying");
    assert_eq!(pending.error.as_deref(), Some("host inventory unavailable"));
    let done = f.store.end_destroy(s.id, s.epoch).await.unwrap();
    assert_eq!(done.state, "destroyed");
    assert!(done.error.is_none());
    let c = f.db.connect().await;
    let retained:bool=c.query_one("SELECT EXISTS(SELECT 1 FROM heartbox_events WHERE session_id=$1 AND kind='cleanup.failed' AND detail->>'error'='host inventory unavailable')",&[&s.id]).await.unwrap().get(0);
    assert!(
        retained,
        "resolved cleanup keeps the original failed observation"
    );
}

#[tokio::test]
async fn timeout_snapshot_bounds_new_effects_while_cached_ids_survive_config_changes() {
    let f = Fixture::new().await;
    let s = f.ready().await;
    let request = Fixture::request(CommandKind::Exec);
    f.store
        .admit(&f.alice, s.id, &request, &Fixture::settings())
        .await
        .unwrap();
    let mut lowered = Fixture::settings();
    lowered.max_timeout_secs = 30;
    let (_, fresh) = f
        .store
        .admit(&f.alice, s.id, &request, &lowered)
        .await
        .expect("an exact cached request returns evidence without admitting another effect");
    assert!(!fresh);
    f.store
        .mark_running(s.id, request.id, s.epoch)
        .await
        .unwrap();
    f.store
        .finish(
            s.id,
            request.id,
            s.epoch,
            &Output {
                status: Some(0),
                ..Output::default()
            },
            None,
        )
        .await
        .unwrap();
    let mut raised = Fixture::settings();
    raised.max_timeout_secs = 120;
    let mut oversized = Fixture::request(CommandKind::Exec);
    oversized.timeout_secs = 61;
    assert!(
        f.store
            .admit(&f.alice, s.id, &oversized, &raised)
            .await
            .is_err(),
        "raising server limits cannot widen an existing session's immutable admission"
    );
}
