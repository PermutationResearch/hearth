//! Heartbox admission and preservation of retired backend history.
use crate::common;

use common::TestDb;
use hearth_control::db::{MIGRATIONS, migrate_with};
use hearth_control::fleet::store::{Attempt, FleetStore, NewFleet};
use hearth_control::principal::Principal;
use hearth_control::tasks::{self, Actor, NewTask, Scope};
use serde_json::Value;
use uuid::Uuid;

struct Fixture {
    db: TestDb,
    store: FleetStore,
    who: Principal,
    scope: Scope,
    run: Uuid,
}

impl Fixture {
    async fn new(db: TestDb) -> Self {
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
            "INSERT INTO teams(id,slug,name) VALUES($1,'heartbox','Heartbox')",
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
        c.execute(
            "INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch)
             VALUES($1,'fixture','root','127.0.0.1',22,'fixture','local','aarch64')",
            &[&host],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state)
             VALUES($1,$2,'dev',$3,'m-000000000001','fixture',1,128,'stopped')",
            &[&machine, &team, &host],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
            &[&machine, &user],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir)
             VALUES($1,$2,$3,$4,'Coordinate','fixture','fixture','/home/owner/repo')",
            &[&thread, &team, &machine, &user],
        )
        .await
        .unwrap();
        drop(c);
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
        Self {
            db,
            store,
            who,
            scope: Scope { machine, team },
            run,
        }
    }

    async fn attempt(&self) -> Attempt {
        let mut c = self.db.pool.get().await.unwrap();
        let tx = c.transaction().await.unwrap();
        let task = tasks::add(
            &tx,
            self.scope,
            Actor::Person(self.who.user_id().unwrap()),
            NewTask {
                title: "native worker",
                detail: "",
                blocked_by: &[],
                parent: None,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(c);
        self.store
            .enqueue(&self.who, self.run, task, vec![format!("task-{task}")])
            .await
            .unwrap();
        self.store
            .claim_next(self.run, Uuid::new_v4(), 30)
            .await
            .unwrap()
            .expect("the newly enqueued task is ready")
    }

    async fn environment(&self, attempt: Uuid) -> Value {
        self.db
            .connect()
            .await
            .query_one(
                "SELECT to_jsonb(e) FROM fleet_environments e WHERE attempt_id=$1",
                &[&attempt],
            )
            .await
            .unwrap()
            .get(0)
    }
}

#[tokio::test]
async fn fresh_database_admits_heartbox_and_refuses_new_agentbox_environment() {
    let f = Fixture::new(TestDb::new().await).await;
    let a = f.attempt().await;
    assert!(
        f.store
            .reserve_environment(&a, "agentbox", "retired-worker")
            .await
            .is_err(),
        "the public store must refuse a new retired-backend reservation"
    );
    let c = f.db.connect().await;
    let result = c
        .execute(
            "INSERT INTO fleet_environments(attempt_id,backend,operation_id,ownership_name)
             VALUES($1,'agentbox',$2,'retired-worker')",
            &[&a.id, &Uuid::new_v4()],
        )
        .await;
    let error = result.expect_err("the database must also refuse AgentBox inserts");
    assert_eq!(
        error.code(),
        Some(&tokio_postgres::error::SqlState::RAISE_EXCEPTION),
        "the retired-backend policy must reject the insert"
    );
    drop(c);
    f.store
        .reserve_environment(&a, "heartbox", &format!("hb-{}", a.id))
        .await
        .expect("a fresh schema admits the native backend");
    assert_eq!(f.environment(a.id).await["backend"], "heartbox");
    f.db.drop_db().await;
}

#[tokio::test]
async fn upgrade_preserves_agentbox_history_without_reinterpreting_it() {
    let before = MIGRATIONS
        .iter()
        .position(|migration| migration.version == 60)
        .expect("Heartbox has a forward-only migration");
    let f = Fixture::new(TestDb::with_migrations(&MIGRATIONS[..before]).await).await;
    let a = f.attempt().await;
    let operation = Uuid::new_v4();
    let mut c = f.db.connect().await;
    c.execute(
        "INSERT INTO fleet_environments(attempt_id,backend,operation_id,ownership_name,job_id,resource_id,state,joined)
         VALUES($1,'agentbox',$2,'historical-agentbox','legacy-job','legacy-resource','stopped',true)",
        &[&a.id, &operation],
    )
    .await
    .unwrap();
    let old = f.environment(a.id).await;
    let applied = migrate_with(&mut c, MIGRATIONS).await.unwrap();
    // Every registered migration from 60 on, so later migrations need no edit here.
    let forward: Vec<i32> = MIGRATIONS[before..].iter().map(|m| m.version).collect();
    assert_eq!(forward[0], 60);
    assert_eq!(
        applied, forward,
        "upgrade applies the forward migrations while preserving legacy history"
    );
    assert_eq!(
        f.environment(a.id).await,
        old,
        "upgrade must preserve the exact historical backend, resource and state"
    );
    assert!(
        c.execute(
            "UPDATE fleet_environments SET backend='heartbox' WHERE attempt_id=$1",
            &[&a.id]
        )
        .await
        .is_err(),
        "an old provider resource must never become a native machine by relabeling"
    );
    let view = f.store.view(&f.who, f.run).await.unwrap();
    assert_eq!(
        view["items"][0]["attempts"][0]["environment"], old,
        "the public fleet view keeps legacy history visible without reinterpretation"
    );
    drop(c);
    let native = f.attempt().await;
    f.store
        .reserve_environment(&native, "heartbox", &format!("hb-{}", native.id))
        .await
        .expect("the upgraded schema admits a distinct native environment");
    assert_eq!(f.environment(native.id).await["backend"], "heartbox");
    f.db.drop_db().await;
}
