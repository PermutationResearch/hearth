//! Supervisor tests keep real PostgreSQL authority; only remote execution is replaced.
use crate::common;
use common::TestDb;
use hearth_control::fleet::integration::{ArtifactReceipt, Proposal, manifest_digest};
use hearth_control::fleet::recovery::RecoverableEnvironment;
use hearth_control::fleet::store::{Attempt, FleetStore, NewFleet};
use hearth_control::fleet::supervisor::{AttemptDriver, FleetSupervisor, SupervisorOptions};
use hearth_control::principal::Principal;
use hearth_control::tasks::{self, Actor, NewTask, Scope};
use hearth_control::{Error, Result};
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, watch};
use uuid::Uuid;

struct Fixture {
    db: TestDb,
    store: FleetStore,
    who: Principal,
    scope: Scope,
    run: Uuid,
}
impl Fixture {
    async fn new(timeout: i32) -> Self {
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
                    verify: vec!["true".into()],
                    max_parallel: 4,
                    max_attempts: 2,
                    timeout_secs: timeout,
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
    async fn task(&self, title: &str, path: &str) {
        let mut c = self.db.pool.get().await.unwrap();
        let tx = c.transaction().await.unwrap();
        let task = tasks::add(
            &tx,
            self.scope,
            Actor::Person(self.who.user_id().unwrap()),
            NewTask {
                title,
                detail: "",
                blocked_by: &[],
                parent: None,
            },
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        self.store
            .enqueue(&self.who, self.run, task, vec![path.into()])
            .await
            .unwrap();
    }
}
#[derive(Clone, Copy)]
enum Mode {
    WaitForCancel,
    IgnoreCancel,
    PublishThenCleanup,
}
struct Driver {
    store: FleetStore,
    mode: Mode,
    started: AtomicUsize,
    joined: Arc<AtomicUsize>,
    cancelled: AtomicUsize,
    recovery_started: AtomicUsize,
    recovery_joined: Arc<AtomicUsize>,
    block_recovery: AtomicBool,
    fail_recovery: AtomicBool,
    recovery_targets: Mutex<Vec<Uuid>>,
    attempts: Mutex<Vec<Attempt>>,
    changed: Arc<Notify>,
}
struct Joined {
    joined: Arc<AtomicUsize>,
    changed: Arc<Notify>,
}
impl Drop for Joined {
    fn drop(&mut self) {
        self.joined.fetch_add(1, Ordering::SeqCst);
        self.changed.notify_waiters();
    }
}
impl Driver {
    fn new(store: FleetStore, mode: Mode) -> Self {
        Self {
            store,
            mode,
            started: AtomicUsize::new(0),
            joined: Arc::new(AtomicUsize::new(0)),
            cancelled: AtomicUsize::new(0),
            recovery_started: AtomicUsize::new(0),
            recovery_joined: Arc::new(AtomicUsize::new(0)),
            block_recovery: AtomicBool::new(false),
            fail_recovery: AtomicBool::new(false),
            recovery_targets: Mutex::new(Vec::new()),
            attempts: Mutex::new(Vec::new()),
            changed: Arc::new(Notify::new()),
        }
    }
    async fn count(&self, joined: bool, n: usize) {
        tokio::time::timeout(Duration::from_secs(6), async {
            loop {
                let changed = self.changed.notified();
                let have = if joined {
                    self.joined.load(Ordering::SeqCst)
                } else {
                    self.started.load(Ordering::SeqCst)
                };
                if have >= n {
                    break;
                }
                changed.await;
            }
        })
        .await
        .expect("owned driver completion notification");
    }
}
#[async_trait::async_trait]
impl AttemptDriver for Driver {
    async fn execute(&self, a: Attempt, mut cancel: watch::Receiver<bool>) -> Result<()> {
        let _joined = Joined {
            joined: self.joined.clone(),
            changed: self.changed.clone(),
        };
        self.attempts.lock().unwrap().push(a.clone());
        self.started.fetch_add(1, Ordering::SeqCst);
        self.changed.notify_waiters();
        match self.mode {
            Mode::IgnoreCancel => futures_util::future::pending().await,
            Mode::WaitForCancel => {
                loop {
                    let cancelled = *cancel.borrow();
                    if cancelled || cancel.changed().await.is_err() {
                        break;
                    }
                }
                self.cancelled.fetch_add(1, Ordering::SeqCst);
                Err(Error::Conflict("external driver cancelled".into()))
            }
            Mode::PublishThenCleanup => {
                self.store
                    .reserve_environment(&a, "local", &format!("fixture-{}", a.id))
                    .await?;
                self.store
                    .environment_ready(&a, "fixture-job", "fixture-box", &"a".repeat(40))
                    .await?;
                let (proposal, receipt) = receipt_for(&a);
                self.store.submit(&a, &proposal, &receipt).await?;
                self.store.prepare_integration(&a, &"a".repeat(40)).await?;
                self.store
                    .verified(&a, &"c".repeat(40), json!({"status":0}))
                    .await?;
                self.store.published(&a, &"c".repeat(40)).await?;
                tokio::time::sleep(Duration::from_millis(1500)).await;
                if *cancel.borrow() {
                    self.cancelled.fetch_add(1, Ordering::SeqCst);
                    return Err(Error::Conflict(
                        "cleanup cancelled after publication".into(),
                    ));
                }
                Ok(())
            }
        }
    }
    async fn reconcile(&self, environment: RecoverableEnvironment) -> Result<()> {
        self.recovery_targets
            .lock()
            .unwrap()
            .push(environment.attempt.id);
        let _joined = Joined {
            joined: self.recovery_joined.clone(),
            changed: self.changed.clone(),
        };
        self.recovery_started.fetch_add(1, Ordering::SeqCst);
        self.changed.notify_waiters();
        if self.block_recovery.load(Ordering::SeqCst) {
            return futures_util::future::pending().await;
        }
        if self.fail_recovery.load(Ordering::SeqCst) {
            return Err(Error::Conflict(
                "external cleanup remains unavailable".into(),
            ));
        }
        Ok(())
    }
}
fn options(max: usize) -> SupervisorOptions {
    SupervisorOptions {
        max_workers: max,
        lease_secs: 3,
        tick_secs: 1,
        shutdown_grace_secs: 1,
        recovery_timeout_secs: 2,
    }
}

struct RunLockThenPublish {
    pool: deadpool_postgres::Pool,
    inner: Driver,
    done: watch::Sender<bool>,
}

#[async_trait::async_trait]
impl AttemptDriver for RunLockThenPublish {
    async fn execute(&self, attempt: Attempt, cancel: watch::Receiver<bool>) -> Result<()> {
        let result = async {
            let mut client = self.pool.get().await?;
            let tx = client.transaction().await?;
            tx.query_one(
                "SELECT id FROM fleet_runs WHERE id=$1 FOR UPDATE",
                &[&attempt.run],
            )
            .await?;
            // Cross the first renewal tick while holding the same authority row.
            tokio::time::sleep(Duration::from_millis(1200)).await;
            tx.commit().await?;
            if *cancel.borrow() {
                return Err(Error::Conflict(
                    "driver fenced while releasing its run lock".into(),
                ));
            }
            self.inner.execute(attempt, cancel).await
        }
        .await;
        let _ = self.done.send(true);
        result
    }

    async fn reconcile(&self, environment: RecoverableEnvironment) -> Result<()> {
        self.inner.reconcile(environment).await
    }
}

#[tokio::test]
async fn renewal_wait_keeps_polling_the_driver_that_releases_its_database_lock() {
    let f = Fixture::new(30).await;
    f.task("publish after releasing authority lock", "src/a")
        .await;
    let (done, mut joined) = watch::channel(false);
    let driver = Arc::new(RunLockThenPublish {
        pool: f.db.pool.clone(),
        inner: Driver::new(f.store.clone(), Mode::PublishThenCleanup),
        done,
    });
    let supervisor = FleetSupervisor::with_driver(f.store.clone(), driver, options(1)).unwrap();
    let completion =
        tokio::time::timeout(Duration::from_secs(10), joined.wait_for(|done| *done)).await;
    supervisor.shutdown().await.unwrap();
    completion
        .expect("owned driver finishes and joins")
        .unwrap();
    let view = f.store.view(&f.who, f.run).await.unwrap();
    assert_eq!(
        view["items"][0]["state"], "integrated",
        "a valid-lease driver must be polled while renewal waits for its database lock"
    );
}

#[tokio::test]
async fn two_supervisors_share_atomic_capacity_and_join_both_independent_workers() {
    let f = Fixture::new(30).await;
    f.task("first", "src/a").await;
    f.task("second", "src/b").await;
    f.task("third", "src/c").await;
    let driver = Arc::new(Driver::new(f.store.clone(), Mode::WaitForCancel));
    let one = FleetSupervisor::with_driver(f.store.clone(), driver.clone(), options(2)).unwrap();
    let two = FleetSupervisor::with_driver(f.store.clone(), driver.clone(), options(2)).unwrap();
    driver.count(false, 2).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert_eq!(
        driver.started.load(Ordering::SeqCst),
        2,
        "database global capacity spans supervisor instances"
    );
    let attempts = driver.attempts.lock().unwrap().clone();
    assert_ne!(attempts[0].id, attempts[1].id);
    assert_ne!(attempts[0].task, attempts[1].task);
    let (a, b) = tokio::join!(one.shutdown(), two.shutdown());
    a.unwrap();
    b.unwrap();
    assert_eq!(
        driver.joined.load(Ordering::SeqCst),
        2,
        "shutdown joins every owned external-driver future"
    );
    assert_eq!(driver.cancelled.load(Ordering::SeqCst), 2);
    let view = f.store.view(&f.who, f.run).await.unwrap();
    assert_eq!(
        view["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["state"] == "uncertain")
            .count(),
        2
    );
}
#[tokio::test]
async fn a_waiting_driver_keeps_its_attempt_lease_alive() {
    let f = Fixture::new(30).await;
    f.task("first", "src/a").await;
    let driver = Arc::new(Driver::new(f.store.clone(), Mode::WaitForCancel));
    let supervisor =
        FleetSupervisor::with_driver(f.store.clone(), driver.clone(), options(1)).unwrap();
    driver.count(false, 1).await;
    let a = driver.attempts.lock().unwrap()[0].clone();
    tokio::time::sleep(Duration::from_millis(3250)).await;
    f.store
        .ensure_current(&a)
        .await
        .expect("renewal must retain authority beyond the original three-second lease");
    assert_eq!(
        driver.joined.load(Ordering::SeqCst),
        0,
        "waiting driver still owned"
    );
    supervisor.shutdown().await.unwrap();
    assert_eq!(driver.joined.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn finite_attempt_timeout_cancels_and_never_replays_unknown_work() {
    let f = Fixture::new(1).await;
    f.task("first", "src/a").await;
    let driver = Arc::new(Driver::new(f.store.clone(), Mode::WaitForCancel));
    let supervisor =
        FleetSupervisor::with_driver(f.store.clone(), driver.clone(), options(1)).unwrap();
    driver.count(false, 1).await;
    driver.count(true, 1).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    supervisor.shutdown().await.unwrap();
    assert_eq!(
        driver.started.load(Ordering::SeqCst),
        1,
        "expired attempt must not be silently replayed"
    );
    assert_eq!(driver.cancelled.load(Ordering::SeqCst), 1);
    let view = f.store.view(&f.who, f.run).await.unwrap();
    assert_eq!(view["items"][0]["state"], "uncertain");
}
#[tokio::test]
async fn shutdown_bounds_a_driver_that_ignores_cancellation_and_records_unknown() {
    let f = Fixture::new(30).await;
    f.task("first", "src/a").await;
    let driver = Arc::new(Driver::new(f.store.clone(), Mode::IgnoreCancel));
    let supervisor =
        FleetSupervisor::with_driver(f.store.clone(), driver.clone(), options(1)).unwrap();
    driver.count(false, 1).await;
    tokio::time::timeout(Duration::from_secs(4), supervisor.shutdown())
        .await
        .expect("bounded owned-future shutdown")
        .unwrap();
    assert_eq!(
        driver.joined.load(Ordering::SeqCst),
        1,
        "noncooperating future was dropped before shutdown returned"
    );
    let view = f.store.view(&f.who, f.run).await.unwrap();
    assert_eq!(view["items"][0]["state"], "uncertain");
}
#[tokio::test]
async fn successful_publication_is_not_reclassified_by_a_renewal_race() {
    let f = Fixture::new(30).await;
    f.task("first", "src/a").await;
    let driver = Arc::new(Driver::new(f.store.clone(), Mode::PublishThenCleanup));
    let supervisor =
        FleetSupervisor::with_driver(f.store.clone(), driver.clone(), options(1)).unwrap();
    driver.count(false, 1).await;
    driver.count(true, 1).await;
    supervisor.shutdown().await.unwrap();
    assert_eq!(
        driver.cancelled.load(Ordering::SeqCst),
        0,
        "terminal lease conflict must not cancel successful bounded cleanup"
    );
    let view = f.store.view(&f.who, f.run).await.unwrap();
    assert_eq!(view["items"][0]["state"], "integrated");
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
        bundle_path: format!("/durable/{}/proposal.bundle", a.id),
        receipt_path: format!("/durable/{}/receipt.json", a.id),
    };
    (proposal, receipt)
}

async fn retained_environment(f: &Fixture, receipt: bool) -> Attempt {
    f.task(
        "retained diagnostic",
        &format!("src/old-{}", Uuid::new_v4()),
    )
    .await;
    let attempt = f
        .store
        .claim_next_bounded(f.run, Uuid::new_v4(), 30, 1)
        .await
        .unwrap()
        .unwrap();
    f.store
        .reserve_environment(&attempt, "local", &format!("retained-{}", attempt.id))
        .await
        .unwrap();
    f.store
        .environment_ready(&attempt, "retained-job", "retained-box", &"a".repeat(40))
        .await
        .unwrap();
    if receipt {
        let (proposal, bundle_receipt) = receipt_for(&attempt);
        f.store
            .submit(&attempt, &proposal, &bundle_receipt)
            .await
            .unwrap();
    }
    f.store
        .mark_uncertain(&attempt, "retained diagnostic fixture")
        .await
        .unwrap();
    f.store
        .observe_stopped(&attempt, "retained-box")
        .await
        .unwrap();
    attempt
}

#[tokio::test]
async fn stopped_diagnostics_without_receipts_do_not_starve_ready_work() {
    let f = Fixture::new(30).await;
    let old = retained_environment(&f, false).await;
    f.task("independent new work", "src/fresh").await;
    let driver = Arc::new(Driver::new(f.store.clone(), Mode::WaitForCancel));
    let supervisor =
        FleetSupervisor::with_driver(f.store.clone(), driver.clone(), options(1)).unwrap();
    driver.count(false, 1).await;
    supervisor.shutdown().await.unwrap();
    assert_ne!(
        driver.attempts.lock().unwrap()[0].id,
        old.id,
        "unknown work was not replayed"
    );
    assert_eq!(
        driver.recovery_started.load(Ordering::SeqCst),
        0,
        "joined retained diagnostics require no repeated stop operation"
    );
    let c = f.db.connect().await;
    let state: String = c
        .query_one(
            "SELECT state FROM fleet_environments WHERE attempt_id=$1",
            &[&old.id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(state, "stopped", "diagnostic evidence remains retained");
}

#[tokio::test]
async fn blocked_cleanup_cannot_consume_execution_capacity_and_shutdown_joins_both() {
    let f = Fixture::new(30).await;
    let old = retained_environment(&f, true).await;
    f.task("independent new work", "src/fresh").await;
    let driver = Arc::new(Driver::new(f.store.clone(), Mode::WaitForCancel));
    driver.block_recovery.store(true, Ordering::SeqCst);
    let supervisor =
        FleetSupervisor::with_driver(f.store.clone(), driver.clone(), options(1)).unwrap();
    driver.count(false, 1).await;
    assert_eq!(
        driver.recovery_started.load(Ordering::SeqCst),
        1,
        "cleanup runs in a separately bounded control slot"
    );
    assert_ne!(driver.attempts.lock().unwrap()[0].id, old.id);
    tokio::time::timeout(Duration::from_secs(4), supervisor.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        driver.joined.load(Ordering::SeqCst),
        1,
        "execution future joined"
    );
    assert_eq!(
        driver.recovery_joined.load(Ordering::SeqCst),
        1,
        "blocked recovery future joined within its grace"
    );
    let c = f.db.connect().await;
    let state: String = c
        .query_one(
            "SELECT state FROM fleet_environments WHERE attempt_id=$1",
            &[&old.id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        state, "stopped",
        "interrupted cleanup never claims deletion"
    );
}

#[tokio::test]
async fn cancelling_the_shutdown_future_does_not_detach_its_supervisor() {
    let f = Fixture::new(30).await;
    f.task("first", "src/a").await;
    let driver = Arc::new(Driver::new(f.store.clone(), Mode::IgnoreCancel));
    let supervisor =
        FleetSupervisor::with_driver(f.store.clone(), driver.clone(), options(1)).unwrap();
    driver.count(false, 1).await;
    let mut shutdown = Box::pin(supervisor.shutdown());
    tokio::select! {
        result = &mut shutdown => panic!("noncooperating driver unexpectedly joined before cancellation: {result:?}"),
        _ = tokio::time::sleep(Duration::from_millis(50)) => {},
    }
    drop(shutdown);
    tokio::time::timeout(Duration::from_millis(500), async {
        loop {
            let changed = driver.changed.notified();
            if driver.joined.load(Ordering::SeqCst) == 1 {
                break;
            }
            changed.await;
        }
    })
    .await
    .expect("dropping shutdown must abort the owned supervisor, not detach it until grace expiry");
}

#[tokio::test]
async fn a_failed_cleanup_does_not_starve_other_pending_resources() {
    let f = Fixture::new(30).await;
    let first = retained_environment(&f, true).await;
    let second = retained_environment(&f, true).await;
    let driver = Arc::new(Driver::new(f.store.clone(), Mode::WaitForCancel));
    driver.fail_recovery.store(true, Ordering::SeqCst);
    let supervisor =
        FleetSupervisor::with_driver(f.store.clone(), driver.clone(), options(1)).unwrap();
    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let changed = driver.changed.notified();
            if driver.recovery_started.load(Ordering::SeqCst) >= 2 {
                break;
            }
            changed.await;
        }
    })
    .await
    .expect("both pending cleanup targets are visited");
    supervisor.shutdown().await.unwrap();
    let targets = driver.recovery_targets.lock().unwrap();
    assert!(
        targets.contains(&first.id) && targets.contains(&second.id),
        "failure on one resource cannot hide another: {targets:?}"
    );
    assert_eq!(
        driver.started.load(Ordering::SeqCst),
        0,
        "cleanup never replays unknown computation"
    );
}
