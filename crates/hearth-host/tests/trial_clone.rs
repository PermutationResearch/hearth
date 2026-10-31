//! Trial clones (docs/plans/machine-aware-tools.md, slice 2): a copy of a
//! machine that may be running, snapshotted as a checkpoint is and recorded
//! with that consistency; a machine like any other once made, with the same
//! no-forwarding filter on its TAP; and gone without a trace once deleted.
mod common;

use common::{TempDir, access, create, dataset_absent, host_with_image};
use hearth_host::host::Host;
use hearth_host::sys::{FakeSys, Sys};

const SNAPSHOT: &str = "tank/machines/alpha@clone-trial";

fn consistency(host: &Host<FakeSys>) -> Option<String> {
    let out = host
        .sys()
        .run(
            "zfs",
            &[
                "get",
                "-H",
                "-o",
                "value",
                "hearth:checkpoint-consistency",
                SNAPSHOT,
            ],
        )
        .unwrap();
    out.success().then(|| out.stdout.trim().to_string())
}

fn tables(sys: &FakeSys) -> Vec<String> {
    let output = sys.run("nft", &["-j", "list", "tables"]).unwrap();
    let value: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
    value["nftables"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry.get("table"))
        .map(|entry| entry["name"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn a_running_machine_is_copied_as_a_power_cut_would_leave_it() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    dataset_absent(&host, "trial");
    let trial = host.trial_clone("alpha", "trial", Some(access())).unwrap();
    assert_eq!(trial.cloned_from.as_deref(), Some("alpha"));
    assert!(
        host.show("alpha").unwrap().is_running(),
        "the source keeps running"
    );
    assert_eq!(consistency(&host).as_deref(), Some("crash"));
    let calls = host.sys().calls();
    let flushed = calls
        .iter()
        .position(|c| c == "blockdev --flushbufs /dev/zvol/tank/machines/alpha");
    let snapshot = calls.iter().position(|c| {
        c.starts_with("zfs snapshot") && c.ends_with("tank/machines/alpha@clone-trial")
    });
    assert!(
        matches!((flushed, snapshot), (Some(f), Some(s)) if f < s),
        "the device's cached writes are flushed before the snapshot: {calls:#?}"
    );
    assert!(
        calls.iter().any(|c| c
            == "zfs clone -o volmode=dev -o compression=lz4 \
                    tank/machines/alpha@clone-trial tank/machines/trial"),
        "{calls:#?}"
    );
    // An ordinary clone still refuses a running source.
    dataset_absent(&host, "beta");
    assert!(host.clone_machine("alpha", "beta", None).is_err());
}

#[test]
fn a_stopped_machine_is_copied_at_rest() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    dataset_absent(&host, "trial");
    host.trial_clone("alpha", "trial", Some(access())).unwrap();
    assert_eq!(consistency(&host).as_deref(), Some("stopped"));
    assert!(
        !host.sys().calls().iter().any(|c| c.starts_with("blockdev")),
        "a stopped machine has nothing cached to flush"
    );
}

#[test]
fn a_trial_gets_the_filter_every_machine_gets() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    let alpha = host.start("alpha").unwrap().slot;
    dataset_absent(&host, "trial");
    host.trial_clone("alpha", "trial", Some(access())).unwrap();
    let trial = host.start("trial").unwrap().slot;
    assert_ne!(trial, alpha, "a trial has its own address");
    let tables = tables(host.sys());
    for slot in [alpha, trial] {
        assert!(
            tables.contains(&format!("hearth_{}", slot.tap())),
            "{} has no filter: {tables:?}",
            slot.tap()
        );
    }
}

#[test]
fn a_deleted_trial_leaves_no_volume_or_snapshot_and_the_source_runs_on() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create(&host, "alpha");
    host.start("alpha").unwrap();
    dataset_absent(&host, "trial");
    host.trial_clone("alpha", "trial", Some(access())).unwrap();
    // FakeSys powers off every guest at once, so the trial is deleted
    // unstarted here; starting one is `a_trial_gets_the_filter_every_machine_gets`.
    host.delete("trial").unwrap();
    assert!(host.show("trial").is_err());
    assert_eq!(consistency(&host), None, "the trial's snapshot is gone");
    let calls = host.sys().calls();
    assert!(
        calls
            .iter()
            .any(|c| c == "zfs destroy -r tank/machines/trial"),
        "{calls:#?}"
    );
    assert!(
        !calls.iter().any(|c| c.contains("promote")),
        "deleting a trial never promotes anything"
    );
    assert!(host.show("alpha").unwrap().is_running());
}
