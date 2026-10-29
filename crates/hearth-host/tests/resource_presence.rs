//! Native presence observes partial resources without recovery or mutation.
mod common;

use std::fs;
use std::os::unix::fs::symlink;

use common::{TempDir, dataset_absent, host_with_image};
use hearth_host::host::{CreateRequest, Host};
use hearth_host::rpc::handle_json;
use hearth_host::sys::{FakeSys, Sys};
use serde_json::{Value, json};

fn presence(host: &Host<FakeSys>, name: &str) -> Value {
    serde_json::from_str(&handle_json(
        host,
        &json!({"op":"resource_presence","name":name}).to_string(),
    ))
    .unwrap()
}

#[test]
fn unreadable_machine_inventory_is_an_error() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    fs::write(host.layout().machines_dir(), b"not a directory").unwrap();
    assert!(
        host.list().is_err(),
        "an unknown machine inventory is not empty"
    );
}

#[test]
fn unreadable_image_inventory_is_an_error() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    fs::remove_dir_all(host.layout().images_dir()).unwrap();
    fs::write(host.layout().images_dir(), b"not a directory").unwrap();
    assert!(
        host.images().is_err(),
        "an unknown image inventory is not empty"
    );
}

#[test]
fn missing_inventories_are_empty() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    assert!(host.list().unwrap().is_empty());
    fs::remove_dir_all(host.layout().images_dir()).unwrap();
    assert!(host.images().unwrap().is_empty());
}

#[test]
fn unrecorded_state_directory_is_present_without_recovery() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    let directory = host.layout().machine_dir("alpha");
    fs::create_dir_all(&directory).unwrap();
    fs::write(directory.join("incomplete"), b"retained interrupted create").unwrap();
    host.sys().clear_calls();
    assert_eq!(presence(&host, "alpha"), json!({"ok":true,"result":true}));
    assert_eq!(
        fs::read(directory.join("incomplete")).unwrap(),
        b"retained interrupted create"
    );
    assert!(
        !host.layout().machine_json("alpha").exists(),
        "inspection cannot adopt partial state"
    );
    assert!(
        host.sys().calls().is_empty(),
        "existing state alone establishes presence"
    );
}

#[test]
fn any_state_object_including_dangling_symlink_is_present() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    fs::create_dir_all(host.layout().machines_dir()).unwrap();
    fs::write(host.layout().machine_dir("alpha"), b"unexpected file").unwrap();
    symlink(tmp.0.join("absent"), host.layout().machine_dir("beta")).unwrap();
    for name in ["alpha", "beta"] {
        assert_eq!(
            presence(&host, name),
            json!({"ok":true,"result":true}),
            "state object for {name} cannot be discarded as absence"
        );
    }
}

#[test]
fn failed_rollback_dataset_remains_present_without_a_machine_record() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    dataset_absent(&host, "alpha");
    host.sys().fail_next(
        "zfs set volsize=4G tank/machines/alpha",
        "scripted volume growth failure",
        1,
    );
    host.sys().fail_next(
        "zfs destroy -r tank/machines/alpha",
        "scripted rollback permission denied",
        1,
    );
    let error = host
        .create(&CreateRequest {
            name: "alpha".into(),
            image: "ubuntu".into(),
            vcpus: 1,
            mem_mib: 256,
            disk_gib: Some(4),
            cert_access: None,
            artifact: None,
        })
        .unwrap_err();
    assert!(
        error.message().contains("scripted volume growth failure"),
        "{error}"
    );
    assert!(
        error
            .message()
            .contains("scripted rollback permission denied"),
        "{error}"
    );
    assert!(host.sys().has_volume("tank/machines/alpha"));
    assert!(!host.layout().machine_dir("alpha").exists());
    assert!(
        host.list().unwrap().is_empty(),
        "catalog enumeration cannot see the orphan dataset"
    );
    host.sys().clear_calls();
    assert_eq!(presence(&host, "alpha"), json!({"ok":true,"result":true}));
    assert!(
        host.sys().has_volume("tank/machines/alpha"),
        "presence cannot delete an unrecorded volume"
    );
    assert_eq!(host.sys().calls(), ["zfs list -H -o name -r tank"]);
}

#[test]
fn successful_pool_inventory_proves_exact_resource_absence() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    host.sys()
        .run(
            "zfs",
            &["create", "-s", "-V", "2G", "tank/machines/alpha-other"],
        )
        .unwrap();
    assert_eq!(
        presence(&host, "alpha"),
        json!({"ok":true,"result":false}),
        "a related name is not this exact native dataset"
    );
}

#[test]
fn zfs_inventory_failure_cannot_report_absence() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    host.sys().fail_next(
        "zfs list -H -o name -r tank",
        "pool inventory permission denied",
        1,
    );
    let response = presence(&host, "alpha");
    assert_eq!(response["ok"], false, "{response}");
    assert!(
        response["error"]
            .as_str()
            .unwrap()
            .contains("pool inventory permission denied"),
        "{response}"
    );
    assert!(
        response.get("result").is_none(),
        "an inventory error has no absence result"
    );
}

#[test]
fn invalid_native_name_is_rejected_before_inspection() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    host.sys().clear_calls();
    let response = presence(&host, "../alpha");
    assert_eq!(response["ok"], false, "{response}");
    assert!(host.sys().calls().is_empty());
}
