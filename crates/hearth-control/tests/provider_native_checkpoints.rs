#![cfg(feature = "synthetic-provider")]
//! A checkpoint is published only under a live lease, with the journal head
//! it was taken under; its bytes stay in the host's ZFS snapshot.
use crate::common;
#[path = "provider_native/common.rs"]
mod fixture;
use common::FakeRpc;
use fixture::*;
use hearth_control::hostrpc::HostRpc;
use hearth_control::registry;
use hearth_control::service::Control;
use hearth_control::{Error, Result};
use hearth_provider_registry::*;
use serde_json::{Value, json};

const HOST_MACHINE: &str = "m-0123456789ab";

fn native_registry() -> ProviderRegistry {
    ProviderRegistry::with_native_installations(vec![NativeInstallation {
        provider: ProviderId::Codex,
        platform: Platform::LINUX_AARCH64,
        name: "native-checkpoint-fixture".into(),
        manifest_sha256: "ab".repeat(32),
    }])
    .unwrap()
}

/// The fixture's machine, created on the fake host it points at.
fn fake_host() -> FakeRpc {
    let rpc = FakeRpc::new();
    let reply = hearth_host::rpc::handle_json(
        &rpc.host(),
        &json!({"op": "create", "name": HOST_MACHINE, "image": "ubuntu", "vcpus": 1, "mem_mib": 512})
            .to_string(),
    );
    assert!(reply.contains(r#""ok":true"#), "{reply}");
    rpc.clear();
    rpc
}

async fn events(f: &Fixture, kind: &str) -> Vec<(i64, Value)> {
    f.db.connect()
        .await
        .query(
            "SELECT seq, payload FROM thread_events WHERE thread_id=$1 AND kind=$2 ORDER BY seq",
            &[&f.thread, &kind],
        )
        .await
        .unwrap()
        .into_iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect()
}

async fn head(f: &Fixture) -> (i64, String) {
    let row = f
        .db
        .connect()
        .await
        .query_one(
            "SELECT seq, encode(hash,'hex') FROM thread_events WHERE thread_id=$1 ORDER BY seq DESC LIMIT 1",
            &[&f.thread],
        )
        .await
        .unwrap();
    (row.get(0), row.get(1))
}

fn checkpoint_calls(rpc: &FakeRpc) -> usize {
    rpc.ops().iter().filter(|op| *op == "checkpoint").count()
}

#[tokio::test]
async fn a_published_checkpoint_names_the_snapshot_and_the_journal_head_it_was_taken_under() {
    let f = fixture_for(native_registry(), ProviderId::Codex).await;
    let control = Control::new(f.db.pool.clone(), fake_host());
    let lease = f.store.begin(f.thread).await.unwrap();
    let before = head(&f).await;
    let published = f.store.publish_checkpoint(&control, &lease).await.unwrap();
    assert_eq!(
        (published.journal_seq, published.journal_sha256.clone()),
        before
    );
    assert_eq!(
        published.snapshot.snapshot,
        format!(
            "tank/machines/{HOST_MACHINE}@checkpoint-{}",
            published.id.simple()
        )
    );
    let recorded = events(&f, "provider.checkpoint.published").await;
    assert_eq!(recorded.len(), 1);
    let (seq, payload) = &recorded[0];
    assert_eq!(*seq, published.event_seq);
    assert_eq!(
        *seq,
        before.0 + 1,
        "publication follows the watermark directly"
    );
    assert_eq!(payload["checkpoint"], json!(published.id));
    assert_eq!(payload["session"], json!(lease.scope().session));
    assert_eq!(payload["epoch"], json!(lease.scope().epoch));
    assert_eq!(payload["journal_seq"], json!(before.0));
    assert_eq!(payload["journal_sha256"], json!(before.1));
    assert_eq!(
        payload["snapshot"]["snapshot"],
        json!(published.snapshot.snapshot)
    );
    assert_eq!(payload["snapshot"]["consistency"], "stopped");
    assert_eq!(checkpoint_calls(control.rpc()), 1);
}

/// Appends a journal event while the host takes the snapshot.
struct MovingJournal {
    inner: FakeRpc,
    pool: deadpool_postgres::Pool,
    thread: uuid::Uuid,
    machine: uuid::Uuid,
}

impl HostRpc for MovingJournal {
    async fn call(&self, host: &registry::Host, request: &Value) -> Result<Value> {
        let reply = self.inner.call(host, request).await;
        if request["op"] == "checkpoint" {
            let client = self
                .pool
                .get()
                .await
                .map_err(|e| Error::Internal(e.to_string()))?;
            let machine_seq: i64 = client
                .query_one(
                    "UPDATE machine_event_counters SET seq=seq+1 WHERE machine_id=$1 RETURNING seq",
                    &[&self.machine],
                )
                .await
                .unwrap()
                .get(0);
            client
                .execute(
                    "INSERT INTO thread_events(thread_id,seq,machine_id,machine_seq,actor_kind,kind,payload)
                     VALUES($1,(SELECT max(seq)+1 FROM thread_events WHERE thread_id=$1),$2,$3,'system','user.note','{\"text\":\"during the snapshot\"}')",
                    &[&self.thread, &self.machine, &machine_seq],
                )
                .await
                .unwrap();
        }
        reply
    }
}

#[tokio::test]
async fn a_checkpoint_is_not_published_when_the_journal_moves_during_the_snapshot() {
    let f = fixture_for(native_registry(), ProviderId::Codex).await;
    let rpc = MovingJournal {
        inner: fake_host(),
        pool: f.db.pool.clone(),
        thread: f.thread,
        machine: f.machine,
    };
    let control = Control::new(f.db.pool.clone(), rpc);
    let lease = f.store.begin(f.thread).await.unwrap();
    let err = f
        .store
        .publish_checkpoint(&control, &lease)
        .await
        .unwrap_err();
    assert!(err.message().contains("journal moved"), "{err}");
    assert!(events(&f, "provider.checkpoint.published").await.is_empty());
    assert_eq!(
        checkpoint_calls(&control.rpc().inner),
        1,
        "the snapshot exists on the host, unpublished"
    );
}

#[tokio::test]
async fn an_interrupted_session_takes_no_checkpoint() {
    let f = fixture_for(native_registry(), ProviderId::Codex).await;
    let control = Control::new(f.db.pool.clone(), fake_host());
    let lease = f.store.begin(f.thread).await.unwrap();
    f.store.interrupt(&lease, "transport lost").await.unwrap();
    let err = f
        .store
        .publish_checkpoint(&control, &lease)
        .await
        .unwrap_err();
    assert!(err.message().contains("interrupted"), "{err}");
    assert_eq!(
        checkpoint_calls(control.rpc()),
        0,
        "no snapshot without a live lease"
    );
    assert!(events(&f, "provider.checkpoint.published").await.is_empty());
}

#[tokio::test]
async fn a_host_failure_publishes_nothing() {
    let f = fixture_for(native_registry(), ProviderId::Codex).await;
    let rpc = fake_host();
    rpc.fail_next("zfs snapshot failed: out of space");
    let control = Control::new(f.db.pool.clone(), rpc);
    let lease = f.store.begin(f.thread).await.unwrap();
    let err = f
        .store
        .publish_checkpoint(&control, &lease)
        .await
        .unwrap_err();
    assert!(err.message().contains("out of space"), "{err}");
    assert!(events(&f, "provider.checkpoint.published").await.is_empty());
}
