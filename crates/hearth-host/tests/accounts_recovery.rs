mod common;

use std::cell::{Cell, RefCell};
use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{TempDir, create_with, host_with_image};
use hearth_host::filesystem::{self, FilesystemConfig, Operation, Reply, Request};
use hearth_host::host::accounts::{self, Account, GuestOs};
use hearth_host::host::{Host, HostConfig, Resize};
use hearth_host::sys::{FakeSys, Output, Sys};
use hearth_host::{Result, bail};

const PASSWD: &str = "root:x:0:0:root:/root:/bin/bash\n";
const OPERATOR: &str = "ssh-ed25519 QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUE= fixture";

fn alice() -> Account {
    Account {
        name: "alice".into(),
        uid: 2000,
    }
}

fn seed_guest(root: &Path) {
    fs::create_dir_all(root.join("etc")).unwrap();
    fs::write(root.join("etc/passwd"), PASSWD).unwrap();
    fs::write(root.join("etc/group"), "root:x:0:\n").unwrap();
}

#[test]
fn a_failed_home_preparation_publishes_nothing_and_retries_ownership() {
    let tmp = TempDir::new();
    seed_guest(&tmp.0);
    let home = tmp.0.join("home/alice");
    let attempts = Cell::new(0);
    let prepare = |path: &Path, uid: u32, gid: u32| -> Result<()> {
        if path.parent() == home.parent() {
            assert_eq!(uid, 2000);
            assert_eq!(gid, 2000);
            assert_eq!(path.parent(), home.parent());
            assert_eq!(
                fs::symlink_metadata(&home).unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            );
            assert_eq!(fs::metadata(path).unwrap().mode() & 0o777, 0o700);
            attempts.set(attempts.get() + 1);
            if attempts.get() == 1 {
                bail!("scripted ownership failure");
            }
        }
        Ok(())
    };
    let list = [alice()];
    let error =
        accounts::apply(&tmp.0, "alpha", GuestOs::Ubuntu, &list, OPERATOR, &prepare).unwrap_err();
    assert!(error.to_string().contains("ownership failure"), "{error}");
    assert!(fs::symlink_metadata(&home).is_err());
    assert_eq!(fs::read_dir(tmp.0.join("home")).unwrap().count(), 0);

    let applied =
        accounts::apply(&tmp.0, "alpha", GuestOs::Ubuntu, &list, OPERATOR, &prepare).unwrap();
    assert_eq!(applied.policy, accounts::POLICY);
    assert_eq!(attempts.get(), 2);
    assert_eq!(applied.homes_created, ["alice"]);
    assert_eq!(fs::metadata(&home).unwrap().mode() & 0o777, 0o700);
}

#[test]
fn an_interrupted_staging_directory_is_not_adopted_or_recursively_removed() {
    let tmp = TempDir::new();
    seed_guest(&tmp.0);
    let interrupted = |path: &Path, _: u32, _: u32| -> Result<()> {
        if path.parent() == Some(tmp.0.join("home").as_path()) {
            fs::write(path.join("unprepared"), "leave this staging tree alone").unwrap();
            panic!("scripted interruption before ownership completes");
        }
        Ok(())
    };
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            accounts::apply(
                &tmp.0,
                "alpha",
                GuestOs::Ubuntu,
                &[alice()],
                OPERATOR,
                &interrupted,
            )
        }))
        .is_err()
    );
    assert!(fs::symlink_metadata(tmp.0.join("home/alice")).is_err());
    let abandoned = fs::read_dir(tmp.0.join("home"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();

    let owned = Cell::new(false);
    let prepare = |path: &Path, _: u32, _: u32| -> Result<()> {
        if path.parent() == Some(tmp.0.join("home").as_path()) {
            assert_ne!(path, abandoned.as_path());
            assert_eq!(fs::read_dir(path).unwrap().count(), 0);
            owned.set(true);
        }
        Ok(())
    };
    let applied = accounts::apply(
        &tmp.0,
        "alpha",
        GuestOs::Ubuntu,
        &[alice()],
        OPERATOR,
        &prepare,
    )
    .unwrap();
    assert!(owned.get());
    assert_eq!(applied.homes_created, ["alice"]);
    assert_eq!(fs::read_dir(tmp.0.join("home/alice")).unwrap().count(), 0);
    assert_eq!(
        fs::read_to_string(abandoned.join("unprepared")).unwrap(),
        "leave this staging tree alone"
    );
}

#[test]
fn established_homes_keep_their_owner_mode_and_contents() {
    let tmp = TempDir::new();
    seed_guest(&tmp.0);
    let home = tmp.0.join("home/alice");
    fs::create_dir_all(&home).unwrap();
    fs::set_permissions(&home, fs::Permissions::from_mode(0o751)).unwrap();
    fs::write(home.join("notes"), "keep me").unwrap();
    let outside = tmp.0.join("outside");
    fs::write(&outside, "untouched").unwrap();
    symlink(&outside, home.join("link")).unwrap();
    let before = fs::metadata(&home).unwrap();
    let prepare = |path: &Path, _: u32, _: u32| -> Result<()> {
        assert_ne!(
            path.parent(),
            home.parent(),
            "an established home must not be chowned"
        );
        assert!(!path.starts_with(&home));
        Ok(())
    };
    let applied = accounts::apply(
        &tmp.0,
        "alpha",
        GuestOs::Ubuntu,
        &[alice()],
        OPERATOR,
        &prepare,
    )
    .unwrap();
    assert!(applied.homes_created.is_empty());
    let after = fs::metadata(&home).unwrap();
    assert_eq!(
        (after.ino(), after.uid(), after.gid(), after.mode()),
        (before.ino(), before.uid(), before.gid(), before.mode())
    );
    assert_eq!(fs::read_to_string(home.join("notes")).unwrap(), "keep me");
    assert!(
        fs::symlink_metadata(home.join("link"))
            .unwrap()
            .is_symlink()
    );
    assert_eq!(fs::read_to_string(outside).unwrap(), "untouched");
}

/// Inject failures at the existing Sys boundary, and observe marker ordering.
struct RecoverySys {
    other: FakeSys,
    marker: PathBuf,
    workspaces: RefCell<Vec<PathBuf>>,
    fail_home: Cell<bool>,
    interrupt_home: Cell<bool>,
    wrong_policy: Cell<bool>,
    applying_accounts: Cell<bool>,
}

impl Sys for RecoverySys {
    fn run(&self, program: &str, args: &[&str]) -> Result<Output> {
        self.other.run(program, args)
    }

    fn boot_id(&self) -> Result<String> {
        self.other.boot_id()
    }

    fn validate_filesystem(&self, config: Option<&FilesystemConfig>) -> Result<()> {
        self.other.validate_filesystem(config)
    }

    fn reconcile_filesystem(
        &self,
        _config: Option<&FilesystemConfig>,
        request: &Request,
        workspace: &Path,
        fixture_root: &Path,
    ) -> Result<Reply> {
        self.workspaces.borrow_mut().push(workspace.to_path_buf());
        let device = request.device.to_str().unwrap();
        let started = self.other.run("guestfs", &[request.action(), device])?;
        if !started.success() {
            bail!("filesystem helper failed: {}", started.stderr);
        }
        self.applying_accounts.set(request.action() == "accounts");
        let mut reply = match &request.operation {
            Operation::Grow {} | Operation::ImportSquashfs { .. } => Reply::Done,
            operation => {
                // This is a trusted fixture tree, never a host mount. Clone
                // personalization has no preexisting target fixture directory.
                fs::create_dir_all(fixture_root)?;
                filesystem::worker::apply(fixture_root, operation, &|path, uid, gid| {
                    self.chown(path, uid, gid)
                })?
            }
        };
        if request.action() == "accounts" {
            assert!(
                fs::symlink_metadata(&self.marker).is_ok(),
                "account marker cleared before isolated helper completion"
            );
        }
        let completed = self.other.run("guestfs", &["complete", device])?;
        if !completed.success() {
            bail!("filesystem helper completion failed: {}", completed.stderr);
        }
        if self.wrong_policy.get()
            && let Reply::Accounts(applied) = &mut reply
        {
            applied.policy = "legacy".into();
        }
        Ok(reply)
    }

    fn spawn_firecracker(&self, bin: &Path, api: &Path, config: &Path, log: &Path) -> Result<u32> {
        assert_eq!(
            fs::symlink_metadata(&self.marker).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
        self.other.spawn_firecracker(bin, api, config, log)
    }

    fn process_alive(&self, pid: u32, marker: &str) -> bool {
        self.other.process_alive(pid, marker)
    }

    fn wait_for_path(&self, path: &Path, timeout: Duration) -> Result<()> {
        self.other.wait_for_path(path, timeout)
    }

    fn matching_processes(&self, marker: &str) -> Result<Vec<u32>> {
        self.other.matching_processes(marker)
    }
    fn run_bounded(&self, program: &str, args: &[&str], timeout: Duration) -> Result<Output> {
        self.other.run_bounded(program, args, timeout)
    }
    fn wait_for_tcp(&self, addr: SocketAddr, timeout: Duration) -> Result<()> {
        self.other.wait_for_tcp(addr, timeout)
    }

    fn sleep(&self, duration: Duration) {
        self.other.sleep(duration);
    }

    fn random_hex(&self, bytes: usize) -> Result<String> {
        self.other.random_hex(bytes)
    }

    fn chown(&self, path: &Path, uid: u32, gid: u32) -> Result<()> {
        if self.applying_accounts.get() {
            assert!(
                fs::symlink_metadata(&self.marker).is_ok(),
                "account mutation without marker"
            );
        }
        if fs::symlink_metadata(path)?.is_dir() && uid == 2000 {
            assert_eq!((uid, gid), (2000, 2000));
            assert!(!path.parent().unwrap().join("alice").exists());
            if self.interrupt_home.replace(false) {
                panic!("scripted account interruption");
            }
            if self.fail_home.replace(false) {
                bail!("scripted home ownership failure");
            }
        }
        self.other.chown(path, uid, gid)
    }
}

fn setup(tmp: &TempDir) -> Host<RecoverySys> {
    let initial = host_with_image(tmp);
    create_with(&initial, "alpha", None).unwrap();
    seed_guest(&initial.layout().mount_point("alpha"));
    Host::new(
        HostConfig {
            root: initial.layout().root().to_path_buf(),
            pool: "tank".into(),
            firecracker: "firecracker".into(),
            boot_timeout: Duration::from_secs(5),
            stop_timeout: Duration::from_secs(2),
        },
        RecoverySys {
            other: FakeSys::new(),
            marker: initial.layout().accounts_incomplete("alpha"),
            workspaces: RefCell::new(Vec::new()),
            fail_home: Cell::new(false),
            interrupt_home: Cell::new(false),
            wrong_policy: Cell::new(false),
            applying_accounts: Cell::new(false),
        },
    )
    .unsafe_direct_development()
}

fn assert_blocked(host: &Host<RecoverySys>) {
    host.sys().other.clear_calls();
    let global = host.layout().filesystem_incomplete().exists();
    let expected = if global {
        "filesystem"
    } else {
        "incomplete account reconciliation"
    };
    let start = host.start("alpha").unwrap_err().to_string();
    assert!(start.contains(expected), "{start}");
    let clone = host
        .clone_machine("alpha", "beta", None)
        .unwrap_err()
        .to_string();
    assert!(clone.contains(expected), "{clone}");
    if global {
        assert!(
            host.resize(
                "alpha",
                &Resize {
                    disk_gib: Some(4),
                    ..Resize::default()
                }
            )
            .is_err()
        );
        assert!(host.delete("alpha").is_err());
    }
    assert!(
        host.sys().other.calls().is_empty(),
        "blocked before helper, snapshot, clone or spawn"
    );
}

#[test]
fn partial_account_updates_block_direct_start_and_clone_until_explicit_repair() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().fail_home.set(true);
    let error = host
        .start_with("alpha", Some(&[alice()]))
        .unwrap_err()
        .to_string();
    assert!(error.contains("home ownership failure"), "{error}");
    let disk = host.layout().mount_point("alpha");
    assert!(
        fs::read_to_string(disk.join("etc/passwd"))
            .unwrap()
            .contains("alice:x:2000")
    );
    assert!(fs::symlink_metadata(disk.join("home/alice")).is_err());
    assert!(fs::symlink_metadata(host.layout().accounts_incomplete("alpha")).is_ok());
    assert!(host.layout().filesystem_incomplete().exists());
    assert_blocked(&host);

    reboot_for_repair(&host);
    let (_, applied) = host.start_with("alpha", Some(&[alice()])).unwrap();
    let applied = applied.unwrap();
    assert_eq!(applied.policy, accounts::POLICY);
    assert_eq!(applied.homes_created, ["alice"]);
    assert!(!host.layout().accounts_incomplete("alpha").exists());
    host.stop("alpha").unwrap();
    host.start("alpha")
        .expect("a repaired machine supports direct starts");
    host.stop("alpha").unwrap();
    host.sys().other.fail_next(
        "zfs list -H -o name tank/machines/beta",
        "does not exist",
        1,
    );
    host.clone_machine("alpha", "beta", None)
        .expect("a repaired source may be cloned");
}

#[test]
fn an_interrupted_account_update_retains_the_marker_until_repaired() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().interrupt_home.set(true);
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            host.start_with("alpha", Some(&[alice()]))
        }))
        .is_err()
    );
    assert!(fs::symlink_metadata(host.layout().accounts_incomplete("alpha")).is_ok());
    assert_blocked(&host);
    reboot_for_repair(&host);
    host.start_with("alpha", Some(&[alice()]))
        .expect("retry after interruption");
    assert!(!host.layout().accounts_incomplete("alpha").exists());
}

#[test]
fn a_helper_completion_failure_retains_the_marker_even_after_successful_apply() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys()
        .other
        .fail_next("guestfs complete ", "scripted completion failure", 1);
    let error = host
        .start_with("alpha", Some(&[alice()]))
        .unwrap_err()
        .to_string();
    assert!(error.contains("scripted completion failure"), "{error}");
    assert!(
        host.layout()
            .mount_point("alpha")
            .join("home/alice")
            .is_dir()
    );
    assert!(fs::symlink_metadata(host.layout().accounts_incomplete("alpha")).is_ok());
    assert_blocked(&host);

    reboot_for_repair(&host);
    let (_, applied) = host
        .start_with("alpha", Some(&[]))
        .expect("an explicit empty list also repairs accounts");
    let applied = applied.unwrap();
    assert!(applied.active.is_empty());
    assert_eq!(applied.locked, ["alice"]);
    assert_eq!(applied.policy, accounts::POLICY);
    assert!(!host.layout().accounts_incomplete("alpha").exists());
}

#[test]
fn a_dangling_marker_is_not_treated_as_absent_or_followed_during_repair() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    let outside = tmp.0.join("missing-outside-target");
    symlink(&outside, host.layout().accounts_incomplete("alpha")).unwrap();
    assert_blocked(&host);
    host.start_with("alpha", Some(&[alice()])).unwrap();
    assert!(fs::symlink_metadata(outside).is_err());
    assert!(!host.layout().accounts_incomplete("alpha").exists());
}

#[test]
fn marker_creation_failure_prevents_account_mutation() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    fs::create_dir(host.layout().accounts_incomplete("alpha")).unwrap();
    host.sys().other.clear_calls();
    assert!(host.start_with("alpha", Some(&[alice()])).is_err());
    assert_eq!(
        fs::read_to_string(host.layout().mount_point("alpha").join("etc/passwd")).unwrap(),
        PASSWD
    );
    assert!(
        !host
            .sys()
            .other
            .calls()
            .iter()
            .any(|c| c.starts_with("guestfs ")
                || c.starts_with("chown ")
                || c.starts_with("spawn "))
    );
    assert_blocked(&host);
}

#[test]
fn a_failed_first_start_keeps_the_identity_until_a_later_start_writes_it() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    assert!(host.layout().identity_pending("alpha").exists());
    host.sys()
        .other
        .fail_next("guestfs complete ", "scripted completion failure", 1);
    let error = host
        .start_with("alpha", Some(&[alice()]))
        .unwrap_err()
        .to_string();
    assert!(error.contains("scripted completion failure"), "{error}");
    assert!(
        host.layout().identity_pending("alpha").exists(),
        "an unconfirmed session must not forget the identity"
    );
    assert_blocked(&host);

    reboot_for_repair(&host);
    host.sys().other.clear_calls();
    host.start_with("alpha", Some(&[alice()]))
        .expect("the retry writes identity and accounts");
    assert!(
        host.sys()
            .other
            .calls()
            .iter()
            .any(|c| c == "guestfs personalize_accounts /dev/zvol/tank/machines/alpha"),
        "{:?}",
        host.sys().other.calls()
    );
    assert!(!host.layout().identity_pending("alpha").exists());
    assert_eq!(
        fs::read_to_string(host.layout().mount_point("alpha").join("etc/machine-id"))
            .unwrap()
            .len(),
        33
    );
}

fn reboot_for_repair(host: &Host<RecoverySys>) {
    assert!(host.layout().filesystem_incomplete().exists());
    let workspace = host.sys().workspaces.borrow().last().unwrap().clone();
    assert!(
        workspace.is_dir(),
        "failed helper workspace retained as evidence"
    );
    assert!(host.layout().accounts_incomplete("alpha").exists());
    assert!(
        host.reconcile_filesystem().is_err(),
        "same-boot reconciliation cannot prove helper absence"
    );
    host.sys().other.simulate_reboot();
    host.reconcile_filesystem()
        .expect("a fresh boot establishes absence of old helper writers");
    assert!(!host.layout().filesystem_incomplete().exists());
    assert!(
        workspace.is_dir(),
        "reboot reconciliation preserves helper evidence"
    );
    assert!(
        host.layout().accounts_incomplete("alpha").exists(),
        "reboot alone must not claim account repair completed"
    );
}

#[test]
fn a_wrong_policy_receipt_never_clears_recovery_or_boots() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().wrong_policy.set(true);
    let error = host.start_with("alpha", Some(&[alice()])).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("invalid filesystem account response"),
        "{error}"
    );
    assert!(host.layout().accounts_incomplete("alpha").exists());
    assert!(host.layout().filesystem_incomplete().exists());
    assert!(
        !host
            .sys()
            .other
            .calls()
            .iter()
            .any(|call| call.starts_with("spawn firecracker"))
    );
    assert_blocked(&host);
    reboot_for_repair(&host);
    host.sys().wrong_policy.set(false);
    let (_, applied) = host.start_with("alpha", Some(&[alice()])).unwrap();
    assert_eq!(applied.unwrap().policy, accounts::POLICY);
    assert!(!host.layout().accounts_incomplete("alpha").exists());
}
