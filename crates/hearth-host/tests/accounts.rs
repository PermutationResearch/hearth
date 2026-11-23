//! People's accounts written into a stopped guest at start (slice 3, K-D1 B):
//! the writer on a temporary guest tree, and the start that runs it.

mod common;

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

use common::{TempDir, access, create_with, first_start, host_with_image};
use hearth_host::host::accounts::{self, Account, GuestOs};
use hearth_host::rpc;

const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\n\
daemon:x:1:1:daemon:/usr/sbin:/usr/sbin/nologin\n\
ubuntu:x:1000:1000:Ubuntu:/home/ubuntu:/bin/bash\n";
const GROUP: &str = "root:x:0:\nsudo:x:27:ubuntu\nubuntu:x:1000:\n";
const SHADOW: &str = "root:*:19000:0:99999:7:::\nubuntu:!:19000:0:99999:7:::\n";
const OPERATOR: &str = "ssh-ed25519 QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUE= fixture";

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

fn person(name: &str, uid: u32) -> Account {
    Account {
        name: name.into(),
        uid,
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
    let result = accounts::apply(root, "m-0123456789ab", os, list, OPERATOR, &record);
    (result, chowns.into_inner())
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

#[test]
fn writes_unprivileged_accounts_homes_and_principals() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    let (result, chowns) = apply(
        &root,
        GuestOs::Ubuntu,
        &[person("alice", 2000), person("bob", 2001)],
    );
    let applied = result.expect("apply");
    assert_eq!(applied.policy, accounts::POLICY);
    assert_eq!(applied.active, vec!["alice", "bob"]);
    assert_eq!(applied.homes_created, vec!["alice", "bob"]);
    assert!(applied.locked.is_empty());

    let passwd = read(&root, "etc/passwd");
    assert!(
        passwd.starts_with(PASSWD),
        "the guest's own users are kept in order:\n{passwd}"
    );
    assert!(
        passwd.contains("alice:x:2000:2000:hearth-managed:/home/alice:/etc/hearth/login-shell\n"),
        "{passwd}"
    );
    assert!(
        passwd.contains("bob:x:2001:2001:hearth-managed:/home/bob:/etc/hearth/login-shell\n"),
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

    assert!(!root.join("etc/sudoers.d/hearth").exists());
    assert!(chowns.contains(&"0:0 root/.ssh".to_string()));
}

#[test]
fn someone_who_lost_access_is_locked_and_keeps_their_home() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    apply(
        &root,
        GuestOs::Ubuntu,
        &[person("alice", 2000), person("bob", 2001)],
    )
    .0
    .unwrap();
    fs::write(root.join("home/bob/notes.txt"), "keep me").unwrap();

    let (result, _) = apply(&root, GuestOs::Ubuntu, &[person("alice", 2000)]);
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
        &[person("alice", 2000), person("bob", 2001)],
    );
    assert!(result.unwrap().locked.is_empty());
    assert!(
        read(&root, "etc/passwd")
            .contains("bob:x:2001:2001:hearth-managed:/home/bob:/etc/hearth/login-shell\n")
    );
}

#[test]
fn applying_the_same_list_twice_changes_nothing() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    let list = [person("alice", 2000)];
    apply(&root, GuestOs::Ubuntu, &list).0.unwrap();
    let before: Vec<String> = ["etc/passwd", "etc/group", "etc/shadow"]
        .iter()
        .map(|p| read(&root, p))
        .collect();
    let (result, chowns) = apply(&root, GuestOs::Ubuntu, &list);
    result.unwrap();
    let after: Vec<String> = ["etc/passwd", "etc/group", "etc/shadow"]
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
        let err = apply(&root, GuestOs::Ubuntu, &[person("alice", 2000)])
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
    let (result, chowns) = apply(&root, GuestOs::Ubuntu, &[person("alice", 2000)]);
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
    let err = apply(&root2, GuestOs::Ubuntu, &[person("alice", 2000)])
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
        vec![person("root", 2000)],
        vec![person("Alice", 2000)],
        vec![person("nixbld1", 2000)],
        vec![person("alice", 0)],
        vec![person("alice", 1000)],
        vec![person("alice", 2000), person("alice", 2001)],
        vec![person("alice", 2000), person("bob", 2000)],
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
fn nixos_accounts_use_the_managed_dispatcher() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    apply(&root, GuestOs::NixOs, &[person("alice", 2000)])
        .0
        .unwrap();
    assert!(
        read(&root, "etc/passwd")
            .contains("alice:x:2000:2000:hearth-managed:/home/alice:/etc/hearth/login-shell\n")
    );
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

    let (result, _) = apply(&root, GuestOs::NixOs, &[person("alice", 2000)]);
    result.expect("a fresh NixOS disk takes its first accounts");
    assert_eq!(
        read(&root, "etc/passwd"),
        format!(
            "alice:x:2000:2000:{}:/home/alice:/etc/hearth/login-shell\n",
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
    let err = apply(&ubuntu, GuestOs::Ubuntu, &[person("alice", 2000)])
        .0
        .unwrap_err()
        .to_string();
    assert!(err.contains("no /etc/passwd"), "{err}");
}

/// The appliance sessions in `calls` (each boots a whole helper VM).
fn sessions(calls: &[String]) -> Vec<&str> {
    calls
        .iter()
        .filter(|c| c.starts_with("guestfs ") && !c.starts_with("guestfs complete "))
        .map(String::as_str)
        .collect()
}

#[test]
fn a_first_start_writes_identity_and_accounts_in_one_appliance_session() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    host.sys().clear_calls();
    create_with(&host, "alpha", Some(access())).unwrap();
    assert!(
        sessions(&host.sys().calls()).is_empty(),
        "create boots no appliance: {:?}",
        host.sys().calls()
    );
    let mnt = seed_disk(&host, "alpha");
    host.start_with("alpha", Some(&[person("alice", 2000)]))
        .unwrap();
    assert_eq!(
        sessions(&host.sys().calls()),
        ["guestfs personalize_accounts /dev/zvol/tank/machines/alpha"],
        "one appliance session from create to first boot"
    );
    assert_eq!(
        fs::read_to_string(mnt.join("etc/machine-id"))
            .unwrap()
            .len(),
        33
    );
    assert!(mnt.join("etc/ssh/ssh_host_ed25519_key").exists());
    assert!(!host.layout().identity_pending("alpha").exists());

    host.stop("alpha").unwrap();
    host.sys().clear_calls();
    host.start_with("alpha", Some(&[person("alice", 2000)]))
        .unwrap();
    assert_eq!(
        sessions(&host.sys().calls()),
        ["guestfs accounts /dev/zvol/tank/machines/alpha"],
        "a later start writes only the accounts"
    );
}

#[test]
fn a_start_writes_accounts_before_the_vm_boots() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create_with(&host, "alpha", Some(access())).unwrap();
    let mnt = seed_disk(&host, "alpha");
    first_start(&host, "alpha");
    host.stop("alpha").unwrap();
    host.sys().clear_calls();
    let (_, applied) = host
        .start_with("alpha", Some(&[person("alice", 2000)]))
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
        host.start_with("alpha", Some(&[person("alice", 2000)]))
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
        r#"{"op":"start","name":"alpha","accounts":[{"name":"alice","uid":2000}]}"#,
    ))
    .unwrap();
    assert_eq!(reply["ok"], true, "{reply}");
    assert_eq!(
        reply["result"]["accounts"]["active"],
        serde_json::json!(["alice"])
    );
    assert_eq!(reply["result"]["name"], "alpha");
    assert_eq!(reply["result"]["accounts"]["policy"], accounts::POLICY);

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
    let ca_only = access();
    create_with(&host, "alpha", Some(ca_only)).unwrap();
    first_start(&host, "alpha");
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
        &[person("alice", 2000)],
        OPERATOR,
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
    let (result, _) = apply(&root, GuestOs::Ubuntu, &[person("alice", 2000)]);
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

#[test]
fn managed_accounts_have_no_inherited_group_membership_or_administration() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    apply(
        &root,
        GuestOs::Ubuntu,
        &[person("alice", 2000), person("bob", 2001)],
    )
    .0
    .unwrap();
    fs::write(root.join("etc/group"), "root:x:0:alice,ubuntu,bob\nsudo:x:27:ubuntu,alice,carol\nusers:x:100:bob,ubuntu\nalice:x:2000:ubuntu,bob\nbob:x:2001:\n").unwrap();
    fs::write(root.join("etc/gshadow"), "root:!:alice,ubuntu:bob,ubuntu,alice\nsudo:!:alice,carol:ubuntu,alice,carol\nalice:!:ubuntu,bob:ubuntu,bob\nbob:!::\n").unwrap();

    apply(
        &root,
        GuestOs::Ubuntu,
        &[person("alice", 2000), person("carol", 2002)],
    )
    .0
    .unwrap();
    assert_eq!(
        read(&root, "etc/group"),
        "root:x:0:ubuntu\nsudo:x:27:ubuntu\nusers:x:100:ubuntu\nbob:x:2001:\nalice:x:2000:ubuntu\ncarol:x:2002:\n"
    );
    assert_eq!(
        read(&root, "etc/gshadow"),
        "root:!:ubuntu:ubuntu\nsudo:!::ubuntu\nbob:!::\nalice:!:ubuntu:ubuntu\ncarol:!::\n"
    );
    assert!(!root.join("etc/sudoers.d/hearth").exists());
}

#[test]
fn dispatcher_is_atomically_owned_and_never_follows_guest_links() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    let outside = tmp.0.join("outside-dispatcher");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("login-shell"), "untouched").unwrap();
    symlink(&outside, root.join("etc/hearth")).unwrap();
    let (result, chowns) = apply(&root, GuestOs::Ubuntu, &[person("alice", 2000)]);
    result.unwrap();
    assert_eq!(
        fs::read_to_string(outside.join("login-shell")).unwrap(),
        "untouched"
    );
    let dispatcher = root.join(accounts::LOGIN_SHELL.trim_start_matches('/'));
    assert!(fs::symlink_metadata(&dispatcher).unwrap().is_file());
    assert_eq!(
        fs::metadata(&dispatcher).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert!(
        chowns
            .iter()
            .any(|entry| entry.starts_with("0:0 etc/hearth/.login-shell.hearth-"))
    );
    assert!(chowns.contains(&"0:0 etc/hearth".to_string()));
    assert!(chowns.contains(&"0:0 etc".to_string()));

    fs::remove_file(&dispatcher).unwrap();
    symlink(outside.join("login-shell"), &dispatcher).unwrap();
    apply(&root, GuestOs::Ubuntu, &[person("alice", 2000)])
        .0
        .unwrap();
    assert!(fs::symlink_metadata(&dispatcher).unwrap().is_file());
    assert_eq!(
        fs::read_to_string(outside.join("login-shell")).unwrap(),
        "untouched"
    );
}

/// Benign execution only: observe startup/environment and the kernel flag;
/// never attempt sudo, setuid, capabilities, or a privilege escalation.
#[cfg(target_os = "linux")]
#[test]
fn dispatcher_denies_privilege_gains_before_agent_and_human_startup() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let tmp = TempDir::new();
    let root = guest(&tmp);
    apply(&root, GuestOs::Ubuntu, &[person("alice", 2000)])
        .0
        .unwrap();
    let dispatcher = root.join(accounts::LOGIN_SHELL.trim_start_matches('/'));
    let home = root.join("home/alice");
    let startup = home.join("startup");
    let marker = home.join("startup-read");
    let startup_nnp = home.join("startup-nnp");
    fs::write(
        &startup,
        format!(
            "while read -r key value; do if [ \"$key\" = NoNewPrivs: ]; then printf '%s\\n' \"$value\" >> '{}'; fi; done < /proc/self/status\nprintf startup >> '{}'\nexport STARTUP_READ=yes\n",
            startup_nnp.display(), marker.display()
        ),
    )
    .unwrap();
    fs::write(home.join(".bashrc"), fs::read(&startup).unwrap()).unwrap();
    let command = r#"printf '%s|%s|%s|%s\n' "${STARTUP_READ-}" "${UNTRUSTED_ENV-}" "$SHELL" "$PATH"; while read -r key value; do if [ "$key" = NoNewPrivs: ]; then printf 'nnp=%s\n' "$value"; fi; done < /proc/self/status"#;
    let mut agent = Command::new(&dispatcher);
    agent
        .env_clear()
        .env("HOME", &home)
        .env("USER", "alice")
        .env("LOGNAME", "alice")
        .env("SHELL", &dispatcher)
        .env("PATH", &home)
        .env("BASH_ENV", &startup)
        .env("ENV", &startup)
        .env("UNTRUSTED_ENV", "not admitted")
        .env("SSH_CLIENT", "127.0.0.1 1000 22")
        .env("SSH_ORIGINAL_COMMAND", command)
        .args(["-c", "this forced-command body must not run"]);
    let out = agent.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "||/bin/bash|/usr/local/bin:/usr/bin:/bin\nnnp=1\n"
    );
    assert!(
        !marker.exists(),
        "no startup before or after agent admission"
    );

    // An empty requested command, including a forced shell request for which
    // sshd omits SSH_ORIGINAL_COMMAND, must not enter the human startup path.
    for original in [Some(""), None] {
        let mut empty = Command::new(&dispatcher);
        empty
            .env_clear()
            .env("HOME", &home)
            .env("BASH_ENV", &startup)
            .args(["-c", "# hearth-agent\nprintf should-not-run"]);
        if let Some(original) = original {
            empty.env("SSH_ORIGINAL_COMMAND", original);
        }
        assert_eq!(empty.output().unwrap().status.code(), Some(126));
        assert!(!marker.exists());
    }

    let out = Command::new(&dispatcher).env_clear()
        .env("HOME", &home).env("BASH_ENV", &startup).env("UNTRUSTED_ENV", "human")
        .args(["-c", "printf '%s|%s|%s\\n' \"$STARTUP_READ\" \"$UNTRUSTED_ENV\" \"$SHELL\"; while read -r key value; do if [ \"$key\" = NoNewPrivs: ]; then printf 'nnp=%s\\n' \"$value\"; fi; done < /proc/self/status"])
        .output().unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "yes|human|/bin/bash\nnnp=1\n"
    );
    assert_eq!(fs::read_to_string(&marker).unwrap(), "startup");
    assert_eq!(
        fs::read_to_string(&startup_nnp).unwrap(),
        "1\n",
        "human BASH_ENV already runs under no_new_privs"
    );

    let out = Command::new(&dispatcher)
        .env_clear()
        .env("HOME", &home)
        .args(["-ic", "printf '%s' \"$STARTUP_READ\""])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "yes");
    assert_eq!(
        fs::read_to_string(&startup_nnp).unwrap(),
        "1\n1\n",
        "interactive .bashrc also runs under no_new_privs"
    );

    let mut login = Command::new(&dispatcher)
        .env_clear()
        .env("HOME", &home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    login
        .stdin
        .take()
        .unwrap()
        .write_all(b"shopt -q login_shell || exit 1\nwhile read -r key value; do if [ \"$key\" = NoNewPrivs: ]; then printf 'nnp=%s\\n' \"$value\"; fi; done < /proc/self/status\nexit 0\n")
        .unwrap();
    let out = login.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "a human shell request remains a login shell"
    );
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .any(|line| line == "nnp=1")
    );
}

#[test]
fn legacy_sudo_fields_are_rejected_before_host_work() {
    for sudo in [false, true] {
        let account = serde_json::json!({"name": "alice", "uid": 2000, "sudo": sudo});
        assert!(serde_json::from_value::<Account>(account.clone()).is_err());
        let tmp = TempDir::new();
        let host = host_with_image(&tmp);
        host.sys().clear_calls();
        let reply: serde_json::Value = serde_json::from_str(&rpc::handle_json(
            &host,
            &serde_json::json!({"op": "start", "name": "alpha", "accounts": [account]}).to_string(),
        ))
        .unwrap();
        assert_eq!(reply["ok"], false, "{reply}");
        assert!(
            reply["error"].as_str().unwrap().contains("unknown field"),
            "{reply}"
        );
        assert!(host.sys().calls().is_empty());
    }
}

#[test]
fn every_account_apply_scrubs_legacy_sudo_grants_without_following_links() {
    for kind in ["file", "symlink", "hardlink"] {
        let tmp = TempDir::new();
        let root = guest(&tmp);
        fs::create_dir_all(root.join("etc/sudoers.d")).unwrap();
        let outside = tmp.0.join("outside-sudoers");
        let legacy = "alice ALL=(ALL:ALL) NOPASSWD: ALL\n";
        fs::write(&outside, legacy).unwrap();
        let grant = root.join("etc/sudoers.d/hearth");
        match kind {
            "file" => fs::write(&grant, legacy).unwrap(),
            "symlink" => symlink(&outside, &grant).unwrap(),
            "hardlink" => fs::hard_link(&outside, &grant).unwrap(),
            _ => unreachable!(),
        }
        let (result, _) = apply(&root, GuestOs::Ubuntu, &[person("alice", 2000)]);
        assert_eq!(result.unwrap().policy, accounts::POLICY);
        assert!(
            fs::symlink_metadata(&grant).is_err(),
            "legacy {kind} survived"
        );
        assert_eq!(fs::read_to_string(&outside).unwrap(), legacy);
        fs::write(&grant, legacy).unwrap();
        let (result, _) = apply(&root, GuestOs::Ubuntu, &[]);
        assert_eq!(result.unwrap().policy, accounts::POLICY);
        assert!(
            fs::symlink_metadata(&grant).is_err(),
            "empty roster must also scrub"
        );
    }
}

#[test]
fn operator_key_is_rewritten_to_only_the_pinned_poweroff_helper() {
    for (os, systemctl) in [
        (GuestOs::Ubuntu, "/usr/bin/systemctl"),
        (GuestOs::NixOs, "/run/current-system/sw/bin/systemctl"),
    ] {
        let tmp = TempDir::new();
        let root = guest(&tmp);
        fs::create_dir_all(root.join("root/.ssh")).unwrap();
        fs::write(
            root.join("root/.ssh/authorized_keys"),
            format!("{OPERATOR}\n"),
        )
        .unwrap();
        let (result, chowns) = apply(&root, os, &[person("alice", 2000)]);
        assert_eq!(result.unwrap().policy, accounts::POLICY);
        assert_eq!(
            read(&root, "root/.ssh/authorized_keys"),
            format!("restrict,command=\"{systemctl} poweroff\" {OPERATOR}\n")
        );
        assert!(!root.join("etc/ssh/hearth_principals/root").exists());
        assert!(
            read(&root, "etc/ssh/sshd_config.d/00-hearth-keys.conf")
                .contains("\nPermitRootLogin forced-commands-only\n")
        );
        assert_eq!(
            fs::metadata(root.join("root/.ssh/authorized_keys"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert!(
            chowns
                .iter()
                .any(|entry| entry.starts_with("0:0 root/.ssh/.authorized_keys.hearth-")),
            "ownership precedes publication: {chowns:?}"
        );
        for directory in [
            "etc/ssh",
            "etc/ssh/hearth_principals",
            "etc/ssh/sshd_config.d",
        ] {
            assert!(chowns.contains(&format!("0:0 {directory}")));
        }
    }
}

#[test]
fn a_failed_root_key_rewrite_cannot_emit_a_policy_receipt() {
    let tmp = TempDir::new();
    let root = guest(&tmp);
    let refuse = |path: &Path, _: u32, _: u32| -> hearth_host::Result<()> {
        if path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .starts_with(".authorized_keys.hearth-")
        {
            return Err(hearth_host::Error::msg("shutdown key ownership refused"));
        }
        Ok(())
    };
    let result = accounts::apply(
        &root,
        "alpha",
        GuestOs::Ubuntu,
        &[person("alice", 2000)],
        OPERATOR,
        &refuse,
    );
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("shutdown key ownership refused")
    );
}

#[test]
fn account_receipts_require_the_policy_and_exact_active_roster() {
    use hearth_host::filesystem::{Operation, Reply, Request, VERSION};
    let request = Request {
        version: VERSION,
        token: "0".repeat(32),
        device: "/dev/fixture".into(),
        operation: Operation::Accounts {
            machine: "alpha".into(),
            os: GuestOs::Ubuntu,
            accounts: vec![person("alice", 2000)],
            operator: OPERATOR.into(),
        },
    };
    let legacy = serde_json::json!({"active": ["alice"], "locked": [], "homes_created": []});
    assert!(serde_json::from_value::<accounts::Applied>(legacy).is_err());
    for (policy, active) in [
        ("", vec!["alice"]),
        ("legacy", vec!["alice"]),
        (accounts::POLICY, vec![]),
        (accounts::POLICY, vec!["alice", "alice"]),
        (accounts::POLICY, vec!["alice", "bob"]),
    ] {
        let applied = accounts::Applied {
            policy: policy.into(),
            active: active.into_iter().map(String::from).collect(),
            locked: vec![],
            homes_created: vec![],
        };
        assert!(request.validate_reply(&Reply::Accounts(applied)).is_err());
    }
    let applied = accounts::Applied {
        policy: accounts::POLICY.into(),
        active: vec!["alice".into()],
        locked: vec![],
        homes_created: vec![],
    };
    request.validate_reply(&Reply::Accounts(applied)).unwrap();
}

#[test]
fn legacy_root_principal_records_migrate_without_losing_identity_or_blocking_stop() {
    for running in [false, true] {
        let tmp = TempDir::new();
        let host = host_with_image(&tmp);
        let created = create_with(&host, "alpha", Some(access())).unwrap();
        let root = seed_disk(&host, "alpha");
        let original = if running {
            host.start("alpha").unwrap()
        } else {
            created
        };
        let path = host.layout().machine_json("alpha");
        let mut legacy = serde_json::to_value(&original).unwrap();
        legacy["cert_access"]["principals"] = serde_json::json!(["alpha.root"]);
        legacy["unrelated_metadata"] = serde_json::json!({"keep": 7});
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(serde_json::from_value::<hearth_host::model::Machine>(legacy.clone()).is_err());

        // Listing and direct reads share the locked on-disk migration.
        let machines = host.list().unwrap();
        assert_eq!(machines, std::slice::from_ref(&original));
        assert_eq!(host.show("alpha").unwrap(), original);
        let narrowed: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        legacy["cert_access"]
            .as_object_mut()
            .unwrap()
            .remove("principals");
        assert_eq!(narrowed, legacy, "only obsolete authority may change");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert!(host.layout().accounts_incomplete("alpha").exists());
        let outcome = host.stop("alpha").unwrap();
        assert_eq!(
            outcome,
            if running {
                hearth_host::host::StopOutcome::Clean
            } else {
                hearth_host::host::StopOutcome::AlreadyStopped
            }
        );
        assert!(
            host.start("alpha")
                .unwrap_err()
                .to_string()
                .contains("incomplete account reconciliation")
        );
        assert!(
            host.clone_machine("alpha", "beta", None)
                .unwrap_err()
                .to_string()
                .contains("incomplete account reconciliation")
        );
        let (_, applied) = host
            .start_with("alpha", Some(&[person("alice", 2000)]))
            .unwrap();
        assert_eq!(applied.unwrap().policy, accounts::POLICY);
        assert!(!host.layout().accounts_incomplete("alpha").exists());
        assert!(!root.join("etc/ssh/hearth_principals/root").exists());
    }
}

#[test]
fn legacy_schema_is_never_published_without_durable_account_quarantine() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    let machine = create_with(&host, "alpha", Some(access())).unwrap();
    let path = host.layout().machine_json("alpha");
    let mut legacy = serde_json::to_value(&machine).unwrap();
    legacy["cert_access"]["principals"] = serde_json::json!([]);
    let bytes = serde_json::to_vec(&legacy).unwrap();
    fs::write(&path, &bytes).unwrap();
    let marker = host.layout().accounts_incomplete("alpha");
    fs::create_dir(&marker).unwrap();
    assert!(host.show("alpha").is_err());
    assert_eq!(
        fs::read(&path).unwrap(),
        bytes,
        "failed quarantine must leave the old record intact"
    );
    fs::remove_dir(&marker).unwrap();
    assert_eq!(host.show("alpha").unwrap(), machine);
    assert!(marker.is_file());
    let narrowed: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(narrowed["cert_access"].get("principals").is_none());
    assert!(host.start("alpha").is_err());
}

#[test]
fn a_first_start_records_its_phases_in_order() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create_with(&host, "alpha", Some(access())).unwrap();
    seed_disk(&host, "alpha");
    host.start_with("alpha", Some(&[person("alice", 2000)]))
        .unwrap();

    let timings = host.timings("alpha").unwrap();
    let start = &timings["start"];
    assert_eq!(start["ok"], true, "a successful start says so: {start}");
    let marks = &start["marks_ms"];
    let order = [
        "request",
        "appliance_start",
        "appliance_end",
        "volume_ready",
        "vmm_spawned",
        "ssh_ready",
    ];
    let values: Vec<f64> = order
        .iter()
        .map(|name| {
            marks
                .get(*name)
                .and_then(serde_json::Value::as_f64)
                .unwrap_or_else(|| panic!("missing mark {name}: {marks}"))
        })
        .collect();
    assert!(
        values.windows(2).all(|pair| pair[0] <= pair[1]),
        "phases must be recorded in order: {values:?}"
    );
    // The appliance session must be timed, not inferred.
    assert!(
        marks["appliance_end"].as_f64().unwrap() >= marks["appliance_start"].as_f64().unwrap(),
        "appliance marks must bracket the session: {marks}"
    );

    let create = &timings["create"];
    assert_eq!(create["ok"], true);
    for name in ["request", "clone_start", "clone_done"] {
        assert!(
            create["marks_ms"].get(name).is_some(),
            "missing create mark {name}"
        );
    }
}

#[test]
fn timings_are_null_until_an_operation_runs() {
    let tmp = TempDir::new();
    let host = host_with_image(&tmp);
    create_with(&host, "alpha", Some(access())).unwrap();
    let timings = host.timings("alpha").unwrap();
    assert!(timings["start"].is_null(), "no start yet: {timings}");
    assert!(timings["create"].is_object());
}
