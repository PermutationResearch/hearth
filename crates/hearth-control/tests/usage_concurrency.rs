mod common;

use std::{sync::Arc, time::Duration};

use common::World;
use hearth_control::{
    Result,
    hostrpc::HostRpc,
    principal::Principal,
    registry::Host,
    service::{Control, HostEnrollment},
};
use serde_json::{Value, json};
use tokio::sync::Barrier;
use uuid::Uuid;

struct RendezvousUsage(Arc<Barrier>);

impl HostRpc for RendezvousUsage {
    async fn call(&self, host: &Host, request: &Value) -> Result<Value> {
        assert_eq!(request["op"], "usage");
        self.0.wait().await;
        Ok(json!({"build": host.name, "sampled_at_ms": 1000, "machines": []}))
    }
}

#[tokio::test]
async fn samples_hosts_together_and_stores_each_report() {
    let w = World::new().await;
    w.control
        .enroll_host(
            &Principal::LocalAdmin,
            &HostEnrollment {
                name: "h2".into(),
                ssh_user: "root".into(),
                ssh_address: "127.0.0.2".into(),
                ssh_port: 22,
                ssh_host_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHostKeyForTests0123456789"
                    .into(),
                region: "local".into(),
                arch: "aarch64".into(),
            },
        )
        .await
        .unwrap();
    let client = w.db.connect().await;
    for (host, name, native) in [
        ("h1", "one", "m-000000000001"),
        ("h2", "two", "m-000000000002"),
    ] {
        client.execute("INSERT INTO machines (id, team_id, name, host_id, host_machine_name, image, vcpus, mem_mib, state) SELECT $1,$2,$3,id,$4,'ubuntu',2,256,'stopped' FROM hosts WHERE name=$5", &[&Uuid::new_v4(), &w.team.id, &name, &native, &host]).await.unwrap();
    }
    drop(client);
    let control = Control::new(
        w.db.pool.clone(),
        RendezvousUsage(Arc::new(Barrier::new(2))),
    );
    let sampled = tokio::time::timeout(Duration::from_secs(2), control.sample_usage())
        .await
        .expect("both host reads must start before either can finish")
        .unwrap();
    assert_eq!(sampled.hosts, 2);
    assert!(sampled.failed.is_empty());
    let client = w.db.connect().await;
    let rows = client
        .query("SELECT name, build FROM hosts ORDER BY name", &[])
        .await
        .unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| (row.get::<_, String>(0), row.get::<_, String>(1)))
            .collect::<Vec<_>>(),
        [("h1".into(), "h1".into()), ("h2".into(), "h2".into())]
    );
    drop(client);
    drop(control);
    w.db.drop_db().await;
}
