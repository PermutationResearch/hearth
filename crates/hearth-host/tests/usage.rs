//! `{"op":"usage"}`: what each machine uses now, read on the host. A running
//! machine reports its VMM's CPU time, start and resident memory; every
//! machine its volume's written space; the host its build and its pool's
//! free space.
mod common;

use common::{TempDir, create, host_with_image};
use hearth_host::host::parse_volume_space;
use hearth_host::model::Power;
use hearth_host::rpc::handle_json;
use hearth_host::sys::{ProcessUsage, parse_process_usage};
use serde_json::Value;

const SPACE: &str = "zfs get -H -p -t volume -o name,value -r used tank/machines";
const POOL_FREE: &str = "zfs get -H -p -o value available tank";

#[test]
fn a_running_machine_reports_its_vmm_and_every_machine_its_disk() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    create(&host, "beta");
    let Power::Running { pid } = host.start("alpha").unwrap().power else {
        panic!("alpha did not start");
    };
    host.sys().set_process_usage(
        pid,
        ProcessUsage {
            cpu_ns: 7_000_000_000,
            started_ticks: 4242,
            rss_bytes: 600 << 20,
        },
    );
    host.sys().set_output(
        SPACE,
        "tank/machines/alpha\t1073741824\ntank/machines/beta\t2147483648\n",
    );

    let report = host.usage().unwrap();
    assert_eq!(report.build, hearth_host::BUILD);
    assert!(report.sampled_at_ms > 0);
    let alpha = report.machines.iter().find(|m| m.name == "alpha").unwrap();
    assert!(alpha.running);
    assert_eq!(alpha.cpu_ns, Some(7_000_000_000));
    assert_eq!(alpha.started.as_deref(), Some("4242"));
    assert_eq!(alpha.rss_bytes, Some(600 << 20));
    assert_eq!(alpha.disk_used_bytes, Some(1 << 30));
    let beta = report.machines.iter().find(|m| m.name == "beta").unwrap();
    assert!(!beta.running);
    assert_eq!(
        (beta.cpu_ns, beta.rss_bytes),
        (None, None),
        "a stopped machine has no process"
    );
    assert_eq!(beta.disk_used_bytes, Some(2 << 30));
}

#[test]
fn a_process_that_cannot_be_read_gives_no_figures_rather_than_zeros() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    host.sys()
        .set_output(SPACE, "tank/machines/alpha\t1073741824\n");
    // No usage set: reading the process fails, as for one that just exited.
    let report = host.usage().unwrap();
    let alpha = &report.machines[0];
    assert!(alpha.running);
    assert_eq!(
        (alpha.cpu_ns, alpha.rss_bytes, alpha.started.as_deref()),
        (None, None, None)
    );
    assert_eq!(alpha.disk_used_bytes, Some(1 << 30));
}

#[test]
fn the_report_carries_the_pools_free_space_or_none_when_it_cannot_be_read() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.sys()
        .set_output(SPACE, "tank/machines/alpha\t1073741824\n");
    host.sys().set_output(POOL_FREE, "53687091200\n");
    assert_eq!(host.usage().unwrap().pool_available_bytes, Some(50 << 30));
    // Anything but a number is no figure, and the report still succeeds.
    host.sys().set_output(POOL_FREE, "-\n");
    let report = host.usage().unwrap();
    assert_eq!(report.pool_available_bytes, None);
    assert_eq!(report.machines[0].disk_used_bytes, Some(1 << 30));
}

#[test]
fn a_host_without_machines_reports_none_and_asks_zfs_nothing() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    host.sys().clear_calls();
    let report = host.usage().unwrap();
    assert!(report.machines.is_empty());
    assert_eq!(report.pool_available_bytes, None);
    assert!(
        !host.sys().calls().iter().any(|c| c.starts_with("zfs get")),
        "{:?}",
        host.sys().calls()
    );
}

#[test]
fn the_rpc_reports_usage_and_refuses_unknown_fields() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    let reply: Value = serde_json::from_str(&handle_json(&host, r#"{"op":"usage"}"#)).unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["result"]["build"], hearth_host::BUILD);
    assert_eq!(reply["result"]["machines"], serde_json::json!([]));
    // Every operation refuses a field it does not take, those without fields
    // too: a caller never believes an option took effect when it was ignored.
    for op in ["usage", "info", "list", "images"] {
        let request = format!(r#"{{"op":"{op}","machines":["alpha"]}}"#);
        let refused: Value = serde_json::from_str(&handle_json(&host, &request)).unwrap();
        assert_eq!(refused["ok"], false, "{op}: {refused}");
    }
}

#[test]
fn proc_stat_is_read_after_the_command_name_whatever_it_holds() {
    // Fields after the name: state (3) ... utime (14) = 150, stime (15) = 50,
    // starttime (22) = 98765. The name itself holds spaces and parentheses.
    let stat = "1234 (fire (cracker) x) S 1 1234 1234 0 -1 4194560 10 0 0 0 150 50 0 0 20 0 3 0 98765 1000 500";
    let status = "Name:\tfirecracker\nVmPeak:\t 9000 kB\nVmRSS:\t    2048 kB\nThreads:\t3\n";
    assert_eq!(
        parse_process_usage(stat, status).unwrap(),
        ProcessUsage {
            cpu_ns: 2_000_000_000,
            started_ticks: 98765,
            rss_bytes: 2048 * 1024,
        }
    );
    assert!(parse_process_usage(stat, "Name:\tfirecracker\n").is_err());
    assert!(parse_process_usage("1234 firecracker S", status).is_err());
}

#[test]
fn zfs_space_lines_that_do_not_parse_are_skipped() {
    let space = parse_volume_space("tank/machines/a\t10\ntank/machines/b\t-\nnot a line\n");
    assert_eq!(space.len(), 1);
    assert_eq!(space["tank/machines/a"], 10);
}
