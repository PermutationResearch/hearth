mod common;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::TempDir;
use hearth_host::host::{CreateRequest, Host, HostConfig, Resize, RootfsSource};
use hearth_host::sys::{FakeSys, Output, Sys};
use hearth_host::{Result, bail};

/// Model only external ZFS/device behavior; exercise the real Host lifecycle.
/// A clone's device does not become usable until the readiness gate completes.
#[derive(Default)]
struct StorageSys {
    other: FakeSys,
    datasets: RefCell<HashSet<String>>,
    ready: RefCell<HashSet<String>>,
    device_timeout: Cell<bool>,
    growth_fails: Cell<bool>,
    destroy_busy: Cell<u32>,
    destroy_denied: Cell<bool>,
    clone_collision: Cell<bool>,
    mounted: RefCell<HashMap<String, PathBuf>>,
    unmount_busy: Cell<u32>,
    unmount_denied: Cell<bool>,
}

impl StorageSys {
    fn contains(&self, dataset: &str) -> bool {
        self.datasets.borrow().contains(dataset)
    }

    fn failure(code: i32, message: &str) -> Result<Output> {
        Ok(Output {
            code,
            stderr: message.into(),
            ..Output::default()
        })
    }
}

impl Sys for StorageSys {
    fn run(&self, program: &str, args: &[&str]) -> Result<Output> {
        if program == "zfs" {
            let dataset = *args.last().unwrap();
            match args[0] {
                "list" if args.contains(&"name") => {
                    return Ok(Output {
                        code: i32::from(!self.contains(dataset)),
                        ..Output::default()
                    });
                }
                "create" => {
                    self.datasets.borrow_mut().insert(dataset.into());
                }
                "clone" => {
                    if self.clone_collision.replace(false) {
                        self.datasets.borrow_mut().insert(dataset.into());
                        return Self::failure(
                            1,
                            "target already exists (created by another operator)",
                        );
                    }
                    if self.contains(dataset) {
                        return Self::failure(1, "target already exists");
                    }
                    self.datasets.borrow_mut().insert(dataset.into());
                    self.ready.borrow_mut().remove(dataset);
                }
                "set" => {
                    if self.growth_fails.get() {
                        return Self::failure(1, "scripted volume growth failure");
                    }
                    self.ready.borrow_mut().remove(dataset);
                }
                "destroy" => {
                    if self.mounted.borrow().contains_key(dataset) {
                        return Self::failure(1, "dataset is busy (still mounted)");
                    }
                    if self.destroy_denied.get() {
                        return Self::failure(1, "permission denied");
                    }
                    if self.destroy_busy.get() > 0 {
                        self.destroy_busy.set(self.destroy_busy.get() - 1);
                        return Self::failure(1, "dataset is busy");
                    }
                    self.datasets.borrow_mut().remove(dataset);
                }
                _ => {}
            }
        }
        if program == "e2fsck" {
            let dataset = args.last().unwrap().strip_prefix("/dev/zvol/").unwrap();
            if !self.ready.borrow().contains(dataset) {
                return Self::failure(8, "No such file or directory while trying to open zvol");
            }
        }
        if program == "mount" {
            let out = self.other.run(program, args)?;
            if !out.success() {
                return Ok(out);
            }
            let device = args[args.len() - 2].strip_prefix("/dev/zvol/").unwrap();
            self.mounted
                .borrow_mut()
                .insert(device.into(), PathBuf::from(args.last().unwrap()));
            return Ok(out);
        }
        if program == "umount" {
            if self.unmount_denied.get() {
                return Self::failure(1, "scripted unmount permission denied");
            }
            if self.unmount_busy.get() > 0 {
                self.unmount_busy.set(self.unmount_busy.get() - 1);
                return Self::failure(1, "mount point is busy");
            }
            let path = Path::new(args[0]);
            self.mounted.borrow_mut().retain(|_, mnt| mnt != path);
            // Detaching the guest filesystem exposes the empty host mountpoint.
            fs::remove_dir_all(path)?;
            fs::create_dir(path)?;
        }
        self.other.run(program, args)
    }

    fn wait_for_path(&self, path: &Path, _timeout: Duration) -> Result<()> {
        let dataset = path.to_str().unwrap().strip_prefix("/dev/zvol/").unwrap();
        if self.device_timeout.get() && dataset.starts_with("tank/machines/") {
            bail!("{} did not appear within 10s", path.display());
        }
        self.ready.borrow_mut().insert(dataset.into());
        Ok(())
    }

    fn spawn_firecracker(&self, bin: &Path, api: &Path, config: &Path, log: &Path) -> Result<u32> {
        self.other.spawn_firecracker(bin, api, config, log)
    }
    fn process_alive(&self, pid: u32, marker: &str) -> bool {
        self.other.process_alive(pid, marker)
    }
    fn wait_for_tcp(&self, addr: SocketAddr, timeout: Duration) -> Result<()> {
        self.other.wait_for_tcp(addr, timeout)
    }
    fn sleep(&self, _duration: Duration) {}
    fn random_hex(&self, bytes: usize) -> Result<String> {
        self.other.random_hex(bytes)
    }
}

fn setup(tmp: &TempDir) -> Host<StorageSys> {
    let host = Host::new(
        HostConfig {
            root: tmp.0.join("state"),
            pool: "tank".into(),
            firecracker: "unused".into(),
            boot_timeout: Duration::from_secs(5),
            stop_timeout: Duration::from_secs(2),
        },
        StorageSys::default(),
    );
    let kernel = tmp.0.join("kernel");
    fs::write(&kernel, b"kernel").unwrap();
    host.image_import(
        "ubuntu",
        "ubuntu",
        &kernel,
        &RootfsSource::Squashfs(tmp.0.join("rootfs")),
        2,
    )
    .unwrap();
    host
}

fn request(disk_gib: Option<u32>) -> CreateRequest {
    CreateRequest {
        name: "alpha".into(),
        image: "ubuntu".into(),
        vcpus: 1,
        mem_mib: 256,
        disk_gib,
        cert_access: None,
    }
}

#[test]
fn create_with_growth_waits_for_the_cloned_device() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    let machine = host
        .create(&request(Some(4)))
        .expect("grow must wait for the cloned zvol");
    assert_eq!(machine.disk_gib, 4);
    assert_eq!(host.show("alpha").unwrap().disk_gib, 4);
}

#[test]
fn stopped_resize_waits_for_the_device_before_fsck() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.create(&request(None)).unwrap();
    host.resize(
        "alpha",
        &Resize {
            disk_gib: Some(4),
            ..Resize::default()
        },
    )
    .expect("resize must wait for the zvol");
    assert_eq!(host.show("alpha").unwrap().disk_gib, 4);
}

#[test]
fn failed_create_retries_busy_rollback_and_can_reuse_the_name() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().growth_fails.set(true);
    host.sys().destroy_busy.set(1);
    assert!(host.create(&request(Some(4))).is_err());
    assert!(
        !host.sys().contains("tank/machines/alpha"),
        "failed create left an orphan zvol"
    );
    assert!(!host.layout().machine_dir("alpha").exists());
    assert!(host.list().unwrap().is_empty());
    assert!(
        host.sys().contains("tank/images/ubuntu"),
        "source image must survive rollback"
    );
    host.sys().growth_fails.set(false);
    host.create(&request(Some(4)))
        .expect("rolled-back name must be reusable");
}

#[test]
fn rollback_failure_reports_the_orphan_and_original_error() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().growth_fails.set(true);
    host.sys().destroy_denied.set(true);
    let err = host.create(&request(Some(4))).unwrap_err();
    assert!(
        err.message().contains("volume growth failure"),
        "original failure lost: {err}"
    );
    assert!(
        err.message().contains("permission denied"),
        "rollback error hidden: {err}"
    );
    assert!(
        err.message().contains("tank/machines/alpha"),
        "orphan not identified: {err}"
    );
    assert!(host.sys().contains("tank/machines/alpha"));
    assert!(host.list().unwrap().is_empty());
}

#[test]
fn clone_failure_does_not_destroy_a_target_it_did_not_create() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().clone_collision.set(true);
    let err = host.create(&request(None)).unwrap_err();
    assert!(err.message().contains("target already exists"), "{err}");
    assert!(
        host.sys().contains("tank/machines/alpha"),
        "rollback deleted another operator's dataset"
    );
}

#[test]
fn create_refuses_unowned_state_directory_without_removing_it() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    let path = host.layout().machine_dir("alpha");
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("keep"), b"existing state").unwrap();
    assert!(
        host.create(&request(None)).is_err(),
        "unrecorded state directory must not be adopted"
    );
    assert_eq!(fs::read(path.join("keep")).unwrap(), b"existing state");
    assert!(!host.sys().contains("tank/machines/alpha"));
}

#[test]
fn device_timeout_rolls_back_without_committing_a_machine() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().device_timeout.set(true);
    let err = host.create(&request(Some(4))).unwrap_err();
    assert!(
        err.message().contains("did not appear"),
        "must surface readiness timeout: {err}"
    );
    assert!(!host.sys().contains("tank/machines/alpha"));
    assert!(host.list().unwrap().is_empty());
    host.sys().device_timeout.set(false);
    host.create(&request(Some(4)))
        .expect("timeout rollback must release the name");
}

#[test]
fn identity_failure_removes_the_mountpoint_and_owned_state() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys()
        .other
        .fail_next("ssh-keygen -A", "scripted host key failure", 1);
    let err = host.create(&request(None)).unwrap_err();
    assert!(err.message().contains("host key failure"), "{err}");
    assert!(!host.sys().contains("tank/machines/alpha"));
    assert!(!host.layout().machine_dir("alpha").exists());
    assert!(
        !host.layout().mount_point("alpha").exists(),
        "failed identity left a mountpoint behind"
    );
    host.create(&request(None))
        .expect("personalization failure must release the name");
}

#[test]
fn busy_identity_unmount_is_retried_before_destroying_the_zvol() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys()
        .other
        .fail_next("ssh-keygen -A", "scripted host key failure", 1);
    host.sys().unmount_busy.set(1);
    let err = host.create(&request(None)).unwrap_err();
    assert!(err.message().contains("host key failure"), "{err}");
    assert!(
        !host.sys().contains("tank/machines/alpha"),
        "recoverable unmount failure left an orphan"
    );
    assert!(!host.layout().mount_point("alpha").exists());
    host.create(&request(None))
        .expect("unmounted rollback must release the name");
}

#[test]
fn permanent_unmount_failure_reports_both_errors_without_touching_guest_files() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys()
        .other
        .fail_next("ssh-keygen -A", "scripted host key failure", 1);
    host.sys().unmount_denied.set(true);
    let err = host.create(&request(None)).unwrap_err();
    assert!(
        err.message().contains("host key failure"),
        "original failure lost: {err}"
    );
    assert!(
        err.message().contains("unmount permission denied"),
        "unmount error hidden: {err}"
    );
    assert!(host.sys().contains("tank/machines/alpha"));
    assert_eq!(
        fs::read_to_string(host.layout().mount_point("alpha").join("etc/hostname")).unwrap(),
        "alpha\n"
    );
}

#[test]
fn persistently_busy_rollback_stops_and_reports_the_remaining_dataset() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys().growth_fails.set(true);
    host.sys().destroy_busy.set(u32::MAX);
    let err = host.create(&request(Some(4))).unwrap_err();
    assert!(err.message().contains("volume growth failure"), "{err}");
    assert!(
        err.message().contains("dataset is busy"),
        "busy rollback error hidden: {err}"
    );
    assert!(err.message().contains("tank/machines/alpha"), "{err}");
    assert!(host.sys().contains("tank/machines/alpha"));
}

#[test]
fn mount_failure_removes_the_unused_mountpoint() {
    let tmp = TempDir::new();
    let host = setup(&tmp);
    host.sys()
        .other
        .fail_next("mount -o", "scripted mount failure", 1);
    let err = host.create(&request(None)).unwrap_err();
    assert!(err.message().contains("mount failure"), "{err}");
    assert!(!host.sys().contains("tank/machines/alpha"));
    assert!(
        !host.layout().mount_point("alpha").exists(),
        "mount failure left an empty mountpoint"
    );
    assert!(!host.layout().machine_dir("alpha").exists());
}
