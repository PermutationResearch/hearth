//! Several control-plane instances on one database: an open tunnel on one
//! keeps every instance's idle sweep away; wake and stop are serialized by
//! the machine's advisory lock; all instances must share the user CA; and
//! each serving instance is counted.
mod common;

use std::time::{Duration, Instant};

use common::{FakeRpc, World};
use hearth_control::instances;
use hearth_control::service::{Control, NewMachine, machine_lock_key};

fn dev() -> NewMachine {
    NewMachine {
        name: "dev".into(),
        image: "ubuntu".into(),
        vcpus: 1,
        mem_mib: 256,
        disk_gib: None,
        region: None,
    }
}

async fn backdate(w: &World) {
    w.db.connect()
        .await
        .execute(
            "UPDATE machines SET idle_stop_minutes = 1,
                 last_activity_at = clock_timestamp() - interval '1 hour',
                 state_checked_at = clock_timestamp() - interval '1 hour'",
            &[],
        )
        .await
        .unwrap();
}

/// A second instance: its own process state and host connections.
fn second(w: &World) -> Control<FakeRpc> {
    Control::new(w.db.pool.clone(), FakeRpc::new())
}

fn stops(control: &Control<FakeRpc>) -> usize {
    control.rpc().ops().iter().filter(|o| *o == "stop").count()
}

#[tokio::test]
async fn a_tunnel_open_on_one_instance_keeps_every_sweep_away() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    let ticket = w
        .control
        .open_tunnel(&w.alice, "acme", "dev")
        .await
        .unwrap();
    backdate(&w).await;
    let other = second(&w);
    assert!(other.idle_sweep().await.unwrap().is_empty());
    assert_eq!(
        stops(&other),
        0,
        "the other instance never asks the host to stop it"
    );

    // A lease nobody renews (its instance died) lapses, and then it may.
    w.db.connect()
        .await
        .execute(
            "UPDATE machine_activity_leases SET expires_at = clock_timestamp() - interval '1 second'",
            &[],
        )
        .await
        .unwrap();
    other.idle_sweep().await.unwrap();
    assert_eq!(stops(&other), 1, "a lapsed lease does not hold the machine");
    ticket.close().await;
    let leases: i64 =
        w.db.connect()
            .await
            .query_one("SELECT count(*) FROM machine_activity_leases", &[])
            .await
            .unwrap()
            .get(0);
    assert_eq!(leases, 0, "closing removes the lease");
}

#[tokio::test]
async fn wake_and_stop_take_turns_on_the_machine_lock() {
    let w = World::new().await;
    let m = w
        .control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    w.control
        .start_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    backdate(&w).await;
    let mut holder = w.db.connect().await;
    let held = holder.transaction().await.unwrap();
    held.execute(
        "SELECT pg_advisory_xact_lock($1)",
        &[&machine_lock_key(m.id)],
    )
    .await
    .unwrap();
    // A sweep never waits: it leaves a machine someone else is handling.
    let other = second(&w);
    assert!(other.idle_sweep().await.unwrap().is_empty());
    assert_eq!(stops(&other), 0);
    // A wake waits for the lock, then goes ahead.
    let opening = w.control.open_tunnel(&w.alice, "acme", "dev");
    let release = async {
        let observer = w.db.connect().await;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let waiting: i64 = observer
                .query_one(
                    "SELECT count(*) FROM pg_stat_activity
                      WHERE datname = current_database() AND wait_event_type = 'Lock'",
                    &[],
                )
                .await
                .unwrap()
                .get(0);
            if waiting > 0 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the wake never waited for the lock"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        held.commit().await.unwrap();
    };
    let (ticket, ()) = tokio::join!(opening, release);
    ticket.unwrap().close().await;
}

#[tokio::test]
async fn every_instance_must_share_the_installations_user_ca() {
    let w = World::new().await;
    let client = w.db.connect().await;
    instances::check_identity(&client, &w.ca_public)
        .await
        .unwrap();
    instances::check_identity(&client, &w.ca_public)
        .await
        .unwrap();
    let err = instances::check_identity(&client, "ssh-ed25519 AAAAanotherCA hearth-user-ca")
        .await
        .unwrap_err();
    assert!(err.message().contains("is not the installation's"), "{err}");
}

#[tokio::test]
async fn serving_instances_are_counted() {
    let w = World::new().await;
    let client = w.db.connect().await;
    instances::heartbeat(&client, "control-a", "node-a")
        .await
        .unwrap();
    instances::heartbeat(&client, "control-b", "node-b")
        .await
        .unwrap();
    instances::heartbeat(&client, "control-a", "node-a")
        .await
        .unwrap();
    client
        .execute(
            "INSERT INTO control_plane_instances (id, hostname, version, last_seen_at)
             VALUES ('control-gone', 'node-c', 'x', clock_timestamp() - interval '10 minutes')",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(instances::live(&client).await.unwrap(), 2);
    let metrics = w.control.metrics_text().await.unwrap();
    assert!(metrics.contains("hearth_control_instances 2"), "{metrics}");
}
