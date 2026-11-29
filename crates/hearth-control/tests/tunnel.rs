use crate::common;

use common::World;
use hearth_control::Error;
use hearth_control::authz::MachineRole;
use hearth_control::principal::Principal;
use hearth_control::service::NewMachine;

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

fn count(ops: &[String], op: &str) -> usize {
    ops.iter().filter(|o| *o == op).count()
}

/// Make the machine look idle for `minutes` and set its idle limit to 1.
async fn backdate(w: &World, minutes: i32) {
    let client = w.db.connect().await;
    client
        .execute(
            "UPDATE machines SET idle_stop_minutes = 1,
                 last_activity_at = clock_timestamp() - make_interval(mins => $1),
                 state_checked_at = clock_timestamp() - make_interval(mins => $1)",
            &[&minutes],
        )
        .await
        .unwrap();
}

async fn state(w: &World) -> String {
    w.control
        .show_machine(&w.alice, "acme", "dev")
        .await
        .unwrap()
        .state
}

#[tokio::test]
async fn opening_a_tunnel_wakes_a_stopped_machine_and_counts_as_activity() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    w.control.rpc().clear();

    let ticket = w
        .control
        .open_tunnel(&w.alice, "acme", "dev")
        .await
        .unwrap();

    assert_eq!(count(&w.control.rpc().ops(), "start"), 1);
    assert_eq!(state(&w).await, "running");
    assert_eq!(ticket.guest_addr.to_string(), "172.30.0.6:22");
    assert_eq!(w.control.activity().open_count(ticket.machine_id), 1);
    let audit = w.audit().await;
    assert!(
        audit.contains(&("machine.start".into(), "ok".into(), w.alice.user_id())),
        "{audit:?}"
    );

    let id = ticket.machine_id;
    ticket.close().await;
    assert_eq!(w.control.activity().open_count(id), 0);
    w.db.drop_db().await;
}

#[tokio::test]
async fn concurrent_connects_start_the_machine_once() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    w.control.rpc().clear();

    let (a, b) = tokio::join!(
        w.control.open_tunnel(&w.alice, "acme", "dev"),
        w.control.open_tunnel(&w.alice, "acme", "dev"),
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(
        count(&w.control.rpc().ops(), "start"),
        1,
        "{:?}",
        w.control.rpc().ops()
    );
    assert_eq!(w.control.activity().open_count(a.machine_id), 2);
    drop(a);
    assert_eq!(
        w.control.activity().open_count(b.machine_id),
        1,
        "a dropped ticket still closes"
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn a_viewer_cannot_open_a_tunnel_or_wake_the_machine() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    w.control
        .grant(&w.alice, "acme", "dev", w.bob_id, MachineRole::Viewer)
        .await
        .unwrap();
    w.control.rpc().clear();

    let err = w
        .control
        .open_tunnel(&w.bob, "acme", "dev")
        .await
        .err()
        .unwrap();
    assert!(matches!(err, Error::Denied(_)), "{err}");
    assert!(
        w.control.rpc().calls().is_empty(),
        "nothing may reach the host"
    );
    assert_eq!(state(&w).await, "stopped");
    w.db.drop_db().await;
}

#[tokio::test]
async fn an_idle_machine_is_stopped_and_a_recently_used_one_is_not() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    w.control
        .start_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();

    backdate(&w, 0).await;
    assert!(
        w.control.idle_sweep().await.unwrap().is_empty(),
        "used just now"
    );
    assert_eq!(state(&w).await, "running");

    backdate(&w, 2).await;
    let stopped = w.control.idle_sweep().await.unwrap();
    assert_eq!(stopped.len(), 1);
    assert_eq!(state(&w).await, "stopped");
    let client = w.db.connect().await;
    let row = client
        .query_one(
            "SELECT actor_kind, detail->>'reason' FROM audit_events WHERE action = 'machine.stop' ORDER BY id DESC LIMIT 1",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(
        (row.get::<_, String>(0), row.get::<_, String>(1)),
        ("system".into(), "idle".into())
    );
    w.db.drop_db().await;
}

#[tokio::test]
async fn an_open_tunnel_keeps_the_machine_running() {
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

    backdate(&w, 10).await;
    assert!(
        w.control.idle_sweep().await.unwrap().is_empty(),
        "a tunnel is open"
    );
    assert_eq!(state(&w).await, "running");

    ticket.close().await;
    assert!(
        w.control.idle_sweep().await.unwrap().is_empty(),
        "closing counts as activity"
    );
    backdate(&w, 10).await;
    assert_eq!(w.control.idle_sweep().await.unwrap().len(), 1);
    w.db.drop_db().await;
}

#[tokio::test]
async fn a_crashed_machine_is_started_rather_than_dialled() {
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
    w.control.rpc().crash(&m.host_machine_name);
    w.control.rpc().clear();

    let _ticket = w
        .control
        .open_tunnel(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert_eq!(w.control.rpc().ops(), vec!["show", "start"]);
    assert_eq!(state(&w).await, "running");
    w.db.drop_db().await;
}

#[tokio::test]
async fn the_system_principal_passes_no_authorization_check() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    for result in [
        w.control
            .start_machine(&Principal::System, "acme", "dev")
            .await
            .map(|_| ()),
        w.control
            .open_tunnel(&Principal::System, "acme", "dev")
            .await
            .map(|_| ()),
        w.control
            .delete_machine(&Principal::System, "acme", "dev")
            .await,
    ] {
        assert!(matches!(result, Err(Error::Denied(_))), "{result:?}");
    }
    w.db.drop_db().await;
}
