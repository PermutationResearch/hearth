//! A checkpoint is a ZFS snapshot of a machine's disk with a stable identity.
mod common;

use common::{TempDir, create, host_with_image};
use hearth_host::host::{Consistency, Host, Resize};
use hearth_host::sys::{FakeSys, Sys};
use serde_json::Value;

const ID: &str = "0123456789abcdef0123456789abcdef";
const LATER: &str = "fedcba9876543210fedcba9876543210";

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

fn rollbacks(host: &Host<FakeSys>) -> Vec<String> {
    host.sys()
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("zfs rollback"))
        .collect()
}

/// Every snapshot of alpha's disk, oldest first, as `zfs list` reports them.
fn alpha_snapshots(host: &Host<FakeSys>) -> Vec<String> {
    host.sys()
        .run(
            "zfs",
            &[
                "list",
                "-H",
                "-t",
                "snapshot,bookmark",
                "-d",
                "1",
                "-s",
                "createtxg",
                "-o",
                "name",
                "tank/machines/alpha",
            ],
        )
        .unwrap()
        .stdout
        .lines()
        .map(String::from)
        .collect()
}

#[test]
fn a_restore_rolls_the_stopped_disk_back_and_names_what_it_destroyed() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    host.sys()
        .run(
            "zfs",
            &["snapshot", "tank/machines/alpha@hearth-auto-hourly-1"],
        )
        .unwrap();
    host.checkpoint("alpha", LATER).unwrap();
    let restored = host.restore("alpha", ID, &checkpoint.guid).unwrap();
    assert_eq!(restored.checkpoint, checkpoint);
    assert_eq!(
        restored.discarded,
        [
            "tank/machines/alpha@hearth-auto-hourly-1".to_string(),
            format!("tank/machines/alpha@checkpoint-{LATER}"),
        ]
    );
    assert_eq!(
        rollbacks(&host),
        [format!(
            "zfs rollback -r tank/machines/alpha@checkpoint-{ID}"
        )],
        "a rollback never destroys clones (-R)"
    );
    assert_eq!(
        alpha_snapshots(&host).last(),
        Some(&format!("tank/machines/alpha@checkpoint-{ID}"))
    );
}

#[test]
fn retrying_a_restore_discards_nothing_more() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    host.checkpoint("alpha", LATER).unwrap();
    host.restore("alpha", ID, &checkpoint.guid).unwrap();
    let again = host.restore("alpha", ID, &checkpoint.guid).unwrap();
    assert!(again.discarded.is_empty(), "{:?}", again.discarded);
}

#[test]
fn a_running_machine_is_not_restored() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    host.start("alpha").unwrap();
    let err = host.restore("alpha", ID, &checkpoint.guid).unwrap_err();
    assert!(err.message().contains("is running"), "{err}");
    assert!(rollbacks(&host).is_empty());
}

#[test]
fn a_restore_needs_the_published_snapshot() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    let err = host
        .restore("alpha", ID, "42")
        .expect_err("a snapshot with another guid is not the published checkpoint");
    assert!(
        err.message().contains("not the published checkpoint"),
        "{err}"
    );
    let err = host.restore("alpha", LATER, &checkpoint.guid).unwrap_err();
    assert!(err.message().contains("no checkpoint"), "{err}");
    host.sys()
        .run(
            "zfs",
            &[
                "snapshot",
                &format!("tank/machines/alpha@checkpoint-{LATER}"),
            ],
        )
        .unwrap();
    let err = host.restore("alpha", LATER, &checkpoint.guid).unwrap_err();
    assert!(err.message().contains("not a Hearth checkpoint"), "{err}");
    let err = host.restore("alpha", "0123", &checkpoint.guid).unwrap_err();
    assert!(err.message().contains("32 lowercase hex"), "{err}");
    assert!(rollbacks(&host).is_empty());
}

#[test]
fn a_disk_resized_after_its_checkpoint_is_not_restored() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    host.resize(
        "alpha",
        &Resize {
            disk_gib: Some(8),
            ..Default::default()
        },
    )
    .unwrap();
    let err = host
        .restore("alpha", ID, &checkpoint.guid)
        .expect_err("a disk resized after its checkpoint is not restored");
    assert!(err.message().contains("resized"), "{err}");
    assert!(rollbacks(&host).is_empty());
}

#[test]
fn a_newer_snapshot_with_a_clone_refuses_the_restore() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    host.sys().fail_next(
        "zfs rollback",
        "cannot rollback to 'tank/machines/alpha@checkpoint-0123456789abcdef0123456789abcdef': clones of previous snapshots exist",
        1,
    );
    let err = host.restore("alpha", ID, &checkpoint.guid).unwrap_err();
    assert!(
        err.message().contains("clones of previous snapshots"),
        "{err}"
    );
}

#[test]
fn the_rpc_restores_and_refuses_unknown_fields() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    let reply: Value = serde_json::from_str(&hearth_host::rpc::handle_json(
        &host,
        &format!(
            r#"{{"op":"restore","name":"alpha","id":"{ID}","guid":"{}"}}"#,
            checkpoint.guid
        ),
    ))
    .unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(
        reply["result"]["checkpoint"]["snapshot"],
        format!("tank/machines/alpha@checkpoint-{ID}")
    );
    assert_eq!(reply["result"]["discarded"], serde_json::json!([]));
    let refused: Value = serde_json::from_str(&hearth_host::rpc::handle_json(
        &host,
        &format!(
            r#"{{"op":"restore","name":"alpha","id":"{ID}","guid":"{}","force":true}}"#,
            checkpoint.guid
        ),
    ))
    .unwrap();
    assert_eq!(refused["ok"], false, "{refused}");
}

fn destroys(host: &Host<FakeSys>) -> Vec<String> {
    host.sys()
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("zfs destroy"))
        .collect()
}

#[test]
fn a_machine_lists_only_its_checkpoints_oldest_first() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let first = host.checkpoint("alpha", ID).unwrap();
    host.sys()
        .run(
            "zfs",
            &[
                "snapshot",
                "tank/machines/alpha@hearth-auto-hourly-20261028T000000Z",
            ],
        )
        .unwrap();
    let later = host.checkpoint("alpha", LATER).unwrap();
    let listed = host.checkpoints("alpha").unwrap();
    assert_eq!(listed.checkpoints, [first, later]);
    assert!(listed.now_unix > 0, "the host reports its own clock");
}

#[test]
fn a_release_destroys_only_that_checkpoint_and_a_retry_nothing_more() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let first = host.checkpoint("alpha", ID).unwrap();
    let later = host.checkpoint("alpha", LATER).unwrap();
    let released = host.release_checkpoint("alpha", ID, &first.guid).unwrap();
    assert!(released.released);
    assert_eq!(released.snapshot, first.snapshot);
    assert_eq!(
        destroys(&host),
        [format!("zfs destroy {}", first.snapshot)],
        "a plain destroy of that one snapshot"
    );
    assert_eq!(
        alpha_snapshots(&host),
        std::slice::from_ref(&later.snapshot)
    );
    let again = host.release_checkpoint("alpha", ID, &first.guid).unwrap();
    assert!(!again.released, "already gone");
    assert_eq!(destroys(&host).len(), 1);
}

#[test]
fn a_release_needs_the_published_snapshot() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    let err = host
        .release_checkpoint("alpha", ID, "424242")
        .expect_err("a snapshot with another guid is not released");
    assert!(err.message().contains("not the checkpoint"), "{err}");
    assert!(destroys(&host).is_empty());
    assert_eq!(alpha_snapshots(&host), [checkpoint.snapshot]);
}

#[test]
fn a_checkpoint_with_a_clone_is_not_released() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    host.sys().fail_next(
        "zfs destroy",
        "cannot destroy 'tank/machines/alpha@checkpoint-0123456789abcdef0123456789abcdef': snapshot has dependent clones",
        1,
    );
    let err = host
        .release_checkpoint("alpha", ID, &checkpoint.guid)
        .unwrap_err();
    assert!(err.message().contains("dependent clones"), "{err}");
    assert_eq!(alpha_snapshots(&host), [checkpoint.snapshot]);
}

#[test]
fn the_rpc_lists_and_releases_checkpoints_and_refuses_unknown_fields() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    let rpc = |request: &str| -> Value {
        serde_json::from_str(&hearth_host::rpc::handle_json(&host, request)).unwrap()
    };
    let listed = rpc(r#"{"op":"checkpoints","name":"alpha"}"#);
    assert_eq!(listed["ok"], true, "{listed}");
    assert_eq!(
        listed["result"]["checkpoints"][0]["snapshot"],
        checkpoint.snapshot
    );
    assert!(listed["result"]["now_unix"].as_u64().unwrap() > 0);
    let refused = rpc(r#"{"op":"checkpoints","name":"alpha","all":true}"#);
    assert_eq!(refused["ok"], false, "{refused}");
    let released = rpc(&format!(
        r#"{{"op":"release_checkpoint","name":"alpha","id":"{ID}","guid":"{}"}}"#,
        checkpoint.guid
    ));
    assert_eq!(released["ok"], true, "{released}");
    assert_eq!(released["result"]["released"], true);
    let refused = rpc(&format!(
        r#"{{"op":"release_checkpoint","name":"alpha","id":"{ID}","guid":"{}","recursive":true}}"#,
        checkpoint.guid
    ));
    assert_eq!(refused["ok"], false, "{refused}");
}
