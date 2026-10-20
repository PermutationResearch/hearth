mod common;
use common::{FakeRpc, World};
use hearth_control::{
    Error, Result,
    hostrpc::HostRpc,
    registry::Host,
    service::{Control, NewMachine},
};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
struct LostReply {
    inner: FakeRpc,
    op: &'static str,
    lost: AtomicBool,
}
impl HostRpc for LostReply {
    async fn call(&self, host: &Host, request: &Value) -> Result<Value> {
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
    let c = Control::new(
        w.db.pool.clone(),
        LostReply {
            inner: FakeRpc::new(),
            op: "create",
            lost: AtomicBool::new(false),
        },
    );
    let result = c.create_machine(&w.alice, "acme", &dev("kept")).await;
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
    let c = Control::new(
        w.db.pool.clone(),
        LostReply {
            inner: FakeRpc::new(),
            op: "clone",
            lost: AtomicBool::new(false),
        },
    );
    let source = c
        .create_machine(&w.alice, "acme", &dev("source"))
        .await
        .unwrap();
    assert!(
        c.clone_machine(&w.alice, "acme", "source", "kept")
            .await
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
