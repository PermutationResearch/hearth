//! Live machine usage (docs/plans/live-machine-usage.md): the sampler turns a
//! host's counters into rates and keeps the last 40, instances share a host's
//! sample, and the team view shows only fresh figures, to people who may see
//! the machine. Real PostgreSQL; an in-process host (FakeRpc over FakeSys),
//! whose replies some tests set so the clock and counters are exact.
mod common;

use common::{FakeRpc, World};
use hearth_control::Error;
use hearth_control::service::{
    Control, NewMachine, Reading, USAGE_RECENT, cpu_permille, skew, with_reading,
};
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

/// Alice's running machine `dev`, and its name on the host.
async fn running(w: &World) -> String {
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    let machine = w
        .control
        .start_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    machine.host_machine_name
}

/// The host's next usage report, as given.
fn report(build: &str, host_ms: i64, machine: Value) -> Value {
    json!({"build": build, "sampled_at_ms": host_ms, "machines": [machine]})
}

fn reading(name: &str, cpu_ns: i64, started: &str) -> Value {
    json!({"name": name, "running": true, "cpu_ns": cpu_ns, "started": started,
           "rss_bytes": 128_i64 << 20, "disk_used_bytes": 1_i64 << 30})
}

/// Sample now, whatever the interval: the claim is what makes it wait.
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

#[test]
fn a_rate_needs_two_readings_of_one_process_and_a_moving_clock() {
    let at = |cpu_ns, started, host_ms| Reading {
        cpu_ns,
        started,
        host_ms,
    };
    // 1.5 s of CPU in 1 s on 2 vCPUs: 75%.
    assert_eq!(
        cpu_permille(
            Some(at(1_000_000_000, "7", 1_000)),
            at(2_500_000_000, "7", 2_000),
            2
        ),
        Some(750)
    );
    assert_eq!(
        cpu_permille(None, at(1, "7", 1), 2),
        None,
        "a first reading"
    );
    assert_eq!(
        cpu_permille(Some(at(9_000_000_000, "7", 1_000)), at(100, "8", 2_000), 2),
        None,
        "a restarted process"
    );
    assert_eq!(
        cpu_permille(
            Some(at(1_000_000, "7", 1_000)),
            at(5_000_000_000, "8", 2_000),
            2
        ),
        None,
        "a restarted process whose counter is already past the old one's"
    );
    assert_eq!(
        cpu_permille(Some(at(9, "7", 1_000)), at(5, "7", 2_000), 2),
        None,
        "a counter that fell"
    );
    assert_eq!(
        cpu_permille(Some(at(1, "7", 2_000)), at(5, "7", 2_000), 2),
        None,
        "a clock that did not move"
    );
}

#[test]
fn a_machine_keeps_its_newest_forty_readings() {
    let mut history = Vec::new();
    for reading in 0..45 {
        history = with_reading(&history, reading);
    }
    assert_eq!(history.len(), USAGE_RECENT);
    assert_eq!(history.first(), Some(&5));
    assert_eq!(history.last(), Some(&44));
}

#[test]
fn builds_compare_as_same_different_or_unknown() {
    assert_eq!(skew("abc", Some("abc")), "same");
    assert_eq!(skew("abc", Some("def")), "different");
    assert_eq!(skew("abc", None), "unknown");
    assert_eq!(skew("abc", Some("unknown")), "unknown");
    assert_eq!(
        skew("unknown", Some("unknown")),
        "unknown",
        "two unknowns are not the same"
    );
}

#[test]
fn dirty_build_labels_do_not_establish_build_identity() {
    for (control, host) in [
        ("abc-dirty", "abc-dirty"),
        ("abc", "abc-dirty"),
        ("abc-dirty", "abc"),
        ("abc-dirty", "def-dirty"),
    ] {
        assert_eq!(skew(control, Some(host)), "unknown", "{control} vs {host}");
    }
}

#[tokio::test]
async fn a_hosts_counters_become_usage_and_two_readings_a_rate() {
    let w = World::new().await;
    let name = running(&w).await;

    // The in-process host's own reading: figures, but no rate yet.
    let client = w.db.connect().await;
    client
        .execute("UPDATE hosts SET usage_sampled_at = NULL", &[])
        .await
        .unwrap();
    let sampled = w.control.sample_usage().await.unwrap();
    assert_eq!(sampled.hosts, 1, "{sampled:?}");
    assert!(
        w.control.rpc().ops().contains(&"usage".to_string()),
        "{:?}",
        w.control.rpc().ops()
    );

    sample(&w, report("b1", 1_000, reading(&name, 1_000_000_000, "7"))).await;
    let usage = w.control.team_usage(&w.alice, "acme").await.unwrap();
    let dev = &usage[0];
    assert!(dev.running && !dev.stale, "{dev:?}");
    assert_eq!(
        dev.cpu_percent, None,
        "one reading of this process gives no rate"
    );
    assert_eq!(dev.memory_bytes, Some(128 << 20));
    assert_eq!(dev.memory_allocated_bytes, 256 << 20);
    assert_eq!(dev.disk_bytes, Some(1 << 30));

    sample(&w, report("b1", 2_000, reading(&name, 2_500_000_000, "7"))).await;
    let dev = &w.control.team_usage(&w.alice, "acme").await.unwrap()[0];
    assert_eq!(dev.cpu_percent, Some(75.0));
    assert_eq!(dev.cpu_recent, vec![75.0]);

    // The VMM restarted: its CPU time starts again, which is no rate.
    sample(&w, report("b1", 3_000, reading(&name, 100_000_000, "8"))).await;
    let dev = &w.control.team_usage(&w.alice, "acme").await.unwrap()[0];
    assert_eq!(dev.cpu_percent, None);
    assert_eq!(dev.cpu_recent, vec![75.0], "the history stays");

    // Its process gone: no CPU or memory, the disk still counts.
    sample(
        &w,
        report(
            "b1",
            4_000,
            json!({"name": name, "running": false, "disk_used_bytes": 2_i64 << 30}),
        ),
    )
    .await;
    let dev = &w.control.team_usage(&w.alice, "acme").await.unwrap()[0];
    assert_eq!((dev.cpu_percent, dev.memory_bytes), (None, None), "{dev:?}");
    assert!(dev.cpu_recent.is_empty());
    assert_eq!(dev.disk_bytes, Some(2 << 30));
}

#[tokio::test]
async fn a_report_keeps_the_pools_free_space_and_one_without_it_keeps_the_last() {
    let w = World::new().await;
    let name = running(&w).await;
    let mut first = report("b1", 1_000, reading(&name, 1_000, "7"));
    first["pool_available_bytes"] = json!(5_i64 << 30);
    sample(&w, first).await;
    let pool = || async {
        let client = w.db.connect().await;
        let row = client
            .query_one(
                "SELECT pool_available_bytes, pool_sampled_at FROM hosts",
                &[],
            )
            .await
            .unwrap();
        (
            row.get::<_, Option<i64>>(0),
            row.get::<_, Option<std::time::SystemTime>>(1),
        )
    };
    let (bytes, at) = pool().await;
    assert_eq!(bytes, Some(5 << 30), "the report's figure is stored");
    assert!(at.is_some(), "with when it was read");
    // A report without the figure (an older host build) keeps the last one
    // and its time, so its age still shows.
    sample(&w, report("b1", 2_000, reading(&name, 2_000, "7"))).await;
    assert_eq!(pool().await, (Some(5 << 30), at));
}

#[tokio::test]
async fn two_instances_ask_a_host_once_per_interval() {
    let w = World::new().await;
    running(&w).await;
    let other = Control::new(w.db.pool.clone(), FakeRpc::new());
    w.control.rpc().clear();
    let (a, b) = tokio::join!(w.control.sample_usage(), other.sample_usage());
    let asked = |ops: Vec<String>| ops.iter().filter(|op| *op == "usage").count();
    assert_eq!(
        asked(w.control.rpc().ops()) + asked(other.rpc().ops()),
        1,
        "one claim per host and interval"
    );
    assert_eq!(a.unwrap().hosts + b.unwrap().hosts, 1);
    // Within the interval, nobody asks again.
    assert_eq!(w.control.sample_usage().await.unwrap().hosts, 0);
}

#[tokio::test]
async fn an_old_sample_shows_no_figures_and_only_viewers_see_any() {
    let w = World::new().await;
    let name = running(&w).await;
    sample(&w, report("b1", 1_000, reading(&name, 1_000_000_000, "7"))).await;

    let client = w.db.connect().await;
    client
        .execute(
            "UPDATE machine_usage SET sampled_at = clock_timestamp() - interval '1 hour'",
            &[],
        )
        .await
        .unwrap();
    let dev = &w.control.team_usage(&w.alice, "acme").await.unwrap()[0];
    assert!(dev.stale, "{dev:?}");
    assert_eq!(
        (dev.memory_bytes, dev.disk_bytes),
        (None, None),
        "never stale figures"
    );

    // A team admin sees it; a member without a grant sees no machine; someone
    // outside the team, no team.
    assert_eq!(
        w.control.team_usage(&w.dave, "acme").await.unwrap().len(),
        1
    );
    assert!(
        w.control
            .team_usage(&w.bob, "acme")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        w.control.team_usage(&w.carol, "acme").await,
        Err(Error::NotFound(_) | Error::Denied(_))
    ));
}

#[tokio::test]
async fn the_hosts_build_is_kept_and_compared_with_this_control_plane() {
    let w = World::new().await;
    let name = running(&w).await;
    sample(&w, report("other-build", 1_000, reading(&name, 1, "7"))).await;
    let client = w.db.connect().await;
    let build: Option<String> = client
        .query_one("SELECT build FROM hosts", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(build.as_deref(), Some("other-build"));
    let dev = &w.control.team_usage(&w.alice, "acme").await.unwrap()[0];
    assert_eq!(
        dev.host_build,
        skew(hearth_control::BUILD, Some("other-build"))
    );
    assert_ne!(dev.host_build, "same");

    sample(
        &w,
        report(hearth_control::BUILD, 2_000, reading(&name, 2, "7")),
    )
    .await;
    let dev = &w.control.team_usage(&w.alice, "acme").await.unwrap()[0];
    let expected =
        if hearth_control::BUILD == "unknown" || hearth_control::BUILD.ends_with("-dirty") {
            "unknown"
        } else {
            "same"
        };
    assert_eq!(dev.host_build, expected);
}

#[tokio::test]
async fn reconcile_running_machine_after_vmm_crash() {
    let w = World::new().await;
    let name = running(&w).await;
    w.control.rpc().crash(&name);
    w.control.reconcile_running_machines().await.unwrap();
    let m = w
        .control
        .show_machine(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert_eq!(m.state, "stopped");
    assert_eq!(m.last_stop.as_deref(), Some("crashed"));
}

#[tokio::test]
async fn reconcile_does_not_infer_a_crash_from_an_unreachable_host() {
    let w = World::new().await;
    running(&w).await;
    w.control.rpc().fail_next("host unavailable");
    w.control.reconcile_running_machines().await.unwrap();
    assert_eq!(
        w.control
            .show_machine(&w.alice, "acme", "dev")
            .await
            .unwrap()
            .state,
        "running"
    );
}

#[tokio::test]
async fn reconcile_finds_a_running_vmm_behind_stopped_cache() {
    let w = World::new().await;
    let machine = w
        .control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    w.control
        .rpc()
        .host()
        .start(&machine.host_machine_name)
        .unwrap();
    assert_eq!(
        w.control
            .show_machine(&w.alice, "acme", "dev")
            .await
            .unwrap()
            .state,
        "stopped"
    );
    w.control.reconcile_running_machines().await.unwrap();
    assert_eq!(
        w.control
            .show_machine(&w.alice, "acme", "dev")
            .await
            .unwrap()
            .state,
        "running"
    );
}

#[tokio::test]
async fn reconcile_repairs_a_quiescent_incomplete_launch() {
    let w = World::new().await;
    let machine = w
        .control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    let marker = w
        .control
        .rpc()
        .host()
        .layout()
        .machine_dir(&machine.host_machine_name)
        .join("launch-incomplete");
    std::fs::write(&marker, b"interrupted launch\n").unwrap();
    w.control.reconcile_running_machines().await.unwrap();
    assert!(
        !marker.exists(),
        "the maintenance pass should clear a quiescent launch marker"
    );
}

#[tokio::test]
async fn reconcile_keeps_launch_marker_when_disk_is_mounted() {
    let w = World::new().await;
    let machine = w
        .control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    let marker = {
        let host = w.control.rpc().host();
        let marker = host
            .layout()
            .machine_dir(&machine.host_machine_name)
            .join("launch-incomplete");
        std::fs::write(&marker, b"interrupted launch\n").unwrap();
        host.sys().set_output(
            "findmnt --noheadings --output TARGET --source",
            "/other/mount\n",
        );
        marker
    };
    w.control.reconcile_running_machines().await.unwrap();
    assert!(marker.exists(), "a mounted disk must retain launch intent");
}

#[tokio::test]
async fn reconcile_keeps_a_stopped_cache_when_host_is_unreachable() {
    let w = World::new().await;
    w.control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    w.control.rpc().fail_next("host unavailable");
    w.control.reconcile_running_machines().await.unwrap();
    assert_eq!(
        w.control
            .show_machine(&w.alice, "acme", "dev")
            .await
            .unwrap()
            .state,
        "stopped"
    );
}

struct SlowShow {
    host: FakeRpc,
    blocked: std::sync::Mutex<Option<String>>,
}
impl hearth_control::hostrpc::HostRpc for SlowShow {
    async fn call(
        &self,
        host: &hearth_control::registry::Host,
        request: &Value,
    ) -> hearth_control::Result<Value> {
        let blocked = self.blocked.lock().unwrap().clone();
        if request["op"] == "show" && request["name"].as_str() == blocked.as_deref() {
            return std::future::pending().await;
        }
        self.host.call(host, request).await
    }
}

#[tokio::test]
async fn a_slow_host_observation_cannot_block_the_other_machine_indefinitely() {
    let w = World::new().await;
    let c = Control::new(
        w.db.pool.clone(),
        SlowShow {
            host: FakeRpc::new(),
            blocked: std::sync::Mutex::new(None),
        },
    );
    let first = c.create_machine(&w.alice, "acme", &dev()).await.unwrap();
    let mut second_spec = dev();
    second_spec.name = "second".into();
    let second = c
        .create_machine(&w.alice, "acme", &second_spec)
        .await
        .unwrap();
    c.rpc()
        .host
        .host()
        .start(&second.host_machine_name)
        .unwrap();
    *c.rpc().blocked.lock().unwrap() = Some(first.host_machine_name);
    tokio::time::timeout(
        std::time::Duration::from_secs(8),
        c.reconcile_running_machines(),
    )
    .await
    .expect("slow host must not hold the pass forever")
    .unwrap();
    assert_eq!(
        c.show_machine(&w.alice, "acme", "second")
            .await
            .unwrap()
            .state,
        "running"
    );
}

#[tokio::test]
async fn launch_recovery_reports_obstruction_and_retries_only_when_quiescent() {
    let w = World::new().await;
    let machine = w
        .control
        .create_machine(&w.alice, "acme", &dev())
        .await
        .unwrap();
    let marker = {
        let host = w.control.rpc().host();
        let marker = host
            .layout()
            .machine_dir(&machine.host_machine_name)
            .join("launch-incomplete");
        std::fs::write(&marker, b"interrupted launch\n").unwrap();
        host.sys().set_output(
            "findmnt --noheadings --output TARGET --source",
            "/other/mount\n",
        );
        marker
    };
    w.control
        .grant(
            &w.alice,
            "acme",
            "dev",
            w.bob_id,
            hearth_control::authz::MachineRole::Viewer,
        )
        .await
        .unwrap();
    assert!(
        w.control
            .launch_recovery(&w.bob, "acme", "dev")
            .await
            .is_ok()
    );
    assert!(
        w.control
            .retry_launch_recovery(&w.bob, "acme", "dev")
            .await
            .is_err()
    );
    assert_eq!(
        w.control
            .launch_recovery(&w.alice, "acme", "dev")
            .await
            .unwrap()["incomplete"],
        true
    );
    let status = w
        .control
        .launch_recovery(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert!(
        status["reason"].as_str().unwrap_or("").contains("mounted"),
        "{status}"
    );
    let error = w
        .control
        .retry_launch_recovery(&w.alice, "acme", "dev")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("mounted"), "{error}");
    assert!(marker.exists());
    w.control
        .rpc()
        .host()
        .sys()
        .set_output("findmnt --noheadings --output TARGET --source", "");
    let repaired = w
        .control
        .retry_launch_recovery(&w.alice, "acme", "dev")
        .await
        .unwrap();
    assert_eq!(repaired.state, "stopped");
    assert!(!marker.exists());
}

#[tokio::test]
async fn a_slow_creation_observation_does_not_hold_the_pass_forever() {
    let w = World::new().await;
    let c = Control::new(
        w.db.pool.clone(),
        SlowShow {
            host: FakeRpc::new(),
            blocked: std::sync::Mutex::new(None),
        },
    );
    let first = c.create_machine(&w.alice, "acme", &dev()).await.unwrap();
    let mut second_spec = dev();
    second_spec.name = "second".into();
    let second = c
        .create_machine(&w.alice, "acme", &second_spec)
        .await
        .unwrap();
    w.db.connect()
        .await
        .execute(
            "UPDATE machines SET state='creating' WHERE id=ANY($1)",
            &[&vec![first.id, second.id]],
        )
        .await
        .unwrap();
    *c.rpc().blocked.lock().unwrap() = Some(first.host_machine_name);
    tokio::time::timeout(
        std::time::Duration::from_secs(8),
        c.reconcile_creating_machines(),
    )
    .await
    .expect("slow host must not hold creation recovery forever")
    .unwrap();
    assert_eq!(
        c.show_machine(&w.alice, "acme", "second")
            .await
            .unwrap()
            .state,
        "stopped"
    );
}
