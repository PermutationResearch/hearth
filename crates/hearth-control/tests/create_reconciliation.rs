//! Creation/reconciliation races over real PostgreSQL and a simulated host RPC.
use crate::common;

use common::{FakeRpc, World};
use hearth_control::hostrpc::HostRpc;
use hearth_control::registry::Host;
use hearth_control::service::{Control, NewMachine};
use hearth_control::{Error, Result};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

fn spec(name: &str) -> NewMachine {
    NewMachine {
        name: name.into(),
        image: "ubuntu".into(),
        vcpus: 1,
        mem_mib: 256,
        disk_gib: None,
        region: None,
    }
}

struct HeldCreate {
    op: &'static str,
    host: FakeRpc,
    entered: Arc<Notify>,
    release: Arc<Notify>,
}
impl HostRpc for HeldCreate {
    async fn call(&self, host: &Host, request: &Value) -> Result<Value> {
        if request["op"] == self.op {
            self.entered.notify_one();
            self.release.notified().await;
        }
        self.host.call(host, request).await
    }
}

#[tokio::test]
async fn reconciler_cannot_retire_an_active_create() {
    let w = World::new().await;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let c = Arc::new(Control::new(
        w.db.pool.clone(),
        HeldCreate {
            op: "create",
            host: FakeRpc::new(),
            entered: entered.clone(),
            release: release.clone(),
        },
    ));
    let creator = {
        let c = c.clone();
        let who = w.alice.clone();
        tokio::spawn(async move { c.create_machine(&who, "acme", &spec("held")).await })
    };
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("create reached host boundary");
    let status = c.creation_recovery(&w.alice, "acme", "held").await.unwrap();
    assert_eq!(status["status"], "in_progress");
    assert!(c.reconcile_creating_machines().await.unwrap().is_empty());
    assert!(
        !c.rpc()
            .host
            .ops()
            .iter()
            .any(|op| op == "retire_absent_machine"),
        "a live creator owns the reservation"
    );
    release.notify_one();
    let made = tokio::time::timeout(Duration::from_secs(5), creator)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(made.state, "stopped");
    assert!(
        c.rpc()
            .host
            .host_machines()
            .contains(&made.host_machine_name)
    );
}

struct DelayedReply {
    host: Arc<FakeRpc>,
    release: Arc<Notify>,
    pending: Mutex<Option<JoinHandle<Result<Value>>>>,
    offline: AtomicBool,
}
impl HostRpc for DelayedReply {
    async fn call(&self, host: &Host, request: &Value) -> Result<Value> {
        if self.offline.load(Ordering::SeqCst) {
            return Err(Error::Host("host unreachable".into()));
        }
        if request["op"] == "create" {
            let inner = self.host.clone();
            let release = self.release.clone();
            let host = host.clone();
            let request = request.clone();
            let task = tokio::spawn(async move {
                release.notified().await;
                inner.call(&host, &request).await
            });
            *self.pending.lock().unwrap() = Some(task);
            return Err(Error::Host("create reply timed out".into()));
        }
        self.host.call(host, request).await
    }
}

#[tokio::test]
async fn delayed_create_cannot_arrive_after_absent_reservation_is_retired() {
    let w = World::new().await;
    let release = Arc::new(Notify::new());
    let c = Control::new(
        w.db.pool.clone(),
        DelayedReply {
            host: Arc::new(FakeRpc::new()),
            release: release.clone(),
            pending: Mutex::new(None),
            offline: AtomicBool::new(false),
        },
    );
    assert!(
        c.create_machine(&w.alice, "acme", &spec("late"))
            .await
            .is_err()
    );
    let reserved = c.show_machine(&w.alice, "acme", "late").await.unwrap();
    assert_eq!(reserved.state, "creating");
    assert_eq!(
        c.reconcile_creating_machines().await.unwrap(),
        vec![reserved.id]
    );
    assert!(c.show_machine(&w.alice, "acme", "late").await.is_err());
    let pending = c.rpc().pending.lock().unwrap().take().unwrap();
    release.notify_one();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), pending)
            .await
            .unwrap()
            .unwrap()
            .is_err(),
        "the host fence must refuse a delayed create"
    );
    assert!(
        !c.rpc()
            .host
            .host_machines()
            .contains(&reserved.host_machine_name)
    );
}

#[tokio::test]
async fn partial_or_unreachable_host_retains_the_reservation() {
    let w = World::new().await;
    let c = Control::new(
        w.db.pool.clone(),
        DelayedReply {
            host: Arc::new(FakeRpc::new()),
            release: Arc::new(Notify::new()),
            pending: Mutex::new(None),
            offline: AtomicBool::new(false),
        },
    );
    assert!(
        c.create_machine(&w.alice, "acme", &spec("uncertain"))
            .await
            .is_err()
    );
    let reserved = c.show_machine(&w.alice, "acme", "uncertain").await.unwrap();
    c.rpc().offline.store(true, Ordering::SeqCst);
    assert_eq!(
        c.creation_recovery(&w.alice, "acme", "uncertain")
            .await
            .unwrap()["status"],
        "host_unavailable"
    );
    assert!(c.reconcile_creating_machines().await.unwrap().is_empty());
    c.rpc().offline.store(false, Ordering::SeqCst);
    c.rpc()
        .host
        .reply_next(serde_json::json!({"name":"wrong", "power":{"state":"stopped"}}));
    assert_eq!(
        c.creation_recovery(&w.alice, "acme", "uncertain")
            .await
            .unwrap()["status"],
        "host_unavailable"
    );
    c.rpc()
        .host
        .set_partial_resource(&reserved.host_machine_name, true);
    let status = c
        .creation_recovery(&w.alice, "acme", "uncertain")
        .await
        .unwrap();
    assert_eq!(status["status"], "resource_present");
    assert_eq!(status["host_machine_name"], reserved.host_machine_name);
    assert!(
        c.creation_recovery(&w.carol, "acme", "uncertain")
            .await
            .is_err()
    );
    assert!(c.reconcile_creating_machines().await.unwrap().is_empty());
    assert_eq!(
        c.show_machine(&w.alice, "acme", "uncertain")
            .await
            .unwrap()
            .state,
        "creating"
    );
    let pending = c.rpc().pending.lock().unwrap().take().unwrap();
    pending.abort();
    let _ = pending.await;
}

struct LostAfterCreate {
    host: FakeRpc,
    lose_reply: AtomicBool,
    hide_show: AtomicBool,
}
impl HostRpc for LostAfterCreate {
    async fn call(&self, host: &Host, request: &Value) -> Result<Value> {
        if request["op"] == "show" && self.hide_show.load(Ordering::SeqCst) {
            return Err(Error::Host("show unavailable".into()));
        }
        let result = self.host.call(host, request).await?;
        if request["op"] == "create" && self.lose_reply.swap(false, Ordering::SeqCst) {
            return Err(Error::Host("lost create reply".into()));
        }
        Ok(result)
    }
}

#[tokio::test]
async fn reconciliation_adopts_a_completed_create_after_a_lost_reply() {
    let w = World::new().await;
    let c = Control::new(
        w.db.pool.clone(),
        LostAfterCreate {
            host: FakeRpc::new(),
            lose_reply: AtomicBool::new(true),
            hide_show: AtomicBool::new(true),
        },
    );
    assert!(
        c.create_machine(&w.alice, "acme", &spec("adopt"))
            .await
            .is_err()
    );
    let reserved = c.show_machine(&w.alice, "acme", "adopt").await.unwrap();
    assert_eq!(reserved.state, "creating");
    c.rpc().hide_show.store(false, Ordering::SeqCst);
    assert_eq!(
        c.reconcile_creating_machines().await.unwrap(),
        vec![reserved.id]
    );
    let adopted = c.show_machine(&w.alice, "acme", "adopt").await.unwrap();
    assert_eq!(adopted.state, "stopped");
    assert!(
        c.rpc()
            .host
            .host_machines()
            .contains(&adopted.host_machine_name)
    );
}

#[tokio::test]
async fn cancelling_creation_releases_its_lock_even_with_a_single_pool_slot() {
    let w = World::new().await;
    w.db.pool.resize(1);
    let entered = Arc::new(Notify::new());
    let c = Arc::new(Control::new(
        w.db.pool.clone(),
        HeldCreate {
            op: "create",
            host: FakeRpc::new(),
            entered: entered.clone(),
            release: Arc::new(Notify::new()),
        },
    ));
    let task = {
        let c = c.clone();
        let who = w.alice.clone();
        tokio::spawn(async move { c.create_machine(&who, "acme", &spec("cancelled")).await })
    };
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .expect("reservation and host call started");
    let reserved: uuid::Uuid =
        w.db.connect()
            .await
            .query_one("SELECT id FROM machines WHERE name='cancelled'", &[])
            .await
            .unwrap()
            .get(0);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let probe = w.db.connect().await;
    let key = hearth_control::service::machine_lock_key(reserved);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let acquired: bool = probe
                .query_one("SELECT pg_try_advisory_lock($1)", &[&key])
                .await
                .unwrap()
                .get(0);
            if acquired {
                probe
                    .execute("SELECT pg_advisory_unlock($1)", &[&key])
                    .await
                    .unwrap();
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("an independent session must observe the released lock");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if c.reconcile_creating_machines()
                .await
                .unwrap()
                .contains(&reserved)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("cancelled creation must release its database lock");
    assert!(c.show_machine(&w.alice, "acme", "cancelled").await.is_err());
}

#[tokio::test]
async fn reconciler_cannot_retire_an_active_clone_or_trial() {
    for op in ["clone", "trial_clone"] {
        let w = World::new().await;
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let c = Arc::new(Control::new(
            w.db.pool.clone(),
            HeldCreate {
                op,
                host: FakeRpc::new(),
                entered: entered.clone(),
                release: release.clone(),
            },
        ));
        c.create_machine(&w.alice, "acme", &spec("source"))
            .await
            .unwrap();
        let task = {
            let c = c.clone();
            let who = w.alice.clone();
            tokio::spawn(async move {
                if op == "clone" {
                    c.clone_machine(&who, "acme", "source", "copy").await
                } else {
                    c.start_trial(&who, "acme", "source", uuid::Uuid::new_v4(), "call")
                        .await
                }
            })
        };
        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .expect("clone reached host boundary");
        assert!(
            c.reconcile_creating_machines().await.unwrap().is_empty(),
            "{op}"
        );
        release.notify_one();
        let made = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            c.rpc()
                .host
                .host_machines()
                .contains(&made.host_machine_name),
            "{op}"
        );
    }
}

#[tokio::test]
async fn failed_reconciliation_audit_keeps_the_fenced_reservation_for_retry() {
    let w = World::new().await;
    let c = Control::new(
        w.db.pool.clone(),
        DelayedReply {
            host: Arc::new(FakeRpc::new()),
            release: Arc::new(Notify::new()),
            pending: Mutex::new(None),
            offline: AtomicBool::new(false),
        },
    );
    assert!(
        c.create_machine(&w.alice, "acme", &spec("audit"))
            .await
            .is_err()
    );
    let reserved = c.show_machine(&w.alice, "acme", "audit").await.unwrap();
    let db = w.db.connect().await;
    db.batch_execute("CREATE FUNCTION reject_reconcile() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'audit unavailable'; END $$; CREATE TRIGGER reject_reconcile BEFORE INSERT ON audit_events FOR EACH ROW WHEN (NEW.detail->>'reconciliation' = 'retired_absent') EXECUTE FUNCTION reject_reconcile();").await.unwrap();
    assert!(c.reconcile_creating_machines().await.is_err());
    assert_eq!(
        c.show_machine(&w.alice, "acme", "audit")
            .await
            .unwrap()
            .state,
        "creating"
    );
    db.batch_execute(
        "DROP TRIGGER reject_reconcile ON audit_events; DROP FUNCTION reject_reconcile()",
    )
    .await
    .unwrap();
    assert_eq!(
        c.reconcile_creating_machines().await.unwrap(),
        vec![reserved.id]
    );
    assert!(c.show_machine(&w.alice, "acme", "audit").await.is_err());
    let pending = c.rpc().pending.lock().unwrap().take().unwrap();
    pending.abort();
    let _ = pending.await;
}
