mod common;

use std::{sync::Arc, time::Duration};

use common::World;
use hearth_control::{
    Result,
    hostrpc::HostRpc,
    registry::Host,
    service::{Control, HostEnrollment},
};
use serde_json::{Value, json};
use tokio::sync::Barrier;

struct RendezvousImages(Arc<Barrier>);

impl HostRpc for RendezvousImages {
    async fn call(&self, host: &Host, request: &Value) -> Result<Value> {
        assert_eq!(request["op"], "images");
        self.0.wait().await;
        Ok(json!([
            {"name": format!("image-{}", host.name), "os": "linux", "size_gib": 1},
            {"name": "private", "artifact": "secret"}
        ]))
    }
}

#[tokio::test]
async fn image_listing_contacts_hosts_together_and_keeps_public_order() {
    let w = World::new().await;
    w.control
        .enroll_host(
            &hearth_control::principal::Principal::LocalAdmin,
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
    let control = Control::new(
        w.db.pool.clone(),
        RendezvousImages(Arc::new(Barrier::new(2))),
    );
    let images = tokio::time::timeout(Duration::from_secs(2), control.list_images(&w.alice))
        .await
        .expect("both host calls must start before either can finish")
        .unwrap();
    assert_eq!(
        images,
        vec![
            json!({"name":"image-h1", "os":"linux", "size_gib":1, "host":"h1"}),
            json!({"name":"image-h2", "os":"linux", "size_gib":1, "host":"h2"}),
        ]
    );
    drop(control);
    w.db.drop_db().await;
}
