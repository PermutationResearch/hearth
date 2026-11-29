//! The Hosts page's data (`GET /api/v1/hosts`): each host's capacity and what
//! its machines hold and use, its pool's free space and its build, for
//! instance admins only. The machines' CPU together is kept per host at each
//! usage report, so the sparkline needs no history the machines no longer
//! have. Real PostgreSQL; an in-process host (FakeRpc over FakeSys) whose
//! usage replies the tests set.
use crate::common;

use common::World;
use hearth_control::Error;
use hearth_control::principal::Principal;
use hearth_control::service::{HostOverview, NewMachine, skew};
use serde_json::{Value, json};

fn dev() -> NewMachine {
    NewMachine {
        name: "dev".into(),
        image: "ubuntu".into(),
        vcpus: 2,
        mem_mib: 256,
        disk_gib: None,
        region: None,
    }
}

/// Alice's running `dev` on a host given 4 vCPUs, 2 GiB and 20 GiB; its name
/// on the host.
async fn running(w: &World) -> String {
    let client = w.db.connect().await;
    client
        .execute(
            "UPDATE hosts SET vcpus_total = 4, mem_mib_total = 2048, disk_gib_total = 20",
            &[],
        )
        .await
        .unwrap();
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    w.control
        .start_machine(&w.alice, "acme", "dev")
        .await
        .unwrap()
        .host_machine_name
}

/// The host's next usage report: `dev` at `cpu_ns` of CPU time by `host_ms`.
fn report(name: &str, host_ms: i64, cpu_ns: i64) -> Value {
    json!({"build": "b1", "sampled_at_ms": host_ms, "pool_available_bytes": 5_i64 << 30,
           "machines": [{"name": name, "running": true, "cpu_ns": cpu_ns, "started": "7",
                         "rss_bytes": 128_i64 << 20, "disk_used_bytes": 1_i64 << 30}]})
}

/// Sample now, whatever the interval.
async fn sample(w: &World, reply: Value) {
    let client = w.db.connect().await;
    client
        .execute("UPDATE hosts SET usage_sampled_at = NULL", &[])
        .await
        .unwrap();
    w.control.rpc().reply_next(reply);
    let sampled = w.control.sample_usage().await.unwrap();
    assert_eq!((sampled.hosts, sampled.failed.len()), (1, 0), "{sampled:?}");
}

async fn host(w: &World) -> HostOverview {
    let mut hosts = w
        .control
        .host_overview(&Principal::LocalAdmin)
        .await
        .unwrap();
    assert_eq!(hosts.len(), 1, "{hosts:?}");
    hosts.remove(0)
}

#[tokio::test]
async fn an_admin_sees_what_a_host_was_given_holds_and_uses() {
    let w = World::new().await;
    let name = running(&w).await;
    sample(&w, report(&name, 1_000, 1_000_000_000)).await;
    sample(&w, report(&name, 2_000, 2_500_000_000)).await;

    let h = host(&w).await;
    assert_eq!(h.name, "h1");
    assert!(h.schedulable);
    assert_eq!(
        (h.vcpus, h.mem_mib, h.disk_gib),
        (Some(4), Some(2048), Some(20))
    );
    assert_eq!((h.machines, h.running), (1, 1));
    assert_eq!((h.vcpus_allocated, h.mem_mib_allocated), (2, 256));
    // dev used 75% of its 2 vCPUs: 1.5 of the host's 4.
    assert_eq!(h.cpu_percent, Some(37.5));
    assert_eq!(h.cpu_recent, vec![37.5]);
    assert_eq!(h.memory_bytes, Some(128 << 20));
    assert_eq!(h.pool_available_bytes, Some(5 << 30));
    assert!(!h.pool_stale, "{h:?}");
    assert!(h.pool_sampled_at_unix.is_some() && h.sampled_at_unix.is_some());
    assert_eq!(h.build.as_deref(), Some("b1"));
    assert_eq!(h.host_build, skew(hearth_control::BUILD, Some("b1")));
}

#[tokio::test]
async fn a_report_where_a_running_machine_has_no_rate_adds_no_host_point() {
    let w = World::new().await;
    let name = running(&w).await;
    // A first reading of this process gives no rate.
    sample(&w, report(&name, 1_000, 1_000_000_000)).await;
    let h = host(&w).await;
    assert_eq!(h.cpu_percent, None, "a running machine without a rate");
    assert!(h.cpu_recent.is_empty(), "{h:?}");

    sample(&w, report(&name, 2_000, 2_000_000_000)).await;
    assert_eq!(host(&w).await.cpu_recent, vec![25.0]);
    // The VMM restarted: no rate again, and no point for that report.
    let mut restarted = report(&name, 3_000, 100_000_000);
    restarted["machines"][0]["started"] = json!("8");
    sample(&w, restarted).await;
    let h = host(&w).await;
    assert_eq!(h.cpu_percent, None);
    assert_eq!(
        h.cpu_recent,
        vec![25.0],
        "the history stays, with no new point"
    );
}

#[tokio::test]
async fn a_pool_figure_older_than_machine_status_trusts_is_stale() {
    let w = World::new().await;
    let name = running(&w).await;
    sample(&w, report(&name, 1_000, 1_000_000_000)).await;
    let client = w.db.connect().await;
    client
        .execute(
            "UPDATE hosts SET pool_sampled_at = clock_timestamp() - interval '31 minutes'",
            &[],
        )
        .await
        .unwrap();
    let h = host(&w).await;
    assert!(h.pool_stale, "{h:?}");
    assert_eq!(
        h.pool_available_bytes,
        Some(5 << 30),
        "the figure stays, marked stale"
    );
}

#[tokio::test]
async fn a_host_with_nothing_running_uses_nothing() {
    let w = World::new().await;
    running(&w).await;
    w.control
        .stop_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    let h = host(&w).await;
    assert_eq!((h.machines, h.running), (1, 0));
    assert_eq!((h.cpu_percent, h.memory_bytes), (Some(0.0), Some(0)));
    assert_eq!(h.sampled_at_unix, None);
}

#[tokio::test]
async fn only_instance_admins_see_hosts() {
    let w = World::new().await;
    for who in [&w.alice, &w.dave] {
        let refused = w.control.host_overview(who).await;
        assert!(
            matches!(refused, Err(Error::Denied(_))),
            "a team member or team admin is refused: {refused:?}"
        );
    }
}
