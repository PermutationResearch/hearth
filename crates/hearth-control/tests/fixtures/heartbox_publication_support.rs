//! Real HTTP/PG/Git composition with only remote execution replaced by a local fixture.
use super::common::TestDb;
use super::common::harness::Harness;
use super::db_fixture::Database;
use super::support::{LocalExecutor, git_text};
use futures_util::FutureExt;
use hearth_control::fleet::heartbox::{HeartboxCreate, HeartboxExecution, HeartboxHost};
use hearth_control::heartbox::Heartboxes;
use hearth_control::heartbox::publication_io::{PublicationExecution, PublicationHost};
use hearth_control::heartbox::publication_store::PublicationStore;
use hearth_control::heartbox::publication_types::Publication;
use hearth_control::heartbox::publisher::Publications;
use hearth_control::registry::Machine;
use hearth_control::sshexec::Output;
use hearth_control::{Error, Result};
use std::ops::AsyncFnOnce;
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{oneshot, watch};
use uuid::Uuid;

struct Gate {
    verified: bool,
    entered: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
    joined: oneshot::Sender<()>,
}
pub struct Held {
    pub entered: oneshot::Receiver<()>,
    pub release: oneshot::Sender<()>,
    pub joined: oneshot::Receiver<()>,
}
pub struct Host {
    executor: LocalExecutor,
    store: PublicationStore,
    repository: PathBuf,
    user: Uuid,
    machine: Uuid,
    session: Uuid,
    uid: u32,
    gate: Mutex<Option<Gate>>,
    lose_after_effect: AtomicBool,
}
impl Host {
    pub fn hold(&self, verified: bool) -> Held {
        let (entered, entry) = oneshot::channel();
        let (release, ready) = oneshot::channel();
        let (joined, completion) = oneshot::channel();
        *self.gate.lock().unwrap() = Some(Gate {
            verified,
            entered,
            release: ready,
            joined,
        });
        Held {
            entered: entry,
            release,
            joined: completion,
        }
    }
    pub fn lose_publish_reply(&self) {
        self.lose_after_effect.store(true, Ordering::SeqCst);
    }
}
#[async_trait::async_trait]
impl PublicationHost for Host {
    async fn execute(
        &self,
        request: PublicationExecution,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        assert_eq!(request.user, self.user);
        assert_eq!(request.machine, self.machine);
        assert_eq!(request.expected_uid, self.uid);
        assert_eq!(request.repository, self.repository.to_str().unwrap());
        let state = self
            .store
            .record(self.session, request.operation)
            .await?
            .state;
        let gate = {
            let mut gate = self.gate.lock().unwrap();
            if gate
                .as_ref()
                .is_some_and(|g| !g.verified || state == "verified")
            {
                gate.take()
            } else {
                None
            }
        };
        let mut completion = None;
        if let Some(gate) = gate {
            let _ = gate.entered.send(());
            completion = Some(gate.joined);
            let stopped = tokio::select! {_ = async {let _=cancel.wait_for(|v|*v).await;}=>true,result=gate.release=>result.is_err()};
            if stopped {
                let _ = completion.take().unwrap().send(());
                return Ok(Output {
                    cancelled: true,
                    cleanup_confirmed: true,
                    ..Output::default()
                });
            }
        }
        let before = git_text(&self.repository, &["rev-parse", "HEAD"]);
        let argv = vec![
            "bash".into(),
            "--noprofile".into(),
            "--norc".into(),
            "-c".into(),
            request.script,
        ];
        let output = self
            .executor
            .run(
                &argv,
                &request.input,
                request.timeout,
                cancel,
                &self.repository,
            )
            .await;
        if let Some(joined) = completion {
            let _ = joined.send(());
        }
        let output = output?;
        if output.status != Some(0) && !output.cancelled && !output.timed_out {
            eprintln!(
                "fixture canonical execution {:?}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr[..output.stderr.len().min(2000)])
            );
        }
        let after = git_text(&self.repository, &["rev-parse", "HEAD"]);
        if before != after && self.lose_after_effect.swap(false, Ordering::SeqCst) {
            return Err(Error::Host(
                "fixture lost remote response after observed target change".into(),
            ));
        }
        Ok(output)
    }
}

struct Guest {
    executor: LocalExecutor,
    workspace: PathBuf,
    abstract_workspace: String,
    resource: Uuid,
}
#[async_trait::async_trait]
impl HeartboxHost for Guest {
    async fn create(&self, _: HeartboxCreate) -> Result<Machine> {
        Err(Error::Host(
            "review fixture does not create native machines".into(),
        ))
    }
    async fn observe(&self, _: Uuid, _: &str, _: Uuid) -> Result<Option<Machine>> {
        Err(Error::Host(
            "review fixture has no native presence observation".into(),
        ))
    }
    async fn start(&self, _: Uuid, _: &str, _: Uuid) -> Result<Machine> {
        Err(Error::Host(
            "review fixture does not start native machines".into(),
        ))
    }
    async fn stop(&self, _: Uuid, _: &str, _: Uuid) -> Result<Machine> {
        Err(Error::Host(
            "review fixture does not stop native machines".into(),
        ))
    }
    async fn destroy(&self, _: Uuid, _: &str, _: Uuid) -> Result<()> {
        Err(Error::Host(
            "review fixture does not destroy native machines".into(),
        ))
    }
    async fn execute(
        &self,
        request: HeartboxExecution,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Output> {
        assert_eq!(request.resource, self.resource);
        assert_eq!(request.resource, request.attempt);
        let argv = request
            .argv
            .iter()
            .map(|arg| arg.replace(&self.abstract_workspace, self.workspace.to_str().unwrap()))
            .collect::<Vec<_>>();
        self.executor
            .run(
                &argv,
                &request.input,
                request.timeout,
                cancel,
                &self.workspace,
            )
            .await
    }
}

pub struct Fixture {
    pub db: Database,
    pub h: Harness,
    pub heartboxes: Arc<Heartboxes>,
    pub runtime: Arc<Publications>,
    pub host: Arc<Host>,
    _guest: Arc<Guest>,
    pub token: String,
    pub bob: String,
    runtimes: Mutex<Vec<Arc<Publications>>>,
}
impl Fixture {
    pub async fn new(verification: &str) -> Self {
        let db = Database::new().await;
        let project = db.project(verification);
        let mut borrowed = TestDb::existing(&db.db.url);
        borrowed.pool = db.pool.clone();
        let h = Harness::with_heartboxes_and_db(borrowed, Database::settings(vec![project])).await;
        let token = h.login("alice").await;
        let bob = h.login("bob").await;
        let heartboxes = h.app.control.heartboxes().unwrap().clone();
        let runtime = heartboxes.publications.clone();
        let host = Arc::new(Host {
            executor: db.world.executor.clone(),
            store: db.publications.clone(),
            repository: db.world.canonical.clone(),
            user: db.session.owner_id,
            machine: db.canonical,
            session: db.session.id,
            uid: db.session.uid,
            gate: Mutex::new(None),
            lose_after_effect: AtomicBool::new(false),
        });
        let boundary: Arc<dyn PublicationHost> = host.clone();
        runtime.attach(Arc::downgrade(&boundary)).unwrap();
        let guest = Arc::new(Guest {
            executor: db.world.executor.clone(),
            workspace: db.world.worker.clone(),
            abstract_workspace: db.session.workdir(),
            resource: db.session.id,
        });
        let boundary: Arc<dyn HeartboxHost> = guest.clone();
        heartboxes.attach(Arc::downgrade(&boundary)).unwrap();
        Self {
            db,
            h,
            heartboxes,
            runtime: runtime.clone(),
            host,
            _guest: guest,
            token,
            bob,
            runtimes: Mutex::new(vec![runtime]),
        }
    }
    pub fn another_runtime(&self, verification: &str) -> Arc<Publications> {
        let runtime = Arc::new(Publications::new(
            self.db.pool.clone(),
            vec![self.db.project(verification)],
        ));
        let boundary: Arc<dyn PublicationHost> = self.host.clone();
        runtime.attach(Arc::downgrade(&boundary)).unwrap();
        self.runtimes.lock().unwrap().push(runtime.clone());
        runtime
    }
    pub async fn close(self) {
        let runtimes = { self.runtimes.lock().unwrap().clone() };
        for runtime in runtimes {
            runtime.shutdown().await.unwrap();
        }
        self.heartboxes.shutdown().await.unwrap();
        drop(self.runtime);
        drop(self.heartboxes);
        drop(self.host);
        drop(self._guest);
        drop(self.runtimes);
        let Harness {
            db,
            keys,
            app,
            router,
            ..
        } = self.h;
        drop(router);
        drop(app);
        drop(keys);
        drop(db);
        self.db.close().await;
    }
}
pub async fn with_fixture(verification: &str, scenario: impl AsyncFnOnce(&Fixture)) {
    let fixture = Fixture::new(verification).await;
    let result = AssertUnwindSafe(scenario(&fixture)).catch_unwind().await;
    fixture.close().await;
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}
pub async fn settled(
    runtime: &Publications,
    who: &hearth_control::principal::Principal,
    session: Uuid,
    id: Uuid,
) -> Publication {
    tokio::time::timeout(Duration::from_secs(40), async {
        loop {
            let p = runtime.store.get(who, session, id).await.unwrap();
            if !matches!(
                p.state.as_str(),
                "queued" | "preparing" | "verified" | "reconciling"
            ) {
                return p;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("publication did not reach a retained outcome")
}
