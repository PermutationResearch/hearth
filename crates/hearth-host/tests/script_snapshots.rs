mod common;

use base64::{Engine, engine::general_purpose::STANDARD};
use common::TempDir;
use hearth_host::{
    host::{Host, HostConfig},
    rpc,
    sys::FakeSys,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    time::Duration,
};

fn fixture(tmp: &TempDir, enabled: bool) -> Host<FakeSys> {
    let root = fs::canonicalize(&tmp.0).unwrap().join("state");
    let store = root.join("script-snapshots");
    fs::create_dir_all(&store).unwrap();
    fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
    let host = Host::new(
        HostConfig {
            root,
            pool: "tank".into(),
            firecracker: "firecracker".into(),
            boot_timeout: Duration::from_secs(5),
            stop_timeout: Duration::from_secs(2),
        },
        FakeSys::new(),
    );
    let host = if enabled {
        host.with_script_snapshots()
    } else {
        host
    };
    host.sys().set_output(
        "id -u",
        &format!("{}\n", fs::metadata(&store).unwrap().uid()),
    );
    host.sys().set_output(
        "zfs list -H -o name,type,mountpoint tank/script-snapshots",
        &format!("tank/script-snapshots\tfilesystem\t{}\n", store.display()),
    );
    host.sys().set_output(
        "zfs get -H -o value sync tank/script-snapshots",
        "standard\n",
    );
    host.sys().set_output(
        &format!("findmnt -n -T {} -o SOURCE,FSTYPE", store.display()),
        "tank/script-snapshots zfs\n",
    );
    host
}

fn call(host: &Host<FakeSys>, request: Value) -> Value {
    serde_json::from_str(&rpc::handle_json(host, &request.to_string())).unwrap()
}

#[test]
fn snapshot_inventory_pages_distinct_published_and_partial_digests() {
    let tmp = TempDir::new();
    let host = fixture(&tmp, true);
    let directory = fs::canonicalize(&tmp.0)
        .unwrap()
        .join("state/script-snapshots");
    let a = "1".repeat(64);
    let b = "2".repeat(64);
    let c = "3".repeat(64);
    fs::write(directory.join(&a), b"published").unwrap();
    fs::write(directory.join(format!(".{a}.partial")), b"partial").unwrap();
    fs::write(directory.join(format!(".{b}.partial")), b"partial").unwrap();
    fs::write(directory.join(&c), b"published").unwrap();
    fs::write(directory.join("unrelated"), b"keep").unwrap();
    let first = call(&host, json!({"op":"script_snapshot_inventory", "limit":2}));
    assert_eq!(first["ok"], true, "{first}");
    assert_eq!(first["result"]["digests"], json!([a, b]));
    assert_eq!(first["result"]["next"], b);
    let second = call(
        &host,
        json!({"op":"script_snapshot_inventory", "limit":2, "after":b}),
    );
    assert_eq!(second["result"]["digests"], json!([c]));
    assert_eq!(second["result"]["next"], Value::Null);
    assert_eq!(
        call(&host, json!({"op":"script_snapshot_inventory", "limit":0}))["ok"],
        false
    );
    assert_eq!(
        call(
            &host,
            json!({"op":"script_snapshot_inventory", "limit":129})
        )["ok"],
        false
    );
    assert_eq!(
        call(
            &host,
            json!({"op":"script_snapshot_inventory", "limit":2, "after":"../bad"})
        )["ok"],
        false
    );
}

#[test]
fn snapshot_removal_is_retryable_and_confined_to_verified_store() {
    let tmp = TempDir::new();
    let host = fixture(&tmp, true);
    let directory = fs::canonicalize(&tmp.0)
        .unwrap()
        .join("state/script-snapshots");
    let hash = "a".repeat(64);
    let other = "b".repeat(64);
    fs::write(directory.join(&hash), b"published").unwrap();
    fs::write(directory.join(format!(".{hash}.partial")), b"partial").unwrap();
    fs::write(directory.join(&other), b"keep").unwrap();
    assert_eq!(
        call(&host, json!({"op":"script_snapshot_remove", "sha256":hash}))["ok"],
        false
    );
    assert_eq!(
        call(
            &host,
            json!({"op":"script_snapshot_remove_fenced", "sha256":hash, "generation":1})
        )["ok"],
        false
    );
    assert!(directory.join(&hash).exists());
    let host = host.with_script_snapshot_removal();
    assert_eq!(
        call(&host, json!({"op":"script_snapshot_remove", "sha256":hash}))["ok"],
        false
    );
    assert_eq!(
        call(
            &host,
            json!({"op":"script_snapshot_remove_fenced", "sha256":"../bad", "generation":1})
        )["ok"],
        false
    );
    host.sys().set_output(
        "zfs get -H -o value sync tank/script-snapshots",
        "disabled\n",
    );
    assert_eq!(
        call(
            &host,
            json!({"op":"script_snapshot_remove_fenced", "sha256":hash, "generation":1})
        )["ok"],
        false
    );
    assert!(directory.join(&hash).exists());
    host.sys().set_output(
        "zfs get -H -o value sync tank/script-snapshots",
        "standard\n",
    );
    assert_eq!(
        call(
            &host,
            json!({"op":"script_snapshot_remove_fenced", "sha256":hash, "generation":1})
        )["ok"],
        true
    );
    assert_eq!(
        call(
            &host,
            json!({"op":"script_snapshot_remove_fenced", "sha256":hash, "generation":1})
        )["ok"],
        true
    );
    assert!(!directory.join(&hash).exists());
    assert!(!directory.join(format!(".{hash}.partial")).exists());
    assert_eq!(fs::read(directory.join(&other)).unwrap(), b"keep");
    std::os::unix::fs::symlink(
        directory.join(&other),
        directory.join(format!(".{other}.partial")),
    )
    .unwrap();
    assert_eq!(
        call(
            &host,
            json!({"op":"script_snapshot_remove_fenced", "sha256":other, "generation":2})
        )["ok"],
        false
    );
    assert_eq!(fs::read(directory.join(&other)).unwrap(), b"keep");
    fs::remove_file(directory.join(format!(".{other}.partial"))).unwrap();
    let restarted = fixture(&tmp, true).with_script_snapshot_removal();
    assert_eq!(
        call(
            &restarted,
            json!({"op":"script_snapshot_remove_fenced", "sha256":other, "generation":2})
        )["ok"],
        true
    );
    assert!(!directory.join(other).exists());
}

#[test]
fn fenced_removal_does_not_delete_a_later_publication_on_retry_or_restart() {
    let tmp = TempDir::new();
    let host = fixture(&tmp, true).with_script_snapshot_removal();
    let contents = b"a snapshot published again after collection";
    let hash = format!("{:x}", Sha256::digest(contents));
    let append = json!({"op":"script_snapshot_append", "sha256":hash, "offset":0, "data":STANDARD.encode(contents)});
    let finish = json!({"op":"script_snapshot_finish", "sha256":hash});
    let remove = |generation| json!({"op":"script_snapshot_remove_fenced", "sha256":hash, "generation":generation});
    assert_eq!(call(&host, append.clone())["ok"], true);
    assert_eq!(call(&host, finish.clone())["ok"], true);
    assert_eq!(call(&host, remove(10))["ok"], true);
    assert_eq!(call(&host, append)["ok"], true);
    assert_eq!(call(&host, finish)["ok"], true);
    let restarted = fixture(&tmp, true).with_script_snapshot_removal();
    assert_eq!(call(&restarted, remove(10))["ok"], true);
    assert_eq!(call(&restarted, remove(9))["ok"], false);
    let read = call(
        &restarted,
        json!({"op":"script_snapshot_read", "sha256":hash, "offset":0, "limit":1024}),
    );
    assert_eq!(read["result"]["data"], STANDARD.encode(contents));
    assert_eq!(call(&restarted, remove(11))["ok"], true);
    assert_eq!(
        call(
            &restarted,
            json!({"op":"script_snapshot_read", "sha256":hash, "offset":0, "limit":1024})
        )["ok"],
        false
    );
}

#[test]
fn chunked_upload_is_retryable_and_published_only_after_digest_check() {
    let tmp = TempDir::new();
    let host = fixture(&tmp, true);
    let bytes = b"first-part-second-part";
    let hash = format!("{:x}", Sha256::digest(bytes));
    let append = |offset, data: &[u8]| json!({"op":"script_snapshot_append","sha256":hash,"offset":offset,"data":STANDARD.encode(data)});
    let first = call(&host, append(0, &bytes[..10]));
    assert_eq!(first["ok"], true, "{first}");
    assert_eq!(call(&host, append(0, &bytes[..10]))["ok"], true);
    assert_eq!(call(&host, append(5, &bytes[5..]))["ok"], true);
    assert_eq!(call(&host, append(0, b"wrong"))["ok"], false);
    assert_eq!(
        call(
            &host,
            json!({"op":"script_snapshot_read","sha256":hash,"offset":0,"limit":100})
        )["ok"],
        false
    );
    assert_eq!(
        call(&host, json!({"op":"script_snapshot_finish","sha256":hash}))["ok"],
        true
    );
    assert_eq!(
        call(&host, json!({"op":"script_snapshot_finish","sha256":hash}))["ok"],
        true
    );
    let response = call(
        &host,
        json!({"op":"script_snapshot_read","sha256":hash,"offset":0,"limit":100}),
    );
    assert_eq!(response["ok"], true);
    assert_eq!(
        STANDARD
            .decode(response["result"]["data"].as_str().unwrap())
            .unwrap(),
        bytes
    );
    assert_eq!(response["result"]["eof"], true);
    let middle = call(
        &host,
        json!({"op":"script_snapshot_read","sha256":hash,"offset":6,"limit":4}),
    );
    assert_eq!(
        STANDARD
            .decode(middle["result"]["data"].as_str().unwrap())
            .unwrap(),
        &bytes[6..10]
    );
    assert_eq!(middle["result"]["eof"], false);
    let published = fs::canonicalize(&tmp.0)
        .unwrap()
        .join("state/script-snapshots")
        .join(&hash);
    fs::write(published, b"damaged").unwrap();
    assert_eq!(
        call(&host, json!({"op":"script_snapshot_finish","sha256":hash}))["ok"],
        false
    );
}

#[test]
fn store_refuses_disabled_or_unverified_mount_and_bad_digest() {
    let tmp = TempDir::new();
    let disabled = fixture(&tmp, false);
    let hash = format!("{:x}", Sha256::digest(b"expected"));
    let request = json!({"op":"script_snapshot_append","sha256":hash,"offset":0,"data":STANDARD.encode(b"wrong")});
    assert_eq!(call(&disabled, request.clone())["ok"], false);
    let host = fixture(&tmp, true);
    host.sys().set_output(
        "zfs list -H -o name,type,mountpoint tank/script-snapshots",
        "tank/wrong\tfilesystem\t/tmp\n",
    );
    assert_eq!(call(&host, request.clone())["ok"], false);
    let store = fs::canonicalize(&tmp.0)
        .unwrap()
        .join("state/script-snapshots");
    host.sys().set_output(
        "zfs list -H -o name,type,mountpoint tank/script-snapshots",
        &format!("tank/script-snapshots\tfilesystem\t{}\n", store.display()),
    );
    let accepted = call(&host, request);
    assert_eq!(accepted["ok"], true, "{accepted}");
    assert_eq!(
        call(&host, json!({"op":"script_snapshot_finish","sha256":hash}))["ok"],
        false
    );
    assert_eq!(
        call(
            &host,
            json!({"op":"script_snapshot_read","sha256":hash,"offset":0,"limit":100})
        )["ok"],
        false
    );
}

#[test]
fn store_rejects_wrong_mount_invalid_offsets_and_oversized_chunks() {
    let tmp = TempDir::new();
    let host = fixture(&tmp, true);
    let store = fs::canonicalize(&tmp.0)
        .unwrap()
        .join("state/script-snapshots");
    let hash = format!("{:x}", Sha256::digest(b"x"));
    let append = |digest: &str, offset, data: &[u8]| json!({"op":"script_snapshot_append", "sha256":digest, "offset":offset, "data":STANDARD.encode(data)});
    host.sys().set_output(
        &format!("findmnt -n -T {} -o SOURCE,FSTYPE", store.display()),
        "tank/other zfs\n",
    );
    assert_eq!(call(&host, append(&hash, 0, b"x"))["ok"], false);
    host.sys().set_output(
        &format!("findmnt -n -T {} -o SOURCE,FSTYPE", store.display()),
        "tank/script-snapshots zfs\n",
    );
    host.sys().set_output(
        "zfs get -H -o value sync tank/script-snapshots",
        "disabled\n",
    );
    assert_eq!(call(&host, append(&hash, 0, b"x"))["ok"], false);
    host.sys().set_output(
        "zfs get -H -o value sync tank/script-snapshots",
        "standard\n",
    );
    fs::set_permissions(&store, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(call(&host, append(&hash, 0, b"x"))["ok"], false);
    fs::set_permissions(&store, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(call(&host, append("../../escape", 0, b"x"))["ok"], false);
    assert_eq!(call(&host, append(&hash, 1, b"x"))["ok"], false);
    assert_eq!(
        call(&host, append(&hash, 0, &vec![0; 32 * 1024 + 1]))["ok"],
        false
    );
    assert_eq!(
        call(
            &host,
            json!({"op":"script_snapshot_read","sha256":hash,"offset":0,"limit":1048577})
        )["ok"],
        false
    );
}

#[test]
fn snapshot_read_accepts_a_one_mib_chunk() {
    let tmp = TempDir::new();
    let host = fixture(&tmp, true);
    let bytes = vec![42; 1024 * 1024 + 1];
    let hash = format!("{:x}", Sha256::digest(&bytes));
    for (index, chunk) in bytes.chunks(32 * 1024).enumerate() {
        let response = call(
            &host,
            json!({"op":"script_snapshot_append", "sha256":hash, "offset":index * 32 * 1024, "data":STANDARD.encode(chunk)}),
        );
        assert_eq!(response["ok"], true, "{response}");
    }
    assert_eq!(
        call(&host, json!({"op":"script_snapshot_finish", "sha256":hash}))["ok"],
        true
    );
    let response = call(
        &host,
        json!({"op":"script_snapshot_read", "sha256":hash, "offset":0, "limit":1024 * 1024}),
    );
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(
        STANDARD
            .decode(response["result"]["data"].as_str().unwrap())
            .unwrap(),
        &bytes[..1024 * 1024]
    );
    assert_eq!(response["result"]["eof"], false);
}
