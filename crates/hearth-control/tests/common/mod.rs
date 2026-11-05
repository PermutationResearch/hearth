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
use tokio_postgres::NoTls;
use uuid::Uuid;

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
        admin
            .batch_execute(&format!("CREATE DATABASE {name}"))
            .await
            .unwrap();
        let url = format!("{admin_url} dbname={name}");
        let mut client = Self::connect_url(&url).await;
        db::migrate_with(&mut client, migrations)
            .await
            .expect("migrate");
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

#[derive(Clone)]
struct SnapshotSshFixture {
    rpc: hearth_control::hostrpc::SshHostRpc,
    address: std::net::SocketAddr,
    host_key: String,
}

pub struct FakeRpc {
    host: Mutex<Host<FakeSys>>,
    calls: Mutex<Vec<Value>>,
    fail_next: Mutex<Option<String>>,
    lost_snapshot_reply: Mutex<Option<String>>,
    snapshot_pause: Mutex<Option<std::sync::Arc<SnapshotPause>>>,
    reply_next: Mutex<Option<Value>>,
    /// Replies for the calls after `reply_next`, in order.
    replies_after: Mutex<std::collections::VecDeque<Value>>,
    /// Ops that fail with this message, every time.
    fail_ops: Mutex<std::collections::BTreeMap<String, String>>,
    partial_resources: Mutex<std::collections::BTreeSet<String>>,
    start_reply: Mutex<Option<std::result::Result<Value, String>>>,
    /// Where `connect` (the host's vsock relay) leads, when set.
    relay_to: Mutex<Option<std::net::SocketAddr>>,
    /// Optional disposable guest for real-ZFS snapshot RPCs in qualification tests.
    snapshot_relay_to: Mutex<Option<std::net::SocketAddr>>,
    snapshot_ssh: Mutex<Option<SnapshotSshFixture>>,
    /// Called with each new disk's host name (create, clone, trial clone).
    on_made: Mutex<Option<MadeHook>>,
    _dir: TempDir,
}

#[derive(Default)]
pub struct SnapshotPause {
    pub reached: tokio::sync::Notify,
    pub release: tokio::sync::Notify,
}

impl FakeRpc {
    pub fn ssh_script_snapshots_to(
        &self,
        address: std::net::SocketAddr,
        key: PathBuf,
        known_hosts_dir: PathBuf,
        host_key: String,
    ) {
        assert!(address.ip().is_loopback());
        *self.snapshot_ssh.lock().unwrap() = Some(SnapshotSshFixture {
            rpc: hearth_control::hostrpc::SshHostRpc {
                key,
                known_hosts_dir,
                timeout: Duration::from_secs(30),
            },
            address,
            host_key,
        });
    }

    pub fn relay_script_snapshots_to(&self, address: std::net::SocketAddr) {
        assert!(address.ip().is_loopback());
        *self.snapshot_relay_to.lock().unwrap() = Some(address);
    }

    pub async fn snapshot_relay_call(
        address: std::net::SocketAddr,
        request: &Value,
    ) -> Result<Value> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        tokio::time::timeout(Duration::from_secs(30), async {
            let mut stream = tokio::net::TcpStream::connect(address)
                .await
                .map_err(|e| Error::Host(e.to_string()))?;
            stream
                .write_all(request.to_string().as_bytes())
                .await
                .map_err(|e| Error::Host(e.to_string()))?;
            stream
                .shutdown()
                .await
                .map_err(|e| Error::Host(e.to_string()))?;
            let mut reply = Vec::new();
            stream
                .take(1024 * 1024)
                .read_to_end(&mut reply)
                .await
                .map_err(|e| Error::Host(e.to_string()))?;
            let reply = std::str::from_utf8(&reply).map_err(|e| Error::Host(e.to_string()))?;
            parse_reply(reply)
        })
        .await
        .map_err(|_| Error::Host("snapshot relay timed out".into()))?
    }

    /// Whether the fixture host actually published a content-addressed script blob.
    pub fn has_published_script_snapshot(&self) -> bool {
        let host = self.host.lock().unwrap();
        let directory = host.layout().root().join("script-snapshots");
        std::fs::read_dir(directory).unwrap().any(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                return false;
            };
            name.len() == 64 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    }

    /// Simulate a validly encoded but damaged stored snapshot.
    pub fn corrupt_script_snapshot(&self, hash: &str) {
        let host = self.host.lock().unwrap();
        let path = host.layout().root().join("script-snapshots").join(hash);
        let original = std::fs::read(&path).unwrap();
        let mut snapshot: Value = serde_json::from_slice(&original).unwrap();
        let fuel = snapshot["machine"]["fuel"].as_u64().unwrap();
        snapshot["machine"]["fuel"] = serde_json::json!(fuel ^ 1);
        let damaged = serde_json::to_vec(&snapshot).unwrap();
        assert_eq!(
            damaged.len(),
            original.len(),
            "fixture must isolate digest checking"
        );
        std::fs::write(path, damaged).unwrap();
    }

    /// Make the snapshot directory fail the host's private-directory check.
    pub fn make_script_snapshots_unavailable(&self) {
        use std::os::unix::fs::PermissionsExt;
        let host = self.host.lock().unwrap();
        let directory = host.layout().root().join("script-snapshots");
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Give a fixture an isolated directory behind the real host RPC methods.
    pub fn enable_script_snapshots(&self) {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let mut host = self.host.lock().unwrap();
        let directory = std::fs::canonicalize(host.layout().root())
            .unwrap()
            .join("script-snapshots");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        host.sys().set_output(
            "id -u",
            &format!("{}\n", std::fs::metadata(&directory).unwrap().uid()),
        );
        host.sys().set_output(
            "zfs list -H -o name,type,mountpoint tank/script-snapshots",
            &format!(
                "tank/script-snapshots\tfilesystem\t{}\n",
                directory.display()
            ),
        );
        host.sys().set_output(
            "zfs get -H -o value sync tank/script-snapshots",
            "standard\n",
        );
        host.sys().set_output(
            &format!("findmnt -n -T {} -o SOURCE,FSTYPE", directory.display()),
            "tank/script-snapshots zfs\n",
        );
        host.enable_script_snapshots();
    }

    /// Fixture-only access for a replacement process sharing snapshot bytes.
    pub fn script_snapshot_dir(&self) -> PathBuf {
        self.host
            .lock()
            .unwrap()
            .layout()
            .root()
            .join("script-snapshots")
    }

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
            lost_snapshot_reply: Mutex::new(None),
            snapshot_pause: Mutex::new(None),
            reply_next: Mutex::new(None),
            replies_after: Mutex::new(Default::default()),
            fail_ops: Mutex::new(Default::default()),
            partial_resources: Mutex::new(Default::default()),
            start_reply: Mutex::new(None),
            relay_to: Mutex::new(None),
            snapshot_relay_to: Mutex::new(None),
            snapshot_ssh: Mutex::new(None),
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

    pub fn fail_next(&self, error: &str) {
        *self.fail_next.lock().unwrap() = Some(error.to_string());
    }

    /// Drop one successful snapshot RPC reply after the host has performed it.
    pub fn lose_snapshot_reply(&self, operation: &str) {
        *self.lost_snapshot_reply.lock().unwrap() = Some(operation.into());
    }

    pub fn pause_snapshot_finish(&self, pause: std::sync::Arc<SnapshotPause>) {
        *self.snapshot_pause.lock().unwrap() = Some(pause);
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

    async fn call(&self, host: &registry::Host, request: &Value) -> Result<Value> {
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
        if matches!(
            request["op"].as_str(),
            Some("script_snapshot_append" | "script_snapshot_finish" | "script_snapshot_read")
        ) {
            let snapshot_ssh = self.snapshot_ssh.lock().unwrap().clone();
            if let Some(snapshot_ssh) = snapshot_ssh {
                let mut target = host.clone();
                target.ssh_user = "root".into();
                target.ssh_address = snapshot_ssh.address.ip().to_string();
                target.ssh_port = i32::from(snapshot_ssh.address.port());
                target.ssh_host_key = snapshot_ssh.host_key;
                return snapshot_ssh.rpc.call(&target, request).await;
            }
            let snapshot_relay = *self.snapshot_relay_to.lock().unwrap();
            if let Some(address) = snapshot_relay {
                return Self::snapshot_relay_call(address, request).await;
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
        let result = parse_reply(&reply);
        let pause = if request["op"] == "script_snapshot_finish" && result.is_ok() {
            self.snapshot_pause.lock().unwrap().take()
        } else {
            None
        };
        if let Some(pause) = pause {
            pause.reached.notify_one();
            pause.release.notified().await;
        }
        let mut lost = self.lost_snapshot_reply.lock().unwrap();
        if result.is_ok() && lost.as_deref() == request["op"].as_str() {
            *lost = None;
            return Err(Error::Host("injected lost snapshot reply".into()));
        }
        result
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
    }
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
