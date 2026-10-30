//! Guest-file updates performed by a trusted static worker inside the appliance.
//!
//! `root` is a trusted fixture directory in tests and `/` in the appliance
//! binary. This function is not an isolation boundary: the caller must already
//! have placed execution in the dedicated libguestfs appliance.

use std::fs;
use std::path::Path;

use super::{Identity, Operation, Reply};
use crate::host::accounts;
use crate::host::{SSHD_DROPIN, real_dir, remove_entry, remove_host_keys, replace_file};
use crate::{Result, bail, names};

/// Apply an identity/account operation without executing any guest program.
/// `chown` is injected so trusted directory fixtures never need host root.
/// Every input is validated before the first guest file changes.
pub fn apply(root: &Path, operation: &Operation, chown: accounts::Chown<'_>) -> Result<Reply> {
    let metadata = fs::symlink_metadata(root)?;
    if !root.is_absolute() || !metadata.is_dir() || metadata.file_type().is_symlink() {
        bail!("filesystem worker root must be a trusted absolute directory");
    }
    match operation {
        Operation::Personalize(identity) => {
            validate_identity(identity)?;
            write_identity(root, identity, chown)?;
            Ok(Reply::Done)
        }
        Operation::PersonalizeAccounts { identity, accounts } => {
            validate_identity(identity)?;
            accounts::validate(accounts)?;
            write_identity(root, identity, chown)?;
            Ok(Reply::Accounts(accounts::apply(
                root,
                &identity.machine.name,
                identity.os,
                accounts,
                &identity.operator,
                chown,
            )?))
        }
        Operation::Accounts {
            machine,
            os,
            accounts,
            operator,
        } => {
            names::validate("machine", machine)?;
            Ok(Reply::Accounts(accounts::apply(
                root, machine, *os, accounts, operator, chown,
            )?))
        }
        Operation::Grow {} | Operation::ImportSquashfs { .. } => {
            bail!("this filesystem operation belongs to the appliance controller");
        }
    }
}

fn validate_identity(identity: &Identity) -> Result<()> {
    let Identity {
        machine,
        operator,
        machine_id,
        private_key,
        public_key,
        ..
    } = identity;
    names::validate("machine", &machine.name)?;
    if machine.is_running() {
        bail!("filesystem identity requires a stopped machine");
    }
    if machine_id.len() != 32
        || !machine_id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        bail!("machine identity must contain 32 lowercase hexadecimal characters");
    }
    // Reuse the existing bounded, single-line key validation. Never include
    // supplied key bytes in an error or response.
    for line in [operator, public_key] {
        crate::cert::validate_public_key(line)
            .map_err(|_| crate::Error::msg("invalid supplied SSH public key"))?;
    }
    if public_key.split_whitespace().next() != Some("ssh-ed25519") {
        bail!("the supplied host key must be Ed25519");
    }
    if private_key.len() > 16 * 1024
        || !private_key.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----\n")
        || !private_key
            .trim_end_matches('\n')
            .ends_with("-----END OPENSSH PRIVATE KEY-----")
        || private_key
            .bytes()
            .any(|byte| byte.is_ascii_control() && byte != b'\n')
    {
        bail!("invalid supplied host private key");
    }
    if let Some(access) = &machine.cert_access {
        access.validate()?;
    }
    Ok(())
}

fn write_identity(root: &Path, identity: &Identity, chown: accounts::Chown<'_>) -> Result<()> {
    let Identity {
        machine,
        os,
        operator,
        machine_id,
        private_key,
        public_key,
    } = identity;
    let etc = real_dir(root, "etc")?;
    replace_file(&etc.join("hostname"), &format!("{}\n", machine.name), 0o644)?;
    replace_file(
        &etc.join("hosts"),
        &format!(
            "127.0.0.1 localhost\n127.0.1.1 {}\n::1 localhost ip6-localhost ip6-loopback\n",
            machine.name
        ),
        0o644,
    )?;
    replace_file(&etc.join("machine-id"), &format!("{machine_id}\n"), 0o444)?;
    remove_random_seed(root)?;
    let ssh = real_dir(root, "etc/ssh")?;
    remove_host_keys(&ssh)?;
    replace_file(&ssh.join("ssh_host_ed25519_key"), private_key, 0o600)?;
    replace_file(
        &ssh.join("ssh_host_ed25519_key.pub"),
        &format!("{}\n", public_key.trim_end()),
        0o644,
    )?;
    accounts::write_shutdown_access(root, *os, operator, chown)?;
    write_cert_access(root, machine)
}

/// systemd's saved seed, mixed into the kernel's random pool at boot. Every
/// machine made from one image, and every clone, would otherwise boot with the
/// same one (Firecracker's `docs/snapshotting/random-for-clones.md`); without
/// it systemd seeds from the kernel and saves a seed of the machine's own.
const RANDOM_SEED: [&str; 4] = ["var", "lib", "systemd", "random-seed"];

/// Remove [`RANDOM_SEED`] without following a guest symlink: a parent that is
/// not a real directory means this disk holds no seed at that path.
fn remove_random_seed(root: &Path) -> Result<()> {
    let (file, parents) = RANDOM_SEED.split_last().expect("the path is not empty");
    let mut path = root.to_path_buf();
    for component in parents {
        path.push(component);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        }
    }
    remove_entry(&path.join(file))
}

fn write_cert_access(root: &Path, machine: &crate::model::Machine) -> Result<()> {
    let ssh = real_dir(root, "etc/ssh")?;
    let principals_dir = real_dir(root, "etc/ssh/hearth_principals")?;
    let dropins = real_dir(root, "etc/ssh/sshd_config.d")?;
    for entry in fs::read_dir(&principals_dir)? {
        remove_entry(&entry?.path())?;
    }
    let ca = ssh.join("hearth_user_ca.pub");
    let principals = principals_dir.join("root");
    let dropin = dropins.join("hearth.conf");
    match &machine.cert_access {
        Some(access) => {
            replace_file(&ca, &format!("{}\n", access.ca_line()), 0o644)?;
            replace_file(&dropin, SSHD_DROPIN, 0o644)?;
        }
        None => {
            for path in [&ca, &principals, &dropin] {
                remove_entry(path)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cert::CertAccess;
    use crate::host::accounts::{Account, GuestOs};
    use crate::model::{Machine, Power};
    use crate::net::Slot;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "hearth-fs-worker-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    const PUBLIC: &str = "ssh-ed25519 QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUE= fixture";
    const PRIVATE: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nQUFBQUFBQUFBQUFBQUFBQUFB\n-----END OPENSSH PRIVATE KEY-----\n";

    fn identity(cert_access: Option<CertAccess>) -> Identity {
        Identity {
            machine: Machine {
                name: "dev".into(),
                image: "nixos".into(),
                vcpus: 2,
                mem_mib: 512,
                disk_gib: 4,
                slot: Slot::try_from(1).expect("slot one is a valid fixture address"),
                power: Power::Stopped { last_stop: None },
                cloned_from: None,
                created_at_unix: 0,
                cert_access,
            },
            operator: PUBLIC.into(),
            os: GuestOs::NixOs,
            machine_id: "0123456789abcdef0123456789abcdef".into(),
            private_key: PRIVATE.into(),
            public_key: PUBLIC.into(),
        }
    }

    fn personalize(cert_access: Option<CertAccess>) -> Operation {
        Operation::Personalize(identity(cert_access))
    }

    #[test]
    fn personalization_writes_supplied_identity_and_removes_inherited_access() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.0.join("etc/ssh/hearth_principals")).unwrap();
        fs::write(
            fixture.0.join("etc/ssh/hearth_principals/alice"),
            "source.alice\n",
        )
        .unwrap();
        fs::write(
            fixture.0.join("etc/ssh/ssh_host_rsa_key"),
            "old host identity",
        )
        .unwrap();
        let operation = personalize(Some(CertAccess {
            user_ca: PUBLIC.into(),
        }));
        assert!(matches!(
            apply(&fixture.0, &operation, &|_, _, _| Ok(())).unwrap(),
            Reply::Done
        ));
        assert_eq!(
            fs::read_to_string(fixture.0.join("etc/hostname")).unwrap(),
            "dev\n"
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("etc/machine-id")).unwrap(),
            "0123456789abcdef0123456789abcdef\n"
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("etc/ssh/ssh_host_ed25519_key")).unwrap(),
            PRIVATE
        );
        assert_eq!(
            fs::metadata(fixture.0.join("etc/ssh/ssh_host_ed25519_key"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("root/.ssh/authorized_keys")).unwrap(),
            format!(
                "restrict,command=\"/run/current-system/sw/bin/systemctl poweroff\" {PUBLIC}\n"
            )
        );
        assert!(!fixture.0.join("etc/ssh/ssh_host_rsa_key").exists());
        assert!(!fixture.0.join("etc/ssh/hearth_principals/alice").exists());
        assert!(!fixture.0.join("etc/ssh/hearth_principals/root").exists());
        assert_eq!(
            fs::read_to_string(fixture.0.join("etc/ssh/sshd_config.d/hearth.conf")).unwrap(),
            SSHD_DROPIN
        );
        apply(&fixture.0, &personalize(None), &|_, _, _| Ok(())).unwrap();
        assert!(!fixture.0.join("etc/ssh/hearth_user_ca.pub").exists());
        assert!(!fixture.0.join("etc/ssh/hearth_principals/root").exists());
        assert!(!fixture.0.join("etc/ssh/sshd_config.d/hearth.conf").exists());
    }

    #[test]
    fn invalid_identity_is_rejected_before_any_guest_files_change() {
        let fixture = Fixture::new();
        let mut operation = personalize(None);
        let Operation::Personalize(identity) = &mut operation else {
            unreachable!()
        };
        identity.machine_id = "not-a-machine-identity".into();
        assert!(apply(&fixture.0, &operation, &|_, _, _| Ok(())).is_err());
        assert_eq!(fs::read_dir(&fixture.0).unwrap().count(), 0);
    }

    #[test]
    fn identity_replaces_guest_symlink_directories_without_following_them() {
        let fixture = Fixture::new();
        let outside = Fixture::new();
        fs::write(outside.0.join("hostname"), "owned sentinel").unwrap();
        std::os::unix::fs::symlink(&outside.0, fixture.0.join("etc")).unwrap();
        apply(&fixture.0, &personalize(None), &|_, _, _| Ok(())).unwrap();
        assert_eq!(
            fs::read_to_string(outside.0.join("hostname")).unwrap(),
            "owned sentinel"
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("etc/hostname")).unwrap(),
            "dev\n"
        );
    }

    #[test]
    fn personalization_removes_the_random_seed_every_copy_shares() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.0.join("var/lib/systemd")).unwrap();
        fs::write(fixture.0.join("var/lib/systemd/random-seed"), "image seed").unwrap();
        apply(&fixture.0, &personalize(None), &|_, _, _| Ok(())).unwrap();
        assert!(
            !fixture.0.join("var/lib/systemd/random-seed").exists(),
            "a personalized disk must not keep its image's random seed"
        );
        // A disk with no seed (or no /var at all) personalizes as before.
        let bare = Fixture::new();
        apply(&bare.0, &personalize(None), &|_, _, _| Ok(())).unwrap();
        assert!(!bare.0.join("var").exists());
    }

    #[test]
    fn random_seed_removal_never_follows_a_guest_symlink() {
        let fixture = Fixture::new();
        let outside = Fixture::new();
        fs::create_dir_all(outside.0.join("systemd")).unwrap();
        fs::write(outside.0.join("systemd/random-seed"), "owned sentinel").unwrap();
        fs::create_dir(fixture.0.join("var")).unwrap();
        std::os::unix::fs::symlink(&outside.0, fixture.0.join("var/lib")).unwrap();
        apply(&fixture.0, &personalize(None), &|_, _, _| Ok(())).unwrap();
        assert_eq!(
            fs::read_to_string(outside.0.join("systemd/random-seed")).unwrap(),
            "owned sentinel"
        );
    }

    #[test]
    fn accounts_reconcile_and_revoke_without_changing_existing_home_content() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.0.join("etc/sudoers.d")).unwrap();
        fs::write(
            fixture.0.join("etc/sudoers.d/hearth"),
            "alice ALL=(ALL:ALL) NOPASSWD: ALL\n",
        )
        .unwrap();
        let operation = Operation::Accounts {
            machine: "dev".into(),
            os: GuestOs::NixOs,
            accounts: vec![Account {
                name: "alice".into(),
                uid: 2000,
            }],
            operator: PUBLIC.into(),
        };
        let Reply::Accounts(applied) = apply(&fixture.0, &operation, &|_, _, _| Ok(())).unwrap()
        else {
            panic!("accounts reply expected")
        };
        assert_eq!(applied.active, ["alice"]);
        fs::write(fixture.0.join("home/alice/keep"), "owned work").unwrap();
        assert_eq!(
            fs::read_to_string(fixture.0.join("etc/ssh/hearth_principals/alice")).unwrap(),
            "dev.alice\n"
        );
        assert_eq!(applied.policy, accounts::POLICY);
        assert!(!fixture.0.join("etc/sudoers.d/hearth").exists());
        let revoke = Operation::Accounts {
            machine: "dev".into(),
            os: GuestOs::NixOs,
            accounts: Vec::new(),
            operator: PUBLIC.into(),
        };
        let Reply::Accounts(applied) = apply(&fixture.0, &revoke, &|_, _, _| Ok(())).unwrap()
        else {
            panic!("accounts reply expected")
        };
        assert_eq!(applied.locked, ["alice"]);
        assert_eq!(
            fs::read_to_string(fixture.0.join("home/alice/keep")).unwrap(),
            "owned work"
        );
        assert!(!fixture.0.join("etc/ssh/hearth_principals/alice").exists());
    }

    #[test]
    fn one_session_writes_the_identity_and_the_accounts() {
        let fixture = Fixture::new();
        let operation = Operation::PersonalizeAccounts {
            identity: identity(None),
            accounts: vec![Account {
                name: "alice".into(),
                uid: 2000,
            }],
        };
        let Reply::Accounts(applied) = apply(&fixture.0, &operation, &|_, _, _| Ok(())).unwrap()
        else {
            panic!("accounts reply expected")
        };
        assert_eq!(applied.active, ["alice"]);
        assert_eq!(
            fs::read_to_string(fixture.0.join("etc/machine-id")).unwrap(),
            "0123456789abcdef0123456789abcdef\n"
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("etc/ssh/ssh_host_ed25519_key")).unwrap(),
            PRIVATE
        );
        assert_eq!(
            fs::read_to_string(fixture.0.join("etc/ssh/hearth_principals/alice")).unwrap(),
            "dev.alice\n"
        );
    }

    #[test]
    fn invalid_accounts_stop_the_session_before_the_identity_is_written() {
        let fixture = Fixture::new();
        let operation = Operation::PersonalizeAccounts {
            identity: identity(None),
            accounts: vec![Account {
                name: "root".into(),
                uid: 2000,
            }],
        };
        assert!(apply(&fixture.0, &operation, &|_, _, _| Ok(())).is_err());
        assert_eq!(fs::read_dir(&fixture.0).unwrap().count(), 0);
    }
}
