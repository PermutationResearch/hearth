//! A fresh Postgres database per test, and a host RPC that runs a real
//! `hearth-host` (on `FakeSys`) through its actual `rpc` handler.
//!
//! Needs `HEARTH_TEST_DATABASE_URL`, a connection string for a Postgres where
//! the tests may create and drop databases, e.g.
//! `host=/var/run/postgresql dbname=postgres`. `scripts/lima-dev.sh` sets it.
#![allow(dead_code)]

pub mod agent;
pub mod harness;
pub mod idp;
pub mod sshd;

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use deadpool_postgres::{ClientWrapper, Pool};
use hearth_control::authz::TeamRole;
use hearth_control::hostrpc::{HostRpc, parse_reply};
use hearth_control::principal::Principal;
use hearth_control::registry::{self, Team};
use hearth_control::service::{Control, HostEnrollment};
use hearth_control::{Error, Result, db};
use hearth_host::host::{Host, HostConfig, RootfsSource};
use hearth_host::sys::FakeSys;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio_postgres::NoTls;
use uuid::Uuid;

/// A permit for a test that runs a tool directly, with no thread or call
/// behind it: the test stands for the person, as a person's own command does.
pub fn permit() -> hearth_control::tools::Permit {
    hearth_control::tools::Permit::persons_own("test".to_owned())
}

/// The arguments that make this test binary run exactly `test` of the calling
/// file (`module_path!()`), as the tests that need a process of their own do.
/// Check the child with [`ran_one`]: a name that matches nothing runs zero
/// tests and still succeeds.
pub fn only(module: &str, test: &str) -> [String; 3] {
    // libtest leaves the crate's own name out.
    let name = match module.split_once("::") {
        Some((_, module)) => format!("{module}::{test}"),
        None => test.to_owned(),
    };
    ["--exact".to_owned(), name, "--nocapture".to_owned()]
}

/// Whether a child test process ran one test and it passed.
pub fn ran_one(child: &std::process::Output) -> bool {
    child.status.success()
        && String::from_utf8_lossy(&child.stdout).contains("test result: ok. 1 passed;")
}

pub struct TestDb {
    pub pool: Pool,
    pub url: String,
    name: String,
    admin_url: String,
    dropped: bool,
}

fn admin_url() -> String {
    std::env::var("HEARTH_TEST_DATABASE_URL").expect(
        "set HEARTH_TEST_DATABASE_URL to a Postgres where tests may create databases, \
         e.g. `host=/var/run/postgresql dbname=postgres` (scripts/lima-dev.sh does this)",
    )
}
/// Serialises template creation across test processes.
const TEMPLATE_LOCK: i64 = 731_108_489_500_001;

/// One migrated template per migration cut, reused by every test that asks for
/// that cut. A test then pays `CREATE DATABASE … TEMPLATE` (a file copy) rather
/// than replaying migrations; the template is migrated once.
///
/// The name comes from every migration in the cut, so an unchanged schema reuses
/// the template of an earlier run and an edit to any of them builds a new one
/// beside it. Old templates are left in place: dropping one would race another
/// test binary of the same run.
///
/// The name also records whether [`db::RUNTIME_ROLE`] exists: `migrate` grants
/// it rights only then, so a template built before the role was created would
/// otherwise keep serving copies without those grants.
async fn template_for(admin_url: &str, migrations: &[db::Migration]) -> String {
    let version = migrations.last().map_or(0, |last| last.version);
    let mut digest = Sha256::new();
    for migration in migrations {
        digest.update(migration.sha256());
    }
    let tag: String = digest.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let (admin, conn) = tokio_postgres::connect(admin_url, NoTls)
        .await
        .expect("connect to test Postgres");
    tokio::spawn(conn);
    let role: bool = admin
        .query_one(
            "SELECT EXISTS(SELECT 1 FROM pg_roles WHERE rolname = $1)",
            &[&db::RUNTIME_ROLE],
        )
        .await
        .expect("serving role lookup")
        .get(0);
    let grants = if role { "role" } else { "norole" };
    let template = format!("hearth_tpl_{version}_{tag}_{grants}");
    admin
        .batch_execute(&format!("SELECT pg_advisory_lock({TEMPLATE_LOCK})"))
        .await
        .expect("template lock");
    let exists: bool = admin
        .query_one(
            "SELECT EXISTS(SELECT 1 FROM pg_database WHERE datname = $1)",
            &[&template],
        )
        .await
        .expect("template lookup")
        .get(0);
    if !exists {
        // It gets its name only once migrated: a run stopped before that would
        // otherwise leave an empty template that every later run copies.
        let building = format!("{template}_new");
        for sql in [
            format!("DROP DATABASE IF EXISTS {building} WITH (FORCE)"),
            format!("CREATE DATABASE {building}"),
        ] {
            admin
                .batch_execute(&sql)
                .await
                .expect("create template database");
        }
        let url = format!("{admin_url} dbname={building}");
        let (mut client, conn) = tokio_postgres::connect(&url, NoTls)
            .await
            .expect("connect to template database");
        let task = tokio::spawn(conn);
        db::migrate_with(&mut client, migrations)
            .await
            .expect("migrate template");
        // `CREATE DATABASE … TEMPLATE` refuses a source with live connections.
        drop(client);
        let _ = task.await;
        admin
            .batch_execute(&format!("ALTER DATABASE {building} RENAME TO {template}"))
            .await
            .expect("name the migrated template");
    }
    admin
        .batch_execute(&format!("SELECT pg_advisory_unlock({TEMPLATE_LOCK})"))
        .await
        .expect("template unlock");
    template
}

impl TestDb {
    pub async fn new() -> TestDb {
        Self::with_migrations(db::MIGRATIONS).await
    }

    /// A database migrated only this far (tests of a later migration).
    pub async fn with_migrations(migrations: &[db::Migration]) -> TestDb {
        let admin_url = admin_url();
        let name = format!("hearth_t_{}", Uuid::new_v4().simple());
        let (admin, conn) = tokio_postgres::connect(&admin_url, NoTls)
            .await
            .expect("connect to test Postgres");
        tokio::spawn(conn);
        let template = template_for(&admin_url, migrations).await;
        let mut attempt = 0;
        loop {
            match admin
                .batch_execute(&format!("CREATE DATABASE {name} TEMPLATE {template}"))
                .await
            {
                Ok(()) => break,
                Err(error)
                    if attempt < 20
                        && error
                            .to_string()
                            .contains("is being accessed by other users") =>
                {
                    attempt += 1;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(error) => panic!("create test database: {error}"),
            }
        }
        let url = format!("{admin_url} dbname={name}");
        // HEARTH_TEST_DATABASE_ROLE=hearth_app runs the application side of
        // every test as the restricted serving role (database-roles.md).
        let role = std::env::var("HEARTH_TEST_DATABASE_ROLE").ok();
        let pool = db::pool_as(&url, 8, role.as_deref()).unwrap();
        TestDb {
            pool,
            url,
            name,
            admin_url,
            dropped: false,
        }
    }

    /// A database another process created (a child test process): never
    /// dropped from here.
    pub fn existing(url: &str) -> TestDb {
        let role = std::env::var("HEARTH_TEST_DATABASE_ROLE").ok();
        TestDb {
            pool: db::pool_as(url, 8, role.as_deref()).unwrap(),
            url: url.to_owned(),
            name: String::new(),
            admin_url: String::new(),
            dropped: true,
        }
    }

    async fn connect_url(url: &str) -> tokio_postgres::Client {
        let (client, conn) = tokio_postgres::connect(url, NoTls).await.unwrap();
        tokio::spawn(conn);
        client
    }

    /// A connection of the test's own, as the database's owner: not from the
    /// pool, nor as `HEARTH_TEST_DATABASE_ROLE`. Wrapped with a statement
    /// cache, as library calls need ([`db::GenericClient`]).
    pub async fn connect(&self) -> ClientWrapper {
        let (client, conn) = tokio_postgres::connect(&self.url, NoTls).await.unwrap();
        let task = tokio::spawn(async move {
            let _ = conn.await;
        });
        ClientWrapper::new(client, task)
    }

    /// Opt-in qualification evidence: keep this database after success or panic.
    /// The caller records the returned non-secret name for explicit recovery.
    pub fn preserve_for_recovery(&mut self) -> String {
        self.dropped = true;
        self.name.clone()
    }

    pub async fn drop_db(mut self) {
        self.pool.close();
        let admin = Self::connect_url(&self.admin_url).await;
        drop_database(&admin, &self.name).await.unwrap();
        self.dropped = true;
    }
}

/// `DROP DATABASE … WITH (FORCE)` ends our own connections, but the test role
/// may not end a server process it does not own (an autovacuum worker that
/// started on the fresh database): wait for that one to finish.
async fn drop_database(
    admin: &tokio_postgres::Client,
    name: &str,
) -> std::result::Result<(), tokio_postgres::Error> {
    let mut tries = 0;
    loop {
        match admin
            .batch_execute(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
            .await
        {
            Ok(()) => return Ok(()),
            Err(err)
                if tries < 100
                    && err.code()
                        == Some(&tokio_postgres::error::SqlState::INSUFFICIENT_PRIVILEGE) =>
            {
                if tries == 0 {
                    let others = admin
                        .query(
                            "SELECT pid, coalesce(usename::text, '-'), coalesce(backend_type, '-') FROM pg_stat_activity
                              WHERE datname = $1 AND pid <> pg_backend_pid()",
                            &[&name],
                        )
                        .await
                        .map(|rows| {
                            rows.iter()
                                .map(|r| {
                                    format!(
                                        "{} {} {}",
                                        r.get::<_, i32>(0),
                                        r.get::<_, String>(1),
                                        r.get::<_, String>(2)
                                    )
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    eprintln!("dropping {name} waits for processes it may not end: {others:?}");
                }
                tries += 1;
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(err) => return Err(err),
        }
    }
}

/// A test that panics never reaches `drop_db`; drop its database anyway, on a
/// thread of its own because `Drop` cannot await.
impl Drop for TestDb {
    fn drop(&mut self) {
        if self.dropped {
            return;
        }
        self.pool.close();
        let (admin_url, name) = (self.admin_url.clone(), self.name.clone());
        let _ = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime for cleanup");
            runtime.block_on(async {
                if let Ok((client, conn)) = tokio_postgres::connect(&admin_url, NoTls).await {
                    tokio::spawn(conn);
                    let _ = drop_database(&client, &name).await;
                }
            });
        })
        .join();
    }
}

static COUNTER: AtomicU32 = AtomicU32::new(0);

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("hearth-control-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        TempDir(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Host RPC served by an in-process `hearth-host` with an `ubuntu` image.
/// What [`FakeRpc::on_made`] calls.
type MadeHook = Box<dyn Fn(&str) + Send + Sync>;

pub struct FakeRpc {
    host: Mutex<Host<FakeSys>>,
    calls: Mutex<Vec<Value>>,
    fail_next: Mutex<Option<String>>,
    reply_next: Mutex<Option<Value>>,
    /// Replies for the calls after `reply_next`, in order.
    replies_after: Mutex<std::collections::VecDeque<Value>>,
    /// Ops that fail with this message, every time.
    fail_ops: Mutex<std::collections::BTreeMap<String, String>>,
    partial_resources: Mutex<std::collections::BTreeSet<String>>,
    start_reply: Mutex<Option<std::result::Result<Value, String>>>,
    trial_reply: Mutex<Option<std::result::Result<Value, String>>>,
    /// Where `connect` (the host's vsock relay) leads, when set.
    relay_to: Mutex<Option<std::net::SocketAddr>>,
    /// Called with each new disk's host name (create, clone, trial clone).
    on_made: Mutex<Option<MadeHook>>,
    _dir: TempDir,
}

impl FakeRpc {
    pub fn new() -> FakeRpc {
        let dir = TempDir::new();
        let fake = FakeSys::new();
        fake.fail_next("zfs list -H -o name", "dataset does not exist", 2);
        // Machine datasets never exist before their create/clone.
        fake.fail_next(
            "zfs list -H -o name tank/machines/",
            "dataset does not exist",
            100_000,
        );
        let host = Host::new(
            HostConfig {
                root: dir.0.join("state"),
                pool: "tank".into(),
                firecracker: "firecracker".into(),
                boot_timeout: Duration::from_secs(5),
                stop_timeout: Duration::from_secs(2),
            },
            fake,
        )
        .unsafe_direct_development(); // FakeSys fixtures never launch a production VMM.
        let kernel = dir.0.join("vmlinux");
        std::fs::write(&kernel, b"kernel").unwrap();
        host.image_import(
            "ubuntu",
            "ubuntu",
            &kernel,
            &RootfsSource::Squashfs(dir.0.join("rootfs.squashfs")),
            2,
        )
        .unwrap();
        FakeRpc {
            host: Mutex::new(host),
            calls: Mutex::new(Vec::new()),
            fail_next: Mutex::new(None),
            reply_next: Mutex::new(None),
            replies_after: Mutex::new(Default::default()),
            fail_ops: Mutex::new(Default::default()),
            partial_resources: Mutex::new(Default::default()),
            start_reply: Mutex::new(None),
            trial_reply: Mutex::new(None),
            relay_to: Mutex::new(None),
            on_made: Mutex::new(None),
            _dir: dir,
        }
    }

    pub fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }

    pub fn ops(&self) -> Vec<String> {
        self.calls()
            .iter()
            .map(|c| c["op"].as_str().unwrap_or("?").to_string())
            .collect()
    }

    pub fn clear(&self) {
        self.calls.lock().unwrap().clear();
    }

    /// The next call answers `reply` instead of what the host would: a host
    /// that misbehaves.
    pub fn reply_next(&self, reply: Value) {
        *self.reply_next.lock().unwrap() = Some(reply);
    }

    /// One more given reply, after `reply_next` and any earlier ones.
    pub fn then_reply(&self, reply: Value) {
        self.replies_after.lock().unwrap().push_back(reply);
    }

    /// Every call of `op` fails with `error`.
    pub fn fail_on_op(&self, op: &str, error: &str) {
        self.fail_ops
            .lock()
            .unwrap()
            .insert(op.to_owned(), error.to_owned());
    }

    /// Ops fail no more.
    pub fn clear_failures(&self) {
        self.fail_ops.lock().unwrap().clear();
    }

    /// Replace a start's reply only after the real in-process host acted.
    pub fn override_start_reply(&self, reply: std::result::Result<Value, String>) {
        *self.start_reply.lock().unwrap() = Some(reply);
    }

    /// Replace a trial-clone reply after the in-process host has acted.
    pub fn override_trial_reply(&self, reply: std::result::Result<Value, String>) {
        *self.trial_reply.lock().unwrap() = Some(reply);
    }

    pub fn fail_next(&self, error: &str) {
        *self.fail_next.lock().unwrap() = Some(error.to_string());
    }

    /// Model an exact unrecorded dataset/state resource after failed creation.
    pub fn set_partial_resource(&self, name: &str, present: bool) {
        let mut resources = self.partial_resources.lock().unwrap();
        if present {
            resources.insert(name.to_owned());
        } else {
            resources.remove(name);
        }
    }

    /// Make the VMM of `host_name` die, as a crash would.
    pub fn crash(&self, host_name: &str) {
        let host = self.host.lock().unwrap();
        if let hearth_host::model::Power::Running { pid } = host.show(host_name).unwrap().power {
            host.sys().kill_process(pid);
        }
    }

    /// The in-process host itself, for a test to act on it as its operator
    /// would (stage and materialize an artifact, say).
    pub fn host(&self) -> std::sync::MutexGuard<'_, Host<FakeSys>> {
        self.host.lock().unwrap()
    }

    pub fn host_machines(&self) -> Vec<String> {
        self.host
            .lock()
            .unwrap()
            .list()
            .unwrap()
            .into_iter()
            .map(|m| m.name)
            .collect()
    }
}

impl HostRpc for FakeRpc {
    async fn connect(
        &self,
        _host: &registry::Host,
        machine: &str,
        port: u16,
    ) -> Result<hearth_control::hostrpc::GuestStream> {
        self.calls
            .lock()
            .unwrap()
            .push(serde_json::json!({"op": "connect", "machine": machine, "port": port}));
        let to = (*self.relay_to.lock().unwrap())
            .ok_or_else(|| Error::Host("no relay configured".into()))?;
        Ok(Box::new(
            tokio::net::TcpStream::connect(to)
                .await
                .map_err(|e| Error::Host(e.to_string()))?,
        ))
    }

    async fn call(&self, _host: &registry::Host, request: &Value) -> Result<Value> {
        self.calls.lock().unwrap().push(request.clone());
        if let Some(error) = request["op"]
            .as_str()
            .and_then(|op| self.fail_ops.lock().unwrap().get(op).cloned())
        {
            return Err(Error::Host(error));
        }
        if let Some(reply) = self.reply_next.lock().unwrap().take() {
            return Ok(reply);
        }
        if let Some(reply) = self.replies_after.lock().unwrap().pop_front() {
            return Ok(reply);
        }
        if let Some(error) = self.fail_next.lock().unwrap().take() {
            return Err(Error::Host(error));
        }
        if request["op"] == "retire_absent_machine" {
            let name = request["name"]
                .as_str()
                .ok_or_else(|| Error::Host("retirement needs a native name".into()))?;
            if self.partial_resources.lock().unwrap().contains(name) {
                return Ok(Value::Bool(false));
            }
        }
        if request["op"] == "resource_presence" {
            let name = request["name"]
                .as_str()
                .ok_or_else(|| Error::Host("resource presence needs a native name".into()))?;
            let committed = self
                .host
                .lock()
                .unwrap()
                .list()
                .map_err(|error| Error::Host(error.message().to_owned()))?
                .iter()
                .any(|machine| machine.name == name);
            return Ok(Value::Bool(
                committed || self.partial_resources.lock().unwrap().contains(name),
            ));
        }
        let reply = {
            let host = self.host.lock().unwrap();
            let reply = hearth_host::rpc::handle_json(&host, &request.to_string());
            // FakeSys mounts nothing, so a machine's mount point is its disk:
            // give new disks the account files a real image has.
            let made = match request["op"].as_str() {
                Some("create") => request["name"].as_str(),
                Some("clone" | "trial_clone") => request["target"].as_str(),
                _ => None,
            };
            if let Some(name) = made.filter(|_| reply.contains(r#""ok":true"#)) {
                seed_guest_accounts(&host.layout().mount_point(name));
                if let Some(made) = self.on_made.lock().unwrap().as_ref() {
                    made(name);
                }
            }
            reply
        };
        if request["op"] == "start"
            && let Some(reply) = self.start_reply.lock().unwrap().take()
        {
            return reply.map_err(Error::Host);
        }
        if request["op"] == "trial_clone"
            && let Some(reply) = self.trial_reply.lock().unwrap().take()
        {
            return reply.map_err(Error::Host);
        }
        parse_reply(&reply)
    }
}

/// Ubuntu-like account files, written once per new disk.
pub fn seed_guest_accounts(root: &std::path::Path) {
    let etc = root.join("etc");
    std::fs::create_dir_all(&etc).unwrap();
    for (file, text) in [
        (
            "passwd",
            "root:x:0:0:root:/root:/bin/bash\nubuntu:x:1000:1000:Ubuntu:/home/ubuntu:/bin/bash\n",
        ),
        ("group", "root:x:0:\nsudo:x:27:ubuntu\nubuntu:x:1000:\n"),
        (
            "shadow",
            "root:*:19000:0:99999:7:::\nubuntu:!:19000:0:99999:7:::\n",
        ),
    ] {
        if !etc.join(file).exists() {
            std::fs::write(etc.join(file), text).unwrap();
        }
    }
}

impl FakeRpc {
    /// Call `made` with the host name of each disk made from now on.
    pub fn on_made(&self, made: impl Fn(&str) + Send + Sync + 'static) {
        *self.on_made.lock().unwrap() = Some(Box::new(made));
    }

    /// The disk (mount point) of `host_name` on the fake host.
    pub fn disk(&self, host_name: &str) -> std::path::PathBuf {
        self.host.lock().unwrap().layout().mount_point(host_name)
    }

    /// Make `connect` (the host's vsock relay) lead to `to`.
    pub fn relay_to(&self, to: std::net::SocketAddr) {
        *self.relay_to.lock().unwrap() = Some(to);
    }

    /// Commands on the fake host starting with `prefix` print `stdout`.
    pub fn set_host_output(&self, prefix: &str, stdout: &str) {
        self.host.lock().unwrap().sys().set_output(prefix, stdout);
    }
}

pub async fn insert_user(pool: &Pool, email: &str) -> Uuid {
    let id = Uuid::new_v4();
    let client = pool.get().await.unwrap();
    client
        .execute(
            "INSERT INTO users (id, oidc_issuer, oidc_subject, email) VALUES ($1, 'https://idp.test', $2, $3)",
            &[&id, &email, &email],
        )
        .await
        .unwrap();
    id
}

pub fn user(id: Uuid) -> Principal {
    Principal::User {
        id,
        instance_admin: false,
        via: hearth_control::principal::Via::Internal,
    }
}

/// Seed the durable rows that a successfully published Fleet worker leaves.
/// This is a database fixture, not a test of the Fleet publication protocol.
/// `worker` must be an existing thread of `machine` started by `user`; it
/// becomes the child of a new coordinator thread. Returns the Fleet run.
pub async fn published_fleet(
    db: &TestDb,
    team: Uuid,
    machine: Uuid,
    user: Uuid,
    worker: Uuid,
    repo: &str,
    target_ref: &str,
) -> Uuid {
    fleet_fixture(
        db, team, machine, user, worker, repo, target_ref, true, true,
    )
    .await
}

/// Like [`published_fleet`], but the integration is verified, not published.
pub async fn unpublished_fleet(
    db: &TestDb,
    team: Uuid,
    machine: Uuid,
    user: Uuid,
    worker: Uuid,
    repo: &str,
    target_ref: &str,
) -> Uuid {
    fleet_fixture(
        db, team, machine, user, worker, repo, target_ref, false, true,
    )
    .await
}

/// Like [`published_fleet`], but the candidate's artifact digest disagrees
/// with the attempt's receipt.
pub async fn malformed_fleet(
    db: &TestDb,
    team: Uuid,
    machine: Uuid,
    user: Uuid,
    worker: Uuid,
    repo: &str,
    target_ref: &str,
) -> Uuid {
    fleet_fixture(
        db, team, machine, user, worker, repo, target_ref, true, false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn fleet_fixture(
    db: &TestDb,
    team: Uuid,
    machine: Uuid,
    user: Uuid,
    worker: Uuid,
    repo: &str,
    target_ref: &str,
    published: bool,
    valid: bool,
) -> Uuid {
    let c = db.connect().await;
    let coordinator = Uuid::new_v4();
    let run = Uuid::new_v4();
    let item = Uuid::new_v4();
    let holder = Uuid::new_v4();
    let integration = Uuid::new_v4();
    c.execute("INSERT INTO threads (id,team_id,machine_id,started_by,title,model,profile_digest) VALUES ($1,$2,$3,$4,'coordinator','model','profile')", &[&coordinator,&team,&machine,&user]).await.unwrap();
    c.execute(
        "UPDATE threads SET parent_thread_id = $2, depth = 1 WHERE id = $1",
        &[&worker, &coordinator],
    )
    .await
    .unwrap();
    let task: i64 = c.query_one("INSERT INTO machine_tasks (machine_id,team_id,title,created_by_user) VALUES ($1,$2,'task',$3) RETURNING id", &[&machine,&team,&user]).await.unwrap().get(0);
    c.execute("INSERT INTO fleet_runs (id,coordinator,team_id,machine_id,started_by,repo,target_ref,verify,max_parallel,max_attempts,timeout_secs) VALUES ($1,$2,$3,$4,$5,$6,$7,'[\"true\"]'::jsonb,1,1,60)", &[&run,&coordinator,&team,&machine,&user,&repo,&target_ref]).await.unwrap();
    c.execute(
        "INSERT INTO fleet_items (id,run_id,task_id,paths) VALUES ($1,$2,$3,ARRAY['*'])",
        &[&item, &run, &task],
    )
    .await
    .unwrap();
    let receipt = serde_json::json!({"attempt":worker,"epoch":1,"manifest_sha256":"d".repeat(64),"bundle_sha256":"e".repeat(64)});
    c.execute("INSERT INTO fleet_attempts (id,item_id,epoch,holder,worker_thread,lease_expires_at,state,base_head,proposal_head,receipt) VALUES ($1,$2,1,$3,$1,now(),'integrated',repeat('a',40),repeat('b',40),$4)", &[&worker,&item,&holder,&receipt]).await.unwrap();
    c.execute(
        "UPDATE fleet_items SET active_attempt=$2,state='integrated' WHERE id=$1",
        &[&item, &worker],
    )
    .await
    .unwrap();
    let state = if published { "published" } else { "verified" };
    let verification = serde_json::json!({"status":0,"candidate":{"commit":"c".repeat(40),"parent":"a".repeat(40),"proposal":{"attempt":worker,"epoch":1,"base":"a".repeat(40),"head":"b".repeat(40)},"manifest_sha256":if valid { "d".repeat(64) } else { "f".repeat(64) },"bundle_sha256":"e".repeat(64)}});
    c.execute("INSERT INTO fleet_integrations (id,attempt_id,operation_id,generation,expected_head,candidate_head,state,verification,published_at) VALUES ($1,$2,$3,1,repeat('a',40),repeat('c',40),$4,$5,CASE WHEN $4='published' THEN now() ELSE NULL END)", &[&integration,&worker,&Uuid::new_v4(),&state,&verification]).await.unwrap();
    run
}

/// A team `acme` with an enrolled host and four people:
/// alice and bob are members, dave is a team admin, carol is not in the team.
pub struct World {
    pub db: TestDb,
    pub ca_public: String,
    _ca_dir: TempDir,
    pub control: Control<FakeRpc>,
    pub team: Team,
    pub alice: Principal,
    pub bob: Principal,
    pub bob_id: Uuid,
    pub carol: Principal,
    pub dave: Principal,
}

impl World {
    pub async fn new() -> World {
        let db = TestDb::new().await;
        let ca_dir = TempDir::new();
        let ca = hearth_control::sshca::SshCa::ensure(&ca_dir.0.join("user_ca")).unwrap();
        let ca_public = ca.public_key().to_string();
        let control = Control::new(db.pool.clone(), FakeRpc::new()).with_ssh_ca(ca);
        let admin = Principal::LocalAdmin;
        let team = control.create_team(&admin, "acme", "Acme").await.unwrap();
        control
            .enroll_host(
                &admin,
                &HostEnrollment {
                    name: "h1".into(),
                    ssh_user: "root".into(),
                    ssh_address: "127.0.0.1".into(),
                    ssh_port: 22,
                    ssh_host_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHostKeyForTests0123456789"
                        .into(),
                    region: "local".into(),
                    arch: "aarch64".into(),
                },
            )
            .await
            .unwrap();
        let alice_id = insert_user(&db.pool, "alice@test").await;
        let bob_id = insert_user(&db.pool, "bob@test").await;
        let carol_id = insert_user(&db.pool, "carol@test").await;
        let dave_id = insert_user(&db.pool, "dave@test").await;
        for (id, role) in [
            (alice_id, TeamRole::Member),
            (bob_id, TeamRole::Member),
            (dave_id, TeamRole::Admin),
        ] {
            control.add_member(&admin, "acme", id, role).await.unwrap();
        }
        control.rpc().clear();
        World {
            db,
            ca_public,
            _ca_dir: ca_dir,
            control,
            team,
            alice: user(alice_id),
            bob: user(bob_id),
            bob_id,
            carol: user(carol_id),
            dave: user(dave_id),
        }
    }

    pub async fn audit(&self) -> Vec<(String, String, Option<Uuid>)> {
        let client = self.db.connect().await;
        client
            .query(
                "SELECT action, outcome, actor_user_id FROM audit_events ORDER BY id",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1), r.get(2)))
            .collect()
    }
}

/// A fresh user key pair; returns the public key line.
pub fn user_key(dir: &TempDir, name: &str) -> String {
    let path = dir.0.join(name);
    let status = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", name, "-f"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success());
    std::fs::read_to_string(path.with_extension("pub"))
        .unwrap()
        .trim()
        .to_string()
}

/// `ssh-keygen -L` of a certificate line.
pub fn inspect_certificate(dir: &TempDir, certificate: &str) -> String {
    let path = dir.0.join("inspect-cert.pub");
    std::fs::write(&path, format!("{certificate}\n")).unwrap();
    let out = std::process::Command::new("ssh-keygen")
        .arg("-L")
        .arg("-f")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}
