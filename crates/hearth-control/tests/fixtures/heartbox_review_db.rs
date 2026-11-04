//! Public stores use the restricted serving role; owner SQL only seeds fixture state.
use super::common::TestDb;
use super::support::World;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use deadpool_postgres::Pool;
use hearth_control::db;
use hearth_control::fleet::integration::Verification;
use hearth_control::heartbox::publication_store::PublicationStore;
use hearth_control::heartbox::publication_types::Project;
use hearth_control::heartbox::review_store::ReviewStore;
use hearth_control::heartbox::review_types::ReviewPackage;
use hearth_control::heartbox::{
    CommandKind, HeartboxStore, NewSession, OperationRequest, Session, Settings, review_capture,
};
use hearth_control::principal::Principal;
use hearth_control::sshexec::Output;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

pub struct Database {
    pub db: TestDb,
    pub pool: Pool,
    pub store: HeartboxStore,
    pub reviews: ReviewStore,
    pub publications: PublicationStore,
    pub alice: Principal,
    pub bob: Principal,
    pub team: Uuid,
    pub canonical: Uuid,
    pub session: Session,
    pub world: World,
}
impl Database {
    pub async fn new() -> Self {
        Self::with_migrations(db::MIGRATIONS).await
    }
    pub async fn with_migrations(migrations: &[db::Migration]) -> Self {
        let world = World::new(&[
            ("selected.txt", b"seed\n"),
            ("untouched.txt", b"unselected\n"),
        ]);
        let db = TestDb::with_migrations(migrations).await;
        let pool = db::pool_as(&db.url, 8, Some(db::RUNTIME_ROLE)).unwrap();
        let c = db.connect().await;
        let role: String = pool
            .get()
            .await
            .unwrap()
            .query_one("SELECT current_user", &[])
            .await
            .unwrap()
            .get(0);
        assert_eq!(
            role,
            db::RUNTIME_ROLE,
            "application fixture must run under restricted role"
        );
        let (alice, bob, team, host, canonical) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        for (id, name, uid) in [(alice, "alice", 2000i32), (bob, "bob", 2001i32)] {
            c.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,email,unix_name,unix_uid) VALUES($1,$4,$2,$2,$2,$3)",&[&id,&name,&uid,&super::common::idp::ISSUER]).await.unwrap();
        }
        c.execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'hb-review','Heartbox review')",
            &[&team],
        )
        .await
        .unwrap();
        for user in [alice, bob] {
            c.execute(
                "INSERT INTO team_members(team_id,user_id,role) VALUES($1,$2,'member')",
                &[&team, &user],
            )
            .await
            .unwrap();
        }
        c.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,'hb-review','root','127.0.0.1',22,'fixture','local','aarch64')",&[&host]).await.unwrap();
        c.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'canonical',$3,'m-000000000001','fixture',1,128,'stopped')",&[&canonical,&team,&host]).await.unwrap();
        c.execute(
            "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
            &[&canonical, &alice],
        )
        .await
        .unwrap();
        let alice = Principal::User {
            id: alice,
            instance_admin: false,
            via: hearth_control::principal::Via::Internal,
        };
        let bob = Principal::User {
            id: bob,
            instance_admin: false,
            via: hearth_control::principal::Via::Internal,
        };
        let store = HeartboxStore::new(pool.clone());
        let session = store
            .reserve(
                &alice,
                &NewSession {
                    id: Uuid::new_v4(),
                    team: "hb-review".into(),
                    seed_head: world.base.clone(),
                    bundle: b"fixture lifecycle seed".to_vec(),
                },
                &Self::settings(Vec::new()),
            )
            .await
            .unwrap()
            .0;
        let init = OperationRequest {
            id: session.id,
            kind: CommandKind::Initialize,
            payload: json!({"seed_head":world.base}),
            timeout_secs: 60,
        };
        store
            .admit(&alice, session.id, &init, &Self::settings(Vec::new()))
            .await
            .unwrap();
        store
            .mark_running(session.id, session.id, session.epoch)
            .await
            .unwrap();
        c.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,$3,$4,$5,'fixture',1,128,'running')",&[&session.id,&team,&format!("hb-{}",session.id.simple()),&host,&format!("m-{}",&session.id.simple().to_string()[..12])]).await.unwrap();
        c.execute(
            "INSERT INTO machine_grants(machine_id,user_id,role) VALUES($1,$2,'owner')",
            &[&session.id, &session.owner_id],
        )
        .await
        .unwrap();
        store
            .finish(
                session.id,
                session.id,
                session.epoch,
                &Output {
                    status: Some(0),
                    group_started: true,
                    cleanup_confirmed: true,
                    ..Output::default()
                },
                None,
            )
            .await
            .unwrap();
        let session = store.get(&alice, session.id).await.unwrap();
        drop(c);
        Self {
            reviews: ReviewStore::new(pool.clone()),
            publications: PublicationStore::new(pool.clone()),
            db,
            pool,
            store,
            alice,
            bob,
            team,
            canonical,
            session,
            world,
        }
    }
    pub fn settings(projects: Vec<Project>) -> Settings {
        Settings {
            image: "fixture".into(),
            vcpus: 1,
            mem_mib: 128,
            disk_gib: None,
            region: None,
            max_sessions: 4,
            max_timeout_secs: 60,
            projects,
        }
    }
    pub fn project(&self, script: &str) -> Project {
        Project {
            name: "fixture".into(),
            machine: self.canonical,
            repository: self.world.canonical.to_str().unwrap().into(),
            target_ref: "refs/heads/main".into(),
            artifact_root: self.world.root.join("artifacts").to_str().unwrap().into(),
            verification: Verification {
                script: script.into(),
                timeout_secs: 20,
            },
        }
    }
    pub async fn capture(
        &self,
        paths: &[&str],
    ) -> (ReviewPackage, hearth_control::heartbox::Command) {
        let mut paths = paths.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();
        paths.sort();
        let request = OperationRequest {
            id: Uuid::new_v4(),
            kind: CommandKind::Review,
            payload: json!({"paths":paths}),
            timeout_secs: 30,
        };
        self.store
            .admit(
                &self.alice,
                self.session.id,
                &request,
                &Self::settings(Vec::new()),
            )
            .await
            .unwrap();
        let command = self
            .store
            .mark_running(self.session.id, request.id, self.session.epoch)
            .await
            .unwrap();
        let session = self.store.get(&self.alice, self.session.id).await.unwrap();
        let (argv, input) = review_capture::arguments(
            self.world.worker.to_str().unwrap(),
            &session.seed_head,
            &paths,
        )
        .unwrap();
        let (_held, mut cancel) = watch::channel(false);
        let output = self
            .world
            .executor
            .run(
                &argv,
                &input,
                Duration::from_secs(20),
                &mut cancel,
                &self.world.worker,
            )
            .await
            .unwrap();
        assert_eq!(
            output.status,
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let package = review_capture::from_capture(&session, &command, &output.stdout).unwrap();
        (package, command)
    }
    pub async fn review(&self, paths: &[&str]) -> ReviewPackage {
        let (package, command) = self.capture(paths).await;
        self.reviews
            .persist(self.session.id, command.id, &package)
            .await
            .unwrap();
        self.store
            .finish(
                self.session.id,
                command.id,
                self.session.epoch,
                &Output {
                    status: Some(0),
                    group_started: true,
                    cleanup_confirmed: true,
                    ..Output::default()
                },
                None,
            )
            .await
            .unwrap();
        package
    }
    pub async fn dispose_worker(&self) {
        self.store
            .begin_destroy(&self.alice, self.session.id, true)
            .await
            .unwrap();
        self.db
            .connect()
            .await
            .execute("DELETE FROM machines WHERE id=$1", &[&self.session.id])
            .await
            .unwrap();
        self.store
            .end_destroy(self.session.id, self.session.epoch)
            .await
            .unwrap();
    }
    pub async fn close(self) {
        self.pool.close();
        drop(self.publications);
        drop(self.reviews);
        drop(self.store);
        drop(self.pool);
        self.db.drop_db().await;
    }
}

pub fn chunk(value: &Value) -> Vec<u8> {
    STANDARD
        .decode(value["data_base64"].as_str().unwrap())
        .unwrap()
}

pub async fn with_database(scenario: impl std::ops::AsyncFnOnce(&Database)) {
    use futures_util::FutureExt;
    let fixture = Database::new().await;
    let result = std::panic::AssertUnwindSafe(scenario(&fixture))
        .catch_unwind()
        .await;
    fixture.close().await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

impl Database {
    pub async fn submitted_fleet(
        &self,
    ) -> (
        hearth_control::fleet::store::FleetStore,
        hearth_control::fleet::store::Attempt,
    ) {
        use hearth_control::fleet::integration::{ArtifactReceipt, Proposal, manifest_digest};
        use hearth_control::fleet::store::{FleetStore, NewFleet};
        use hearth_control::tasks::{self, Actor, NewTask, Scope};
        let thread = Uuid::new_v4();
        self.db.connect().await.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest,workdir) VALUES($1,$2,$3,$4,'Coordinate','fixture','fixture',$5)",&[&thread,&self.team,&self.canonical,&self.alice.user_id().unwrap(),&self.project("true").repository]).await.unwrap();
        let store = FleetStore::new(self.pool.clone());
        let run = store
            .create(
                &self.alice,
                NewFleet {
                    coordinator: thread,
                    repo: self.project("true").repository,
                    target_ref: "refs/heads/main".into(),
                    verify: vec!["true".into()],
                    max_parallel: 1,
                    max_attempts: 2,
                    timeout_secs: 60,
                },
            )
            .await
            .unwrap();
        let mut c = self.pool.get().await.unwrap();
        let tx = c.transaction().await.unwrap();
        let task = tasks::add(
            &tx,
            Scope {
                machine: self.canonical,
                team: self.team,
            },
            Actor::Person(self.alice.user_id().unwrap()),
            NewTask {
                title: "Fleet selected file",
                detail: "",
                blocked_by: &[],
                parent: None,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(c);
        store
            .enqueue(&self.alice, run, task, vec!["selected.txt".into()])
            .await
            .unwrap();
        let attempt = store
            .claim_next(run, Uuid::new_v4(), 30)
            .await
            .unwrap()
            .unwrap();
        store
            .reserve_environment(&attempt, "heartbox", &format!("worker-{}", attempt.id))
            .await
            .unwrap();
        store
            .environment_ready(&attempt, "fixture-job", "fixture-box", &self.world.base)
            .await
            .unwrap();
        let proposal = Proposal {
            task: Some(task),
            attempt: attempt.id,
            epoch: attempt.epoch,
            base: self.world.base.clone(),
            head: "b".repeat(40),
            allowed_paths: attempt.paths.clone(),
        };
        let receipt = ArtifactReceipt {
            attempt: attempt.id,
            epoch: attempt.epoch,
            manifest_sha256: manifest_digest(&proposal).unwrap(),
            bundle_sha256: "d".repeat(64),
            bundle_bytes: 42,
            bundle_path: "/durable/proposal.bundle".into(),
            receipt_path: "/durable/receipt.json".into(),
        };
        store.submit(&attempt, &proposal, &receipt).await.unwrap();
        (store, attempt)
    }
}
