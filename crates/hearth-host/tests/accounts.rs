//! People's accounts written into a stopped guest at start (slice 3, K-D1 B):
//! the writer on a temporary guest tree, and the start that runs it.

mod common;

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use common::{TempDir, access, create_with, host_with_image};
use hearth_host::host::accounts::{self, Account, GuestOs};
use hearth_host::rpc;

const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\n\
daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin\n\
ubuntu:x:1000:1000:Ubuntu:/home/ubuntu:/bin/bash\n";
const GROUP: &str = "root:x:0:\nsudo:x:27:ubuntu\nubuntu:x:1000:\n";
const SHADOW: &str = "root:*:19000:0:99999:7:::\nubuntu:!:19000:0:99999:7:::\n";

/// A guest tree with Ubuntu-like account files.
fn guest(tmp: &TempDir) -> PathBuf {
    let root = tmp.0.join("guest");
    fs::create_dir_all(root.join("etc/ssh/hearth_principals")).unwrap();
    fs::write(root.join("etc/passwd"), PASSWD).unwrap();
    fs::write(root.join("etc/group"), GROUP).unwrap();
    fs::write(root.join("etc/shadow"), SHADOW).unwrap();
    fs::set_permissions(root.join("etc/shadow"), fs::Permissions::from_mode(0o640)).unwrap();
    fs::write(
        root.join("etc/ssh/hearth_principals/root"),
        "m-0123456789ab\n",
    )
    .unwrap();
    root
}

fn person(name: &str, uid: u32, sudo: bool) -> Account {
    Account {
        name: name.into(),
        uid,
        sudo,
    }
}

/// Runs the writer, recording every owner change instead of making it.
fn apply(
    root: &Path,
    os: GuestOs,
    list: &[Account],
) -> (hearth_host::Result<accounts::Applied>, Vec<String>) {
    let chowns = RefCell::new(Vec::new());
    let record = |path: &Path, uid: u32, gid: u32| -> hearth_host::Result<()> {
        let rel = path
            .strip_prefix(root)
            .unwrap_or(path)
            .display()
            .to_string();
        chowns.borrow_mut().push(format!("{uid}:{gid} {rel}"));
        Ok(())
    };
    let result = accounts::apply(root, "m-0123456789ab", os, list, &record);
    (result, chowns.into_inner())
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn writes_accounts_homes_principals_and_only_granted_sudo() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    let (result, chowns) = apply(
        &root,
        GuestOs::Ubuntu,
        &[person("alice", 2000, true), person("bob", 2001, false)],
    );
    let applied = result.expect("apply");
    assert_eq!(applied.active, vec!["alice", "bob"]);
    assert_eq!(applied.homes_created, vec!["alice", "bob"]);
    assert!(applied.locked.is_empty());

    let passwd = read(&root, "etc/passwd");
    assert!(
        passwd.starts_with(PASSWD),
        "the guest's own users are kept in order:\n{passwd}"
    );
    assert!(
        passwd.contains("alice:x:2000:2000:hearth-managed:/home/alice:/bin/bash\n"),
        "{passwd}"
    );
    assert!(
        passwd.contains("bob:x:2001:2001:hearth-managed:/home/bob:/bin/bash\n"),
        "{passwd}"
    );
    let group = read(&root, "etc/group");
    assert!(
        group.contains("alice:x:2000:\n") && group.contains("sudo:x:27:ubuntu\n"),
        "{group}"
    );
    let shadow = read(&root, "etc/shadow");
    assert!(
        shadow.contains("alice:*::0:99999:7:::\n"),
        "no password, no forced change:\n{shadow}"
    );
    let mode = fs::metadata(root.join("etc/shadow"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o640, "shadow keeps its mode");

    for name in ["alice", "bob"] {
        let home = root.join("home").join(name);
        assert_eq!(
            fs::metadata(&home).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            read(&root, &format!("etc/ssh/hearth_principals/{name}")),
            format!("m-0123456789ab.{name}\n")
        );
    }
    assert!(
        !root.join("etc/ssh/hearth_principals/root").exists(),
        "no certificate logs in as root"
    );

    let sudoers = read(&root, "etc/sudoers.d/hearth");
    assert!(
        sudoers.contains("alice ALL=(ALL:ALL) NOPASSWD: ALL\n"),
        "{sudoers}"
    );
    assert!(
        !sudoers.contains("bob"),
        "bob was not granted sudo:\n{sudoers}"
    );
    let mode = fs::metadata(root.join("etc/sudoers.d/hearth"))
        .unwrap()
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o440);
    assert!(
        chowns.contains(&"0:0 etc/sudoers.d/hearth".to_string()),
        "{chowns:?}"
    );
}

#[test]
fn someone_who_lost_access_is_locked_and_keeps_their_home() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    apply(
        &root,
        GuestOs::Ubuntu,
        &[person("alice", 2000, true), person("bob", 2001, true)],
    )
    .0
    .unwrap();
    fs::write(root.join("home/bob/notes.txt"), "keep me").unwrap();

    let (result, _) = apply(&root, GuestOs::Ubuntu, &[person("alice", 2000, false)]);
    let applied = result.expect("apply");
    assert_eq!(applied.locked, vec!["bob"]);
    assert!(
        applied.homes_created.is_empty(),
        "existing homes are not recreated"
    );
    let passwd = read(&root, "etc/passwd");
    assert!(
        passwd.contains("bob:x:2001:2001:hearth-managed:/home/bob:/usr/sbin/nologin\n"),
        "{passwd}"
    );
    let shadow = read(&root, "etc/shadow");
    assert!(
        shadow.contains("bob:!*::0:99999:7::1:\n"),
        "locked and expired:\n{shadow}"
    );
    assert!(!root.join("etc/ssh/hearth_principals/bob").exists());
    assert!(
        !root.join("etc/sudoers.d/hearth").exists(),
        "nobody has sudo now"
    );
    assert_eq!(read(&root, "home/bob/notes.txt"), "keep me");

    // Access back: the same account is active again.
    let (result, _) = apply(
        &root,
        GuestOs::Ubuntu,
        &[person("alice", 2000, false), person("bob", 2001, false)],
    );
    assert!(result.unwrap().locked.is_empty());
    assert!(
        read(&root, "etc/passwd").contains("bob:x:2001:2001:hearth-managed:/home/bob:/bin/bash\n")
    );
}

#[test]
fn applying_the_same_list_twice_changes_nothing() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    let list = [person("alice", 2000, true)];
    apply(&root, GuestOs::Ubuntu, &list).0.unwrap();
    let before: Vec<String> = [
        "etc/passwd",
        "etc/group",
        "etc/shadow",
        "etc/sudoers.d/hearth",
    ]
    .iter()
    .map(|p| read(&root, p))
    .collect();
    let (result, chowns) = apply(&root, GuestOs::Ubuntu, &list);
    result.unwrap();
    let after: Vec<String> = [
        "etc/passwd",
        "etc/group",
        "etc/shadow",
        "etc/sudoers.d/hearth",
    ]
    .iter()
    .map(|p| read(&root, p))
    .collect();
    assert_eq!(before, after);
    assert!(
        !chowns.iter().any(|c| c.contains("home/alice")),
        "an existing home is not chowned: {chowns:?}"
    );
}

#[test]
fn a_user_or_group_hearth_did_not_make_is_refused_not_overwritten() {
    let cases = [
        (
            "alice:x:1500:1500:Alice:/home/alice:/bin/bash\n",
            "",
            "user alice that Hearth did not make",
        ),
        ("dev:x:2000:2000:Dev:/home/dev:/bin/bash\n", "", "uid 2000"),
        (
            "",
            "alice:x:1600:\n",
            "group alice that Hearth did not make",
        ),
        ("", "builders:x:2000:\n", "gid 2000"),
    ];
    for (extra_user, extra_group, expected) in cases {
        let tmp = TempDir::new();
        let root = guest(&tmp);
        fs::write(root.join("etc/passwd"), format!("{PASSWD}{extra_user}")).unwrap();
        fs::write(root.join("etc/group"), format!("{GROUP}{extra_group}")).unwrap();
        let before = (read(&root, "etc/passwd"), read(&root, "etc/group"));
        let err = apply(&root, GuestOs::Ubuntu, &[person("alice", 2000, true)])
            .0
            .expect_err("must be refused");
        assert!(err.to_string().contains(expected), "{expected}: {err}");
        assert_eq!(
            (read(&root, "etc/passwd"), read(&root, "etc/group")),
            before,
            "{expected}: nothing written"
        );
        assert!(!root.join("etc/sudoers.d/hearth").exists());
    }
}

#[test]
fn links_in_the_guest_are_never_followed() {
    let tmp = TempDir::new();
    let outside = tmp.0.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("passwd"), "host:x:0:0::/:/bin/sh\n").unwrap();

    // A home that is a link to a host directory becomes a real directory.
    let root = guest(&tmp);
    fs::create_dir_all(root.join("home")).unwrap();
    symlink(&outside, root.join("home/alice")).unwrap();
    let (result, chowns) = apply(&root, GuestOs::Ubuntu, &[person("alice", 2000, false)]);
    result.expect("apply");
    let home = fs::symlink_metadata(root.join("home/alice")).unwrap();
    assert!(home.is_dir() && !home.file_type().is_symlink());
    assert!(!chowns.iter().any(|c| c.contains("outside")), "{chowns:?}");
    assert_eq!(
        fs::read_to_string(outside.join("passwd")).unwrap(),
        "host:x:0:0::/:/bin/sh\n"
    );

    // An account file that is a link is refused, not read or written through.
    let tmp2 = TempDir::new();
    let root2 = guest(&tmp2);
    fs::remove_file(root2.join("etc/passwd")).unwrap();
    symlink(outside.join("passwd"), root2.join("etc/passwd")).unwrap();
    let err = apply(&root2, GuestOs::Ubuntu, &[person("alice", 2000, false)])
        .0
        .expect_err("refused");
    assert!(err.to_string().contains("not a regular file"), "{err}");
    assert_eq!(
        fs::read_to_string(outside.join("passwd")).unwrap(),
        "host:x:0:0::/:/bin/sh\n"
    );
}

#[test]
fn bad_names_and_uids_are_refused_before_anything_is_written() {
    let bad = [
        vec![person("root", 2000, true)],
        vec![person("Alice", 2000, false)],
        vec![person("nixbld1", 2000, false)],
        vec![person("alice", 0, false)],
        vec![person("alice", 1000, false)],
        vec![person("alice", 2000, false), person("alice", 2001, false)],
        vec![person("alice", 2000, false), person("bob", 2000, false)],
    ];
    for list in bad {
        let tmp = TempDir::new();
        let root = guest(&tmp);
        assert!(
            apply(&root, GuestOs::Ubuntu, &list).0.is_err(),
            "{list:?} must be refused"
        );
        assert_eq!(read(&root, "etc/passwd"), PASSWD, "{list:?}");
    }
}

#[test]
fn nixos_accounts_use_the_system_profile_shell() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    apply(&root, GuestOs::NixOs, &[person("alice", 2000, false)])
        .0
        .unwrap();
    assert!(read(&root, "etc/passwd").contains(
        "alice:x:2000:2000:hearth-managed:/home/alice:/run/current-system/sw/bin/bash\n"
    ));
    apply(&root, GuestOs::NixOs, &[]).0.unwrap();
    assert!(
        read(&root, "etc/passwd").contains(":/home/alice:/run/current-system/sw/bin/nologin\n")
    );
}

// ---- through a start -----------------------------------------------------

fn seed_disk(host: &hearth_host::host::Host<hearth_host::sys::FakeSys>, name: &str) -> PathBuf {
    // FakeSys applies the isolated worker to this trusted fixture tree.
    let mnt = host.layout().mount_point(name);
    fs::create_dir_all(mnt.join("etc")).unwrap();
    fs::write(mnt.join("etc/passwd"), PASSWD).unwrap();
    fs::write(mnt.join("etc/group"), GROUP).unwrap();
    mnt
}

#[test]
fn a_nixos_disk_that_never_booted_gets_its_account_files() {
    let tmp = TempDir::new();
    let root = tmp.0.join("guest");
    fs::create_dir_all(root.join("etc")).unwrap();
    fs::write(root.join("etc/NIXOS"), "").unwrap();

    let (result, _) = apply(&root, GuestOs::NixOs, &[person("alice", 2000, true)]);
    result.expect("a fresh NixOS disk takes its first accounts");
    assert_eq!(
        read(&root, "etc/passwd"),
        format!(
            "alice:x:2000:2000:{}:/home/alice:/run/current-system/sw/bin/bash\n",
            accounts::MARKER
        )
    );
    assert_eq!(read(&root, "etc/group"), "alice:x:2000:\n");
    assert!(read(&root, "etc/shadow").starts_with("alice:"));
    let mode = |rel: &str| fs::metadata(root.join(rel)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode("etc/shadow"), 0o600);
    assert_eq!(mode("etc/passwd"), 0o644);

    let ubuntu = tmp.0.join("ubuntu");
    fs::create_dir_all(ubuntu.join("etc")).unwrap();
    let err = apply(&ubuntu, GuestOs::Ubuntu, &[person("alice", 2000, false)])
        .0
        .unwrap_err()
        .to_string();
    assert!(err.contains("no /etc/passwd"), "{err}");
}

#[test]
fn a_start_writes_accounts_before_the_vm_boots() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create_with(&host, "alpha", Some(access("m-0123456789ab"))).unwrap();
    let mnt = seed_disk(&host, "alpha");
    host.sys().clear_calls();
    let (_, applied) = host
        .start_with("alpha", Some(&[person("alice", 2000, true)]))
        .unwrap();
    assert_eq!(applied.unwrap().active, vec!["alice"]);
    let calls = host.sys().calls();
    let apply = calls
        .iter()
        .position(|c| c == "guestfs accounts /dev/zvol/tank/machines/alpha")
        .expect("accounts helper started");
    let complete = calls
        .iter()
        .position(|c| c == "guestfs complete /dev/zvol/tank/machines/alpha")
        .expect("helper completed");
    let spawn = calls
        .iter()
        .position(|c| c.starts_with("spawn firecracker"))
        .expect("booted");
    assert!(
        apply < complete && complete < spawn,
        "isolated account update completes before boot: {calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|c| c.starts_with("mount ") || c.starts_with("umount ")),
        "guest filesystems must not be mounted by the host: {calls:?}"
    );
    assert!(
        fs::read_to_string(mnt.join("etc/passwd"))
            .unwrap()
            .contains("alice:x:2000")
    );
    assert_eq!(
        fs::read_to_string(mnt.join("etc/ssh/hearth_principals/alice")).unwrap(),
        "alpha.alice\n"
    );
}

#[test]
fn a_refused_account_list_never_boots_the_vm() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create_with(&host, "alpha", None).unwrap();
    let mnt = seed_disk(&host, "alpha");
    fs::write(
        mnt.join("etc/passwd"),
        format!("{PASSWD}alice:x:1500:1500::/home/alice:/bin/bash\n"),
    )
    .unwrap();
    host.sys().clear_calls();
    assert!(
        host.start_with("alpha", Some(&[person("alice", 2000, false)]))
            .is_err()
    );
    assert!(
        !host
            .sys()
            .calls()
            .iter()
            .any(|c| c.starts_with("spawn firecracker")),
        "{:?}",
        host.sys().calls()
    );
    assert!(
        host.layout().filesystem_incomplete().exists(),
        "a refused helper leaves uncertainty recorded until reboot reconciliation"
    );
    assert!(!host.show("alpha").unwrap().is_running());
}

#[test]
fn a_start_without_accounts_leaves_the_disk_alone() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create_with(&host, "alpha", None).unwrap();
    host.sys().clear_calls();
    host.start("alpha").unwrap();
    assert!(
        !host
            .sys()
            .calls()
            .iter()
            .any(|c| c.starts_with("guestfs accounts ")),
        "{:?}",
        host.sys().calls()
    );
}

#[test]
fn the_rpc_start_takes_accounts_and_reports_them() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create_with(&host, "alpha", None).unwrap();
    seed_disk(&host, "alpha");
    let reply: serde_json::Value = serde_json::from_str(&rpc::handle_json(
        &host,
        r#"{"op":"start","name":"alpha","accounts":[{"name":"alice","uid":2000,"sudo":true}]}"#,
    ))
    .unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(
        reply["result"]["accounts"]["active"],
        serde_json::json!(["alice"])
    );
    assert_eq!(reply["result"]["name"], "alpha");

    let refused: serde_json::Value = serde_json::from_str(&rpc::handle_json(
        &host,
        r#"{"op":"start","name":"alpha","accounts":[{"name":"bob","uid":2001,"shell":"/bin/sh"}]}"#,
    ))
    .unwrap();
    assert_eq!(
        refused["ok"], false,
        "unknown account fields are refused: {refused}"
    );
}

#[test]
fn certificate_access_without_root_principals_trusts_the_ca_only() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    let mut ca_only = access("unused");
    ca_only.principals.clear();
    create_with(&host, "alpha", Some(ca_only)).unwrap();
    let mnt = host.layout().mount_point("alpha");
    assert!(mnt.join("etc/ssh/hearth_user_ca.pub").exists());
    assert!(mnt.join("etc/ssh/sshd_config.d/hearth.conf").exists());
    assert!(!mnt.join("etc/ssh/hearth_principals/root").exists());
}

#[test]
fn guest_managed_names_cannot_escape_the_disk() {
    let tmp = TempDir::new();
    let outside = tmp.0.join("host-file");
    let absolute = outside.display().to_string();
    for name in ["../../../../host-file", absolute.as_str()] {
        let root = guest(&tmp);
        fs::write(&outside, "keep me").unwrap();
        fs::write(
            root.join("etc/passwd"),
            format!(
                "{PASSWD}{name}:x:2000:2000:{}:/home/x:/bin/bash\n",
                accounts::MARKER
            ),
        )
        .unwrap();

        let err = apply(&root, GuestOs::Ubuntu, &[])
            .0
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid Hearth-managed name"), "{name}: {err}");
        assert_eq!(fs::read_to_string(&outside).unwrap(), "keep me", "{name}");
        assert_eq!(read(&root, "etc/passwd").lines().count(), 4, "{name}");
    }
}

#[test]
fn oversized_guest_account_files_are_refused_before_writes() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    let passwd = root.join("etc/passwd");
    let oversized = "x".repeat(1024 * 1024 + 1);
    fs::write(&passwd, &oversized).unwrap();

    let err = apply(&root, GuestOs::Ubuntu, &[])
        .0
        .unwrap_err()
        .to_string();
    assert!(err.contains("account file limit"), "{err}");
    assert_eq!(fs::metadata(passwd).unwrap().len(), oversized.len() as u64);
}

#[test]
fn guest_account_files_with_too_many_rows_are_refused() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    let rows = format!("{PASSWD}{}", "x\n".repeat(16_384));
    fs::write(root.join("etc/passwd"), &rows).unwrap();

    let err = apply(&root, GuestOs::Ubuntu, &[])
        .0
        .unwrap_err()
        .to_string();
    assert!(err.contains("row account file limit"), "{err}");
    assert_eq!(read(&root, "etc/passwd"), rows);
}

#[test]
fn a_failed_write_leaves_the_old_file_in_place() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    let refuse = |path: &Path, _: u32, _: u32| -> hearth_host::Result<()> {
        if path.to_string_lossy().contains("passwd") {
            return Err(hearth_host::Error::msg("chown refused"));
        }
        Ok(())
    };
    let result = accounts::apply(
        &root,
        "m-0123456789ab",
        GuestOs::Ubuntu,
        &[person("alice", 2000, false)],
        &refuse,
    );

    assert!(result.is_err());
    assert_eq!(read(&root, "etc/passwd"), PASSWD);
    let leftovers: Vec<String> = fs::read_dir(root.join("etc"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with('.'))
        .collect();
    assert!(leftovers.is_empty(), "temporary files left: {leftovers:?}");
}

#[test]
fn every_start_limits_key_logins_to_roots_own_file() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    let (result, _) = apply(&root, GuestOs::Ubuntu, &[person("alice", 2000, false)]);
    result.expect("apply");
    assert_eq!(
        read(&root, "etc/ssh/sshd_config.d/00-hearth-keys.conf"),
        hearth_host::host::SSHD_KEYS_DROPIN,
        "a key in a home's ~/.ssh/authorized_keys must not bypass certificates"
    );
    assert!(
        hearth_host::host::SSHD_KEYS_DROPIN
            .contains("\nAuthorizedKeysFile /root/.ssh/authorized_keys\n")
    );
}
