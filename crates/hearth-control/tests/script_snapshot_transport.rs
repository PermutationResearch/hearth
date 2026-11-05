mod common;

use hearth_control::{
    Error, Result,
    hostrpc::{HostRpc, script_snapshot},
    registry,
};
use hearth_host::{
    host::{Host, HostConfig},
    rpc,
    sys::FakeSys,
};
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use uuid::Uuid;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hearth-script-transport-{}", Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(fs::canonicalize(path).unwrap())
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct LocalHost(Mutex<Host<FakeSys>>);
struct InvalidInventory;
struct RealZfsRelay {
    address: std::net::SocketAddr,
    lose_removal_reply: std::sync::atomic::AtomicBool,
}
impl HostRpc for RealZfsRelay {
    async fn call(&self, _: &registry::Host, request: &Value) -> Result<Value> {
        let result = common::FakeRpc::snapshot_relay_call(self.address, request).await?;
        if request["op"] == "script_snapshot_remove_fenced"
            && self.lose_removal_reply.swap(false, Ordering::SeqCst)
        {
            return Err(Error::Host("injected lost removal reply".into()));
        }
        Ok(result)
    }
}
impl HostRpc for InvalidInventory {
    async fn call(&self, _: &registry::Host, request: &Value) -> Result<Value> {
        assert_eq!(request["op"], "script_snapshot_inventory");
        Ok(serde_json::json!({"digests":["a".repeat(64), "a".repeat(64)],"next":null}))
    }
}
impl HostRpc for LocalHost {
    async fn call(&self, _: &registry::Host, request: &Value) -> Result<Value> {
        let host = self.0.lock().unwrap();
        let reply: Value =
            serde_json::from_str(&rpc::handle_json(&host, &request.to_string())).unwrap();
        if reply["ok"] == true {
            Ok(reply["result"].clone())
        } else {
            Err(Error::Host(
                reply["error"].as_str().unwrap_or("host error").into(),
            ))
        }
    }
}

struct CountingHost<'a> {
    inner: &'a LocalHost,
    legacy: bool,
    read_error: Option<&'static str>,
    reads: AtomicUsize,
}

struct LostReplyHost<'a> {
    inner: &'a LocalHost,
    operation: &'static str,
    losses: AtomicUsize,
    attempts: AtomicUsize,
}
impl HostRpc for LostReplyHost<'_> {
    async fn call(&self, host: &registry::Host, request: &Value) -> Result<Value> {
        let result = self.inner.call(host, request).await?;
        if request["op"] == self.operation {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            if self
                .losses
                .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                .is_ok()
            {
                return Err(Error::Host("injected lost reply".into()));
            }
        }
        Ok(result)
    }
}
impl HostRpc for CountingHost<'_> {
    async fn call(&self, host: &registry::Host, request: &Value) -> Result<Value> {
        if request["op"] == "script_snapshot_read" {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if let Some(error) = self.read_error {
                return Err(Error::Host(error.into()));
            }
            if self.legacy && request["limit"].as_u64().unwrap() > 32 * 1024 {
                return Err(Error::Host("invalid snapshot read limit".into()));
            }
        }
        self.inner.call(host, request).await
    }
}
fn fixture() -> (Temp, LocalHost, registry::Host) {
    let tmp = Temp::new();
    let root = tmp.0.join("state");
    let dir = root.join("script-snapshots");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let service = Host::new(
        HostConfig {
            root,
            pool: "tank".into(),
            firecracker: "firecracker".into(),
            boot_timeout: Duration::from_secs(5),
            stop_timeout: Duration::from_secs(2),
        },
        FakeSys::new(),
    )
    .with_script_snapshots();
    let service = service.with_script_snapshot_removal();
    service
        .sys()
        .set_output("id -u", &format!("{}\n", fs::metadata(&dir).unwrap().uid()));
    service.sys().set_output(
        "zfs list -H -o name,type,mountpoint tank/script-snapshots",
        &format!("tank/script-snapshots\tfilesystem\t{}\n", dir.display()),
    );
    service.sys().set_output(
        "zfs get -H -o value sync tank/script-snapshots",
        "standard\n",
    );
    service.sys().set_output(
        &format!("findmnt -n -T {} -o SOURCE,FSTYPE", dir.display()),
        "tank/script-snapshots zfs\n",
    );
    let host = registry::Host {
        id: Uuid::new_v4(),
        name: "fixture".into(),
        ssh_user: "root".into(),
        ssh_address: "localhost".into(),
        ssh_port: 22,
        ssh_host_key: "fixture".into(),
        region: "test".into(),
        arch: "aarch64".into(),
    };
    (tmp, LocalHost(Mutex::new(service)), host)
}

#[tokio::test]
async fn collector_recovers_a_lost_removal_reply_before_scanning() {
    let db = common::TestDb::new().await;
    let client = db.connect().await;
    let (_tmp, inner, host) = fixture();
    client.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,$2,$3,$4,$5,$6,$7,$8)", &[&host.id, &host.name, &host.ssh_user, &host.ssh_address, &host.ssh_port, &host.ssh_host_key, &host.region, &host.arch]).await.unwrap();
    client
        .query_one("SELECT activate_script_snapshot_fence()", &[])
        .await
        .unwrap();
    let bytes = b"orphan that may be published again";
    let reference = script_snapshot::publish(&inner, &host, bytes)
        .await
        .unwrap();
    let losing = LostReplyHost {
        inner: &inner,
        operation: "script_snapshot_remove_fenced",
        losses: AtomicUsize::new(1),
        attempts: AtomicUsize::new(0),
    };
    assert!(
        hearth_control::hostrpc::script_collection::collect_page(&db.pool, &losing, &host, None, 8)
            .await
            .is_err()
    );
    let row = client
        .query_one(
            "SELECT id FROM script_snapshot_deletions WHERE host_id=$1 AND sha256=$2",
            &[&host.id, &reference.sha256],
        )
        .await
        .unwrap();
    let generation: i64 = row.get(0);
    assert!(
        script_snapshot::load(&inner, &host, &reference)
            .await
            .is_err()
    );
    hearth_control::hostrpc::script_collection::collect_page(&db.pool, &inner, &host, None, 8)
        .await
        .unwrap();
    assert!(
        client
            .query_opt(
                "SELECT id FROM script_snapshot_deletions WHERE id=$1",
                &[&generation]
            )
            .await
            .unwrap()
            .is_none()
    );
    script_snapshot::publish(&inner, &host, bytes)
        .await
        .unwrap();
    inner.call(&host, &serde_json::json!({"op":"script_snapshot_remove_fenced","sha256":reference.sha256,"generation":generation})).await.unwrap();
    assert_eq!(
        script_snapshot::load(&inner, &host, &reference)
            .await
            .unwrap(),
        bytes
    );
}

#[tokio::test]
async fn collector_requires_the_rollout_fence_even_with_an_empty_store() {
    let db = common::TestDb::new().await;
    let (_tmp, inner, host) = fixture();
    let result =
        hearth_control::hostrpc::script_collection::collect_page(&db.pool, &inner, &host, None, 8)
            .await;
    assert!(
        result.is_err(),
        "a successful empty scan must not disguise an inactive rollout fence"
    );
}

#[tokio::test]
async fn collector_rejects_invalid_host_inventory() {
    let db = common::TestDb::new().await;
    let (_tmp, _inner, host) = fixture();
    let client = db.connect().await;
    client.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,$2,$3,$4,$5,$6,$7,$8)", &[&host.id, &host.name, &host.ssh_user, &host.ssh_address, &host.ssh_port, &host.ssh_host_key, &host.region, &host.arch]).await.unwrap();
    client
        .query_one("SELECT activate_script_snapshot_fence()", &[])
        .await
        .unwrap();
    let result = hearth_control::hostrpc::script_collection::collect_page(
        &db.pool,
        &InvalidInventory,
        &host,
        None,
        8,
    )
    .await;
    assert!(
        result.is_err(),
        "duplicate digests must be rejected before deletion"
    );
}

#[tokio::test]
async fn collector_reports_when_more_interrupted_deletions_remain() {
    let db = common::TestDb::new().await;
    let client = db.connect().await;
    let (_tmp, inner, host) = fixture();
    client.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,$2,$3,$4,$5,$6,$7,$8)", &[&host.id, &host.name, &host.ssh_user, &host.ssh_address, &host.ssh_port, &host.ssh_host_key, &host.region, &host.arch]).await.unwrap();
    client
        .query_one("SELECT activate_script_snapshot_fence()", &[])
        .await
        .unwrap();
    for digit in ["1", "2", "3"] {
        let hash = digit.repeat(64);
        client
            .query_one(
                "SELECT reserve_script_snapshot_deletion($1,$2)",
                &[&host.id, &hash],
            )
            .await
            .unwrap();
    }
    let first =
        hearth_control::hostrpc::script_collection::collect_page(&db.pool, &inner, &host, None, 2)
            .await
            .unwrap();
    assert!(
        first.pending_more,
        "the operator must know recovery is incomplete"
    );
    let second =
        hearth_control::hostrpc::script_collection::collect_page(&db.pool, &inner, &host, None, 2)
            .await
            .unwrap();
    assert!(!second.pending_more);
    let count: i64 = client
        .query_one("SELECT count(*) FROM script_snapshot_deletions", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(count, 0);
}

#[tokio::test]
async fn collector_preserves_a_journaled_snapshot_and_removes_an_orphan() {
    let db = common::TestDb::new().await;
    let client = db.connect().await;
    let (_tmp, inner, host) = fixture();
    let (person, team, machine, thread) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    client.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,unix_name,unix_uid) VALUES($1,'test','person','alice',2000)", &[&person]).await.unwrap();
    client
        .execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'acme','Acme')",
            &[&team],
        )
        .await
        .unwrap();
    client.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,$2,$3,$4,$5,$6,$7,$8)", &[&host.id, &host.name, &host.ssh_user, &host.ssh_address, &host.ssh_port, &host.ssh_host_key, &host.region, &host.arch]).await.unwrap();
    client.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-0123456789ab','ubuntu',1,512,'stopped')", &[&machine, &team, &host.id]).await.unwrap();
    client.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest) VALUES($1,$2,$3,$4,'test','chat','fixture')", &[&thread, &team, &machine, &person]).await.unwrap();
    client
        .execute(
            "INSERT INTO machine_event_counters(machine_id,seq) VALUES($1,1)",
            &[&machine],
        )
        .await
        .unwrap();
    let kept = script_snapshot::publish(&inner, &host, b"journaled bytes")
        .await
        .unwrap();
    let orphan = script_snapshot::publish(&inner, &host, b"unreferenced bytes")
        .await
        .unwrap();
    let payload = serde_json::json!({"host":host.id,"sha256":kept.sha256,"store_key":kept.sha256});
    client.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,1,$2,1,'system','script.snapshot.published',$3)", &[&thread, &machine, &payload]).await.unwrap();
    client
        .query_one("SELECT activate_script_snapshot_fence()", &[])
        .await
        .unwrap();
    let page =
        hearth_control::hostrpc::script_collection::collect_page(&db.pool, &inner, &host, None, 8)
            .await
            .unwrap();
    assert_eq!(page.examined, 2);
    assert_eq!(page.removed, 1);
    assert_eq!(
        script_snapshot::load(&inner, &host, &kept).await.unwrap(),
        b"journaled bytes"
    );
    assert!(script_snapshot::load(&inner, &host, &orphan).await.is_err());
}

#[tokio::test]
#[ignore = "requires an isolated real-ZFS guest relay and PostgreSQL"]
async fn collector_recovers_lost_reply_on_real_zfs() {
    let address: std::net::SocketAddr = std::env::var("HEARTH_REAL_ZFS_FIXTURE_ADDR")
        .expect("set disposable loopback relay")
        .parse()
        .unwrap();
    assert!(address.ip().is_loopback());
    let db = common::TestDb::new().await;
    let client = db.connect().await;
    let (_tmp, _unused, host) = fixture();
    let (person, team, machine, thread) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    client.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,unix_name,unix_uid) VALUES($1,'test','person','alice',2000)", &[&person]).await.unwrap();
    client
        .execute(
            "INSERT INTO teams(id,slug,name) VALUES($1,'acme','Acme')",
            &[&team],
        )
        .await
        .unwrap();
    client.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,$2,$3,$4,$5,$6,$7,$8)", &[&host.id, &host.name, &host.ssh_user, &host.ssh_address, &host.ssh_port, &host.ssh_host_key, &host.region, &host.arch]).await.unwrap();
    client.execute("INSERT INTO machines(id,team_id,name,host_id,host_machine_name,image,vcpus,mem_mib,state) VALUES($1,$2,'dev',$3,'m-0123456789ab','ubuntu',1,512,'stopped')", &[&machine, &team, &host.id]).await.unwrap();
    client.execute("INSERT INTO threads(id,team_id,machine_id,started_by,title,model,profile_digest) VALUES($1,$2,$3,$4,'test','chat','fixture')", &[&thread, &team, &machine, &person]).await.unwrap();
    client
        .execute(
            "INSERT INTO machine_event_counters(machine_id,seq) VALUES($1,1)",
            &[&machine],
        )
        .await
        .unwrap();
    let rpc = RealZfsRelay {
        address,
        lose_removal_reply: std::sync::atomic::AtomicBool::new(true),
    };
    let before = rpc
        .call(&host, &serde_json::json!({"op":"stats"}))
        .await
        .unwrap();
    let kept = script_snapshot::publish(&rpc, &host, b"journaled real zfs snapshot")
        .await
        .unwrap();
    let orphan = script_snapshot::publish(&rpc, &host, b"unreferenced real zfs snapshot")
        .await
        .unwrap();
    let payload = serde_json::json!({"host":host.id,"sha256":kept.sha256,"store_key":kept.sha256});
    client.execute("INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload) VALUES($1,1,$2,1,'system','script.snapshot.published',$3)", &[&thread, &machine, &payload]).await.unwrap();
    client
        .query_one("SELECT activate_script_snapshot_fence()", &[])
        .await
        .unwrap();
    let control = hearth_control::service::Control::new(db.pool.clone(), rpc);
    let first = control
        .collect_script_snapshots(
            &hearth_control::principal::Principal::LocalAdmin,
            &host.name,
            None,
            8,
        )
        .await;
    assert!(first.is_err(), "the host removal response should be lost");
    let failed: i64 = client.query_one("SELECT count(*) FROM audit_events WHERE action='host.script_snapshot.collect' AND outcome='failed' AND detail->>'phase'='failed'", &[]).await.unwrap().get(0);
    assert_eq!(failed, 1);
    let generation: i64 = client
        .query_one(
            "SELECT id FROM script_snapshot_deletions WHERE host_id=$1 AND sha256=$2",
            &[&host.id, &orphan.sha256],
        )
        .await
        .unwrap()
        .get(0);
    let recovered = control
        .collect_script_snapshots(
            &hearth_control::principal::Principal::LocalAdmin,
            &host.name,
            None,
            8,
        )
        .await
        .unwrap();
    assert_eq!(recovered.removed, 1);
    let completed: i64 = client.query_one("SELECT count(*) FROM audit_events WHERE action='host.script_snapshot.collect' AND outcome='ok' AND detail->>'phase'='completed'", &[]).await.unwrap().get(0);
    assert_eq!(completed, 1);
    let rpc = control.rpc();
    assert_eq!(
        script_snapshot::load(rpc, &host, &kept).await.unwrap(),
        b"journaled real zfs snapshot"
    );
    assert!(script_snapshot::load(rpc, &host, &orphan).await.is_err());
    script_snapshot::publish(rpc, &host, b"unreferenced real zfs snapshot")
        .await
        .unwrap();
    rpc.call(&host, &serde_json::json!({"op":"script_snapshot_remove_fenced", "sha256":orphan.sha256, "generation":generation})).await.unwrap();
    assert_eq!(
        script_snapshot::load(rpc, &host, &orphan).await.unwrap(),
        b"unreferenced real zfs snapshot"
    );
    let after = rpc
        .call(&host, &serde_json::json!({"op":"stats"}))
        .await
        .unwrap();
    assert!(after["inventory"].as_u64().unwrap() >= before["inventory"].as_u64().unwrap() + 2);
    assert!(after["remove"].as_u64().unwrap() >= before["remove"].as_u64().unwrap() + 3);
}

#[tokio::test]
async fn operator_collection_requires_local_admin_and_records_attempt_and_result() {
    use hearth_control::{principal::Principal, service::Control};
    let db = common::TestDb::new().await;
    let client = db.connect().await;
    let (_tmp, inner, host) = fixture();
    let person = Uuid::new_v4();
    client.execute("INSERT INTO users(id,oidc_issuer,oidc_subject,unix_name,unix_uid) VALUES($1,'test','person','alice',2000)", &[&person]).await.unwrap();
    client.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,$2,$3,$4,$5,$6,$7,$8)", &[&host.id, &host.name, &host.ssh_user, &host.ssh_address, &host.ssh_port, &host.ssh_host_key, &host.region, &host.arch]).await.unwrap();
    client
        .query_one("SELECT activate_script_snapshot_fence()", &[])
        .await
        .unwrap();
    let snapshot = script_snapshot::publish(&inner, &host, b"unreferenced")
        .await
        .unwrap();
    let control = Control::new(db.pool.clone(), inner);
    let user = Principal::User {
        id: person,
        instance_admin: true,
    };
    assert!(
        control
            .collect_script_snapshots(&user, &host.name, None, 8)
            .await
            .is_err()
    );
    assert_eq!(
        script_snapshot::load(control.rpc(), &host, &snapshot)
            .await
            .unwrap(),
        b"unreferenced"
    );
    let page = control
        .collect_script_snapshots(&Principal::LocalAdmin, &host.name, None, 8)
        .await
        .unwrap();
    assert_eq!(page.removed, 1);
    let events = client.query("SELECT outcome,detail->>'phase' FROM audit_events WHERE action='host.script_snapshot.collect' ORDER BY id", &[]).await.unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].get::<_, String>(0), "denied");
    assert_eq!(
        events[1].get::<_, Option<String>>(1).as_deref(),
        Some("started")
    );
    assert_eq!(
        events[2].get::<_, Option<String>>(1).as_deref(),
        Some("completed")
    );
}

#[tokio::test]
async fn operator_collection_stops_before_host_io_when_attempt_cannot_be_audited() {
    use hearth_control::{principal::Principal, service::Control};
    let db = common::TestDb::new().await;
    let client = db.connect().await;
    let (_tmp, inner, host) = fixture();
    client.execute("INSERT INTO hosts(id,name,ssh_user,ssh_address,ssh_port,ssh_host_key,region,arch) VALUES($1,$2,$3,$4,$5,$6,$7,$8)", &[&host.id, &host.name, &host.ssh_user, &host.ssh_address, &host.ssh_port, &host.ssh_host_key, &host.region, &host.arch]).await.unwrap();
    client
        .query_one("SELECT activate_script_snapshot_fence()", &[])
        .await
        .unwrap();
    let snapshot = script_snapshot::publish(&inner, &host, b"must remain")
        .await
        .unwrap();
    client.batch_execute("CREATE FUNCTION reject_collection_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_collection_audit BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.action='host.script_snapshot.collect') EXECUTE FUNCTION reject_collection_audit()").await.unwrap();
    let control = Control::new(db.pool.clone(), inner);
    assert!(
        control
            .collect_script_snapshots(&Principal::LocalAdmin, &host.name, None, 8)
            .await
            .is_err()
    );
    assert_eq!(
        script_snapshot::load(control.rpc(), &host, &snapshot)
            .await
            .unwrap(),
        b"must remain"
    );
}

#[tokio::test]
async fn publication_recovers_lost_append_and_finish_replies() {
    for operation in ["script_snapshot_append", "script_snapshot_finish"] {
        let (_tmp, inner, host) = fixture();
        let rpc = LostReplyHost {
            inner: &inner,
            operation,
            losses: AtomicUsize::new(1),
            attempts: AtomicUsize::new(0),
        };
        let bytes = b"a durable snapshot";
        let reference = script_snapshot::publish(&rpc, &host, bytes).await.unwrap();
        assert_eq!(rpc.attempts.load(Ordering::SeqCst), 2, "{operation}");
        assert_eq!(
            script_snapshot::load(&rpc, &host, &reference)
                .await
                .unwrap(),
            bytes
        );
    }
}

#[tokio::test]
async fn publication_stops_after_one_retry_when_replies_remain_lost() {
    let (_tmp, inner, host) = fixture();
    let rpc = LostReplyHost {
        inner: &inner,
        operation: "script_snapshot_finish",
        losses: AtomicUsize::new(2),
        attempts: AtomicUsize::new(0),
    };
    assert!(
        script_snapshot::publish(&rpc, &host, b"a durable snapshot")
            .await
            .is_err()
    );
    assert_eq!(rpc.attempts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn publishes_and_loads_multi_chunk_snapshot_from_the_host() {
    let (_tmp, rpc, host) = fixture();
    let bytes: Vec<u8> = (0..100_000).map(|i| (i % 251) as u8).collect();
    let reference = script_snapshot::publish(&rpc, &host, &bytes).await.unwrap();
    assert_eq!(reference.host, host.id);
    assert_eq!(reference.bytes, bytes.len() as u64);
    assert_eq!(
        script_snapshot::load(&rpc, &host, &reference)
            .await
            .unwrap(),
        bytes
    );
    assert_eq!(
        script_snapshot::publish(&rpc, &host, &bytes).await.unwrap(),
        reference
    );
}

#[tokio::test]
async fn large_snapshot_load_uses_bounded_one_mib_reads() {
    let (tmp, rpc, host) = fixture();
    let bytes = vec![42; 2 * 1024 * 1024 + 123];
    let reference = script_snapshot::publish(&rpc, &host, &bytes).await.unwrap();
    let counting = CountingHost {
        inner: &rpc,
        legacy: false,
        read_error: None,
        reads: AtomicUsize::new(0),
    };
    assert_eq!(
        script_snapshot::load(&counting, &host, &reference)
            .await
            .unwrap(),
        bytes
    );
    assert_eq!(counting.reads.load(Ordering::SeqCst), 3);
    let mut corrupt = bytes.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    fs::write(
        tmp.0.join("state/script-snapshots").join(&reference.sha256),
        corrupt,
    )
    .unwrap();
    assert!(
        script_snapshot::load(&counting, &host, &reference)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn snapshot_load_falls_back_for_legacy_host_limit() {
    let (_tmp, rpc, host) = fixture();
    let bytes = vec![42; 100_000];
    let reference = script_snapshot::publish(&rpc, &host, &bytes).await.unwrap();
    let counting = CountingHost {
        inner: &rpc,
        legacy: true,
        read_error: None,
        reads: AtomicUsize::new(0),
    };
    assert_eq!(
        script_snapshot::load(&counting, &host, &reference)
            .await
            .unwrap(),
        bytes
    );
    assert_eq!(counting.reads.load(Ordering::SeqCst), 5);
}

#[tokio::test]
async fn snapshot_load_does_not_retry_other_host_failures() {
    let (_tmp, rpc, host) = fixture();
    let bytes = vec![42; 100_000];
    let reference = script_snapshot::publish(&rpc, &host, &bytes).await.unwrap();
    let counting = CountingHost {
        inner: &rpc,
        legacy: false,
        read_error: Some("storage unavailable"),
        reads: AtomicUsize::new(0),
    };
    assert!(
        matches!(script_snapshot::load(&counting, &host, &reference).await, Err(Error::Host(message)) if message == "storage unavailable")
    );
    assert_eq!(counting.reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn refuses_a_corrupt_blob_and_a_reference_to_another_host() {
    let (tmp, rpc, host) = fixture();
    let reference = script_snapshot::publish(&rpc, &host, b"original")
        .await
        .unwrap();
    fs::write(
        tmp.0.join("state/script-snapshots").join(&reference.sha256),
        b"modified",
    )
    .unwrap();
    assert!(
        script_snapshot::load(&rpc, &host, &reference)
            .await
            .is_err()
    );
    let mut other = reference;
    other.host = Uuid::new_v4();
    assert!(script_snapshot::load(&rpc, &host, &other).await.is_err());
}
