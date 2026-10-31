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
fn a_checkpoint_of_a_never_started_machine_keeps_its_identity() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.sys().clear_calls();
    host.checkpoint("alpha", ID).unwrap();
    let calls = host.sys().calls();
    let identity = calls
        .iter()
        .position(|c| c == "guestfs personalize /dev/zvol/tank/machines/alpha")
        .expect("the pending identity is written first");
    let snapshot = calls
        .iter()
        .position(|c| c.starts_with("zfs snapshot "))
        .expect("snapshot taken");
    assert!(identity < snapshot, "{calls:?}");
    assert!(!host.layout().identity_pending("alpha").exists());
    host.sys().clear_calls();
    host.start("alpha").unwrap();
    assert!(
        !host.sys().calls().iter().any(|c| c.starts_with("guestfs ")),
        "the identity is written once: {:?}",
        host.sys().calls()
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
fn a_running_machine_checkpoint_flushes_the_device_before_the_snapshot() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    host.checkpoint("alpha", ID).unwrap();
    let calls = host.sys().calls();
    let flushed = calls
        .iter()
        .position(|c| c == "blockdev --flushbufs /dev/zvol/tank/machines/alpha");
    let snapshot = calls
        .iter()
        .position(|c| c.starts_with("zfs snapshot") && c.contains("@checkpoint-"));
    assert!(
        matches!((flushed, snapshot), (Some(f), Some(s)) if f < s),
        "the device's cached writes are flushed before the snapshot: {calls:#?}"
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

const RESTORE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BEFORE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const KEPT: &str = "tank/kept/alpha/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// The zfs commands that could lose data: a rollback or any destroy.
fn losses(host: &Host<FakeSys>) -> Vec<String> {
    host.sys()
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("zfs rollback") || c.starts_with("zfs destroy"))
        .collect()
}

/// The clones a restore made: those into `<machine>.restoring`.
fn restore_clones(host: &Host<FakeSys>) -> Vec<String> {
    calls_starting(host, "zfs clone")
        .into_iter()
        .filter(|c| c.ends_with(".restoring"))
        .collect()
}

fn calls_starting(host: &Host<FakeSys>, prefix: &str) -> Vec<String> {
    host.sys()
        .calls()
        .into_iter()
        .filter(|c| c.starts_with(prefix))
        .collect()
}

/// Every snapshot of `dataset`, oldest first, as `zfs list` reports them.
fn snapshots_of(host: &Host<FakeSys>, dataset: &str) -> Vec<String> {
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
                dataset,
            ],
        )
        .unwrap()
        .stdout
        .lines()
        .map(String::from)
        .collect()
}

fn alpha_snapshots(host: &Host<FakeSys>) -> Vec<String> {
    snapshots_of(host, "tank/machines/alpha")
}

/// The snapshot `dataset` was cloned from, as `zfs list -o origin` reports it.
fn origin_of(host: &Host<FakeSys>, dataset: &str) -> String {
    host.sys()
        .run("zfs", &["list", "-H", "-t", "volume", "-o", "name,origin"])
        .unwrap()
        .stdout
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{dataset}\t")))
        .unwrap_or_else(|| panic!("no volume {dataset}"))
        .to_string()
}

fn checkpoint_at(dataset: &str, id: &str) -> String {
    format!("{dataset}@checkpoint-{id}")
}

#[test]
fn a_restore_swaps_in_a_clone_of_the_checkpoint_and_destroys_nothing() {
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
    let restored = host
        .restore("alpha", ID, &checkpoint.guid, RESTORE, BEFORE)
        .unwrap();
    assert!(
        losses(&host).is_empty(),
        "a restore keeps every snapshot: {:?}",
        losses(&host)
    );
    assert_eq!(
        restore_clones(&host),
        [format!(
            "zfs clone -o volmode=dev -o compression=lz4 {} tank/machines/alpha.restoring",
            checkpoint.snapshot
        )]
    );
    assert_eq!(restored.kept, KEPT);
    assert_eq!(
        snapshots_of(&host, KEPT),
        [
            checkpoint_at(KEPT, ID),
            format!("{KEPT}@hearth-auto-hourly-1"),
            checkpoint_at(KEPT, LATER),
            checkpoint_at(KEPT, BEFORE),
        ],
        "the replaced disk keeps its whole history, its head last"
    );
    assert_eq!(restored.checkpoint.guid, checkpoint.guid);
    assert_eq!(restored.checkpoint.snapshot, checkpoint_at(KEPT, ID));
    assert_eq!(restored.before.snapshot, checkpoint_at(KEPT, BEFORE));
    assert_eq!(restored.before.consistency, Consistency::Stopped);
    assert_eq!(
        origin_of(&host, "tank/machines/alpha"),
        checkpoint_at(KEPT, ID),
        "the machine's disk is a clone of the checkpoint"
    );
    assert!(alpha_snapshots(&host).is_empty());
}

#[test]
fn retrying_a_restore_makes_no_second_swap() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    let first = host
        .restore("alpha", ID, &checkpoint.guid, RESTORE, BEFORE)
        .unwrap();
    let again = host
        .restore("alpha", ID, &checkpoint.guid, RESTORE, BEFORE)
        .unwrap();
    assert_eq!(again, first);
    assert_eq!(restore_clones(&host).len(), 1);
    assert_eq!(calls_starting(&host, "zfs rename").len(), 2);
    assert_eq!(
        calls_starting(&host, &format!("zfs snapshot -o hearth:checkpoint-consistency=stopped tank/machines/alpha@checkpoint-{BEFORE}")).len(),
        1
    );
}

#[test]
fn a_restore_interrupted_mid_swap_finishes_on_retry() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    for step in ["restore-cloned", "restore-kept"] {
        let tmp = TempDir::new();
        let host = host_with_image(&tmp);
        create(&host, "alpha");
        let checkpoint = host.checkpoint("alpha", ID).unwrap();
        host.sys().crash_at(step);
        assert!(
            catch_unwind(AssertUnwindSafe(|| {
                host.restore("alpha", ID, &checkpoint.guid, RESTORE, BEFORE)
            }))
            .is_err()
        );
        let restored = host
            .restore("alpha", ID, &checkpoint.guid, RESTORE, BEFORE)
            .unwrap_or_else(|e| panic!("retry after {step}: {e}"));
        assert_eq!(restored.kept, KEPT, "after {step}");
        assert_eq!(
            origin_of(&host, "tank/machines/alpha"),
            checkpoint_at(KEPT, ID),
            "after {step}"
        );
        assert_eq!(restore_clones(&host).len(), 1, "after {step}");
        assert!(losses(&host).is_empty(), "after {step}");
    }
}

#[test]
fn restoring_the_replaced_disks_checkpoint_undoes_a_restore() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    let first = host
        .restore("alpha", ID, &checkpoint.guid, RESTORE, BEFORE)
        .unwrap();
    const UNDO: &str = "cccccccccccccccccccccccccccccccc";
    const UNDO_BEFORE: &str = "dddddddddddddddddddddddddddddddd";
    let undone = host
        .restore("alpha", BEFORE, &first.before.guid, UNDO, UNDO_BEFORE)
        .unwrap();
    assert_eq!(
        origin_of(&host, "tank/machines/alpha"),
        checkpoint_at(KEPT, BEFORE),
        "the machine is a clone of the head the first restore replaced"
    );
    assert_eq!(undone.kept, format!("tank/kept/alpha/{UNDO}"));
    assert_eq!(
        snapshots_of(&host, &undone.kept),
        [checkpoint_at(&undone.kept, UNDO_BEFORE)],
        "the restored disk is kept too"
    );
    assert!(losses(&host).is_empty());
}

#[test]
fn a_running_machine_is_not_restored() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    host.start("alpha").unwrap();
    let err = host
        .restore("alpha", ID, &checkpoint.guid, RESTORE, BEFORE)
        .unwrap_err();
    assert!(err.message().contains("is running"), "{err}");
    assert!(restore_clones(&host).is_empty());
}

#[test]
fn a_restore_needs_the_published_snapshot() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    let restore = |id: &str, guid: &str| host.restore("alpha", id, guid, RESTORE, BEFORE);
    let err = restore(ID, "42")
        .expect_err("a snapshot with another guid is not the published checkpoint");
    assert!(
        err.message().contains("not the published checkpoint"),
        "{err}"
    );
    let err = restore(LATER, &checkpoint.guid).unwrap_err();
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
    let err = restore(LATER, &checkpoint.guid).unwrap_err();
    assert!(err.message().contains("not a Hearth checkpoint"), "{err}");
    let err = restore("0123", &checkpoint.guid).unwrap_err();
    assert!(err.message().contains("32 lowercase hex"), "{err}");
    let err = host
        .restore("alpha", ID, &checkpoint.guid, RESTORE, ID)
        .unwrap_err();
    assert!(err.message().contains("id of its own"), "{err}");
    assert!(restore_clones(&host).is_empty());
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
        .restore("alpha", ID, &checkpoint.guid, RESTORE, BEFORE)
        .expect_err("a disk resized after its checkpoint is not restored");
    assert!(err.message().contains("resized"), "{err}");
    assert!(restore_clones(&host).is_empty());
}

#[test]
fn a_restore_never_adopts_another_restores_leftover_clone() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    host.checkpoint("alpha", LATER).unwrap();
    host.sys()
        .run(
            "zfs",
            &[
                "clone",
                &checkpoint_at("tank/machines/alpha", LATER),
                "tank/machines/alpha.restoring",
            ],
        )
        .unwrap();
    let err = host
        .restore("alpha", ID, &checkpoint.guid, RESTORE, BEFORE)
        .unwrap_err();
    assert!(err.message().contains("left by another restore"), "{err}");
    assert!(calls_starting(&host, "zfs rename").is_empty());
}

#[test]
fn the_rpc_restores_and_refuses_unknown_fields() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    let rpc = |request: String| -> Value {
        serde_json::from_str(&hearth_host::rpc::handle_json(&host, &request)).unwrap()
    };
    let without_ids = rpc(format!(
        r#"{{"op":"restore","name":"alpha","id":"{ID}","guid":"{}"}}"#,
        checkpoint.guid
    ));
    assert_eq!(
        without_ids["ok"], false,
        "the restore and before ids are required: {without_ids}"
    );
    let reply = rpc(format!(
        r#"{{"op":"restore","name":"alpha","id":"{ID}","guid":"{}","restore":"{RESTORE}","before":"{BEFORE}"}}"#,
        checkpoint.guid
    ));
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(
        reply["result"]["checkpoint"]["snapshot"],
        checkpoint_at(KEPT, ID)
    );
    assert_eq!(reply["result"]["kept"], KEPT);
    assert_eq!(
        reply["result"]["before"]["snapshot"],
        checkpoint_at(KEPT, BEFORE)
    );
    let refused = rpc(format!(
        r#"{{"op":"restore","name":"alpha","id":"{ID}","guid":"{}","restore":"{RESTORE}","before":"{BEFORE}","force":true}}"#,
        checkpoint.guid
    ));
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

/// alpha after one restore to ID: the machine is a clone of kept@ID, the
/// kept disk holds ID, LATER and BEFORE, and the machine took AFTER since.
fn restored_once(host: &Host<FakeSys>) -> hearth_host::host::Restored {
    create(host, "alpha");
    let checkpoint = host.checkpoint("alpha", ID).unwrap();
    host.checkpoint("alpha", LATER).unwrap();
    let restored = host
        .restore("alpha", ID, &checkpoint.guid, RESTORE, BEFORE)
        .unwrap();
    host.checkpoint("alpha", AFTER).unwrap();
    host.sys().clear_calls();
    restored
}

const AFTER: &str = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";

#[test]
fn a_machine_lists_its_checkpoints_across_its_kept_disks() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    restored_once(&host);
    let listed = host.checkpoints("alpha").unwrap();
    let snapshots: Vec<_> = listed
        .checkpoints
        .iter()
        .map(|c| c.snapshot.clone())
        .collect();
    assert_eq!(
        snapshots,
        [
            checkpoint_at(KEPT, ID),
            checkpoint_at(KEPT, LATER),
            checkpoint_at(KEPT, BEFORE),
            checkpoint_at("tank/machines/alpha", AFTER),
        ],
        "oldest first, wherever each lives"
    );
    assert_eq!(
        listed.held,
        [checkpoint_at(KEPT, ID)],
        "the machine is a clone of ID"
    );
    assert_eq!(listed.kept.len(), 1);
    assert_eq!(listed.kept[0].dataset, KEPT);
    assert_eq!(listed.kept[0].restore, RESTORE);
    assert_eq!(
        listed.kept[0].doomed,
        [checkpoint_at(KEPT, LATER), checkpoint_at(KEPT, BEFORE)],
        "dropping it destroys what is newer than the machine's origin; ID moves to the machine"
    );
}

#[test]
fn a_release_finds_a_checkpoint_on_a_kept_disk() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    restored_once(&host);
    let later = host.checkpoints("alpha").unwrap().checkpoints[1].clone();
    let released = host
        .release_checkpoint("alpha", LATER, &later.guid)
        .unwrap();
    assert!(released.released);
    assert_eq!(released.snapshot, checkpoint_at(KEPT, LATER));
    assert_eq!(
        losses(&host),
        [format!("zfs destroy {}", checkpoint_at(KEPT, LATER))]
    );
    let id = host.checkpoints("alpha").unwrap().checkpoints[0].clone();
    let err = host.release_checkpoint("alpha", ID, &id.guid).unwrap_err();
    assert!(
        err.message().contains("dependent clones"),
        "the machine's origin is never destroyed under it: {err}"
    );
}

#[test]
fn a_kept_disk_is_dropped_only_when_every_checkpoint_it_would_destroy_is_retired() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    restored_once(&host);
    let err = host
        .drop_kept("alpha", RESTORE, &[LATER.to_string()])
        .unwrap_err();
    assert!(err.message().contains(BEFORE), "{err}");
    assert!(losses(&host).is_empty());
    assert!(calls_starting(&host, "zfs promote").is_empty());
    let dropped = host
        .drop_kept("alpha", RESTORE, &[LATER.to_string(), BEFORE.to_string()])
        .unwrap();
    assert!(dropped.dropped);
    assert_eq!(
        calls_starting(&host, "zfs promote"),
        ["zfs promote tank/machines/alpha"],
        "the machine takes the history it was cloned from first"
    );
    assert_eq!(losses(&host), [format!("zfs destroy -r {KEPT}")]);
    assert!(!host.sys().has_volume(KEPT));
    assert_eq!(
        alpha_snapshots(&host),
        [
            checkpoint_at("tank/machines/alpha", ID),
            checkpoint_at("tank/machines/alpha", AFTER),
        ],
        "ID survives, now on the machine's disk"
    );
    let again = host
        .drop_kept("alpha", RESTORE, &[LATER.to_string(), BEFORE.to_string()])
        .unwrap();
    assert!(!again.dropped, "already gone");
}

#[test]
fn deleting_a_machine_leaves_no_kept_disk() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    restored_once(&host);
    host.delete("alpha").unwrap();
    assert!(!host.sys().has_volume(KEPT));
    assert!(!host.sys().has_volume("tank/machines/alpha"));
}

#[test]
fn the_rpc_drops_a_kept_disk_and_refuses_unknown_fields() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    restored_once(&host);
    let rpc = |request: String| -> Value {
        serde_json::from_str(&hearth_host::rpc::handle_json(&host, &request)).unwrap()
    };
    let refused = rpc(format!(
        r#"{{"op":"drop_kept","name":"alpha","restore":"{RESTORE}","retired":["{LATER}","{BEFORE}"],"force":true}}"#
    ));
    assert_eq!(refused["ok"], false, "{refused}");
    let dropped = rpc(format!(
        r#"{{"op":"drop_kept","name":"alpha","restore":"{RESTORE}","retired":["{LATER}","{BEFORE}"]}}"#
    ));
    assert_eq!(dropped["ok"], true, "{dropped}");
    assert_eq!(dropped["result"]["dropped"], true);
    assert_eq!(dropped["result"]["kept"], KEPT);
}
