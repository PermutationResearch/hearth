//! Placement and quotas against real PostgreSQL: which host a machine lands
//! on, cordoning, capacity, team quotas, and that the locks make concurrent
//! requests unable to exceed either.
use crate::common;

use std::time::{Duration, Instant};

use common::World;
use hearth_control::Error;
use hearth_control::placement::Quota;
use hearth_control::principal::Principal;
use hearth_control::registry;
use hearth_control::service::{HostEnrollment, MachineResize, NewMachine};
use uuid::Uuid;

fn spec(name: &str, vcpus: u8, mem_mib: u32) -> NewMachine {
    NewMachine {
        name: name.into(),
        image: "ubuntu".into(),
        vcpus,
        mem_mib,
        disk_gib: Some(10),
        region: None,
    }
}

async fn enroll(w: &World, name: &str, region: &str) {
    w.control
        .enroll_host(
            &Principal::LocalAdmin,
            &HostEnrollment {
                name: name.into(),
                ssh_user: "root".into(),
                ssh_address: "127.0.0.1".into(),
                ssh_port: 22,
                ssh_host_key: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIHostKeyForTests0123456789"
                    .into(),
                region: region.into(),
                arch: "aarch64".into(),
            },
        )
        .await
        .unwrap();
}

async fn capacity(w: &World, host: &str, vcpus: i32, mem: i32) {
    w.control
        .set_host_capacity(
            &Principal::LocalAdmin,
            host,
            Some(vcpus),
            Some(mem),
            Some(500),
        )
        .await
        .unwrap();
}

async fn host_of(w: &World, machine: &registry::Machine) -> String {
    let client = w.db.connect().await;
    registry::host_by_id(&client, machine.host_id)
        .await
        .unwrap()
        .unwrap()
        .name
}

fn conflict(err: Error) -> String {
    match err {
        Error::Conflict(m) => m,
        other => panic!("expected a conflict, got {other:?}"),
    }
}

async fn machine_rows(w: &World) -> i64 {
    w.db.connect()
        .await
        .query_one("SELECT count(*) FROM machines", &[])
        .await
        .unwrap()
        .get(0)
}

#[tokio::test]
async fn new_machines_spread_to_the_host_with_most_memory_left() {
    let w = World::new().await;
    enroll(&w, "h2", "local").await;
    capacity(&w, "h1", 8, 4096).await;
    capacity(&w, "h2", 8, 6144).await;
    let mut placed = Vec::new();
    for name in ["a", "b", "c", "d"] {
        let m = w
            .control
            .create_machine(&w.alice, "acme", &spec(name, 1, 1024))
            .await
            .unwrap();
        placed.push(host_of(&w, &m).await);
    }
    // Memory left after each: h2 5120 vs h1 3072, then h2 4096 vs 3072,
    // then a 3072 tie that the host with fewer machines (h1) wins, then h2.
    assert_eq!(placed, ["h2", "h2", "h1", "h2"], "{placed:?}");
    let report = w
        .control
        .host_capacities(&Principal::LocalAdmin)
        .await
        .unwrap();
    let h2 = report.iter().find(|h| h["host"] == "h2").unwrap();
    assert_eq!(h2["allocated"]["machines"], 3);
    assert_eq!(h2["allocated"]["mem_mib"], 3072);
    assert_eq!(h2["capacity"]["source"], "set");
}

#[tokio::test]
async fn a_full_or_cordoned_host_gets_nothing_and_nothing_is_reserved() {
    let w = World::new().await;
    capacity(&w, "h1", 2, 2048).await;
    w.control
        .create_machine(&w.alice, "acme", &spec("a", 1, 1536))
        .await
        .unwrap();
    w.control.rpc().clear();
    let err = conflict(
        w.control
            .create_machine(&w.alice, "acme", &spec("b", 1, 1024))
            .await
            .unwrap_err(),
    );
    assert!(err.contains("h1 lacks memory"), "{err}");
    assert_eq!(machine_rows(&w).await, 1, "a refused machine leaves no row");
    assert!(w.control.rpc().ops().is_empty(), "the host is never asked");

    w.control
        .set_host_schedulable(&Principal::LocalAdmin, "h1", false)
        .await
        .unwrap();
    let err = conflict(
        w.control
            .create_machine(&w.alice, "acme", &spec("c", 1, 128))
            .await
            .unwrap_err(),
    );
    assert_eq!(err, "every host is cordoned");
    let err = conflict(
        w.control
            .clone_machine(&w.alice, "acme", "a", "a2")
            .await
            .unwrap_err(),
    );
    assert!(err.contains("h1 is cordoned"), "{err}");
    // A cordon stops new machines only; existing ones keep working.
    w.control
        .start_machine(&w.alice, "acme", "a")
        .await
        .unwrap();
    w.control
        .set_host_schedulable(&Principal::LocalAdmin, "h1", true)
        .await
        .unwrap();
    w.control
        .create_machine(&w.alice, "acme", &spec("c", 1, 128))
        .await
        .unwrap();
}

#[tokio::test]
async fn regions_limit_where_a_machine_may_go() {
    let w = World::new().await;
    enroll(&w, "eu1", "eu").await;
    let mut eu = spec("e", 1, 512);
    eu.region = Some("eu".into());
    let m = w
        .control
        .create_machine(&w.alice, "acme", &eu)
        .await
        .unwrap();
    assert_eq!(host_of(&w, &m).await, "eu1");
    eu.name = "m".into();
    eu.region = Some("mars".into());
    let err = conflict(
        w.control
            .create_machine(&w.alice, "acme", &eu)
            .await
            .unwrap_err(),
    );
    assert_eq!(err, "no host in region mars has image ubuntu");
}

#[tokio::test]
async fn a_host_that_listed_its_images_gets_only_machines_of_those_images() {
    let w = World::new().await;
    enroll(&w, "h2", "local").await;
    capacity(&w, "h1", 8, 2048).await;
    capacity(&w, "h2", 8, 65536).await;
    // h2 lists only "debian"; h1 has not listed any (unknown: anything goes).
    w.db.connect()
        .await
        .execute(
            "UPDATE hosts SET images = ARRAY['debian'] WHERE name = 'h2'",
            &[],
        )
        .await
        .unwrap();
    let m = w
        .control
        .create_machine(&w.alice, "acme", &spec("a", 1, 512))
        .await
        .unwrap();
    assert_eq!(
        host_of(&w, &m).await,
        "h1",
        "h2 has more room but not the image"
    );
    // A host check records the images it reports (the fake host has ubuntu).
    w.control
        .check_host(&Principal::LocalAdmin, "h2")
        .await
        .unwrap();
    let m = w
        .control
        .create_machine(&w.alice, "acme", &spec("b", 1, 512))
        .await
        .unwrap();
    assert_eq!(host_of(&w, &m).await, "h2");
    let mut other = spec("c", 1, 512);
    other.image = "fedora".into();
    w.control
        .check_host(&Principal::LocalAdmin, "h1")
        .await
        .unwrap();
    let err = conflict(
        w.control
            .create_machine(&w.alice, "acme", &other)
            .await
            .unwrap_err(),
    );
    assert_eq!(err, "no host has image fedora");
}

#[tokio::test]
async fn team_quotas_cap_creates_clones_and_growth_but_never_shrinking() {
    let w = World::new().await;
    let admin = Principal::LocalAdmin;
    let quota = Quota {
        max_machines: Some(2),
        max_vcpus: Some(4),
        ..Quota::default()
    };
    w.control
        .set_team_quota(&admin, "acme", quota)
        .await
        .unwrap();
    w.control
        .create_machine(&w.alice, "acme", &spec("a", 2, 512))
        .await
        .unwrap();
    let err = conflict(
        w.control
            .create_machine(&w.alice, "acme", &spec("b", 4, 512))
            .await
            .unwrap_err(),
    );
    assert_eq!(err, "team acme quota is 4 vCPUs; 2 in use, this needs 4");
    w.control
        .clone_machine(&w.alice, "acme", "a", "b")
        .await
        .unwrap();
    let err = conflict(
        w.control
            .clone_machine(&w.alice, "acme", "a", "c")
            .await
            .unwrap_err(),
    );
    assert_eq!(err, "team acme quota is 2 machines; 2 in use, this needs 1");

    let grow = MachineResize {
        vcpus: Some(3),
        mem_mib: None,
        disk_gib: None,
    };
    let err = conflict(
        w.control
            .resize_machine(&w.alice, "acme", "a", grow)
            .await
            .unwrap_err(),
    );
    assert_eq!(err, "team acme quota is 4 vCPUs; 2 in use, this needs 3");

    // A quota lowered below what the team holds blocks growth, not shrinking.
    let tight = Quota {
        max_vcpus: Some(1),
        ..Quota::default()
    };
    w.control
        .set_team_quota(&admin, "acme", tight)
        .await
        .unwrap();
    let shrink = MachineResize {
        vcpus: Some(1),
        mem_mib: None,
        disk_gib: None,
    };
    let m = w
        .control
        .resize_machine(&w.alice, "acme", "a", shrink)
        .await
        .unwrap();
    assert_eq!(m.vcpus, 1);
    let view = w.control.team_quota(&w.bob, "acme").await.unwrap();
    assert_eq!(view["quota"]["max_vcpus"], 1);
    assert_eq!(view["used"]["machines"], 2);
    assert_eq!(view["used"]["vcpus"], 3);
}

#[tokio::test]
async fn a_qualified_resize_report_gives_back_what_never_grew() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &spec("a", 1, 512))
        .await
        .unwrap();
    w.control.rpc().fail_next("scripted host failure");
    let grow = MachineResize {
        vcpus: Some(4),
        mem_mib: None,
        disk_gib: None,
    };
    let err = w
        .control
        .resize_machine(&w.alice, "acme", "a", grow)
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Host(_)), "{err:?}");
    let vcpus: i32 =
        w.db.connect()
            .await
            .query_one("SELECT vcpus FROM machines WHERE name = 'a'", &[])
            .await
            .unwrap()
            .get(0);
    assert_eq!(vcpus, 1, "the record follows the host, not the request");
}

#[tokio::test]
async fn only_instance_admins_set_quotas_and_capacity() {
    let w = World::new().await;
    let quota = Quota {
        max_machines: Some(1),
        ..Quota::default()
    };
    for who in [&w.alice, &w.dave] {
        assert!(matches!(
            w.control.set_team_quota(who, "acme", quota).await,
            Err(Error::Denied(_))
        ));
        assert!(matches!(
            w.control
                .set_host_capacity(who, "h1", Some(4), None, None)
                .await,
            Err(Error::Denied(_))
        ));
        assert!(matches!(
            w.control.set_host_schedulable(who, "h1", false).await,
            Err(Error::Denied(_))
        ));
    }
    let admin = Principal::User {
        id: common::insert_user(&w.db.pool, "root@test").await,
        instance_admin: true,
        via: hearth_control::principal::Via::Internal,
    };
    w.control
        .set_team_quota(&admin, "acme", quota)
        .await
        .unwrap();
    // Members read their team's quota; strangers learn nothing.
    assert_eq!(
        w.control.team_quota(&w.alice, "acme").await.unwrap()["quota"]["max_machines"],
        1
    );
    assert!(w.control.team_quota(&w.carol, "acme").await.is_err());
    let audit = w.audit().await;
    assert!(
        audit
            .iter()
            .any(|(action, outcome, _)| action == "instance.capacity" && outcome == "ok"),
        "{audit:?}"
    );
}

#[tokio::test]
async fn a_host_check_records_reported_capacity_unless_an_admin_set_one() {
    let w = World::new().await;
    w.control.rpc().set_host_output("nproc", "16\n");
    w.control
        .rpc()
        .set_host_output("cat /proc/meminfo", "MemTotal:       33554432 kB\n");
    w.control.rpc().set_host_output(
        "zfs list -H -p -o used,available tank",
        &format!("{}\t{}\n", 1u64 << 30, 999u64 << 30),
    );
    let report = w
        .control
        .check_host(&Principal::LocalAdmin, "h1")
        .await
        .unwrap();
    let cap = &report["capacity"]["capacity"];
    assert_eq!(cap["vcpus"], 16);
    assert_eq!(
        cap["mem_mib"],
        32768 - 1024,
        "the host's own reserve is kept back"
    );
    assert_eq!(cap["disk_gib"], 1000);
    assert_eq!(cap["source"], "reported");

    capacity(&w, "h1", 4, 2048).await;
    let report = w
        .control
        .check_host(&Principal::LocalAdmin, "h1")
        .await
        .unwrap();
    assert_eq!(
        report["capacity"]["capacity"]["vcpus"], 4,
        "an admin's setting stays"
    );
}

/// While another transaction holds the team lock and fills the quota, a
/// create waits, then sees the filled quota and is refused.
#[tokio::test]
async fn a_create_waits_for_a_concurrent_reservation_and_sees_its_result() {
    let w = World::new().await;
    let quota = Quota {
        max_machines: Some(1),
        ..Quota::default()
    };
    w.control
        .set_team_quota(&Principal::LocalAdmin, "acme", quota)
        .await
        .unwrap();
    let mut holder = w.db.connect().await;
    let claim = holder.transaction().await.unwrap();
    claim
        .execute(
            "SELECT 1 FROM teams WHERE id = $1 FOR UPDATE",
            &[&w.team.id],
        )
        .await
        .unwrap();
    let late = spec("late", 1, 256);
    let racing = w.control.create_machine(&w.alice, "acme", &late);
    let filler = async {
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
                "the create never waited on the team lock"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let host_id: Uuid = claim
            .query_one("SELECT id FROM hosts WHERE name = 'h1'", &[])
            .await
            .unwrap()
            .get(0);
        claim
            .execute(
                "INSERT INTO machines (id, team_id, name, host_id, host_machine_name, image, vcpus, mem_mib, state)
                 VALUES ($1, $2, 'first', $3, 'm-000000000001', 'ubuntu', 1, 256, 'stopped')",
                &[&Uuid::new_v4(), &w.team.id, &host_id],
            )
            .await
            .unwrap();
        claim.commit().await.unwrap();
    };
    let (result, ()) = tokio::join!(racing, filler);
    let err = conflict(result.unwrap_err());
    assert_eq!(err, "team acme quota is 1 machines; 1 in use, this needs 1");
}
