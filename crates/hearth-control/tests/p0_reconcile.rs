use crate::common;
use common::{FakeRpc, World};
use hearth_control::hostrpc::HostRpc;
use hearth_control::registry::Host;
use hearth_control::service::{Control, MachineResize, NewMachine};
use hearth_control::{Error, Result};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
struct LostReply {
    inner: FakeRpc,
    op: &'static str,
    lost: AtomicBool,
    lose_show: bool,
}
impl HostRpc for LostReply {
    async fn call(&self, host: &Host, request: &Value) -> Result<Value> {
        if self.lose_show && request["op"] == "show" && self.lost.load(Ordering::SeqCst) {
            return Err(Error::Host(
                "host is unreachable after the lost reply".into(),
            ));
        }
        let reply = self.inner.call(host, request).await?;
        if request["op"] == self.op && !self.lost.swap(true, Ordering::SeqCst) {
            return Err(Error::Host("lost reply after committed host work".into()));
        }
        Ok(reply)
    }
}
fn dev(name: &str) -> NewMachine {
    NewMachine {
        name: name.into(),
        image: "ubuntu".into(),
        vcpus: 2,
        mem_mib: 512,
        disk_gib: None,
        region: None,
    }
}
#[tokio::test]
async fn a_lost_create_reply_retains_the_only_resource_identity() {
    let w = World::new().await;
    w.db.pool.resize(1);
    let c = Control::new(
        w.db.pool.clone(),
        LostReply {
            inner: FakeRpc::new(),
            op: "create",
            lost: AtomicBool::new(false),
            lose_show: false,
        },
    );
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        c.create_machine(&w.alice, "acme", &dev("kept")),
    )
    .await
    .expect("create failure auditing must not need another connection");
    assert!(
        result.is_err(),
        "the interrupted request must remain visible as failed pending reconciliation"
    );
    let machines = c.list_machines(&w.alice, "acme").await.unwrap();
    assert_eq!(
        machines.len(),
        1,
        "a lost response must not orphan a successful host create"
    );
    assert_eq!(
        c.rpc().inner.host_machines(),
        vec![machines[0].host_machine_name.clone()]
    );
    assert!(
        c.create_machine(&w.alice, "acme", &dev("kept"))
            .await
            .is_err(),
        "retry cannot allocate a second identity"
    );
    w.db.drop_db().await;
}
#[tokio::test]
async fn a_lost_clone_reply_retains_the_clone_and_its_source_reference() {
    let w = World::new().await;
    w.db.pool.resize(1);
    let c = Control::new(
        w.db.pool.clone(),
        LostReply {
            inner: FakeRpc::new(),
            op: "clone",
            lost: AtomicBool::new(false),
            lose_show: false,
        },
    );
    let source = c
        .create_machine(&w.alice, "acme", &dev("source"))
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(
            Duration::from_secs(10),
            c.clone_machine(&w.alice, "acme", "source", "kept")
        )
        .await
        .expect("clone failure auditing must not need another connection")
        .is_err()
    );
    let machines = c.list_machines(&w.alice, "acme").await.unwrap();
    let clone = machines
        .iter()
        .find(|m| m.name == "kept")
        .expect("lost clone reply must retain registry identity");
    assert_eq!(clone.cloned_from, Some(source.id));
    assert!(
        c.rpc()
            .inner
            .host_machines()
            .contains(&clone.host_machine_name)
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn an_unreported_resize_never_refunds_growth_that_already_happened() {
    let w = World::new().await;
    let c = Control::new(
        w.db.pool.clone(),
        LostReply {
            inner: FakeRpc::new(),
            op: "resize",
            lost: AtomicBool::new(false),
            lose_show: true,
        },
    );
    let machine = c
        .create_machine(&w.alice, "acme", &dev("reserved"))
        .await
        .unwrap();
    assert!(
        c.resize_machine(
            &w.alice,
            "acme",
            "reserved",
            MachineResize {
                vcpus: Some(4),
                mem_mib: Some(1024),
                disk_gib: None,
            }
        )
        .await
        .is_err()
    );
    let physical = c
        .rpc()
        .inner
        .host()
        .show(&machine.host_machine_name)
        .unwrap();
    assert_eq!((physical.vcpus, physical.mem_mib), (4, 1024));
    let db = w.db.connect().await;
    let row = db
        .query_one(
            "SELECT vcpus,mem_mib FROM machines WHERE id=$1",
            &[&machine.id],
        )
        .await
        .unwrap();
    assert_eq!(
        (row.get::<_, i32>(0), row.get::<_, i32>(1)),
        (4, 1024),
        "unproven rollback must not admit capacity already occupied on the host"
    );
    let event: Value = db
        .query_one(
            "SELECT detail FROM audit_events WHERE machine_id=$1 AND outcome='failed'",
            &[&machine.id],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(event["reconciliation_required"], true);
    assert!(
        event["observation_error"].is_string(),
        "failed observation stays explicit"
    );
    drop(db);
    w.db.drop_db().await;
}

#[tokio::test]
async fn a_refused_failure_audit_cannot_commit_its_host_observation() {
    let w = World::new().await;
    let c = Control::new(
        w.db.pool.clone(),
        LostReply {
            inner: FakeRpc::new(),
            op: "create",
            lost: AtomicBool::new(false),
            lose_show: false,
        },
    );
    let db = w.db.connect().await;
    db.batch_execute("CREATE FUNCTION reject_failure_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.outcome='failed' THEN RAISE EXCEPTION 'injected failed-audit refusal'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_failure_audit BEFORE INSERT ON audit_events FOR EACH ROW EXECUTE FUNCTION reject_failure_audit();").await.unwrap();
    assert!(
        c.create_machine(&w.alice, "acme", &dev("uncertain"))
            .await
            .is_err()
    );
    let row = db
        .query_one(
            "SELECT state,host_machine_name FROM machines WHERE name='uncertain'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        row.get::<_, String>(0),
        "creating",
        "the unaudited report must roll back, not erase the reservation"
    );
    assert_eq!(
        c.rpc().inner.host_machines(),
        vec![row.get::<_, String>(1)],
        "host effects are not rolled back or repeated"
    );
    drop(db);
    w.db.drop_db().await;
}

#[tokio::test]
async fn a_refused_delete_audit_keeps_the_registry_identity_for_reconciliation() {
    let w = World::new().await;
    let machine = w
        .control
        .create_machine(&w.alice, "acme", &dev("kept"))
        .await
        .unwrap();
    let db = w.db.connect().await;
    db.batch_execute("CREATE FUNCTION reject_delete_audit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.action='machine.delete' AND NEW.outcome='ok' THEN RAISE EXCEPTION 'injected delete-audit refusal'; END IF; RETURN NEW; END $$; CREATE TRIGGER reject_delete_audit BEFORE INSERT ON audit_events FOR EACH ROW EXECUTE FUNCTION reject_delete_audit();").await.unwrap();
    assert!(
        w.control
            .delete_machine(&w.alice, "acme", "kept")
            .await
            .is_err()
    );
    let retained: i64 = db
        .query_one("SELECT count(*) FROM machines WHERE id=$1", &[&machine.id])
        .await
        .unwrap()
        .get(0);
    assert_eq!(retained, 1, "unaudited registry deletion must roll back");
    assert!(
        !w.control
            .rpc()
            .host_machines()
            .contains(&machine.host_machine_name),
        "the host effect already happened; the retained identity is not a claim that it was undone"
    );
    assert_eq!(
        w.control
            .rpc()
            .ops()
            .iter()
            .filter(|op| op.as_str() == "delete")
            .count(),
        1,
        "a database failure must not replay the destructive RPC"
    );
    db.batch_execute(
        "DROP TRIGGER reject_delete_audit ON audit_events; DROP FUNCTION reject_delete_audit()",
    )
    .await
    .unwrap();
    w.control
        .delete_machine(&w.alice, "acme", "kept")
        .await
        .expect("retry proves host absence after audit failure");
    assert!(
        w.control
            .show_machine(&w.alice, "acme", "kept")
            .await
            .is_err()
    );
    drop(db);
    w.db.drop_db().await;
}

#[tokio::test]
async fn a_lost_delete_reply_can_complete_after_fenced_host_absence() {
    let w = World::new().await;
    let c = Control::new(
        w.db.pool.clone(),
        LostReply {
            inner: FakeRpc::new(),
            op: "delete",
            lost: AtomicBool::new(false),
            lose_show: false,
        },
    );
    let machine = c
        .create_machine(&w.alice, "acme", &dev("gone"))
        .await
        .unwrap();
    c.delete_machine(&w.alice, "acme", "gone")
        .await
        .expect("confirmed fenced absence completes a lost delete reply");
    assert!(c.show_machine(&w.alice, "acme", "gone").await.is_err());
    assert!(
        !c.rpc()
            .inner
            .host_machines()
            .contains(&machine.host_machine_name)
    );
    assert!(
        c.rpc()
            .inner
            .ops()
            .iter()
            .any(|op| op == "retire_absent_machine")
    );
}

#[tokio::test]
async fn a_failed_delete_does_not_forget_partial_host_resources() {
    let w = World::new().await;
    let c = Control::new(
        w.db.pool.clone(),
        LostReply {
            inner: FakeRpc::new(),
            op: "delete",
            lost: AtomicBool::new(false),
            lose_show: false,
        },
    );
    let machine = c
        .create_machine(&w.alice, "acme", &dev("partial"))
        .await
        .unwrap();
    c.rpc()
        .inner
        .set_partial_resource(&machine.host_machine_name, true);
    assert!(c.delete_machine(&w.alice, "acme", "partial").await.is_err());
    assert_eq!(
        c.show_machine(&w.alice, "acme", "partial")
            .await
            .unwrap()
            .id,
        machine.id
    );
}

struct LostDeleteOffline {
    inner: FakeRpc,
    lost: AtomicBool,
}
impl HostRpc for LostDeleteOffline {
    async fn call(&self, host: &Host, request: &Value) -> Result<Value> {
        if self.lost.load(Ordering::SeqCst) {
            return Err(Error::Host("host unreachable".into()));
        }
        let reply = self.inner.call(host, request).await?;
        if request["op"] == "delete" {
            self.lost.store(true, Ordering::SeqCst);
            return Err(Error::Host("lost reply".into()));
        }
        Ok(reply)
    }
}

#[tokio::test]
async fn a_lost_delete_does_not_forget_an_unreachable_host() {
    let w = World::new().await;
    let c = Control::new(
        w.db.pool.clone(),
        LostDeleteOffline {
            inner: FakeRpc::new(),
            lost: AtomicBool::new(false),
        },
    );
    let machine = c
        .create_machine(&w.alice, "acme", &dev("unreachable"))
        .await
        .unwrap();
    assert!(
        c.delete_machine(&w.alice, "acme", "unreachable")
            .await
            .is_err()
    );
    assert_eq!(
        c.show_machine(&w.alice, "acme", "unreachable")
            .await
            .unwrap()
            .id,
        machine.id
    );
}
