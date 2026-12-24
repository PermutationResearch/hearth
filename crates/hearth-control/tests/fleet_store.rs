//! Public fleet behavior against real PostgreSQL.
use crate::common;
use common::TestDb;
use hearth_control::fleet::integration::{ArtifactReceipt, Proposal, manifest_digest};
use hearth_control::fleet::store::{Attempt, FleetStore, NewFleet};
use hearth_control::principal::Principal;
use hearth_control::tasks::{self, Actor, NewTask, Scope};
use serde_json::json;
use uuid::Uuid;

#[tokio::test]
async fn fleet_coordination_has_durable_tables() {
    let db = TestDb::new().await;
    let c = db.connect().await;
    for table in [
        "fleet_runs",
        "fleet_items",
        "fleet_attempts",
        "fleet_environments",
        "fleet_integrations",
        "fleet_events",
        "fleet_reviews",
    ] {
        let exists: bool = c
            .query_one("SELECT to_regclass($1) IS NOT NULL", &[&table])
            .await
            .unwrap()
            .get(0);
        assert!(exists, "fleet coordination requires durable {table}");
    }
    drop(c);
    db.drop_db().await;
}
struct Fixture {
    db: TestDb,
    store: FleetStore,
    who: Principal,
    scope: Scope,
    run: Uuid,
}
impl Fixture {
    async fn new() -> Self {
        let db = TestDb::new().await;
        let c = db.connect().await;
        let (user, team, machine, host, thread) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        c.execute(
            "INSERT INTO users(id,oidc_issuer,oidc_subject) VALUES($1,'fixture','owner')",
            &[&user],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'fleet','Fleet')",
            &[&team],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'owner')",
            &[&team, &user],
        )
        .await
        .unwrap();
        c.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'fixture','root','127.0.0.1',22,'fixture','local','aarch64')", &[&host]).await.unwrap();
        c.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-000000000001','fixture',1,128,'stopped')", &[&machine,&team,&host]).await.unwrap();
        c.execute(
            "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
            &[&machine, &user],
        )
        .await
        .unwrap();
        c.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir) VALUES($1,$2,$3,$4,'Coordinate','fixture','fixture','/home/owner/repo')", &[&thread,&team,&machine,&user]).await.unwrap();
        let who = Principal::User {
            id: user,
            instance_admin: false,
            via: hearth_control::principal::Via::Internal,
        };
        let store = FleetStore::new(db.pool.clone());
        let run = store
            .create(
                &who,
                NewFleet {
                    coordinator: thread,
                    repo: "/home/owner/repo".into(),
                    target_ref: "refs/heads/main".into(),
                    verify: vec!["test -f base.txt".into()],
                    max_parallel: 2,
                    max_attempts: 2,
                    timeout_secs: 60,
                },
            )
            .await
            .unwrap();
        drop(c);
        Self {
            db,
            store,
            who,
            scope: Scope { machine, team },
            run,
        }
    }
    async fn task(&self, title: &str, paths: &[&str], blocked: &[i64]) -> i64 {
        let mut c = self.db.pool.get().await.unwrap();
        let tx = c.transaction().await.unwrap();
        let id = tasks::add(
            &tx,
            self.scope,
            Actor::Person(self.who.user_id().unwrap()),
            NewTask {
                title,
                detail: "",
                blocked_by: blocked,
                parent: None,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        self.store
            .enqueue(
                &self.who,
                self.run,
                id,
                paths.iter().map(|s| s.to_string()).collect(),
            )
            .await
            .unwrap();
        id
    }
    async fn claim(&self) -> Attempt {
        self.store
            .claim_next(self.run, Uuid::new_v4(), 30)
            .await
            .unwrap()
            .expect("ready attempt")
    }
    async fn submit(&self, a: &Attempt) {
        self.store
            .reserve_environment(a, "heartbox", &format!("worker-{}", a.id))
            .await
            .unwrap();
        self.store
            .environment_ready(a, "job", "box", &"a".repeat(40))
            .await
            .unwrap();
        let (proposal, receipt) = receipt_for(a);
        self.store.submit(a, &proposal, &receipt).await.unwrap();
    }
}
#[tokio::test]
async fn independent_tasks_admit_concurrently_and_capacity_is_atomic() {
    let f = Fixture::new().await;
    f.task("first", &["src/a"], &[]).await;
    f.task("second", &["src/b"], &[]).await;
    f.task("third", &["src/c"], &[]).await;
    let (a, b, c) = tokio::join!(
        f.store.claim_next(f.run, Uuid::new_v4(), 30),
        f.store.claim_next(f.run, Uuid::new_v4(), 30),
        f.store.claim_next(f.run, Uuid::new_v4(), 30)
    );
    let admitted: Vec<_> = [a.unwrap(), b.unwrap(), c.unwrap()]
        .into_iter()
        .flatten()
        .collect();
    assert_eq!(
        admitted.len(),
        2,
        "transactional capacity must admit exactly two"
    );
    assert_ne!(admitted[0].task, admitted[1].task);
}
#[tokio::test]
async fn submitted_work_keeps_ownership_and_overlapping_scope_blocked() {
    let f = Fixture::new().await;
    f.task("first", &["src"], &[]).await;
    f.task("second", &["src/a"], &[]).await;
    let a = f.claim().await;
    f.submit(&a).await;
    assert!(
        f.store
            .claim_next(f.run, Uuid::new_v4(), 30)
            .await
            .unwrap()
            .is_none(),
        "submitted results retain scope until integrated"
    );
    let mut c = f.db.pool.get().await.unwrap();
    let tx = c.transaction().await.unwrap();
    assert!(
        tasks::close(
            &tx,
            f.scope,
            Actor::Person(f.who.user_id().unwrap()),
            a.task,
            "done",
            "worker says done"
        )
        .await
        .is_err(),
        "an idle worker must not bypass publication"
    );
}
#[tokio::test]
async fn a_dropped_prerequisite_does_not_admit_dependent_work() {
    let f = Fixture::new().await;
    let mut c = f.db.pool.get().await.unwrap();
    let tx = c.transaction().await.unwrap();
    let blocker = tasks::add(
        &tx,
        f.scope,
        Actor::Person(f.who.user_id().unwrap()),
        NewTask {
            title: "prerequisite",
            detail: "",
            blocked_by: &[],
            parent: None,
        },
    )
    .await
    .unwrap();
    tasks::close(
        &tx,
        f.scope,
        Actor::Person(f.who.user_id().unwrap()),
        blocker,
        "dropped",
        "unavailable",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    f.task("dependent", &["src"], &[blocker]).await;
    assert!(
        f.store
            .claim_next(f.run, Uuid::new_v4(), 30)
            .await
            .unwrap()
            .is_none()
    );
}
#[tokio::test]
async fn stale_epoch_cannot_submit_or_renew() {
    let f = Fixture::new().await;
    f.task("first", &["src/a"], &[]).await;
    let mut a = f.claim().await;
    a.epoch += 1;
    assert!(f.store.renew(&a, 30).await.is_err());
    assert!(
        f.store
            .reserve_environment(&a, "heartbox", "stale")
            .await
            .is_err()
    );
}
#[tokio::test]
async fn publication_is_serial_and_only_verified_head_closes_tasks() {
    let f = Fixture::new().await;
    f.task("first", &["src/a"], &[]).await;
    f.task("second", &["src/b"], &[]).await;
    let a = f.claim().await;
    let b = f.claim().await;
    f.submit(&a).await;
    f.submit(&b).await;
    f.store
        .prepare_integration(&a, &"a".repeat(40))
        .await
        .unwrap();
    assert!(
        f.store
            .prepare_integration(&b, &"a".repeat(40))
            .await
            .is_err(),
        "one publication authority per repository"
    );
    assert!(
        f.store.published(&a, &"c".repeat(40)).await.is_err(),
        "no publication without verification"
    );
    f.store
        .verified(&a, &"c".repeat(40), json!({"status":0}))
        .await
        .unwrap();
    assert!(
        f.store.published(&a, &"d".repeat(40)).await.is_err(),
        "verify exact candidate"
    );
    f.store.published(&a, &"c".repeat(40)).await.unwrap();
    let c = f.db.connect().await;
    let status: String = c
        .query_one("SELECT status FROM machine_tasks WHERE id=$1", &[&a.task])
        .await
        .unwrap()
        .get(0);
    assert_eq!(status, "done");
    f.store
        .prepare_integration(&b, &"c".repeat(40))
        .await
        .unwrap();
}
#[tokio::test]
async fn revoked_access_fences_new_worker_effects() {
    let f = Fixture::new().await;
    f.task("first", &["src/a"], &[]).await;
    let a = f.claim().await;
    let c = f.db.connect().await;
    c.execute(
        "DELETE FROM machine_grants WHERE machine_id=$1",
        &[&f.scope.machine],
    )
    .await
    .unwrap();
    assert!(f.store.renew(&a, 30).await.is_err());
    assert!(f.store.view(&f.who, f.run).await.is_err());
}
#[tokio::test]
async fn environment_deletion_requires_join_and_durable_receipt() {
    let f = Fixture::new().await;
    f.task("first", &["src/a"], &[]).await;
    let a = f.claim().await;
    f.store
        .reserve_environment(&a, "heartbox", "owned")
        .await
        .unwrap();
    let c = f.db.connect().await;
    assert!(
        c.execute(
            "UPDATE fleet_environments SET state='destroying' WHERE attempt_id=$1",
            &[&a.id]
        )
        .await
        .is_err()
    );
    assert!(
        c.execute(
            "UPDATE fleet_environments SET joined=true,state='destroying' WHERE attempt_id=$1",
            &[&a.id]
        )
        .await
        .is_err()
    );
    f.store
        .environment_ready(&a, "job", "box", &"a".repeat(40))
        .await
        .unwrap();
    let (proposal, receipt) = receipt_for(&a);
    f.store.submit(&a, &proposal, &receipt).await.unwrap();
    c.execute(
        "UPDATE fleet_environments SET joined=true,state='destroying' WHERE attempt_id=$1",
        &[&a.id],
    )
    .await
    .unwrap();
}

fn receipt_for(a: &Attempt) -> (Proposal, ArtifactReceipt) {
    let proposal = Proposal {
        task: Some(a.task),
        attempt: a.id,
        epoch: a.epoch,
        base: "a".repeat(40),
        head: "b".repeat(40),
        allowed_paths: a.paths.clone(),
    };
    let receipt = ArtifactReceipt {
        attempt: a.id,
        epoch: a.epoch,
        manifest_sha256: manifest_digest(&proposal).unwrap(),
        bundle_sha256: "a".repeat(64),
        bundle_bytes: 42,
        bundle_path: "/durable/proposal.bundle".into(),
        receipt_path: "/durable/receipt.json".into(),
    };
    (proposal, receipt)
}
#[tokio::test]
async fn cancelled_queued_work_can_return_to_ordinary_task_ownership() {
    let f = Fixture::new().await;
    let task = f.task("queued", &["src"], &[]).await;
    f.store.cancel(&f.who, f.run).await.unwrap();
    let mut c = f.db.pool.get().await.unwrap();
    let tx = c.transaction().await.unwrap();
    tasks::close(
        &tx,
        f.scope,
        Actor::Person(f.who.user_id().unwrap()),
        task,
        "dropped",
        "cancelled before dispatch",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}
#[tokio::test]
async fn moved_target_creates_another_immutable_integration_generation() {
    let f = Fixture::new().await;
    f.task("proposal", &["src"], &[]).await;
    let a = f.claim().await;
    f.submit(&a).await;
    let op = f
        .store
        .prepare_integration(&a, &"a".repeat(40))
        .await
        .unwrap();
    f.store
        .verified(&a, &"c".repeat(40), json!({"status":0}))
        .await
        .unwrap();
    f.store
        .supersede_integration(&a, op, &"d".repeat(40))
        .await
        .unwrap();
    let next = f
        .store
        .prepare_integration(&a, &"d".repeat(40))
        .await
        .unwrap();
    assert_ne!(op, next);
    let c = f.db.connect().await;
    let count: i64 = c
        .query_one(
            "SELECT count(*) FROM fleet_integrations WHERE attempt_id=$1",
            &[&a.id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 2);
}
#[tokio::test]
async fn receipt_from_another_attempt_cannot_authorize_submission() {
    let f = Fixture::new().await;
    f.task("proposal", &["src"], &[]).await;
    let a = f.claim().await;
    f.store
        .reserve_environment(&a, "heartbox", "owned")
        .await
        .unwrap();
    f.store
        .environment_ready(&a, "job", "box", &"a".repeat(40))
        .await
        .unwrap();
    let (proposal, mut receipt) = receipt_for(&a);
    receipt.attempt = Uuid::new_v4();
    assert!(f.store.submit(&a, &proposal, &receipt).await.is_err());
}

#[tokio::test]
async fn expired_work_is_fenced_and_not_automatically_replayed() {
    let f = Fixture::new().await;
    f.task("proposal", &["src"], &[]).await;
    let a = f.claim().await;
    f.store
        .reserve_environment(&a, "heartbox", "owned")
        .await
        .unwrap();
    f.store.record_create_job(&a, "queued-job").await.unwrap();
    let c = f.db.connect().await;
    c.execute("UPDATE fleet_attempts SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1", &[&a.id]).await.unwrap();
    assert_eq!(f.store.sweep_expired().await.unwrap(), 1);
    assert!(f.store.ensure_current(&a).await.is_err());
    assert!(
        f.store
            .claim_next(f.run, Uuid::new_v4(), 30)
            .await
            .unwrap()
            .is_none()
    );
    let resources = f.store.recoverable_environments().await.unwrap();
    assert_eq!(resources.len(), 1);
    assert_eq!(resources[0].job_id.as_deref(), Some("queued-job"));
    assert_eq!(resources[0].state, "uncertain");
}
#[tokio::test]
async fn successful_artifacts_survive_stop_and_deletion_state_transitions() {
    let f = Fixture::new().await;
    f.task("proposal", &["src"], &[]).await;
    let a = f.claim().await;
    f.submit(&a).await;
    assert!(f.store.begin_destroy(&a).await.is_err());
    f.store.observe_stopped(&a, "box").await.unwrap();
    f.store.begin_destroy(&a).await.unwrap();
    f.store.observe_destroyed(&a).await.unwrap();
    let c = f.db.connect().await;
    let row=c.query_one("SELECT a.receipt,e.state FROM fleet_attempts a JOIN fleet_environments e ON e.attempt_id=a.id WHERE a.id=$1", &[&a.id]).await.unwrap();
    assert!(row.get::<_, Option<serde_json::Value>>(0).is_some());
    assert_eq!(row.get::<_, String>(1), "destroyed");
}

#[tokio::test]
async fn ordinary_task_tools_do_not_offer_fleet_managed_work() {
    let f = Fixture::new().await;
    let task = f.task("managed", &["src"], &[]).await;
    let c = f.db.connect().await;
    let coordinator: Uuid = c
        .query_one("SELECT coordinator FROM fleet_runs WHERE id=$1", &[&f.run])
        .await
        .unwrap()
        .get(0);
    assert!(
        tasks::ready(&c, f.scope, coordinator)
            .await
            .unwrap()
            .is_empty(),
        "ordinary task tools must not offer fleet-owned work"
    );
    let view = tasks::show(&c, f.scope, task).await.unwrap();
    assert_eq!(view["ready"], false);
    assert_eq!(view["fleet"]["run"], json!(f.run));
}

#[tokio::test]
async fn fleet_migration_upgrades_existing_task_history_without_rewriting_it() {
    let migrations = hearth_control::db::MIGRATIONS;
    let split = migrations
        .iter()
        .position(|m| m.version == 52)
        .expect("fleet migration registered");
    let db = TestDb::with_migrations(&migrations[..split]).await;
    let mut c = db.connect().await;
    let user = Uuid::new_v4();
    let team = Uuid::new_v4();
    let machine = Uuid::new_v4();
    c.execute(
        "INSERT INTO users(id,oidc_issuer,oidc_subject) VALUES($1,'upgrade','owner')",
        &[&user],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO teams(id,slug,name) VALUES($1,'upgrade','Upgrade')",
        &[&team],
    )
    .await
    .unwrap();
    let task:i64=c.query_one("INSERT INTO machine_tasks(machine_id,team_id,title,created_by_user) VALUES($1,$2,'preserved task',$3) RETURNING id", &[&machine,&team,&user]).await.unwrap().get(0);
    assert_eq!(
        hearth_control::db::migrate(&mut c).await.unwrap(),
        migrations[split..]
            .iter()
            .map(|m| m.version)
            .collect::<Vec<_>>()
    );
    let row = c
        .query_one(
            "SELECT title,status,created_by_user FROM machine_tasks WHERE id=$1",
            &[&task],
        )
        .await
        .unwrap();
    assert_eq!(row.get::<_, String>(0), "preserved task");
    assert_eq!(row.get::<_, String>(1), "open");
    assert_eq!(row.get::<_, Uuid>(2), user);
    assert!(
        hearth_control::db::migrate(&mut c)
            .await
            .unwrap()
            .is_empty(),
        "upgrade must be repeatable without replaying DDL"
    );
}

#[tokio::test]
async fn machine_quarantine_fences_fleet_authority_and_mutations_are_audited() {
    let f = Fixture::new().await;
    f.task("managed", &["src"], &[]).await;
    let a = f.claim().await;
    let c = f.db.connect().await;
    let count: i64 = c
        .query_one(
            "SELECT count(*) FROM audit_events WHERE action LIKE 'fleet.%' AND detail->>'fleet'=$1",
            &[&f.run.to_string()],
        )
        .await
        .unwrap()
        .get(0);
    assert!(count >= 3);
    c.execute(
        "INSERT INTO machine_accounts(machine_id,user_id,reprovision_required) VALUES($1,$2,true)",
        &[&f.scope.machine, &f.who.user_id().unwrap()],
    )
    .await
    .unwrap();
    assert!(f.store.ensure_current(&a).await.is_err());
    assert!(
        f.store.view(&f.who, f.run).await.is_ok(),
        "quarantine fences effects while evidence remains readable"
    );
}

#[tokio::test]
async fn stopped_uncertain_work_retains_ownership_but_releases_compute_capacity() {
    let f = Fixture::new().await;
    let first = f.task("first", &["src/a"], &[]).await;
    let second = f.task("second", &["src/b"], &[]).await;
    let a = f
        .store
        .claim_next_bounded(f.run, Uuid::new_v4(), 30, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a.task, first);
    f.store
        .reserve_environment(&a, "heartbox", "owned")
        .await
        .unwrap();
    f.store
        .environment_ready(&a, "job", "box", &"a".repeat(40))
        .await
        .unwrap();
    f.store.mark_uncertain(&a, "lost completion").await.unwrap();
    assert!(
        f.store
            .claim_next_bounded(f.run, Uuid::new_v4(), 30, 1)
            .await
            .unwrap()
            .is_none()
    );
    f.store.observe_stopped(&a, "box").await.unwrap();
    let b = f
        .store
        .claim_next_bounded(f.run, Uuid::new_v4(), 30, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        b.task, second,
        "independent work can use released compute without replaying the uncertain task"
    );
    let view = f.store.view(&f.who, f.run).await.unwrap();
    assert_eq!(view["items"][0]["state"], "uncertain");
}

#[tokio::test]
async fn backend_mapping_is_sealed_before_create_and_cannot_be_remapped_after_restart() {
    let f = Fixture::new().await;
    f.task("bound", &["src"], &[]).await;
    let a = f
        .store
        .claim_next(f.run, Uuid::new_v4(), 30)
        .await
        .unwrap()
        .unwrap();
    f.store
        .reserve_environment(&a, "heartbox", "binding-worker")
        .await
        .unwrap();
    let original = "a".repeat(64);
    let changed = "b".repeat(64);
    assert!(
        f.store
            .ensure_environment_binding(&a, &original)
            .await
            .is_err(),
        "unbound provisioning is not admitted"
    );
    f.store.bind_environment(&a, &original).await.unwrap();
    f.store.bind_environment(&a, &original).await.unwrap();
    f.store
        .ensure_environment_binding(&a, &original)
        .await
        .unwrap();
    assert!(
        f.store.bind_environment(&a, &changed).await.is_err(),
        "configuration reload must not rebind a historical attempt"
    );
    assert!(
        f.store
            .ensure_environment_binding(&a, &changed)
            .await
            .is_err(),
        "changed hub/provider/project is not admitted"
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn deleted_workers_with_verified_publication_remain_recoverable_until_sql_finishes() {
    let f = Fixture::new().await;
    f.task("interrupted publication", &["src/a"], &[]).await;
    let a = f.claim().await;
    f.submit(&a).await;
    f.store.observe_stopped(&a, "box").await.unwrap();
    f.store.begin_destroy(&a).await.unwrap();
    f.store.observe_destroyed(&a).await.unwrap();
    f.store
        .prepare_integration(&a, &"a".repeat(40))
        .await
        .unwrap();
    f.store
        .verified(&a, &"c".repeat(40), json!({"status":0}))
        .await
        .unwrap();
    f.store
        .mark_uncertain(&a, "lost publication acknowledgement")
        .await
        .unwrap();
    assert!(
        f.store
            .recoverable_environments()
            .await
            .unwrap()
            .iter()
            .any(|e| e.attempt.id == a.id),
        "deleting scratch storage must not hide a pending verified publication"
    );
    assert!(
        f.store
            .reconcile_published(&a, &"d".repeat(40))
            .await
            .is_err(),
        "only the exact independently observed verified head can finalize"
    );
    let mut stale = a.clone();
    stale.epoch += 1;
    assert!(
        f.store
            .reconcile_published(&stale, &"c".repeat(40))
            .await
            .is_err()
    );
    f.store
        .reconcile_published(&a, &"c".repeat(40))
        .await
        .unwrap();
    let view = f.store.view(&f.who, f.run).await.unwrap();
    assert_eq!(view["items"][0]["state"], "integrated");
    assert!(
        !f.store
            .recoverable_environments()
            .await
            .unwrap()
            .iter()
            .any(|e| e.attempt.id == a.id)
    );
    assert!(
        f.store
            .reconcile_published(&a, &"c".repeat(40))
            .await
            .is_err(),
        "SQL finalization occurs once"
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn completion_seals_only_a_nonempty_fully_integrated_fleet() {
    let f = Fixture::new().await;
    assert!(
        f.store.complete(&f.who, f.run).await.is_err(),
        "empty fleets have no accepted work to complete"
    );
    f.task("accepted", &["src/a"], &[]).await;
    assert!(
        f.store.complete(&f.who, f.run).await.is_err(),
        "queued work cannot be called complete"
    );
    let a = f.claim().await;
    f.submit(&a).await;
    f.store
        .prepare_integration(&a, &"a".repeat(40))
        .await
        .unwrap();
    f.store
        .verified(&a, &"c".repeat(40), json!({"status":0}))
        .await
        .unwrap();
    f.store.published(&a, &"c".repeat(40)).await.unwrap();
    f.store.complete(&f.who, f.run).await.unwrap();
    assert_eq!(
        f.store.view(&f.who, f.run).await.unwrap()["state"],
        "completed"
    );
    assert!(
        f.store
            .enqueue(&f.who, f.run, a.task, vec!["other".into()])
            .await
            .is_err(),
        "completion fences late work"
    );
    assert!(
        f.store.complete(&f.who, f.run).await.is_err(),
        "terminal completion cannot be rewritten"
    );
    f.db.drop_db().await;
}

#[tokio::test]
async fn expiry_preserves_a_joined_worker_deletion_intent_for_late_absence() {
    let f = Fixture::new().await;
    f.task("pending deletion", &["src/a"], &[]).await;
    let a = f.claim().await;
    f.submit(&a).await;
    f.store.observe_stopped(&a, "box").await.unwrap();
    f.store.begin_destroy(&a).await.unwrap();
    let c = f.db.connect().await;
    c.execute("UPDATE fleet_attempts SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1", &[&a.id]).await.unwrap();
    drop(c);
    f.store.sweep_expired().await.unwrap();
    let environments = f.store.recoverable_environments().await.unwrap();
    let env = environments.iter().find(|e| e.attempt.id == a.id).unwrap();
    assert_eq!(
        env.state, "destroying",
        "expiry must preserve the durable deletion intent before independently observed absence"
    );
    assert!(env.joined);
    f.store.observe_destroyed(&a).await.unwrap();
    f.db.drop_db().await;
}

#[tokio::test]
async fn current_authority_observation_does_not_wait_for_a_run_mutation_lock() {
    use std::time::Duration;
    let f = Fixture::new().await;
    f.task("observe during mutation", &["src/a"], &[]).await;
    let a = f.claim().await;
    f.store.observe_current(&a).await.unwrap();
    let mut blocker = f.db.connect().await;
    let held = blocker.transaction().await.unwrap();
    held.query_one(
        "SELECT id FROM fleet_runs WHERE id=$1 FOR UPDATE",
        &[&f.run],
    )
    .await
    .unwrap();
    let observed =
        tokio::time::timeout(Duration::from_millis(500), f.store.observe_current(&a)).await;
    // Keep the real locking admission future owned through lock release.
    let admission = f.store.ensure_current(&a);
    tokio::pin!(admission);
    let admission_waited = tokio::time::timeout(Duration::from_millis(100), &mut admission)
        .await
        .is_err();
    held.rollback().await.unwrap();
    let admitted = tokio::time::timeout(Duration::from_secs(2), &mut admission).await;
    assert!(
        admission_waited,
        "locking admission must still wait for the conflicting run mutation"
    );
    assert!(
        admitted
            .expect("admission did not resume after lock release")
            .is_ok()
    );
    assert!(
        observed
            .expect("read-only authority observation waited behind a run mutation lock")
            .is_ok()
    );
}

#[tokio::test]
async fn current_authority_observation_rejects_a_committed_fleet_cancellation() {
    let f = Fixture::new().await;
    f.task("cancel observed work", &["src/a"], &[]).await;
    let a = f.claim().await;
    f.store.observe_current(&a).await.unwrap();
    f.store.cancel(&f.who, f.run).await.unwrap();
    assert!(f.store.observe_current(&a).await.is_err());
    assert!(f.store.ensure_current(&a).await.is_err());
}

#[tokio::test]
async fn current_authority_observation_rejects_a_different_attempt_identity() {
    let f = Fixture::new().await;
    f.task("observe exact identity", &["src/a"], &[]).await;
    let a = f.claim().await;
    f.store.observe_current(&a).await.unwrap();
    for changed in ["id", "item", "run", "task", "epoch", "holder", "paths"] {
        let mut other = a.clone();
        match changed {
            "id" => other.id = Uuid::new_v4(),
            "item" => other.item = Uuid::new_v4(),
            "run" => other.run = Uuid::new_v4(),
            "task" => other.task += 1,
            "epoch" => other.epoch += 1,
            "holder" => other.holder = Uuid::new_v4(),
            "paths" => other.paths = vec!["other/path".into()],
            _ => unreachable!(),
        }
        assert!(
            f.store.observe_current(&other).await.is_err(),
            "observer accepted a different {changed}"
        );
        assert!(
            f.store.ensure_current(&other).await.is_err(),
            "admission accepted a different {changed}"
        );
    }
}

#[tokio::test]
async fn current_authority_observation_tracks_committed_grants_quarantine_and_expiry() {
    for changed in ["grant", "team", "role", "quarantine", "expiry", "state"] {
        let f = Fixture::new().await;
        f.task("observe committed authority", &["src/a"], &[]).await;
        let a = f.claim().await;
        f.store.observe_current(&a).await.unwrap();
        let mut c = f.db.connect().await;
        let tx = c.transaction().await.unwrap();
        match changed {
            "grant" => {
                tx.execute(
                    "DELETE FROM machine_grants WHERE machine_id=$1",
                    &[&f.scope.machine],
                )
                .await
                .unwrap();
            }
            "team" => {
                tx.execute(
                    "DELETE FROM team_members WHERE team_id=$1",
                    &[&f.scope.team],
                )
                .await
                .unwrap();
            }
            "role" => {
                tx.execute(
                    "UPDATE machine_grants SET role='viewer' WHERE machine_id=$1",
                    &[&f.scope.machine],
                )
                .await
                .unwrap();
            }
            "quarantine" => {
                tx.execute("INSERT INTO machine_accounts(machine_id,user_id,reprovision_required) VALUES($1,$2,true)", &[&f.scope.machine,&f.who.user_id().unwrap()]).await.unwrap();
            }
            "expiry" => {
                tx.execute("UPDATE fleet_attempts SET lease_expires_at=clock_timestamp()-interval '1 second' WHERE id=$1", &[&a.id]).await.unwrap();
            }
            "state" => {
                tx.execute(
                    "UPDATE fleet_attempts SET state='uncertain' WHERE id=$1",
                    &[&a.id],
                )
                .await
                .unwrap();
            }
            _ => unreachable!(),
        }
        tx.commit().await.unwrap();
        assert!(
            f.store.observe_current(&a).await.is_err(),
            "observer ignored committed {changed}"
        );
        assert!(
            f.store.ensure_current(&a).await.is_err(),
            "admission ignored committed {changed}"
        );
    }
}

#[tokio::test]
async fn a_received_proposal_parks_until_a_person_approves_it() {
    let f = Fixture::new().await;
    f.task("reviewed", &["src"], &[]).await;
    let a = f.claim().await;
    f.submit(&a).await;
    f.store.await_review(&a).await.unwrap();
    assert!(
        f.store
            .claim_next(f.run, Uuid::new_v4(), 30)
            .await
            .unwrap()
            .is_none(),
        "a parked proposal must not admit a worker"
    );
    assert!(
        f.store.claim_reviewed(f.run, 30).await.unwrap().is_none(),
        "an undecided park must not be claimable"
    );
    f.store
        .decide_review(&f.who, a.id, true, Some("read the diff"))
        .await
        .unwrap();
    let view = f.store.view(&f.who, f.run).await.unwrap();
    let review = &view["items"][0]["attempts"][0]["review"];
    assert_eq!(
        review["decision"], "approved",
        "the view shows the decision: {view}"
    );
    assert_eq!(review["reason"], "read the diff");
    let claimed = f
        .store
        .claim_reviewed(f.run, 30)
        .await
        .unwrap()
        .expect("an approved park is claimable");
    assert_eq!(claimed.id, a.id);
    assert_eq!(claimed.epoch, a.epoch);
    let (proposal, receipt) = f.store.parked_proposal(&claimed).await.unwrap();
    assert_eq!(proposal.attempt, a.id);
    assert_eq!(proposal.epoch, a.epoch);
    assert_eq!(proposal.allowed_paths, a.paths);
    assert_eq!(receipt.attempt, a.id);
    assert!(
        f.store
            .decide_review(&f.who, a.id, true, None)
            .await
            .is_err(),
        "one decision per attempt epoch"
    );
}

#[tokio::test]
async fn a_rejected_proposal_fails_the_attempt_and_leaves_the_task_open() {
    let f = Fixture::new().await;
    f.task("rejected", &["src"], &[]).await;
    let a = f.claim().await;
    f.submit(&a).await;
    f.store.await_review(&a).await.unwrap();
    f.store
        .decide_review(&f.who, a.id, false, Some("the label is wrong"))
        .await
        .unwrap();
    let c = f.db.connect().await;
    let state: String = c
        .query_one("SELECT state FROM fleet_attempts WHERE id=$1", &[&a.id])
        .await
        .unwrap()
        .get(0);
    assert_eq!(state, "failed");
    let item: String = c
        .query_one("SELECT state FROM fleet_items WHERE id=$1", &[&a.item])
        .await
        .unwrap()
        .get(0);
    assert_eq!(item, "failed");
    let task: String = c
        .query_one("SELECT status FROM machine_tasks WHERE id=$1", &[&a.task])
        .await
        .unwrap()
        .get(0);
    assert_eq!(task, "open", "a rejection must leave the task open");
    drop(c);
    assert!(
        f.store.claim_reviewed(f.run, 30).await.unwrap().is_none(),
        "a rejected proposal is never claimed"
    );
}

#[tokio::test]
async fn a_review_needs_current_editor_access_not_just_team_membership() {
    let f = Fixture::new().await;
    f.task("authority", &["src"], &[]).await;
    let a = f.claim().await;
    f.submit(&a).await;
    f.store.await_review(&a).await.unwrap();
    // A team member with viewer access must not approve a landing. This is the
    // assertion that fails if `decide_review` drops its machine-grant check.
    let viewer = Uuid::new_v4();
    let c = f.db.connect().await;
    c.execute(
        "INSERT INTO users(id,oidc_issuer,oidc_subject) VALUES($1,'fixture','viewer')",
        &[&viewer],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'owner')",
        &[&f.scope.team, &viewer],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'viewer')",
        &[&f.scope.machine, &viewer],
    )
    .await
    .unwrap();
    drop(c);
    let member = Principal::User {
        id: viewer,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    };
    assert!(
        f.store
            .decide_review(&member, a.id, true, None)
            .await
            .is_err(),
        "viewer access must not approve a landing"
    );
    assert!(
        f.store
            .decide_review(&Principal::System, a.id, true, None)
            .await
            .is_err(),
        "a coordinator carries no person identity"
    );
    assert!(
        f.store.claim_reviewed(f.run, 30).await.unwrap().is_none(),
        "a refused decision releases nothing"
    );
}

#[tokio::test]
async fn a_cli_token_may_reject_a_landing_but_not_approve_one() {
    let f = Fixture::new().await;
    f.task("token", &["src"], &[]).await;
    let a = f.claim().await;
    f.submit(&a).await;
    f.store.await_review(&a).await.unwrap();
    // The same person, through a bearer token an agent on their computer can hold
    // (docs/decisions/decisions-need-a-browser.md).
    let token = Principal::User {
        id: f.who.user_id().unwrap(),
        instance_admin: false,
        via: hearth_control::principal::Via::Token,
    };
    let refused = f
        .store
        .decide_review(&token, a.id, true, None)
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("needs a browser"),
        "a token must not approve a landing: {refused}"
    );
    assert!(
        f.store.claim_reviewed(f.run, 30).await.unwrap().is_none(),
        "a refused approval releases nothing"
    );
    // Rejecting only takes authority away, so a token may.
    f.store
        .decide_review(&token, a.id, false, Some("not this one"))
        .await
        .unwrap();
    let c = f.db.connect().await;
    let decision: String = c
        .query_one(
            "SELECT decision FROM fleet_reviews WHERE attempt_id=$1",
            &[&a.id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(decision, "rejected");
}
