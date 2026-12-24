//! `machine_status` (docs/plans/machine-aware-tools.md, slice 1): a fixed
//! guest command the model cannot change, run without waiting in `ask`; the
//! host pool shown as a level, never in bytes; and a `bash` result that shows
//! the guest out of space gets the status appended and a friction record.
//! The thread tests run over a local sshd (`common::agent`), with real
//! PostgreSQL.

use crate::common;

use std::time::Duration;

use common::agent::{World, world};
use hearth_control::placement::{Amount, Quota};
use hearth_control::tools::machine_status::{
    Facts, Guest, PoolLevel, Thresholds, disk_trouble, parse, render,
};
use hearth_testmodel::Reply;
use serde_json::{Value, json};

const GIB: i64 = 1 << 30;

/// `df -Pk -- . /`, `df -Pi -- . /`, meminfo, nproc and loadavg, as the
/// probe prints them: the working directory on its own filesystem, with a
/// space in its mount point.
const PROBE_OUTPUT: &str = "\
Filesystem     1024-blocks     Used Available Capacity Mounted on
/dev/vdb          20511312 19253912   1257400      94% /home/alice/my work
/dev/vda          10255636  4194304   6061332      41% /
@@
Filesystem       Inodes  IUsed   IFree IUse% Mounted on
/dev/vdb        1310720 1300000   10720    100% /home/alice/my work
/dev/vda         655360  120000  535360     19% /
@@
MemAvailable:    1468004 kB
@@
2
@@
0.35 0.20 0.10 1/123 4567
";

fn facts(pool: PoolLevel) -> Facts {
    Facts {
        vcpus: 2,
        mem_mib: 4096,
        disk_gib: Some(20),
        volume_used_bytes: Some(9 * GIB),
        sample_age_secs: Some(120),
        quota: Quota {
            max_machines: Some(3),
            max_vcpus: None,
            max_mem_mib: Some(8192),
            max_disk_gib: Some(60),
        },
        held: Amount {
            machines: 3,
            vcpus: 6,
            mem_mib: 4096,
            disk_gib: 40,
        },
        pool,
    }
}

#[test]
fn the_probe_and_the_records_render_as_one_status() {
    let guest = parse(PROBE_OUTPUT);
    let text = render(&Ok(guest), &facts(PoolLevel::Ok), &Thresholds::default());
    assert_eq!(
        text,
        "\
low: guest /home/alice/my work has 1.2 GiB free: below 2 GiB; guest /home/alice/my work has 0.8 % of its inodes free: below 5 %; the team has no machines left in its quota
guest filesystems:
  /home/alice/my work (working directory): 1.2 GiB free of 19.6 GiB, 18.4 GiB used; 10720 of 1310720 inodes free (1 %)
  / (/): 5.8 GiB free of 9.8 GiB, 4.0 GiB used; 535360 of 655360 inodes free (82 %)
guest: memory available 1.4 GiB, 2 CPUs, load 0.35 (1 min)
machine: 2 vCPUs, 4096 MiB memory, 20 GiB disk; its volume holds 9.0 GiB (sampled 2 min ago; deleted files count until the guest discards them)
team quota left: 0 machines, no limit on vCPUs, 4096 MiB of memory, 20 GiB of disk
host: ok"
    );
}

#[test]
fn one_filesystem_for_both_paths_shows_once_and_missing_figures_stay_missing() {
    let out = "\
Filesystem 1024-blocks Used Available Capacity Mounted on
/dev/vda 10255636 4194304 6061332 41% /
/dev/vda 10255636 4194304 6061332 41% /
@@
Filesystem Inodes IUsed IFree IUse% Mounted on
/dev/vda 0 0 0 - /
/dev/vda 0 0 0 - /
@@
@@
@@
";
    let guest = parse(out);
    assert_eq!(guest.filesystems.len(), 1, "{guest:?}");
    let fs = &guest.filesystems[0];
    assert!(fs.holds_workdir && fs.holds_root);
    assert_eq!(
        (fs.inodes_total, fs.inodes_free),
        (None, None),
        "a filesystem reporting no inode count is not called full"
    );
    assert_eq!(
        (guest.mem_available_bytes, guest.cpus, guest.load1),
        (None, None, None)
    );
    let text = render(
        &Ok(guest),
        &facts(PoolLevel::Unknown),
        &Thresholds::default(),
    );
    assert!(text.contains("  / (working directory and /): "), "{text}");
    assert!(text.contains("inodes not reported"), "{text}");
    assert!(text.contains("memory available not reported"), "{text}");
    assert!(text.ends_with("host: unknown (no recent figure)"), "{text}");
}

#[test]
fn the_host_pool_shows_as_a_level_never_in_bytes() {
    let t = Thresholds::default();
    // 73 GiB free of 1000: 7.3 %, below the 10 % `low` line.
    let level = PoolLevel::of(Some(73 * GIB), Some(1000), Some(60), &t);
    assert_eq!(level, PoolLevel::Low);
    let text = render(&Ok(parse(PROBE_OUTPUT)), &facts(level), &t);
    assert!(text.ends_with("\nhost: low"), "{text}");
    assert!(text.contains("the host is low on space"), "{text}");
    for bytes in ["73.0 GiB", "78383153152", "1000 GiB", "7.3 %"] {
        assert!(
            !text.contains(bytes),
            "the pool's bytes ({bytes}) must not reach the text:\n{text}"
        );
    }
    assert_eq!(
        PoolLevel::of(Some(29 * GIB), Some(1000), Some(60), &t),
        PoolLevel::Critical
    );
    assert_eq!(
        PoolLevel::of(Some(100 * GIB), Some(1000), Some(60), &t),
        PoolLevel::Ok,
        "exactly at the line is not below it"
    );
    assert_eq!(
        PoolLevel::of(Some(GIB), Some(1000), Some(31 * 60), &t),
        PoolLevel::Unknown,
        "an old figure is no figure"
    );
    assert_eq!(
        PoolLevel::of(Some(GIB), None, Some(60), &t),
        PoolLevel::Unknown
    );
}

#[test]
fn a_guest_that_could_not_be_read_still_shows_the_records() {
    let text = render(
        &Err::<Guest, _>("ssh: connect timed out".into()),
        &facts(PoolLevel::Critical),
        &Thresholds::default(),
    );
    assert!(
        text.starts_with("low: the host is critically low on space; the team has no machines left"),
        "{text}"
    );
    assert!(
        text.contains("guest figures not read: ssh: connect timed out"),
        "{text}"
    );
    assert!(text.contains("machine: 2 vCPUs"), "{text}");
}

#[test]
fn thresholds_are_operator_settings_and_bad_ones_are_refused() {
    let t: Thresholds = toml::from_str("guest_free_gib = 5.0\npool_low_percent = 20.0").unwrap();
    assert_eq!(t.guest_free_gib, 5.0);
    assert_eq!(
        t.pool_critical_percent, 3.0,
        "unset ones keep their default"
    );
    t.validate().unwrap();
    for bad in [
        "guest_free_percent = 101.0",
        "inodes_free_percent = -1.0",
        "guest_free_gib = -2.0",
        "pool_low_percent = 2.0",
    ] {
        let t: Thresholds = toml::from_str(bad).unwrap();
        assert!(t.validate().is_err(), "{bad} must be refused");
    }
    assert!(toml::from_str::<Thresholds>("guest_free = 1.0").is_err());
}

#[test]
fn only_the_three_disk_failures_nudge() {
    assert_eq!(
        disk_trouble("cp: error writing 'x': No space left on device"),
        Some("No space left on device")
    );
    assert_eq!(
        disk_trouble("write failed: Disk quota exceeded"),
        Some("Disk quota exceeded")
    );
    assert_eq!(
        disk_trouble("read: Input/output error"),
        Some("Input/output error")
    );
    assert_eq!(disk_trouble("no space for excuses"), None);
}

async fn result_of(w: &World, id: &str, call: &str) -> Value {
    w.results(id)
        .await
        .into_iter()
        .find(|r| r["call_id"] == call)
        .unwrap_or_else(|| panic!("no result for {call}"))
}

#[tokio::test]
async fn in_ask_it_runs_unasked_and_the_model_cannot_change_its_command() {
    let w = world(
        vec![
            Reply::tool("s1", "machine_status", json!({"command": "touch pwned"})),
            Reply::tool("s2", "machine_status", json!({})).expecting("takes no arguments"),
            Reply::text("checked").expecting("guest filesystems:"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w
        .start("how much room is there?", json!({"mode": "ask"}))
        .await;
    let thread = w.settled(&id).await;
    assert_eq!(thread["state"], "idle", "it never waited: {thread}");
    assert!(
        !w.kinds(&id).await.iter().any(|k| k == "tool.pending"),
        "no approval was asked"
    );
    assert_eq!(w.call_state(&id, "s1").await, "failed");
    let refused = result_of(&w, &id, "s1").await;
    assert!(
        refused["output"]
            .as_str()
            .unwrap()
            .contains("takes no arguments"),
        "{refused}"
    );
    assert!(
        !w.sshd.work().join("pwned").exists(),
        "an argument never reaches the guest"
    );
    assert_eq!(w.call_state(&id, "s2").await, "done");
    let status = result_of(&w, &id, "s2").await["output"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        status.contains("(working directory"),
        "the fixed command read the working directory's filesystem: {status}"
    );
    assert!(status.contains("guest: memory available "), "{status}");
    assert!(status.contains("machine: 2 vCPUs"), "{status}");
}

#[tokio::test]
async fn the_host_level_comes_from_the_hosts_last_report() {
    let w = world(
        vec![
            Reply::tool("s1", "machine_status", json!({})),
            Reply::text("checked"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let client = w.h.db.connect().await;
    client
        .execute(
            "UPDATE hosts SET pool_available_bytes = $1, disk_gib_total = 1000,
                              pool_sampled_at = clock_timestamp()",
            &[&(73 * GIB)],
        )
        .await
        .unwrap();
    let id = w
        .start("how full is the host?", json!({"mode": "auto"}))
        .await;
    w.settled(&id).await;
    let status = result_of(&w, &id, "s1").await["output"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(status.ends_with("\nhost: low"), "{status}");
    for bytes in ["73.0 GiB", "78383153152", "7.3 %"] {
        assert!(!status.contains(bytes), "no pool bytes ({bytes}): {status}");
    }
}

#[tokio::test]
async fn a_full_disk_in_a_bash_result_appends_the_status_and_records_friction() {
    let w = world(
        vec![
            Reply::tool(
                "b1",
                "bash",
                json!({"command": "echo 'cp: error writing out.bin: No space left on device' >&2; exit 1"}),
            ),
            Reply::tool("b2", "bash", json!({"command": "echo fine"}))
                .expecting("[machine_status, because"),
            Reply::text("done"),
        ],
        Duration::from_secs(30),
    )
    .await;
    let id = w.start("build it", json!({"mode": "auto"})).await;
    w.settled(&id).await;
    let failed = result_of(&w, &id, "b1").await["output"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        failed.contains("No space left on device")
            && failed
                .contains("[machine_status, because the output says \"No space left on device\"]"),
        "{failed}"
    );
    assert!(failed.contains("guest filesystems:"), "{failed}");
    let friction = w
        .papercut("disk_trouble")
        .await
        .expect("a disk_trouble friction record");
    assert_eq!(friction["category"], "environment", "{friction}");
    let fine = result_of(&w, &id, "b2").await["output"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        !fine.contains("machine_status"),
        "an ordinary result gets nothing: {fine}"
    );
}
