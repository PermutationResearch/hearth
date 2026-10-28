//! A checkpoint is a ZFS snapshot of a machine's disk with a stable identity.
mod common;

use common::{TempDir, create, host_with_image};
use hearth_host::host::{Consistency, Host};
use hearth_host::sys::FakeSys;
use serde_json::Value;

const ID: &str = "0123456789abcdef0123456789abcdef";

fn snapshots(host: &Host<FakeSys>) -> Vec<String> {
    host.sys()
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("zfs snapshot") && c.contains("@checkpoint-"))
        .collect()
}

#[test]
fn a_stopped_machine_checkpoints_its_disk_at_rest() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    assert_eq!(checkpoint.machine, "alpha");
    assert_eq!(
        checkpoint.snapshot,
        format!("tank/machines/alpha@checkpoint-{ID}")
    );
    assert_eq!(checkpoint.consistency, Consistency::Stopped);
    assert!(!checkpoint.guid.is_empty() && checkpoint.createtxg > 0);
    assert_eq!(
        snapshots(&host),
        [format!(
            "zfs snapshot -o hearth:checkpoint-consistency=stopped tank/machines/alpha@checkpoint-{ID}"
        )]
    );
}

#[test]
fn a_running_machine_checkpoint_is_only_crash_consistent() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    assert_eq!(checkpoint.consistency, Consistency::Crash);
    assert!(
        host.show("alpha").unwrap().is_running(),
        "a checkpoint never stops the machine"
    );
}

#[test]
fn retrying_a_checkpoint_returns_the_snapshot_already_taken() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let first = host.checkpoint("alpha", ID).unwrap();
    // The machine starts between attempts: the retry still reports what was taken.
    host.start("alpha").unwrap();
    let again = host.checkpoint("alpha", ID).unwrap();
    assert_eq!(again, first);
    assert_eq!(
        snapshots(&host).len(),
        1,
        "a retry must not take a second snapshot"
    );
}

#[test]
fn a_checkpoint_id_must_be_the_control_planes_hex_id() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    for id in [
        "",
        "0123",
        &ID.to_uppercase(),
        "0123456789abcdef0123456789abcde/",
        &format!("{ID}0"),
    ] {
        let err = host.checkpoint("alpha", id).unwrap_err();
        assert!(err.message().contains("32 lowercase hex"), "{id:?}: {err}");
    }
    assert!(host.checkpoint("nobody", ID).is_err());
    assert!(snapshots(&host).is_empty());
}

#[test]
fn the_rpc_reports_the_checkpoint_identity_and_refuses_unknown_fields() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let reply: Value = serde_json::from_str(&hearth_host::rpc::handle_json(
        &host,
        &format!(r#"{{"op":"checkpoint","name":"alpha","id":"{ID}"}}"#),
    ))
    .unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(
        reply["result"]["snapshot"],
        format!("tank/machines/alpha@checkpoint-{ID}")
    );
    assert_eq!(reply["result"]["consistency"], "stopped");
    let refused: Value = serde_json::from_str(&hearth_host::rpc::handle_json(
        &host,
        &format!(r#"{{"op":"checkpoint","name":"alpha","id":"{ID}","quiesce":true}}"#),
    ))
    .unwrap();
    assert_eq!(refused["ok"], false, "{refused}");
}
