//! Bounded diagnostic retention through the public store, against PostgreSQL.
use crate::common;
use common::TestDb;
use hearth_control::fleet::store::{Attempt, FleetStore, NewFleet};
use hearth_control::principal::Principal;
use hearth_control::tasks::{self, Actor, NewTask, Scope};
use uuid::Uuid;
struct Fixture {
    db: TestDb,
    store: FleetStore,
    who: Principal,
    scope: Scope,
    run: Uuid,
}
impl Fixture {
    async fn new() -> Self {
        Self::with_db(TestDb::new().await).await
    }
    async fn with_db(db: TestDb) -> Self {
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
}
impl Fixture {
    async fn stopped(&self) -> Attempt {
        self.task("diagnostic worker", &["src"], &[]).await;
        let a = self.claim().await;
        self.store
            .reserve_environment(&a, "heartbox", &format!("worker-{}", a.id))
            .await
            .unwrap();
        self.stop_reserved(a).await
    }
    async fn stopped_legacy(&self) -> Attempt {
        self.task("historical diagnostic worker", &["src"], &[])
            .await;
        let a = self.claim().await;
        // This fixture runs against schema 0052. Current serving APIs refuse
        // new AgentBox workers; seed the historical record before upgrading.
        self.db.connect().await.execute(
            "INSERT INTO fleet_environments(attempt_id,backend,operation_id,ownership_name) VALUES($1,'agentbox',$2,$3)",
            &[&a.id,&Uuid::new_v4(),&format!("worker-{}",a.id)],
        ).await.unwrap();
        self.stop_reserved(a).await
    }
    async fn stop_reserved(&self, a: Attempt) -> Attempt {
        self.store
            .environment_ready(&a, "job", "box", &"a".repeat(40))
            .await
            .unwrap();
        let c = self.db.connect().await;
        c.execute("UPDATE fleet_attempts SET state='uncertain',error='worker effect needs reconciliation' WHERE id=$1",&[&a.id]).await.unwrap();
        c.execute(
            "UPDATE fleet_items SET state='uncertain' WHERE id=$1",
            &[&a.item],
        )
        .await
        .unwrap();
        drop(c);
        self.store.observe_stopped(&a, "box").await.unwrap();
        a
    }
}
#[tokio::test]
async fn owner_can_choose_bounded_retention_after_cancellation_without_closing_task() {
    let f = Fixture::new().await;
    let a = f.stopped().await;
    f.store.cancel(&f.who, f.run).await.unwrap();
    let retained = f
        .store
        .authorize_retention(&f.who, f.run, a.id, "box", 24, true)
        .await
        .unwrap();
    assert_eq!(retained.attempt_id, a.id);
    assert_eq!(retained.epoch, a.epoch);
    assert_eq!(retained.resource_id, "box");
    assert_eq!(retained.authorized_by, f.who.user_id().unwrap());
    assert_eq!(retained.retain_hours, 24);
    assert!(retained.receipt.is_none());
    assert!(f.store.due_retention(&a).await.unwrap().is_none());
    let c = f.db.connect().await;
    let bounded:bool=c.query_one("SELECT delete_after BETWEEN clock_timestamp()+interval '23 hours 59 minutes' AND clock_timestamp()+interval '24 hours 1 minute' FROM fleet_diagnostic_retention WHERE attempt_id=$1",&[&a.id]).await.unwrap().get(0);
    assert!(bounded, "PostgreSQL assigns the retention deadline");
    assert_eq!(
        c.query_one("SELECT status FROM machine_tasks WHERE id=$1", &[&a.task])
            .await
            .unwrap()
            .get::<_, String>(0),
        "open"
    );
    assert!(
        f.store.begin_destroy(&a).await.is_err(),
        "deadline authorization is not a durable diagnostic receipt"
    );
}
#[tokio::test]
async fn retention_requires_explicit_owner_consent_exact_resource_and_bounded_hours() {
    let f = Fixture::new().await;
    let a = f.stopped().await;
    for (resource, hours, ack) in [
        ("other", 1, true),
        ("box", 0, true),
        ("box", 169, true),
        ("box", 1, false),
    ] {
        assert!(
            f.store
                .authorize_retention(&f.who, f.run, a.id, resource, hours, ack)
                .await
                .is_err()
        );
    }
    for who in [
        Principal::System,
        Principal::LocalAdmin,
        Principal::User {
            id: Uuid::new_v4(),
            instance_admin: true,
            via: hearth_control::principal::Via::Internal,
        },
    ] {
        assert!(
            f.store
                .authorize_retention(&who, f.run, a.id, "box", 1, true)
                .await
                .is_err()
        );
    }
    let valid = f
        .store
        .authorize_retention(&f.who, f.run, a.id, "box", 1, true)
        .await
        .unwrap();
    assert_eq!(
        valid.retain_hours, 1,
        "invalid requests cannot consume the decision slot"
    );
}
#[tokio::test]
async fn unknown_stopped_worker_does_not_gain_automatic_retention_or_deletion() {
    let f = Fixture::new().await;
    let a = f.stopped().await;
    assert!(f.store.due_retention(&a).await.unwrap().is_none());
    assert!(f.store.begin_destroy(&a).await.is_err());
}
#[tokio::test]
async fn retention_rejects_active_execution_and_is_an_immutable_single_decision() {
    let f = Fixture::new().await;
    f.task("live", &["src"], &[]).await;
    let a = f.claim().await;
    f.store
        .reserve_environment(&a, "heartbox", "live")
        .await
        .unwrap();
    f.store
        .environment_ready(&a, "job", "box", &"a".repeat(40))
        .await
        .unwrap();
    assert!(
        f.store
            .authorize_retention(&f.who, f.run, a.id, "box", 1, true)
            .await
            .is_err()
    );
    let c = f.db.connect().await;
    c.execute(
        "UPDATE fleet_attempts SET state='uncertain' WHERE id=$1",
        &[&a.id],
    )
    .await
    .unwrap();
    assert!(
        f.store
            .authorize_retention(&f.who, f.run, a.id, "box", 1, true)
            .await
            .is_err(),
        "uncertain is not joined and stopped"
    );
    f.store.observe_stopped(&a, "box").await.unwrap();
    let first = f
        .store
        .authorize_retention(&f.who, f.run, a.id, "box", 1, true)
        .await
        .unwrap();
    assert!(
        f.store
            .authorize_retention(&f.who, f.run, a.id, "box", 2, true)
            .await
            .is_err()
    );
    for sql in [
        "UPDATE fleet_diagnostic_retention SET retain_hours=2 WHERE attempt_id=$1",
        "UPDATE fleet_diagnostic_retention SET delete_after=clock_timestamp() WHERE attempt_id=$1",
        "DELETE FROM fleet_diagnostic_retention WHERE attempt_id=$1",
    ] {
        assert!(
            c.execute(sql, &[&a.id]).await.is_err(),
            "retention decisions are immutable: {sql}"
        );
    }
    assert!(
        c.batch_execute("TRUNCATE fleet_diagnostic_retention")
            .await
            .is_err()
    );
    let view = f.store.view(&f.who, f.run).await.unwrap();
    assert_eq!(
        view["items"][0]["attempts"][0]["retention"]["operation_id"],
        first.operation_id.to_string()
    );
}
#[tokio::test]
async fn current_editor_access_and_quarantine_are_rechecked_for_retention() {
    let f = Fixture::new().await;
    let a = f.stopped().await;
    let c = f.db.connect().await;
    c.execute(
        "UPDATE machine_grants SET role='viewer' WHERE machine_id=$1 AND user_id=$2",
        &[&f.scope.machine, &f.who.user_id().unwrap()],
    )
    .await
    .unwrap();
    assert!(
        f.store
            .authorize_retention(&f.who, f.run, a.id, "box", 1, true)
            .await
            .is_err()
    );
    c.execute(
        "UPDATE machine_grants SET role='editor' WHERE machine_id=$1 AND user_id=$2",
        &[&f.scope.machine, &f.who.user_id().unwrap()],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO machine_accounts(machine_id,user_id,reprovision_required) VALUES($1,$2,true)",
        &[&f.scope.machine, &f.who.user_id().unwrap()],
    )
    .await
    .unwrap();
    assert!(
        f.store
            .authorize_retention(&f.who, f.run, a.id, "box", 1, true)
            .await
            .is_err()
    );
    c.execute(
        "UPDATE machine_accounts SET reprovision_required=false WHERE machine_id=$1 AND user_id=$2",
        &[&f.scope.machine, &f.who.user_id().unwrap()],
    )
    .await
    .unwrap();
    f.store
        .authorize_retention(&f.who, f.run, a.id, "box", 1, true)
        .await
        .unwrap();
}
#[tokio::test]
async fn diagnostic_retention_migrates_fresh_and_upgrade_without_rewriting_history() {
    let migrations = hearth_control::db::MIGRATIONS;
    let split = migrations
        .iter()
        .position(|m| m.version == 53)
        .expect("diagnostic retention migration registered");
    let f = Fixture::with_db(TestDb::with_migrations(&migrations[..split]).await).await;
    let a = f.stopped_legacy().await;
    let mut c = f.db.connect().await;
    let before: serde_json::Value = c
        .query_one(
            "SELECT to_jsonb(a) FROM fleet_attempts a WHERE id=$1",
            &[&a.id],
        )
        .await
        .unwrap()
        .get(0);
    let environment_before: serde_json::Value = c
        .query_one(
            "SELECT to_jsonb(e) FROM fleet_environments e WHERE attempt_id=$1",
            &[&a.id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(environment_before["backend"], "agentbox");
    assert_eq!(
        hearth_control::db::migrate(&mut c).await.unwrap(),
        migrations[split..]
            .iter()
            .map(|m| m.version)
            .collect::<Vec<_>>()
    );
    assert!(
        hearth_control::db::migrate(&mut c)
            .await
            .unwrap()
            .is_empty()
    );
    let after: serde_json::Value = c
        .query_one(
            "SELECT to_jsonb(a) FROM fleet_attempts a WHERE id=$1",
            &[&a.id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        before, after,
        "upgrade preserves uncertain proposal and journal ownership"
    );
    let environment_after: serde_json::Value = c
        .query_one(
            "SELECT to_jsonb(e) FROM fleet_environments e WHERE attempt_id=$1",
            &[&a.id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        environment_before, environment_after,
        "upgrade preserves historical backend and recorded ownership fields without reinterpretation"
    );
    f.store
        .authorize_retention(&f.who, f.run, a.id, "box", 168, true)
        .await
        .unwrap();
    let fresh = Fixture::new().await;
    let b = fresh.stopped().await;
    let backend: String = fresh
        .db
        .connect()
        .await
        .query_one(
            "SELECT backend FROM fleet_environments WHERE attempt_id=$1",
            &[&b.id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        backend, "heartbox",
        "fresh serving path reserves the current backend"
    );
    fresh
        .store
        .authorize_retention(&fresh.who, fresh.run, b.id, "box", 168, true)
        .await
        .unwrap();
}

/// A fixture-owned database clock advance. Production APIs cannot alter a
/// decision: separate tests assert those updates and truncation are rejected.
async fn make_due(
    f: &Fixture,
    mut record: hearth_control::fleet::retention::RetainedDiagnostic,
) -> hearth_control::fleet::retention::RetainedDiagnostic {
    use sha2::{Digest, Sha256};
    let mut c = f.db.connect().await;
    let tx = c.transaction().await.unwrap();
    tx.batch_execute(
        "ALTER TABLE fleet_diagnostic_retention DISABLE TRIGGER fleet_retention_rules",
    )
    .await
    .unwrap();
    record.delete_after=tx.query_one("SELECT to_jsonb(TIMESTAMPTZ '2000-01-01 00:00:00+00'+make_interval(hours=>$1::integer))#>>'{}'",&[&record.retain_hours]).await.unwrap().get(0);
    record.manifest["delete_after"] = serde_json::json!(record.delete_after);
    let hash = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&record.manifest).unwrap())
    );
    tx.execute("UPDATE fleet_diagnostic_retention SET authorized_at=TIMESTAMPTZ '2000-01-01 00:00:00+00',delete_after=TIMESTAMPTZ '2000-01-01 00:00:00+00'+make_interval(hours=>retain_hours),manifest=$2,manifest_sha256=$3 WHERE attempt_id=$1",&[&record.attempt_id,&record.manifest,&hash]).await.unwrap();
    tx.batch_execute("ALTER TABLE fleet_diagnostic_retention ENABLE TRIGGER fleet_retention_rules")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    record
}
struct LocalDiagnosticExecutor;
#[async_trait::async_trait]
impl hearth_control::fleet::integration::IntegrationExecutor for LocalDiagnosticExecutor {
    async fn execute(
        &self,
        script: &str,
        timeout: std::time::Duration,
    ) -> hearth_control::Result<hearth_control::fleet::integration::CommandResult> {
        let output = tokio::time::timeout(
            timeout,
            tokio::process::Command::new("bash")
                .args(["--noprofile", "--norc", "-c", script])
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| hearth_control::Error::Host("diagnostic fixture timeout".into()))??;
        Ok(hearth_control::fleet::integration::CommandResult {
            status: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}
#[tokio::test]
async fn only_due_matching_sealed_metadata_receipt_admits_observed_destruction() {
    use hearth_control::fleet::diagnostics::persist_diagnostics;
    let f = Fixture::new().await;
    let a = f.stopped().await;
    let record = f
        .store
        .authorize_retention(&f.who, f.run, a.id, "box", 1, true)
        .await
        .unwrap();
    let scratch = common::TempDir::new();
    let early = persist_diagnostics(
        &LocalDiagnosticExecutor,
        scratch.0.join("early").to_str().unwrap(),
        &record,
    )
    .await
    .unwrap();
    assert!(
        f.store.record_retention_receipt(&a, &early).await.is_err(),
        "even sealed receipt cannot delete before the chosen deadline"
    );
    let record = make_due(&f, record).await;
    assert!(f.store.due_retention(&a).await.unwrap().is_some());
    assert!(
        f.store.begin_destroy(&a).await.is_err(),
        "time elapsed alone cannot authorize deletion"
    );
    assert!(
        f.store.record_retention_receipt(&a, &early).await.is_err(),
        "a sealed receipt for different manifest bytes is rejected"
    );
    let durable = persist_diagnostics(
        &LocalDiagnosticExecutor,
        scratch.0.join("due").to_str().unwrap(),
        &record,
    )
    .await
    .unwrap();
    let mut stale = a.clone();
    stale.epoch += 1;
    assert!(
        f.store
            .record_retention_receipt(&stale, &durable)
            .await
            .is_err()
    );
    assert!(f.store.due_retention(&stale).await.is_err());
    f.store
        .record_retention_receipt(&a, &durable)
        .await
        .unwrap();
    f.store
        .record_retention_receipt(&a, &durable)
        .await
        .unwrap();
    let alternate = persist_diagnostics(
        &LocalDiagnosticExecutor,
        scratch.0.join("alternate").to_str().unwrap(),
        &record,
    )
    .await
    .unwrap();
    assert!(
        f.store
            .record_retention_receipt(&a, &alternate)
            .await
            .is_err(),
        "recorded receipt path is write-once"
    );
    f.store.begin_destroy(&a).await.unwrap();
    assert!(
        f.store
            .due_retention(&a)
            .await
            .unwrap()
            .unwrap()
            .receipt
            .is_some()
    );
    f.store.observe_destroyed(&a).await.unwrap();
    assert!(
        f.store
            .due_retention(&a)
            .await
            .unwrap()
            .unwrap()
            .receipt
            .is_some(),
        "diagnostic evidence survives resource deletion"
    );
    f.store
        .record_retention_receipt(&a, &durable)
        .await
        .unwrap();
    let c = f.db.connect().await;
    assert!(
        c.execute(
            "UPDATE fleet_diagnostic_retention SET receipt='{}' WHERE attempt_id=$1",
            &[&a.id]
        )
        .await
        .is_err()
    );
    assert_eq!(
        c.query_one("SELECT status FROM machine_tasks WHERE id=$1", &[&a.task])
            .await
            .unwrap()
            .get::<_, String>(0),
        "open"
    );
    assert_eq!(
        std::fs::read(durable.path()).unwrap(),
        serde_json::to_vec(&record.manifest).unwrap()
    );
}
#[tokio::test]
async fn failed_and_cancelled_state_never_bypasses_durable_diagnostic_preservation() {
    for state in ["failed", "cancelled"] {
        let f = Fixture::new().await;
        let a = f.stopped().await;
        let c = f.db.connect().await;
        c.execute(
            "UPDATE fleet_attempts SET state=$2 WHERE id=$1",
            &[&a.id, &state],
        )
        .await
        .unwrap();
        assert!(
            f.store.begin_destroy(&a).await.is_err(),
            "{state} is not an artifact receipt"
        );
        f.store
            .authorize_retention(&f.who, f.run, a.id, "box", 1, true)
            .await
            .unwrap();
        assert!(
            f.store.begin_destroy(&a).await.is_err(),
            "retention decision alone does not preserve bytes for {state}"
        );
    }
}
#[tokio::test]
async fn diagnostic_manifest_preserves_journal_pointer_without_copying_raw_logs_or_errors() {
    let f = Fixture::new().await;
    let a = f.stopped().await;
    let mut c = f.db.connect().await;
    let worker: Uuid = c
        .query_one("SELECT coordinator FROM fleet_runs WHERE id=$1", &[&f.run])
        .await
        .unwrap()
        .get(0);
    c.execute(
        "UPDATE fleet_attempts SET worker_thread=$2,error='fixture-private-error' WHERE id=$1",
        &[&a.id, &worker],
    )
    .await
    .unwrap();
    let tx = c.transaction().await.unwrap();
    let machine_seq: i64 = tx.query_one(
        "INSERT INTO machine_event_counters(machine_id,seq) VALUES($1,1) ON CONFLICT(machine_id) DO UPDATE SET seq=machine_event_counters.seq+1 RETURNING seq",
        &[&f.scope.machine],
    ).await.unwrap().get(0);
    tx.execute(
        "INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,1,$2,$3,'system','fixture.secret','{\"raw\":\"fixture-private-log\"}')",
        &[&worker, &f.scope.machine, &machine_seq],
    ).await.unwrap();
    tx.commit().await.unwrap();
    let record = f
        .store
        .authorize_retention(&f.who, f.run, a.id, "box", 1, true)
        .await
        .unwrap();
    assert_eq!(
        record.manifest["diagnostic_metadata"]["worker_thread"],
        worker.to_string()
    );
    assert_eq!(
        record.manifest["diagnostic_metadata"]["journal_watermark"],
        1
    );
    assert_eq!(
        record.manifest["diagnostic_metadata"]["error_present"],
        true
    );
    assert!(
        !record
            .manifest
            .to_string()
            .contains("fixture-private-error")
    );
    assert!(!record.manifest.to_string().contains("fixture-private-log"));
    let raw: serde_json::Value = c
        .query_one(
            "SELECT payload FROM thread_events WHERE thread_id=$1 AND seq=1",
            &[&worker],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        raw["raw"], "fixture-private-log",
        "the original durable journal remains available"
    );
}
#[tokio::test]
async fn retained_worker_decision_rejects_existing_main_artifact_receipt() {
    let f = Fixture::new().await;
    let a = f.stopped().await;
    let c = f.db.connect().await;
    c.execute("UPDATE fleet_attempts SET receipt='{\"fixture\":\"main artifact already durable\"}' WHERE id=$1",&[&a.id]).await.unwrap();
    assert!(
        f.store
            .authorize_retention(&f.who, f.run, a.id, "box", 1, true)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn legacy_joined_delete_intent_can_record_observed_absence_after_upgrade() {
    let migrations = hearth_control::db::MIGRATIONS;
    let split = migrations
        .iter()
        .position(|migration| migration.version == 53)
        .expect("diagnostic retention upgrade registered");
    for terminal in ["failed", "cancelled"] {
        let f = Fixture::with_db(TestDb::with_migrations(&migrations[..split]).await).await;
        let a = f.stopped_legacy().await;
        let mut c = f.db.connect().await;
        c.execute(
            "UPDATE fleet_attempts SET state=$2 WHERE id=$1",
            &[&a.id, &terminal],
        )
        .await
        .unwrap();
        // Under 0052 this intent was valid with joined execution and a failed
        // or cancelled attempt, even though no main artifact was recovered.
        f.store.begin_destroy(&a).await.unwrap();
        let operation: Uuid = c.query_one(
            "SELECT operation_id FROM fleet_environments WHERE attempt_id=$1 AND state='destroying' AND joined",
            &[&a.id],
        ).await.unwrap().get(0);
        hearth_control::db::migrate(&mut c).await.unwrap();
        // The caller independently observed provider absence after restart.
        // This operation records that observation; it sends no delete request.
        f.store.observe_destroyed(&a).await.unwrap();
        let row = c.query_one(
            "SELECT e.state,e.operation_id,a.receipt,a.state,t.status,(SELECT count(*) FROM fleet_diagnostic_retention d WHERE d.attempt_id=a.id),e.backend FROM fleet_environments e JOIN fleet_attempts a ON a.id=e.attempt_id JOIN fleet_items i ON i.id=a.item_id JOIN machine_tasks t ON t.id=i.task_id WHERE a.id=$1",
            &[&a.id],
        ).await.unwrap();
        assert_eq!(row.get::<_, String>(0), "destroyed");
        assert_eq!(
            row.get::<_, String>(6),
            "agentbox",
            "observed absence preserves the historical backend identity"
        );
        assert_eq!(
            row.get::<_, Uuid>(1),
            operation,
            "existing intent identity is preserved"
        );
        assert!(
            row.get::<_, Option<serde_json::Value>>(2).is_none(),
            "observation cannot invent recovered artifacts"
        );
        assert_eq!(row.get::<_, String>(3), terminal);
        assert_eq!(
            row.get::<_, String>(4),
            "open",
            "observing absence is not task success"
        );
        assert_eq!(
            row.get::<_, i64>(5),
            0,
            "no owner retention consent is invented"
        );
    }
}
