mod common;

use std::fs;
use std::path::Path;

use common::{
    TempDir, access, clone_with, create_with, dataset_absent, first_start, host_with_image,
};
use hearth_host::cert::CertAccess;
use hearth_host::host::SSHD_DROPIN;
use hearth_host::rpc::handle_json;
use serde_json::Value;

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path.as_ref()).unwrap_or_else(|e| panic!("{}: {e}", path.as_ref().display()))
}

/// Simulate a clone's disk: in production the cloned zvol carries the
/// source's files; with `FakeSys` the mount point starts empty.
fn seed_inherited_cert_files(
    host: &hearth_host::host::Host<hearth_host::sys::FakeSys>,
    name: &str,
) {
    let ssh = host.layout().mount_point(name).join("etc/ssh");
    fs::create_dir_all(ssh.join("hearth_principals")).unwrap();
    fs::create_dir_all(ssh.join("sshd_config.d")).unwrap();
    fs::write(ssh.join("hearth_user_ca.pub"), "ssh-ed25519 AAAAsourceca\n").unwrap();
    fs::write(ssh.join("hearth_principals/root"), "m-source\n").unwrap();
    fs::write(ssh.join("hearth_principals/root"), "m-source\n").unwrap();
    fs::write(ssh.join("hearth_principals/alice"), "m-source.alice\n").unwrap();
    fs::write(ssh.join("sshd_config.d/hearth.conf"), SSHD_DROPIN).unwrap();
}

#[test]
fn create_with_cert_access_writes_ca_without_root_principals() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    let machine = create_with(&host, "alpha", Some(access())).unwrap();
    assert_eq!(machine.cert_access, Some(access()));
    first_start(&host, "alpha");

    let ssh = host.layout().mount_point("alpha").join("etc/ssh");
    // The comment is dropped; only type and key reach the guest.
    assert_eq!(
        read(ssh.join("hearth_user_ca.pub")),
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFakeCaKeyForTestsOnly0123456789\n"
    );
    assert!(!ssh.join("hearth_principals/root").exists());
    assert_eq!(read(ssh.join("sshd_config.d/hearth.conf")), SSHD_DROPIN);
    assert!(SSHD_DROPIN.contains("TrustedUserCAKeys /etc/ssh/hearth_user_ca.pub"));
    assert!(SSHD_DROPIN.contains("AuthorizedPrincipalsFile /etc/ssh/hearth_principals/%u"));
}

#[test]
fn clone_without_cert_access_drops_the_sources_principals() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create_with(&host, "alpha", Some(access())).unwrap();
    seed_inherited_cert_files(&host, "beta");

    let beta = clone_with(&host, "alpha", "beta", None).unwrap();
    first_start(&host, "beta");

    assert_eq!(
        beta.cert_access, None,
        "a clone must not inherit cert access"
    );
    let ssh = host.layout().mount_point("beta").join("etc/ssh");
    for file in [
        "hearth_user_ca.pub",
        "hearth_principals/root",
        "sshd_config.d/hearth.conf",
    ] {
        assert!(
            fs::symlink_metadata(ssh.join(file)).is_err(),
            "{file} from the source survived in the clone"
        );
    }
}

#[test]
fn clone_with_ca_never_inherits_root_or_user_principals() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create_with(&host, "alpha", Some(access())).unwrap();
    seed_inherited_cert_files(&host, "beta");

    clone_with(&host, "alpha", "beta", Some(access())).unwrap();
    first_start(&host, "beta");

    assert!(
        !host
            .layout()
            .mount_point("beta")
            .join("etc/ssh/hearth_principals/root")
            .exists()
    );
    assert!(
        fs::symlink_metadata(
            host.layout()
                .mount_point("beta")
                .join("etc/ssh/hearth_principals/alice")
        )
        .is_err(),
        "an inherited per-user principal must not survive cloning"
    );
}

#[test]
fn removing_cert_files_never_follows_a_symlinked_directory_out_of_the_disk() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    let outside = tmp.0.join("host-etc");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("root"), "host file\n").unwrap();
    fs::write(outside.join("hearth.conf"), "host file\n").unwrap();
    let ssh = host.layout().mount_point("alpha").join("etc/ssh");
    fs::create_dir_all(&ssh).unwrap();
    std::os::unix::fs::symlink(&outside, ssh.join("hearth_principals")).unwrap();
    std::os::unix::fs::symlink(&outside, ssh.join("sshd_config.d")).unwrap();

    create_with(&host, "alpha", None).unwrap();

    assert_eq!(read(outside.join("root")), "host file\n");
    assert_eq!(read(outside.join("hearth.conf")), "host file\n");
}

#[test]
fn malformed_cert_access_is_refused_before_touching_the_host() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    let cases = [
        CertAccess {
            user_ca: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIabc\nPermitRootLogin yes".into(),
        },
        CertAccess {
            user_ca: "ssh-dss AAAAB3NzaC1kc3MAAACBAP1abcdefgh".into(),
        },
        CertAccess {
            user_ca: "ssh-ed25519 too-short".into(),
        },
        CertAccess {
            user_ca: "ssh-ed25519 invalid!base64material".into(),
        },
    ];
    for (i, bad) in cases.into_iter().enumerate() {
        host.sys().clear_calls();
        let name = format!("bad{i}");
        let err = create_with(&host, &name, Some(bad)).expect_err("must be refused");
        assert!(
            !host
                .sys()
                .calls()
                .iter()
                .any(|c| c.starts_with("zfs clone")),
            "case {i} reached zfs before validation: {err}"
        );
        assert!(host.show(&name).is_err());
    }
}

fn rpc(host: &hearth_host::host::Host<hearth_host::sys::FakeSys>, request: &str) -> Value {
    serde_json::from_str(&handle_json(host, request)).expect("response is JSON")
}

#[test]
fn rpc_create_then_show_returns_address_and_host_key() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    dataset_absent(&host, "m-0123456789ab");
    let created = rpc(
        &host,
        r#"{"op":"create","name":"m-0123456789ab","image":"ubuntu","vcpus":2,"mem_mib":512,
            "cert_access":{"user_ca":"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFakeCaKeyForTestsOnly0123456789"}}"#,
    );
    assert_eq!(created["ok"], true, "{created}");
    assert_eq!(created["result"]["guest_ip"], "172.30.0.6");
    assert!(created["result"]["cert_access"].get("principals").is_none());

    let shown = rpc(&host, r#"{"op":"show","name":"m-0123456789ab"}"#);
    assert_eq!(shown["ok"], true, "{shown}");
    let key = shown["result"]["host_key"]
        .as_str()
        .expect("host key present");
    assert!(key.starts_with("ssh-ed25519 "), "{key}");
}

#[test]
fn rpc_reports_errors_instead_of_failing() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    for (request, needle) in [
        ("not json", "invalid request"),
        (r#"{"op":"reboot","name":"x"}"#, "invalid request"),
        (
            r#"{"op":"start","name":"x","force":true}"#,
            "invalid request",
        ),
        (r#"{"op":"start","name":"nope"}"#, "no machine named nope"),
    ] {
        let response = rpc(&host, request);
        assert_eq!(response["ok"], false, "{request} -> {response}");
        let error = response["error"].as_str().unwrap();
        assert!(error.contains(needle), "{request} -> {error}");
    }
    let huge = format!(r#"{{"op":"show","name":"{}"}}"#, "a".repeat(70_000));
    assert!(
        rpc(&host, &huge)["error"]
            .as_str()
            .unwrap()
            .contains("larger than")
    );
}

#[test]
fn rpc_stop_reports_the_outcome() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    dataset_absent(&host, "alpha");
    assert_eq!(
        rpc(
            &host,
            r#"{"op":"create","name":"alpha","image":"ubuntu","vcpus":1,"mem_mib":256}"#
        )["ok"],
        true
    );
    assert_eq!(
        rpc(&host, r#"{"op":"start","name":"alpha"}"#)["result"]["power"]["state"],
        "running"
    );
    let stopped = rpc(&host, r#"{"op":"stop","name":"alpha"}"#);
    assert_eq!(stopped["result"]["outcome"], "clean", "{stopped}");
    assert_eq!(stopped["result"]["machine"]["power"]["state"], "stopped");
    let again = rpc(&host, r#"{"op":"stop","name":"alpha"}"#);
    assert_eq!(again["result"]["outcome"], "already_stopped");
}

#[test]
fn info_reports_cpus_memory_and_pool_size_for_placement() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    host.sys().set_output("nproc", "8\n");
    host.sys().set_output(
        "cat /proc/meminfo",
        "MemTotal:       16384000 kB\nMemFree:         1000000 kB\n",
    );
    // 100 GiB used + 400 GiB available.
    host.sys().set_output(
        "zfs list -H -p -o used,available tank",
        &format!("{}\t{}\n", 100u64 << 30, 400u64 << 30),
    );
    let reply: Value = serde_json::from_str(&handle_json(&host, r#"{"op":"info"}"#)).unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(reply["result"]["vcpus"], 8);
    assert_eq!(reply["result"]["mem_mib"], 16000);
    assert_eq!(reply["result"]["disk_gib"], 500);
    assert_eq!(reply["result"]["arch"], std::env::consts::ARCH);

    // A host that cannot measure says so; it never reports zero capacity.
    host.sys().set_output("nproc", "\n");
    let reply: Value = serde_json::from_str(&handle_json(&host, r#"{"op":"info"}"#)).unwrap();
    assert_eq!(reply["ok"], false, "{reply}");
}

#[test]
fn root_certificate_grants_are_rejected_as_unknown_fields() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    let response = rpc(
        &host,
        r#"{"op":"create","name":"alpha","image":"ubuntu","vcpus":2,"mem_mib":512,"cert_access":{"user_ca":"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFakeCaKeyForTestsOnly0123456789","principals":["root"]}}"#,
    );
    assert_eq!(response["ok"], false, "{response}");
    assert!(
        response["error"]
            .as_str()
            .unwrap()
            .contains("unknown field"),
        "{response}"
    );
    assert!(
        host.sys()
            .calls()
            .iter()
            .all(|call| !call.starts_with("zfs clone"))
    );
}
